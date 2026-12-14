//! One bounded HTTP exchange. No discovery, redirects, proxies or mutation replay.
//!
//! Every mutation carries a fresh random ID. The store service records it in the
//! same transaction as the write, so a duplicate delivery inside celld or a proxy
//! cannot apply it twice. The client itself never resends a mutation.

#![expect(
    clippy::arbitrary_source_item_ordering,
    reason = "keep transport construction, request lifecycle and response validators together"
)]

use std::fmt;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use edgezero_core::time::{Deadline, MonotonicClock};
use futures_util::StreamExt as _;
use reqwest::header::{
    ACCEPT_ENCODING, AUTHORIZATION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap,
    HeaderValue,
};
use reqwest::redirect::Policy;
use reqwest::retry::never;
use reqwest::{Client, Method, StatusCode};
use serde::Deserialize;
use tokio::time::timeout;
use url::Url;

use crate::PreparationError;
use crate::settings::{CelldAccessToken, CelldPreparationLimits};

const APPLY_BEFORE_HEADER: &str = "x-edgezero-apply-before";
const ERROR_CAP: usize = 1_024;
const INSTANCE_HEADER: &str = "x-edgezero-store-instance";
const MUTATION_HEADER: &str = "x-edgezero-mutation-id";
const VERSION_HEADER: &str = "x-edgezero-store-version";
const RECORD_HEADER: &str = "x-edgezero-record-version";
const EXPECTED_INSTANCE_HEADER: &str = "x-edgezero-expected-instance";

pub(crate) struct ScopedClient {
    authorization: Option<HeaderValue>,
    client: Client,
    clock: MonotonicClock,
    endpoint: Url,
    limits: CelldPreparationLimits,
}

impl fmt::Debug for ScopedClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScopedClient").finish_non_exhaustive()
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ResponseKind {
    Exists,
    Mutation,
    Page,
    Value,
    #[cfg(feature = "records")]
    RecordCapabilities,
    #[cfg(feature = "records")]
    RecordExists([u8; 22]),
    #[cfg(feature = "records")]
    RecordMutation([u8; 22]),
    #[cfg(feature = "records")]
    RecordPage([u8; 22]),
    #[cfg(feature = "records")]
    RecordValue([u8; 22]),
}

impl ResponseKind {
    const fn mutation(self) -> bool {
        match self {
            Self::Mutation => true,
            #[cfg(feature = "records")]
            Self::RecordMutation(_) => true,
            _ => false,
        }
    }

    const fn json(self) -> bool {
        match self {
            Self::Page => true,
            #[cfg(feature = "records")]
            Self::RecordCapabilities | Self::RecordPage(_) | Self::RecordValue(_) => true,
            _ => false,
        }
    }

    const fn optional(self) -> bool {
        match self {
            Self::Value => true,
            #[cfg(feature = "records")]
            Self::RecordValue(_) => true,
            _ => false,
        }
    }

    const fn record(self) -> bool {
        match self {
            #[cfg(feature = "records")]
            Self::RecordCapabilities
            | Self::RecordExists(_)
            | Self::RecordMutation(_)
            | Self::RecordPage(_)
            | Self::RecordValue(_) => true,
            _ => false,
        }
    }

    const fn expected_instance(self) -> Option<[u8; 22]> {
        match self {
            #[cfg(feature = "records")]
            Self::RecordExists(instance)
            | Self::RecordMutation(instance)
            | Self::RecordPage(instance)
            | Self::RecordValue(instance) => Some(instance),
            _ => None,
        }
    }
}

/// A validated exchange. The instance identifies the store's durable state.
pub(crate) struct Exchange {
    pub body: Option<Vec<u8>>,
    pub instance: Option<String>,
}

impl fmt::Debug for Exchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Exchange").finish_non_exhaustive()
    }
}

impl ScopedClient {
    pub(crate) fn new(
        endpoint: Url,
        token: Option<&CelldAccessToken>,
        clock: MonotonicClock,
        limits: CelldPreparationLimits,
    ) -> Result<Self, PreparationError> {
        Self::build(endpoint, token, clock, limits, None)
    }

    // A root-only seam keeps tests on the production transport policy. Production
    // always passes None; no arbitrary client or insecure TLS switch is exposed.
    fn build(
        endpoint: Url,
        token: Option<&CelldAccessToken>,
        clock: MonotonicClock,
        limits: CelldPreparationLimits,
        root: Option<reqwest::Certificate>,
    ) -> Result<Self, PreparationError> {
        let base = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .retry(never())
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .connection_verbose(false)
            .http1_only()
            .connect_timeout(Duration::from_millis(limits.connect_timeout_ms))
            .timeout(Duration::from_millis(limits.operation_timeout_ms));
        let builder = match root {
            Some(certificate) => base.tls_certs_only([certificate]),
            // Reqwest loads system roots at build time, even for validated
            // plaintext origins that will never use TLS.
            None if endpoint.scheme() == "http" => base.tls_certs_only([]),
            None => base,
        };
        let authorization = token
            .map(|credential| {
                let mut header = HeaderValue::from_str(&format!("Bearer {}", credential.expose()))
                    .map_err(|_error| PreparationError::Credentials)?;
                header.set_sensitive(true);
                Ok(header)
            })
            .transpose()?;
        Ok(Self {
            authorization,
            client: builder
                .build()
                .map_err(|_error| PreparationError::Unavailable)?,
            clock,
            endpoint,
            limits,
        })
    }

    pub(crate) fn deadline(&self) -> Result<Deadline, PreparationError> {
        self.clock
            .now()
            .checked_add(Duration::from_millis(self.limits.operation_timeout_ms))
            .map(Deadline::at_instant)
            .ok_or(PreparationError::Deadline)
    }

    pub(crate) fn check(&self, deadline: Deadline) -> Result<Duration, PreparationError> {
        deadline
            .remaining_at(self.clock.now())
            .ok_or(PreparationError::Deadline)
    }

    pub(crate) fn url(&self, store: &str, resource: &str) -> Result<Url, PreparationError> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_error| PreparationError::InvalidEndpoint)?
            .clear()
            .extend(["v1", "stores", store, resource]);
        Ok(url)
    }

    /// Covers sending, streaming and decoding with one real timer and injected
    /// monotonic checks. A None body means a validated miss, never a protocol
    /// failure. Successful responses must name the store instance.
    pub(crate) async fn execute(
        &self,
        method: Method,
        url: Url,
        body: Option<Bytes>,
        cap: usize,
        deadline: Deadline,
        kind: ResponseKind,
    ) -> Result<Exchange, PreparationError> {
        let budget = self
            .check(deadline)?
            .min(Duration::from_millis(self.limits.operation_timeout_ms));
        let mut request = self
            .client
            .request(method.clone(), url)
            .header(ACCEPT_ENCODING, "identity")
            .timeout(budget);
        if let Some(authorization) = &self.authorization {
            request = request.header(AUTHORIZATION, authorization.clone());
        }
        if kind.mutation() {
            // The service stops applying the mutation once this budget has passed.
            request = request
                .header(MUTATION_HEADER, mutation_id()?)
                .header(APPLY_BEFORE_HEADER, budget.as_millis().to_string());
        }
        if kind.record() {
            request = request.header(RECORD_HEADER, "1");
        }
        if let Some(expected) = kind.expected_instance() {
            request = request.header(
                EXPECTED_INSTANCE_HEADER,
                HeaderValue::from_bytes(&expected).map_err(|_error| PreparationError::Malformed)?,
            );
        }
        if let Some(payload) = body {
            request = request
                .header(
                    CONTENT_TYPE,
                    if kind.record() {
                        "application/json"
                    } else {
                        "application/octet-stream"
                    },
                )
                .body(payload);
        }
        let mut definitive_rejection = false;
        let exchange = timeout(budget, async {
            let response = request.send().await.map_err(http_error)?;
            self.decode_response(
                response,
                method,
                cap,
                deadline,
                kind,
                &mut definitive_rejection,
            )
            .await
        })
        .await
        .map_err(|_elapsed| PreparationError::Deadline);
        let result = self.check(deadline).and_then(|_remaining| exchange?);
        #[cfg(feature = "records")]
        if matches!(kind, ResponseKind::RecordMutation(_)) && !definitive_rejection {
            return result.map_err(|_error| PreparationError::MutationUncertain);
        }
        result
    }

    async fn decode_response(
        &self,
        response: reqwest::Response,
        method: Method,
        cap: usize,
        deadline: Deadline,
        kind: ResponseKind,
        definitive_rejection: &mut bool,
    ) -> Result<Exchange, PreparationError> {
        let status = response.status();
        let success = status
            == if kind.mutation() {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::OK
            };
        let missing = status == StatusCode::NOT_FOUND;
        let headers = response.headers();
        let instance = validated_instance(headers, kind, &method, status, success)?;

        // A mutation acknowledgement carries no body, so it has no media type.
        if status == StatusCode::NO_CONTENT && success {
            if headers
                .get(CONTENT_LENGTH)
                .is_some_and(|length| length.as_bytes() != b"0")
            {
                return Err(PreparationError::Malformed);
            }
            return Ok(Exchange {
                body: Some(Vec::new()),
                instance,
            });
        }
        // The wire HEAD contract has no error body, including non-404 errors.
        if method == Method::HEAD {
            return if success {
                Ok(Exchange {
                    body: Some(Vec::new()),
                    instance,
                })
            } else if missing {
                Ok(Exchange {
                    body: None,
                    instance,
                })
            } else {
                Err(status_error(status).map_or(PreparationError::Malformed, |(_, error)| error))
            };
        }
        let expected_type = if !success || kind.json() {
            "application/json"
        } else {
            "application/octet-stream"
        };
        validate_content_type(headers, expected_type)?;
        let response_cap = if success { cap } else { ERROR_CAP };
        let bytes = collect(response, response_cap, &self.clock, deadline).await?;
        if success {
            return Ok(Exchange {
                body: Some(bytes),
                instance,
            });
        }
        let error = validated_error(kind, status, &bytes)?;
        if status.is_client_error() {
            *definitive_rejection = true;
        }
        if missing && kind.optional() {
            return Ok(Exchange {
                body: None,
                instance,
            });
        }
        Err(error)
    }
}

fn validated_instance(
    headers: &HeaderMap,
    kind: ResponseKind,
    method: &Method,
    status: StatusCode,
    success: bool,
) -> Result<Option<String>, PreparationError> {
    validate_headers(headers)?;
    if kind.record() {
        let mut versions = headers.get_all(RECORD_HEADER).iter();
        if versions.next().is_none_or(|value| value.as_bytes() != b"1") || versions.next().is_some()
        {
            return Err(PreparationError::UnsupportedVersion);
        }
    }
    let observed = instance(headers)?;
    if let Some(expected) = kind.expected_instance()
        && observed
            .as_ref()
            .is_some_and(|value| value.as_bytes() != expected)
    {
        return Err(PreparationError::InstanceChanged);
    }
    let logical_miss =
        status == StatusCode::NOT_FOUND && (*method == Method::HEAD || kind.optional());
    if (success || logical_miss || (kind.record() && status == StatusCode::PRECONDITION_FAILED))
        && observed.is_none()
    {
        return Err(PreparationError::Malformed);
    }
    Ok(observed)
}

fn validated_error(
    kind: ResponseKind,
    status: StatusCode,
    bytes: &[u8],
) -> Result<PreparationError, PreparationError> {
    if status == StatusCode::PRECONDITION_FAILED && !kind.record() {
        return Err(PreparationError::Malformed);
    }
    let parsed: ErrorBody =
        serde_json::from_slice(bytes).map_err(|_error| PreparationError::Malformed)?;
    #[cfg(feature = "records")]
    let record_error = match (kind, status, parsed.error.as_str()) {
        (
            ResponseKind::RecordMutation(_),
            StatusCode::PRECONDITION_FAILED,
            "precondition_failed",
        ) => Some(PreparationError::PreconditionFailed),
        (_, StatusCode::SERVICE_UNAVAILABLE, "instance_changed") if kind.record() => {
            Some(PreparationError::InstanceChanged)
        }
        _ => None,
    };
    #[cfg(not(feature = "records"))]
    let record_error = None;
    let error = if let Some(error) = record_error {
        error
    } else {
        let (expected, error) = status_error(status).ok_or(PreparationError::Malformed)?;
        if parsed.error != expected {
            return Err(PreparationError::Malformed);
        }
        error
    };

    Ok(error)
}

/// A fresh 128-bit mutation ID. It is never reused, including after a failure.
fn mutation_id() -> Result<HeaderValue, PreparationError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_error| PreparationError::Unavailable)?;
    HeaderValue::from_str(&URL_SAFE_NO_PAD.encode(bytes))
        .map_err(|_error| PreparationError::Unavailable)
}

fn instance(headers: &HeaderMap) -> Result<Option<String>, PreparationError> {
    let mut values = headers.get_all(INSTANCE_HEADER).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let bytes = value.as_bytes();
    if values.next().is_some()
        || bytes.len() != 22
        || !bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(PreparationError::Malformed);
    }
    Ok(Some(
        String::from_utf8(bytes.to_vec()).map_err(|_error| PreparationError::Malformed)?,
    ))
}

fn validate_headers(headers: &HeaderMap) -> Result<(), PreparationError> {
    let mut versions = headers.get_all(VERSION_HEADER).iter();
    if versions.next().is_none_or(|value| value.as_bytes() != b"1") || versions.next().is_some() {
        return Err(PreparationError::UnsupportedVersion);
    }
    let mut encodings = headers.get_all(CONTENT_ENCODING).iter();
    if encodings
        .next()
        .is_some_and(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
        || encodings.next().is_some()
    {
        return Err(PreparationError::Malformed);
    }
    Ok(())
}

fn validate_content_type(headers: &HeaderMap, expected: &str) -> Result<(), PreparationError> {
    let mut types = headers.get_all(CONTENT_TYPE).iter();
    if types
        .next()
        .is_none_or(|value| value.as_bytes() != expected.as_bytes())
        || types.next().is_some()
    {
        return Err(PreparationError::Malformed);
    }
    Ok(())
}

async fn collect(
    response: reqwest::Response,
    cap: usize,
    clock: &MonotonicClock,
    deadline: Deadline,
) -> Result<Vec<u8>, PreparationError> {
    let cap_u64 = u64::try_from(cap).map_err(|_error| PreparationError::SizeLimit)?;
    if response
        .content_length()
        .is_some_and(|length| length > cap_u64)
    {
        return Err(PreparationError::SizeLimit);
    }
    let mut bytes = Vec::with_capacity(cap.min(0x4000));
    let mut stream = response.bytes_stream();
    while let Some(next_chunk) = stream.next().await {
        let chunk = next_chunk.map_err(http_error)?;
        if deadline.is_expired_at(clock.now()) {
            return Err(PreparationError::Deadline);
        }
        if chunk.len() > cap.saturating_sub(bytes.len()) {
            return Err(PreparationError::SizeLimit);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ErrorBody {
    error: String,
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "consume transport errors at the redaction boundary so no source chain escapes"
)]
fn http_error(error: reqwest::Error) -> PreparationError {
    if error.is_timeout() {
        PreparationError::Deadline
    } else {
        PreparationError::Unavailable
    }
}

fn status_error(status: StatusCode) -> Option<(&'static str, PreparationError)> {
    Some(match status.as_u16() {
        400 => ("invalid_input", PreparationError::InvalidResource),
        401 => ("unauthenticated", PreparationError::Unauthenticated),
        403 => ("forbidden", PreparationError::Forbidden),
        404 => ("not_found", PreparationError::Missing),
        413 => ("limit_exceeded", PreparationError::SizeLimit),
        426 => ("unsupported_version", PreparationError::UnsupportedVersion),
        503 => ("unavailable", PreparationError::Unavailable),
        504 => ("deadline", PreparationError::Deadline),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::env::{current_exe, var};
    use std::io::ErrorKind;
    use std::net::TcpListener;
    use std::process::Command;

    use edgezero_core::time::MonotonicClock;
    use reqwest::Method;
    use url::Url;

    use super::{ResponseKind, ScopedClient};
    use crate::PreparationError;
    use crate::settings::{CelldAccessToken, CelldPreparationLimits};
    use crate::test_support::{Fixture, Reply, SERVICE_HEADERS};

    #[tokio::test(flavor = "current_thread")]
    async fn native_tls_requires_trust_matching_identity_and_valid_dates() {
        for (certificate, trusted, accepted) in [
            (
                include_bytes!("fixtures/tls-valid.der").as_slice(),
                true,
                true,
            ),
            (
                include_bytes!("fixtures/tls-valid.der").as_slice(),
                false,
                false,
            ),
            (
                include_bytes!("fixtures/tls-wrong.der").as_slice(),
                true,
                false,
            ),
            (
                include_bytes!("fixtures/tls-expired.der").as_slice(),
                true,
                false,
            ),
        ] {
            let fixture = Fixture::tls(certificate, vec![]).await;
            fixture.seed("state", "key", b"TLS").await;
            let token =
                CelldAccessToken::new("test-tls-bearer-credential-at-least-32-bytes".to_owned())
                    .unwrap();
            let root = trusted.then(|| {
                reqwest::Certificate::from_der(include_bytes!("fixtures/tls-ca.der")).unwrap()
            });
            let client = ScopedClient::build(
                Url::parse(fixture.endpoint()).unwrap(),
                Some(&token),
                MonotonicClock::default(),
                CelldPreparationLimits::default(),
                root,
            )
            .unwrap();
            let mut url = client.url("state", "value").unwrap();
            url.query_pairs_mut().append_pair("key", "key");
            let result = client
                .execute(
                    Method::GET,
                    url,
                    None,
                    16,
                    client.deadline().unwrap(),
                    kind(),
                )
                .await;
            if accepted {
                assert_eq!(result.unwrap().body, Some(b"TLS".to_vec()));
                assert_eq!(
                    fixture.requests().await[0].authorization.as_deref(),
                    Some(format!("Bearer {}", token.expose()).as_str())
                );
            } else {
                assert_eq!(result.unwrap_err(), PreparationError::Unavailable);
                assert_eq!(
                    fixture.count().await,
                    0,
                    "TLS failure must never fall back to plaintext"
                );
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn native_tls_keeps_distinct_credentials_on_reused_connections() {
        let fixture = Fixture::tls(include_bytes!("fixtures/tls-valid.der"), vec![]).await;
        fixture.seed("state", "key", b"TLS").await;
        let mut clients = Vec::new();
        for token_text in [
            "first-tls-credential-at-least-32-bytes",
            "second-tls-credential-at-least-32-bytes",
        ] {
            let token = CelldAccessToken::new(token_text.to_owned()).unwrap();
            clients.push(
                ScopedClient::build(
                    Url::parse(fixture.endpoint()).unwrap(),
                    Some(&token),
                    MonotonicClock::default(),
                    CelldPreparationLimits::default(),
                    Some(
                        reqwest::Certificate::from_der(include_bytes!("fixtures/tls-ca.der"))
                            .unwrap(),
                    ),
                )
                .unwrap(),
            );
        }
        for index in [0, 1, 0] {
            let client = &clients[index];
            let mut url = client.url("state", "value").unwrap();
            url.query_pairs_mut().append_pair("key", "key");
            assert_eq!(
                client
                    .execute(
                        Method::GET,
                        url,
                        None,
                        16,
                        client.deadline().unwrap(),
                        kind()
                    )
                    .await
                    .unwrap()
                    .body,
                Some(b"TLS".to_vec())
            );
        }
        let requests = fixture.requests().await;
        assert_eq!(requests[0].connection, requests[2].connection);
        assert_ne!(requests[0].connection, requests[1].connection);
        assert_eq!(requests[0].authorization, requests[2].authorization);
        assert_ne!(requests[0].authorization, requests[1].authorization);
    }

    #[test]
    fn ambient_proxy_is_not_used_by_the_production_client() {
        let sentinel = TcpListener::bind("127.0.0.1:0").unwrap();
        sentinel.set_nonblocking(true).unwrap();
        let proxy = format!("http://{}", sentinel.local_addr().unwrap());
        let mut command =
            Command::new(current_exe().expect("locate proxy fixture test executable"));
        command
            .env_clear()
            .env("CELLD_PROXY_FIXTURE_CHILD", "selected");
        for variable in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            command.env(variable, &proxy);
        }
        let output = command
            .env("NO_PROXY", "")
            .env("no_proxy", "")
            .args([
                "--exact",
                "client::tests::ambient_proxy_child",
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("CELLD_DIRECT_TRANSPORT_PROVEN"));
        assert!(matches!(sentinel.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock));
    }

    #[tokio::test(flavor = "current_thread")]
    #[expect(
        clippy::print_stdout,
        reason = "the parent requires an explicit child execution marker"
    )]
    async fn ambient_proxy_child() {
        if var("CELLD_PROXY_FIXTURE_CHILD").as_deref() != Ok("selected") {
            return;
        }
        let fixture = Fixture::new(vec![]).await;
        fixture.seed("state", "key", b"direct").await;
        let client = ScopedClient::new(
            Url::parse(fixture.endpoint()).unwrap(),
            None,
            MonotonicClock::default(),
            CelldPreparationLimits::default(),
        )
        .unwrap();
        let mut url = client.url("state", "value").unwrap();
        url.query_pairs_mut().append_pair("key", "key");
        assert_eq!(
            client
                .execute(
                    Method::GET,
                    url,
                    None,
                    16,
                    client.deadline().unwrap(),
                    kind()
                )
                .await
                .unwrap()
                .body,
            Some(b"direct".to_vec())
        );
        assert_eq!(fixture.count().await, 1);
        println!("CELLD_DIRECT_TRANSPORT_PROVEN");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn trusted_http_prepares_without_system_roots() {
        let output = Command::new(current_exe().unwrap())
            .env("SSL_CERT_FILE", "/dev/null")
            .env("SSL_CERT_DIR", "/dev/null/certs")
            .env("CELLD_ROOTLESS_FIXTURE_CHILD", "selected")
            .args([
                "--exact",
                "client::tests::rootless_http_child",
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("CELLD_ROOTLESS_HTTP_PROVEN"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "current_thread")]
    #[expect(
        clippy::print_stdout,
        reason = "the parent requires an explicit child execution marker"
    )]
    async fn rootless_http_child() {
        use bytes::Bytes;

        use crate::CelldPreparation;
        use crate::settings::{CelldAccess, CelldKvSettings};

        if var("CELLD_ROOTLESS_FIXTURE_CHILD").as_deref() != Ok("selected") {
            return;
        }
        let fixture = Fixture::new(vec![]).await;
        fixture.seed("state", "key", b"direct").await;
        let settings = CelldKvSettings {
            endpoint: fixture.endpoint().to_owned(),
            access: CelldAccess::TrustedNetwork {
                allow_remote_http: false,
            },
            store: "state".to_owned(),
        };
        let mut preparation =
            CelldPreparation::new(MonotonicClock::default(), CelldPreparationLimits::default())
                .unwrap();
        let kv = preparation.prepare_kv(&settings, None).await.unwrap();
        assert_eq!(
            kv.get_bytes("key").await.unwrap(),
            Some(Bytes::from_static(b"direct"))
        );
        assert_eq!(fixture.count().await, 1);
        println!("CELLD_ROOTLESS_HTTP_PROVEN");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn oversized_response_headers_fail_at_the_http_parser_bound() {
        let header = format!("{SERVICE_HEADERS}x-excess: {}\r\n", "x".repeat(512 * 1024));
        let fixture = Fixture::new(vec![Reply::custom(
            200,
            "application/octet-stream",
            &header,
            b"x",
        )])
        .await;
        let client = ScopedClient::new(
            Url::parse(fixture.endpoint()).expect("fixture origin"),
            None,
            MonotonicClock::default(),
            CelldPreparationLimits::default(),
        )
        .expect("bounded client");
        let url = client.url("state", "value").expect("value URL");
        assert_eq!(
            client
                .execute(
                    Method::GET,
                    url,
                    None,
                    16,
                    client.deadline().expect("deadline"),
                    kind()
                )
                .await
                .expect_err("oversized headers"),
            PreparationError::Unavailable
        );
        assert_eq!(fixture.count().await, 1);
    }

    const fn kind() -> ResponseKind {
        ResponseKind::Value
    }

    async fn read(fixture: &Fixture, cap: usize) -> Result<Option<Vec<u8>>, PreparationError> {
        let client = ScopedClient::new(
            Url::parse(fixture.endpoint()).expect("parse read fixture endpoint"),
            None,
            MonotonicClock::default(),
            CelldPreparationLimits::default(),
        )
        .expect("construct read fixture client");
        let mut url = client
            .url("state", "value")
            .expect("construct read fixture value URL");
        url.query_pairs_mut().append_pair("key", "k");
        client
            .execute(
                Method::GET,
                url,
                None,
                cap,
                client.deadline().expect("construct read fixture deadline"),
                kind(),
            )
            .await
            .map(|exchange| exchange.body)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn raw_binary_empty_and_encoded_keys_use_real_transport() {
        let fixture = Fixture::new(vec![]).await;
        let key = " /+?%&#=\u{e9}\u{65e5}";
        fixture.seed("state", key, &[0, 255, 1]).await;
        let client = ScopedClient::new(
            Url::parse(fixture.endpoint()).unwrap(),
            None,
            MonotonicClock::default(),
            CelldPreparationLimits::default(),
        )
        .unwrap();
        let mut url = client.url("state", "value").unwrap();
        url.query_pairs_mut().append_pair("key", key);
        let bytes = client
            .execute(
                Method::GET,
                url.clone(),
                None,
                3,
                client.deadline().unwrap(),
                kind(),
            )
            .await
            .unwrap()
            .body
            .unwrap();
        assert_eq!(bytes, [0, 255, 1]);
        fixture.seed("state", key, b"").await;
        assert!(
            client
                .execute(
                    Method::GET,
                    url,
                    None,
                    0,
                    client.deadline().unwrap(),
                    kind()
                )
                .await
                .unwrap()
                .body
                .unwrap()
                .is_empty()
        );
        assert_eq!(fixture.value("state", key).await.unwrap(), b"");
        let requests = fixture.requests().await;
        assert_eq!(requests.len(), 2);
        assert!(
            requests
                .iter()
                .all(|request| request.authorization.is_none()
                    && request.encoding.as_deref() == Some("identity")
                    && request.body.is_empty()
                    && request.method == "GET")
        );
        assert_eq!(requests[0].connection, requests[1].connection);
        assert!(requests[0].target.contains("%2B"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn every_response_requires_exactly_one_version_and_identity_encoding() {
        for headers in [
            "",
            "x-edgezero-store-version: 2\r\n",
            "x-edgezero-store-version: 1\r\nx-edgezero-store-version: 1\r\n",
            "x-edgezero-store-version: 1, 1\r\n",
            "x-celld-store-version: 1\r\n",
        ] {
            let fixture = Fixture::new(vec![Reply::custom(
                200,
                "application/octet-stream",
                headers,
                b"v",
            )])
            .await;
            assert_eq!(
                read(&fixture, 100).await,
                Err(PreparationError::UnsupportedVersion)
            );
        }
        for headers in [
            "Content-Encoding: gzip\r\n",
            "Content-Encoding: identity\r\nContent-Encoding: identity\r\n",
        ] {
            let fixture = Fixture::new(vec![Reply::custom(
                200,
                "application/octet-stream",
                &format!("{SERVICE_HEADERS}{headers}"),
                b"v",
            )])
            .await;
            assert_eq!(read(&fixture, 100).await, Err(PreparationError::Malformed));
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn exact_error_status_categories_and_bounded_strict_json() {
        for (status, category, error) in [
            (400, "invalid_input", PreparationError::InvalidResource),
            (401, "unauthenticated", PreparationError::Unauthenticated),
            (403, "forbidden", PreparationError::Forbidden),
            (413, "limit_exceeded", PreparationError::SizeLimit),
            (
                426,
                "unsupported_version",
                PreparationError::UnsupportedVersion,
            ),
            (503, "unavailable", PreparationError::Unavailable),
            (504, "deadline", PreparationError::Deadline),
        ] {
            let bytes = serde_json::to_vec(&serde_json::json!({"error": category})).unwrap();
            let fixture =
                Fixture::new(vec![Reply::response(status, "application/json", &bytes)]).await;
            assert_eq!(read(&fixture, 100).await, Err(error));
        }
        for bytes in [
            br#"{"error":"forbidden"}"#.as_slice(),
            br#"{"error":"unavailable","extra":1}"#,
            br#"{"error":"unavailable","error":"unavailable"}"#,
            b"not json",
        ] {
            let fixture = Fixture::new(vec![Reply::response(503, "application/json", bytes)]).await;
            assert_eq!(read(&fixture, 100).await, Err(PreparationError::Malformed));
        }
        let fixture = Fixture::new(vec![Reply::response(
            503,
            "application/json",
            &vec![b'x'; 1_025],
        )])
        .await;
        assert_eq!(read(&fixture, 100).await, Err(PreparationError::SizeLimit));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn misses_are_distinct_from_empty_and_bad_statuses() {
        let missing_fixture = Fixture::new(vec![]).await;
        assert_eq!(read(&missing_fixture, 1).await.unwrap(), None);
        for status in [201, 204, 206, 302, 500] {
            let fixture = Fixture::new(vec![Reply::response(
                status,
                "application/octet-stream",
                b"",
            )])
            .await;
            assert_eq!(read(&fixture, 10).await, Err(PreparationError::Malformed));
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn declared_and_chunked_values_are_capped_before_unbounded_collection() {
        let declared = Reply::Bytes(format!("HTTP/1.1 200 Fixture\r\n{SERVICE_HEADERS}Content-Type: application/octet-stream\r\nContent-Length: 9999999\r\n\r\n").into_bytes());
        let chunked = Reply::Bytes(format!("HTTP/1.1 200 Fixture\r\n{SERVICE_HEADERS}Content-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n3\r\ndef\r\n0\r\n\r\n").into_bytes());
        for reply in [declared, chunked] {
            let fixture = Fixture::new(vec![reply]).await;
            assert_eq!(read(&fixture, 5).await, Err(PreparationError::SizeLimit));
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn redirects_never_reach_another_destination() {
        let destination = Fixture::new(vec![]).await;
        let source = Fixture::new(vec![Reply::custom(
            302,
            "application/json",
            &format!(
                "{SERVICE_HEADERS}Location: {}/v1/stores/state/value?key=k\r\n",
                destination.endpoint()
            ),
            b"{}",
        )])
        .await;
        assert_eq!(read(&source, 100).await, Err(PreparationError::Malformed));
        assert_eq!(destination.count().await, 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn slow_headers_and_body_share_a_finite_operation_deadline() {
        for reply in [Reply::Stall, Reply::SlowBody] {
            let fixture = Fixture::new(vec![reply]).await;
            let limits = CelldPreparationLimits {
                operation_timeout_ms: 40,
                connect_timeout_ms: 10,
                ..CelldPreparationLimits::default()
            };
            let client = ScopedClient::new(
                Url::parse(fixture.endpoint()).unwrap(),
                None,
                MonotonicClock::default(),
                limits,
            )
            .unwrap();
            let mut url = client.url("state", "value").unwrap();
            url.query_pairs_mut().append_pair("key", "k");
            assert_eq!(
                client
                    .execute(
                        Method::GET,
                        url,
                        None,
                        100,
                        client.deadline().unwrap(),
                        kind()
                    )
                    .await
                    .map(|exchange| exchange.body),
                Err(PreparationError::Deadline)
            );
        }
    }

    #[test]
    fn sensitive_header_and_owned_debug_never_expose_tokens_or_resources() {
        let token = CelldAccessToken::new("secret-sentinel".repeat(3)).unwrap();
        let client = ScopedClient::new(
            Url::parse("https://resource-sentinel.invalid").unwrap(),
            Some(&token),
            MonotonicClock::default(),
            CelldPreparationLimits::default(),
        )
        .unwrap();
        assert!(client.authorization.as_ref().unwrap().is_sensitive());
        let debug = format!("{client:?} {token:?}");
        assert!(!debug.contains("secret-sentinel"));
        assert!(!debug.contains("resource-sentinel"));
        for error in [
            PreparationError::Credentials,
            PreparationError::Unauthenticated,
            PreparationError::Forbidden,
            PreparationError::Unavailable,
        ] {
            assert!(!format!("{error} {error:?}").contains("sentinel"));
        }
    }
}
