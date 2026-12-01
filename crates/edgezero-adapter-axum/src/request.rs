use std::iter::Peekable;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;

use axum::body::{Body as AxumBody, BodyDataStream};
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Request, request::Parts};
use edgezero_core::body::Body;
use edgezero_core::error::EdgeError;
use edgezero_core::http::Request as CoreRequest;
use edgezero_core::http::header::{CONTENT_TYPE, HOST};
use edgezero_core::http::{HeaderMap, Uri};
use edgezero_core::ingress::{
    CapturedTarget, HeaderFidelity, InboundOrigin, OriginSource, Preservation, RequestIngress,
    TargetSource,
};
use edgezero_core::ja4::{CapturedJa4, Ja4Unavailable};
use edgezero_core::outbound::HttpClient;
use edgezero_core::time::{Deadline, MonotonicClock};
use futures_util::{StreamExt as _, stream};
use http_body::Body as _;
use tokio::time::{Instant as TokioInstant, timeout_at};

use crate::context::AxumRequestContext;
use crate::ja4::TrustedJa4Header;
use crate::outbound::AxumOutboundClient;
use crate::outbound_executor::AxumOutboundExecutorHandle;
use crate::run_options::JsonBodyLimit;

/// Marks the plain HTTP listener owned by this adapter.
#[derive(Clone, Copy)]
pub(crate) struct HttpTransport;

/// Convert an Axum/Hyper request into an `EdgeZero` core request while preserving streaming bodies
/// and exposing connection metadata through `AxumRequestContext`.
/// Attaches a finite 2 MiB JSON buffering policy without reading ambient configuration.
/// Taken streams and manual body collection do not enforce this policy.
///
/// # Errors
/// Returns an error if the outbound client cannot be initialized.
#[inline]
#[cfg_attr(
    not(test),
    expect(
        clippy::unused_async,
        reason = "the public converter retains its established async API while request bodies remain lazy"
    )
)]
pub async fn into_core_request(
    request: Request<AxumBody>,
    executor: AxumOutboundExecutorHandle,
) -> Result<CoreRequest, String> {
    let (mut parts, axum_body) = request.into_parts();
    parts.extensions.insert(executor.clone());
    let client = AxumOutboundClient::try_new(executor)
        .map_err(|_error| "failed to build outbound HTTP client".to_owned())?;
    Ok(into_core_request_parts(
        parts,
        axum_body,
        None,
        HttpClient::with_client(client),
        JsonBodyLimit::DEFAULT,
        None,
    ))
}

pub(crate) fn into_core_request_parts(
    mut parts: Parts,
    axum_body: AxumBody,
    read_lifetime: Option<(Deadline, MonotonicClock)>,
    outbound_client: HttpClient,
    json_body_limit: JsonBodyLimit,
    managed_ja4: Option<CapturedJa4>,
) -> CoreRequest {
    let ingress_is_json = has_json_content_type(&parts.headers);
    let transport = parts.extensions.remove::<HttpTransport>();
    let peer = parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| *addr);
    // The managed listener captures JA4 from its owned socket. Only the public converter,
    // which is not the managed trust boundary, still reads a caller-supplied extension.
    let extension_ja4 = parts.extensions.remove::<Arc<TrustedJa4Header>>();
    let ja4 = managed_ja4.unwrap_or_else(|| {
        extension_ja4.map_or(
            CapturedJa4::Unavailable(Ja4Unavailable::NotExposed),
            |trusted| trusted.capture(peer, &parts.headers),
        )
    });
    let ingress = capture_request_ingress(&parts.uri, &parts.headers, transport, ja4);
    // A zero size hint can still leave trailers; only the transport's terminal signal is enough.
    let body = if axum_body.is_end_stream() {
        Body::empty()
    } else {
        match read_lifetime {
            Some((deadline, monotonic_clock)) => {
                deadline_body(axum_body.into_data_stream(), deadline, monotonic_clock)
            }
            None => Body::from_external_stream(axum_body.into_data_stream()),
        }
    };

    let managed_body = body.with_buffered_json_policy(json_body_limit.get(), ingress_is_json);
    let mut core_request = CoreRequest::from_parts(parts, managed_body);
    core_request.extensions_mut().insert(ingress);

    if let Some(remote_addr) = peer {
        core_request
            .extensions_mut()
            .remove::<ConnectInfo<SocketAddr>>();
        AxumRequestContext::insert(
            &mut core_request,
            AxumRequestContext {
                remote_addr: Some(remote_addr),
            },
        );
    }

    core_request.extensions_mut().insert(outbound_client);

    core_request
}

fn capture_request_ingress(
    uri: &Uri,
    headers: &HeaderMap,
    transport: Option<HttpTransport>,
    ja4: CapturedJa4,
) -> RequestIngress {
    let source = if uri.scheme().is_some() {
        TargetSource::RuntimeUrl
    } else {
        TargetSource::RuntimePathAndQuery
    };
    let target = CapturedTarget::capture(&uri.to_string(), source, Preservation::Unknown);
    RequestIngress::new(
        target,
        inbound_origin(uri, headers, transport),
        HeaderFidelity::RUNTIME_HEADER_MAP,
    )
    .with_ja4(ja4)
}

fn inbound_origin(
    uri: &Uri,
    headers: &HeaderMap,
    transport: Option<HttpTransport>,
) -> Option<InboundOrigin> {
    transport?;
    let mut hosts = headers.get_all(HOST).iter();
    let host = hosts.next()?.to_str().ok()?;
    if hosts.next().is_some() {
        return None;
    }
    let origin = InboundOrigin::parse("http", host, OriginSource::TransportBinding).ok()?;
    if uri
        .scheme_str()
        .is_some_and(|scheme| !scheme.eq_ignore_ascii_case("http"))
    {
        return None;
    }
    if let Some(authority) = uri.authority() {
        let supplied =
            InboundOrigin::parse("http", authority.as_str(), OriginSource::TransportBinding)
                .ok()?;
        if !origin.same_authority(&supplied) {
            return None;
        }
    }
    Some(origin)
}

fn has_json_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .is_some_and(|value| is_json_media_type(value.as_bytes()))
}

fn is_json_media_type(raw: &[u8]) -> bool {
    let separator = raw
        .iter()
        .position(|&byte| byte == b';')
        .unwrap_or(raw.len());
    let (essence_bytes, parameters) = raw.split_at(separator);
    let Ok(essence) = str::from_utf8(essence_bytes) else {
        return false;
    };
    let Ok(media) = essence.trim_matches([' ', '\t']).parse::<mime::Mime>() else {
        return false;
    };
    (media == mime::APPLICATION_JSON
        || (media.type_() == mime::APPLICATION && media.suffix() == Some(mime::JSON)))
        && valid_media_type_parameters(parameters)
}

// RFC 9110 §§5.6.2–5.6.6. `mime` parses the type/subtype but its parameter
// parser does not follow HTTP's OWS, empty entries, or quoted-pair rules.
fn valid_media_type_parameters(parameters: &[u8]) -> bool {
    let mut bytes = parameters.iter().copied().peekable();
    while let Some(separator) = bytes.by_ref().find(|&byte| !is_ows(byte)) {
        if separator != b';' {
            return false;
        }
        while bytes.next_if(|&byte| is_ows(byte)).is_some() {}
        if matches!(bytes.peek(), None | Some(b';')) {
            continue;
        }
        if !consume_token(&mut bytes) || bytes.next() != Some(b'=') {
            return false;
        }
        let valid_value = if bytes.next_if_eq(&b'"').is_some() {
            consume_quoted_parameter(&mut bytes)
        } else {
            consume_token(&mut bytes)
        };
        if !valid_value {
            return false;
        }
    }
    true
}

fn is_ows(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

fn consume_token(bytes: &mut Peekable<impl Iterator<Item = u8>>) -> bool {
    if bytes.next_if(|&byte| is_token_byte(byte)).is_none() {
        return false;
    }
    while bytes.next_if(|&byte| is_token_byte(byte)).is_some() {}
    true
}

fn consume_quoted_parameter(bytes: &mut impl Iterator<Item = u8>) -> bool {
    loop {
        match bytes.next() {
            Some(b'"') => return true,
            Some(b'\\') => {
                if !matches!(bytes.next(), Some(b'\t' | b' '..=b'~' | 0x80..=0xff)) {
                    return false;
                }
            }
            Some(b'\t' | b' '..=b'~' | 0x80..=0xff) => {}
            _ => return false,
        }
    }
}

fn deadline_body(
    body_stream: BodyDataStream,
    deadline: Deadline,
    monotonic_clock: MonotonicClock,
) -> Body {
    let deadline_stream = stream::unfold(
        Some(Box::pin(body_stream)),
        move |stream_state: Option<Pin<Box<BodyDataStream>>>| {
            let clock = monotonic_clock.clone();
            async move {
                let mut state_stream = stream_state?;
                let anchor = TokioInstant::now();
                let Some(remaining) = deadline.remaining_at(clock.now()) else {
                    return Some((
                        Err(EdgeError::request_timeout(
                            "inbound body read deadline exceeded",
                        )),
                        None,
                    ));
                };
                let Some(host_deadline) = anchor.checked_add(remaining) else {
                    return Some((
                        Err(EdgeError::internal(anyhow::anyhow!(
                            "inbound body read deadline exceeds native timer range"
                        ))),
                        None,
                    ));
                };
                let item = match timeout_at(host_deadline, state_stream.next()).await {
                    Ok(item) => item,
                    Err(_elapsed) => {
                        return Some((
                            Err(EdgeError::request_timeout(
                                "inbound body read deadline exceeded",
                            )),
                            None,
                        ));
                    }
                };
                if deadline.is_expired_at(clock.now()) {
                    return Some((
                        Err(EdgeError::request_timeout(
                            "inbound body read deadline exceeded",
                        )),
                        None,
                    ));
                }
                match item {
                    Some(Ok(bytes)) => Some((Ok(bytes), Some(state_stream))),
                    Some(Err(error)) => Some((Err(EdgeError::internal(error)), None)),
                    None => None,
                }
            }
        },
    );
    Body::from_stream(deadline_stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound_executor::AxumOutboundExecutor;
    use bytes::Bytes;
    use edgezero_core::http::{HeaderValue, Method, StatusCode};
    use edgezero_core::time::MonotonicInstant;
    use std::io;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll};

    struct DropSignal(Arc<AtomicUsize>);

    struct EndSignalBody {
        ended: bool,
        polls: Arc<AtomicUsize>,
        release: DropSignal,
    }

    impl http_body::Body for EndSignalBody {
        type Data = Bytes;
        type Error = io::Error;

        fn is_end_stream(&self) -> bool {
            self.ended
        }

        fn poll_frame(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
            self.polls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(self.release.0.load(Ordering::SeqCst), 0);
            Poll::Ready(None)
        }

        fn size_hint(&self) -> http_body::SizeHint {
            http_body::SizeHint::with_exact(0)
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "`Drop::pin_drop` is unstable (`pin_ergonomics`) and conflicts with `drop`"
    )]
    impl Drop for DropSignal {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn deadline_body_releases_source_when_timeout_is_emitted() {
        let dropped = Arc::new(AtomicUsize::new(0));
        let signal = DropSignal(Arc::clone(&dropped));
        let source = stream::poll_fn(move |_cx| {
            let _keep_alive = &signal;
            Poll::<Option<Result<Bytes, io::Error>>>::Pending
        });
        let start = MonotonicInstant::now();
        let clock = MonotonicClock::new(move || start);
        let body = deadline_body(
            AxumBody::from_stream(source).into_data_stream(),
            Deadline::at_instant(start),
            clock,
        );
        let mut body_stream = body.into_stream().expect("stream");

        let error = body_stream
            .next()
            .await
            .expect("terminal timeout item")
            .expect_err("timeout");
        assert_eq!(error.status(), StatusCode::REQUEST_TIMEOUT);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn inbound_deadline_does_not_add_clock_sampling_delay() {
        use futures_util::FutureExt as _;
        use std::time::Duration;
        use tokio::time::{Instant, advance};

        let started = Instant::now();
        let dropped = Arc::new(AtomicUsize::new(0));
        let signal = DropSignal(Arc::clone(&dropped));
        let source = stream::poll_fn(move |_| {
            let _keep_alive = &signal;
            Poll::<Option<Result<Bytes, io::Error>>>::Pending
        });
        let clock = MonotonicClock::new(|| {
            let sampled = Instant::now();
            assert!(advance(Duration::from_millis(60)).now_or_never().is_none());
            sampled.into_std()
        });
        let deadline = Deadline::at_instant((started + Duration::from_millis(100)).into_std());
        let mut body = deadline_body(
            AxumBody::from_stream(source).into_data_stream(),
            deadline,
            clock,
        )
        .into_stream()
        .expect("stream");
        let mut read = Box::pin(body.next());
        assert!(read.as_mut().now_or_never().is_none());
        advance(Duration::from_millis(40)).await;
        let error = read
            .as_mut()
            .now_or_never()
            .expect("original deadline wakes")
            .expect("timeout item")
            .expect_err("timeout");
        assert_eq!(error.status(), StatusCode::REQUEST_TIMEOUT);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn host_known_empty_body_is_preserved_without_reading() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let client = HttpClient::with_client(
            AxumOutboundClient::try_new(executor_handle.clone()).expect("client"),
        );
        for (method, admitted) in [
            Method::GET,
            Method::HEAD,
            Method::POST,
            Method::OPTIONS,
            Method::DELETE,
        ]
        .into_iter()
        .flat_map(|method| [false, true].map(|admitted| (method.clone(), admitted)))
        {
            let polls = Arc::new(AtomicUsize::new(0));
            let drops = Arc::new(AtomicUsize::new(0));
            let request = Request::builder()
                .method(method)
                .uri("/demo")
                .body(AxumBody::new(EndSignalBody {
                    ended: true,
                    polls: Arc::clone(&polls),
                    release: DropSignal(Arc::clone(&drops)),
                }))
                .expect("request");
            let now = MonotonicInstant::now();
            let lifetime =
                admitted.then(|| (Deadline::at_instant(now), MonotonicClock::new(move || now)));
            let (parts, native) = request.into_parts();
            let core = into_core_request_parts(
                parts,
                native,
                lifetime,
                client.clone(),
                JsonBodyLimit::DEFAULT,
                None,
            );
            assert_eq!(core.body().as_bytes(), Some(b"".as_slice()));
            assert_eq!(polls.load(Ordering::SeqCst), 0);
            assert_eq!(drops.load(Ordering::SeqCst), 1);
            drop(core);
            assert_eq!(drops.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn zero_size_hint_and_zero_content_length_do_not_certify_empty_body() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let polls = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let request = Request::builder()
            .method(Method::GET)
            .uri("/demo")
            .header("content-length", "0")
            .body(AxumBody::new(EndSignalBody {
                ended: false,
                polls: Arc::clone(&polls),
                release: DropSignal(Arc::clone(&drops)),
            }))
            .expect("request");
        let core = into_core_request(request, executor_handle.clone())
            .await
            .expect("conversion");
        assert!(core.body().is_stream());
        assert_eq!(polls.load(Ordering::SeqCst), 0);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        drop(core);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn unknown_body_preserves_empty_chunks_then_data_and_source_errors() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        for source_error in [false, true] {
            let polls = Arc::new(AtomicUsize::new(0));
            let observed = Arc::clone(&polls);
            let drops = Arc::new(AtomicUsize::new(0));
            let release = DropSignal(Arc::clone(&drops));
            let mut chunks = vec![
                Ok(Bytes::new()),
                if source_error {
                    Err(io::Error::other("inbound fixture source error"))
                } else {
                    Ok(Bytes::from_static(b"data"))
                },
            ]
            .into_iter();
            let source = stream::poll_fn(move |_cx| {
                let _retain_release = &release;
                observed.fetch_add(1, Ordering::SeqCst);
                Poll::Ready(chunks.next())
            });
            let request = Request::builder()
                .method(Method::GET)
                .uri("/demo")
                .header("content-length", "0")
                .body(AxumBody::from_stream(source))
                .expect("request");
            let core = into_core_request(request, executor_handle.clone())
                .await
                .expect("conversion");
            assert!(core.body().is_stream());
            assert_eq!(polls.load(Ordering::SeqCst), 0);
            let outcome = core.into_body().into_bytes_bounded(4).await;
            if source_error {
                assert_eq!(
                    outcome.expect_err("original source failure").status(),
                    StatusCode::INTERNAL_SERVER_ERROR
                );
            } else {
                assert_eq!(outcome.expect("data survives"), Bytes::from_static(b"data"));
            }
            assert!(polls.load(Ordering::SeqCst) >= 2);
            assert_eq!(drops.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn converts_request_and_records_connect_info() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/demo")
            .header("x-test", "1")
            .body(AxumBody::from("payload"))
            .expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo::<SocketAddr>("127.0.0.1:4000".parse().unwrap()));

        let core_request = into_core_request(request, executor_handle.clone())
            .await
            .expect("request conversion");
        assert_eq!(core_request.method(), &Method::POST);
        assert_eq!(core_request.uri().path(), "/demo");
        assert_eq!(core_request.headers()["x-test"], "1");
        assert!(
            core_request.body().is_stream(),
            "body should remain streaming"
        );

        let context = AxumRequestContext::get(&core_request).expect("context");
        assert_eq!(context.remote_addr, Some("127.0.0.1:4000".parse().unwrap()));
        assert!(
            core_request
                .extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .is_none()
        );
        assert!(core_request.extensions().get::<HttpClient>().is_some());
    }

    #[tokio::test]
    async fn supplied_outbound_client_policy_is_retained_by_the_core_request() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let client = HttpClient::with_client(
            AxumOutboundClient::try_new(executor_handle.clone()).expect("client"),
        )
        .with_proxy_marker(false);
        let request = Request::builder()
            .method(Method::GET)
            .uri("/demo")
            .body(AxumBody::empty())
            .expect("request");
        let (parts, body) = request.into_parts();

        let core_request =
            into_core_request_parts(parts, body, None, client, JsonBodyLimit::DEFAULT, None);
        assert!(
            !core_request
                .extensions()
                .get::<HttpClient>()
                .expect("supplied client")
                .proxy_marker_enabled()
        );
    }

    #[tokio::test]
    async fn missing_connect_info_is_handled_gracefully() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let request = Request::builder()
            .method(Method::GET)
            .uri("/demo")
            .body(AxumBody::empty())
            .expect("request");

        let core_request = into_core_request(request, executor_handle.clone())
            .await
            .expect("request conversion");
        assert!(AxumRequestContext::get(&core_request).is_none());
    }

    #[test]
    fn ingress_json_classifier_validates_media_type_syntax() {
        for raw in [
            "application/json",
            "APPLICATION/JSON; charset=utf-8",
            "application/problem+json",
            "application/vnd.fixture+json; profile=\"a;b\"",
            "\tapplication/json \t;\tcharset=utf-8 \t; profile=\"\" \t",
            "application/json; ; charset=utf-8;",
            "application/problem+JSON; profile=\"a;b\\\"c\\\\d\te\"; version=1",
        ] {
            assert!(is_json_media_type(raw.as_bytes()), "{raw:?}");
        }
        assert!(is_json_media_type(b"application/json; profile=\"\xff\""));
        for raw in [
            "text/json",
            "application/jsonp",
            "application/json+xml",
            "application/json+",
            "application/json; broken",
            "application/json; charset=",
            "application/json; charset =utf-8",
            "application/json; charset= utf-8",
            "application/json; profile=\"unterminated",
            "application/json; profile=\"trailing escape\\\"",
            "application/json; profile=\"value\"extra",
            "application/json, text/plain",
            "application /json",
            "application/json extra",
            "application/",
            "",
        ] {
            assert!(!is_json_media_type(raw.as_bytes()), "{raw:?}");
        }
    }

    #[test]
    fn ingress_json_classifier_uses_only_the_first_content_type() {
        for (first, second, json) in [
            ("application/json", "text/plain", true),
            ("text/plain", "application/json", false),
            ("application/json; broken", "application/json", false),
        ] {
            let mut headers = HeaderMap::new();
            headers.append(CONTENT_TYPE, HeaderValue::from_static(first));
            headers.append(CONTENT_TYPE, HeaderValue::from_static(second));
            assert_eq!(has_json_content_type(&headers), json);
        }
    }

    #[tokio::test]
    async fn json_content_type_stays_streaming() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let json_payload = serde_json::json!({"name": "test"}).to_string();
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/test")
            .header("content-type", "application/json")
            .body(AxumBody::from(json_payload))
            .expect("request");

        let core_request = into_core_request(request, executor_handle.clone())
            .await
            .expect("request conversion");
        assert_eq!(core_request.method(), &Method::POST);

        assert!(core_request.body().is_stream());
    }

    #[tokio::test]
    async fn non_json_content_type_streams_body() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let request = Request::builder()
            .method(Method::POST)
            .uri("/upload")
            .header("content-type", "application/octet-stream")
            .body(AxumBody::from("binary data"))
            .expect("request");

        let core_request = into_core_request(request, executor_handle.clone())
            .await
            .expect("request conversion");

        assert!(core_request.body().is_stream());
    }
}

#[cfg(test)]
mod ingress_tests {
    use super::{HttpTransport, into_core_request};
    use crate::outbound_executor::AxumOutboundExecutor;
    use axum::body::Body as AxumBody;
    use edgezero_core::http::{HeaderValue, Method, request_builder};
    use edgezero_core::ingress::{
        CapturedTarget, MAX_TARGET_BYTES, OriginSource, Preservation, RequestIngress,
        TargetUnavailable,
    };
    use edgezero_core::ja4::{CapturedJa4, Ja4Unavailable};

    #[tokio::test]
    async fn ingress_ja4_is_not_exposed_even_with_ja4_headers() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let request = request_builder()
            .uri("/")
            .header("ja4", "t13d1516h2_8daaf6152771_e5627efa2ab1")
            .header(
                "cloudfront-viewer-ja4-fingerprint",
                "t13d1516h2_8daaf6152771_e5627efa2ab1",
            )
            .body(AxumBody::empty())
            .expect("should build request");
        let core = into_core_request(request, executor_handle.clone())
            .await
            .expect("should convert request");
        let ingress = core
            .extensions()
            .get::<RequestIngress>()
            .expect("should insert metadata");
        assert_eq!(
            ingress.ja4(),
            Some(&CapturedJa4::Unavailable(Ja4Unavailable::NotExposed))
        );
    }

    #[tokio::test]
    async fn ingress_retains_runtime_parts_without_trusting_headers() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let mut request = request_builder()
            .method(Method::from_bytes(b"EXAMPLE-METHOD").expect("should parse method"))
            .uri("/reserved/%2e//%2F?q=a%2Fb")
            .header("host", "example.com")
            .header("forwarded", "proto=https;host=spoof.example.com")
            .body(AxumBody::empty())
            .expect("should build request");
        request.headers_mut().append(
            "cookie",
            HeaderValue::from_bytes(b"a=\xff").expect("should parse bytes"),
        );
        request
            .headers_mut()
            .append("cookie", HeaderValue::from_static("b=2"));
        let core = into_core_request(request, executor_handle.clone())
            .await
            .expect("should convert request");
        let ingress = core
            .extensions()
            .get::<RequestIngress>()
            .expect("should insert metadata");
        assert!(ingress.origin().is_none());
        let CapturedTarget::Complete(target) = ingress.target() else {
            panic!("should capture whole target")
        };
        assert_eq!(target.value(), "/reserved/%2e//%2F?q=a%2Fb");
        assert_eq!(core.method().as_str(), "EXAMPLE-METHOD");
        let values: Vec<_> = core
            .headers()
            .get_all("cookie")
            .iter()
            .map(HeaderValue::as_bytes)
            .collect();
        assert_eq!(values, [b"a=\xff".as_slice(), b"b=2".as_slice()]);
        assert_eq!(
            ingress
                .header_fidelity(&"content-length".parse().expect("should parse name"))
                .field_multiplicity(),
            Preservation::Unknown
        );
    }

    #[tokio::test]
    async fn ingress_content_length_fidelity_is_unknown_with_or_without_transport() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        for bound in [false, true] {
            for count in 0..=2 {
                let mut request = request_builder()
                    .uri("/reserved")
                    .header("host", "example.com")
                    .body(AxumBody::empty())
                    .expect("should build request");
                for _ in 0..count {
                    request
                        .headers_mut()
                        .append("content-length", HeaderValue::from_static("0"));
                }
                if bound {
                    request.extensions_mut().insert(HttpTransport);
                }
                let core = into_core_request(request, executor_handle.clone())
                    .await
                    .expect("should convert request");
                assert_eq!(
                    core.headers().get_all("content-length").iter().count(),
                    count
                );
                let ingress = core
                    .extensions()
                    .get::<RequestIngress>()
                    .expect("should insert metadata");
                assert_eq!(
                    ingress
                        .header_fidelity(&"content-length".parse().expect("should parse name"))
                        .field_multiplicity(),
                    Preservation::Unknown
                );
            }
        }
    }

    #[tokio::test]
    async fn low_level_converter_keeps_native_fixed_json_parse_text() {
        use edgezero_core::context::RequestContext;
        use edgezero_core::http::StatusCode;
        use edgezero_core::params::PathParams;

        let executor = AxumOutboundExecutor::new();
        let request = request_builder()
            .header("content-type", "application/json")
            .body(AxumBody::from(r#""PRIVATE-JSON-SENTINEL""#))
            .expect("request");
        let converted = into_core_request(request, executor.handle())
            .await
            .expect("converted request");
        let context = RequestContext::new(converted, PathParams::default());
        let error = context
            .json_within::<u64>(1024)
            .await
            .expect_err("invalid JSON type");
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        assert_eq!(error.message(), "invalid JSON payload");
    }

    #[tokio::test]
    async fn ingress_bound_does_not_change_uri_body_or_extensions() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let path = format!("/{}", "a".repeat(MAX_TARGET_BYTES));
        let mut request = request_builder()
            .uri(&path)
            .header("content-type", "application/json")
            .body(AxumBody::from("{}"))
            .expect("should build request");
        request.extensions_mut().insert(17_u32);
        let converted = into_core_request(request, executor_handle.clone())
            .await
            .expect("should convert bounded metadata");
        assert_eq!(converted.uri().path(), path);
        assert!(converted.body().is_stream());
        assert_eq!(converted.extensions().get::<u32>(), Some(&17));
        assert!(matches!(
            converted
                .extensions()
                .get::<RequestIngress>()
                .expect("should insert metadata")
                .target(),
            CapturedTarget::Unavailable(TargetUnavailable::TooLarge)
        ));
        assert_eq!(
            converted
                .into_body()
                .into_bytes_bounded(16)
                .await
                .expect("read preserved body")
                .as_ref(),
            b"{}"
        );
    }

    #[tokio::test]
    async fn ingress_transport_origin_requires_consistent_single_authority() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        for (uri, hosts, expected) in [
            ("/reserved", vec!["example.com"], true),
            ("http://EXAMPLE.com:80/reserved", vec!["example.com"], true),
            ("https://example.com/reserved", vec!["example.com"], false),
            (
                "http://other.example.com/reserved",
                vec!["example.com"],
                false,
            ),
            ("/reserved", vec!["example.com", "example.com"], false),
            ("/reserved", vec!["example.com/path"], false),
            ("/reserved", vec![], false),
        ] {
            let mut request = request_builder()
                .uri(uri)
                .body(AxumBody::empty())
                .expect("should build request");
            for host in hosts {
                request.headers_mut().append(
                    "host",
                    HeaderValue::from_str(host).expect("should parse host"),
                );
            }
            request.extensions_mut().insert(HttpTransport);
            let core = into_core_request(request, executor_handle.clone())
                .await
                .expect("should convert request");
            let ingress = core
                .extensions()
                .get::<RequestIngress>()
                .expect("should insert metadata");
            assert_eq!(ingress.origin().is_some(), expected);
            if let Some(origin) = ingress.origin() {
                assert_eq!(origin.scheme(), "http");
                assert_eq!(origin.source(), OriginSource::TransportBinding);
            }
            assert!(core.extensions().get::<HttpTransport>().is_none());
        }
    }
}
