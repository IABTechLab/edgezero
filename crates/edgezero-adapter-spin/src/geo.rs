//! Pinned KV geography from an authenticated visitor-IP assertion.

#![expect(
    clippy::arbitrary_source_item_ordering,
    reason = "configuration precedes request-owned resolution"
)]

use edgezero_core::app::StoreMetadata;
use edgezero_core::env_config::EnvConfig;
use edgezero_core::error::EdgeError;
use edgezero_core::geo::GeoProviderId;
use edgezero_core::geo::kv::Receipt;
use edgezero_core::manifest::{BakedManifest, ManifestAdapterGeo, ManifestGeoProvider};
use std::time::Duration;

#[cfg(all(feature = "spin", target_arch = "wasm32"))]
use edgezero_core::store_registry::KvRegistry;

/// Immutable deployment selection. Native store handles remain request-local.
#[cfg_attr(
    not(any(test, all(feature = "spin", target_arch = "wasm32"))),
    expect(
        dead_code,
        reason = "resolution fields are consumed only on Spin or in portable tests"
    )
)]
#[derive(Clone, Debug)]
pub(crate) struct SpinKvGeo {
    credential_variable: String,
    lookup_timeout: Duration,
    provider: GeoProviderId,
    receipt: Receipt,
    store_id: String,
}

/// A deployment misconfiguration, never a client error: assembly renders it as a redacted 500.
fn invalid_selection() -> EdgeError {
    EdgeError::internal(anyhow::anyhow!("invalid Spin KV geo selection"))
}

impl SpinKvGeo {
    /// Resolve manifest defaults and deployment overrides without performing I/O.
    ///
    /// # Errors
    /// Rejects unsupported settings, undeclared bindings and invalid pins or budgets.
    #[inline]
    pub(crate) fn from_config(
        baked: BakedManifest,
        env: &EnvConfig,
        metadata: Option<StoreMetadata>,
    ) -> Result<Option<Self>, EdgeError> {
        let defaults = match baked {
            BakedManifest::Absent => None,
            BakedManifest::Present(manifest) => manifest
                .adapter_entry("spin")
                .and_then(|(_, adapter)| adapter.geo.as_ref()),
            BakedManifest::Malformed(_) | _ => return Err(invalid_selection()),
        };
        let keys = [
            "provider",
            "store_id",
            "pin",
            "reader_ip",
            "credential_variable",
            "lookup_timeout_ms",
        ];
        if env
            .keys_below(&["adapter", "geo"])
            .any(|path| path.len() != 1 || path.first().is_none_or(|key| !keys.contains(key)))
        {
            return Err(invalid_selection());
        }
        if defaults.is_some_and(ManifestAdapterGeo::has_unsupported_spin_fields) {
            return Err(invalid_selection());
        }
        let get = |key: &str, default: Option<&str>| {
            env.get(&["adapter", "geo", key])
                .map(str::to_owned)
                .or_else(|| default.map(str::to_owned))
        };
        let provider = match env.get(&["adapter", "geo", "provider"]) {
            Some("kv") => Some(ManifestGeoProvider::Kv),
            Some("off") => Some(ManifestGeoProvider::Off),
            Some(_) => return Err(invalid_selection()),
            None => defaults.and_then(|geo| geo.provider),
        };
        // As on Axum, settings that switch providers carry over none of the manifest's fields.
        let manifest = defaults.filter(|geo| geo.provider.is_none() || geo.provider == provider);
        let configured_store = get("store_id", manifest.and_then(|geo| geo.store_id.as_deref()));
        let pin = get("pin", manifest.and_then(|geo| geo.pin.as_deref()));
        let reader = get(
            "reader_ip",
            manifest.and_then(|geo| geo.reader_ip.as_deref()),
        );
        let variable = get(
            "credential_variable",
            manifest.and_then(|geo| geo.credential_variable.as_deref()),
        );
        let configured_timeout = get("lookup_timeout_ms", None);
        let default_timeout = manifest.and_then(|geo| geo.lookup_timeout_ms);
        if matches!(provider, None | Some(ManifestGeoProvider::Off)) {
            if configured_store.is_some()
                || pin.is_some()
                || reader.is_some()
                || variable.is_some()
                || configured_timeout.is_some()
                || default_timeout.is_some()
            {
                return Err(invalid_selection());
            }
            return Ok(None);
        }
        if provider != Some(ManifestGeoProvider::Kv)
            || reader.as_deref() != Some("authenticated-header")
        {
            return Err(invalid_selection());
        }
        let store_id = configured_store.ok_or_else(invalid_selection)?;
        if !metadata.is_some_and(|stores| stores.ids.contains(&store_id.as_str())) {
            return Err(invalid_selection());
        }
        let credential_variable = variable.ok_or_else(invalid_selection)?;
        if !valid_variable(&credential_variable) {
            return Err(invalid_selection());
        }
        let timeout = match configured_timeout {
            Some(value) => value.parse::<u32>().map_err(|_error| invalid_selection())?,
            None => default_timeout.unwrap_or(250),
        };
        if !(1..=30000).contains(&timeout) {
            return Err(invalid_selection());
        }
        Ok(Some(Self {
            credential_variable,
            lookup_timeout: Duration::from_millis(u64::from(timeout)),
            provider: GeoProviderId::kv(),
            receipt: Receipt::from_pin(&pin.ok_or_else(invalid_selection)?)
                .map_err(|_error| invalid_selection())?,
            store_id,
        }))
    }
}

/// Where a Spin deployment takes the client address for `ClientInfo`.
///
/// Managed dispatch resolves this per request from the manifest and settings with
/// [`SpinClientSource::resolve`]; it never reads app state. The `test-utils` dispatch
/// helper resolves it the same way from its `geo_config`.
#[cfg_attr(
    not(all(feature = "spin", target_arch = "wasm32")),
    expect(
        dead_code,
        reason = "only Spin dispatch reads the authenticated selection; portable tests build it"
    )
)]
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub(crate) enum SpinClientSource {
    /// No source: every `ClientInfo` field is `NotExposed`.
    #[default]
    Off,
    /// The last `spin-client-addr`, from `[adapters.spin.client_info] direct_ingress = true`.
    DirectIngress,
    /// The authenticated-header admission, shared with the KV Geo lookup.
    AuthenticatedGeo(SpinKvGeo),
}

impl SpinClientSource {
    /// Combine the resolved Geo selection with `[adapters.spin.client_info] direct_ingress`.
    ///
    /// # Errors
    /// Rejects `direct_ingress = true` beside an authenticated-header Geo selection. One
    /// declares that visitors connect directly, the other that a proxy speaks for them, and
    /// `ClientInfo` and `ctx.geo()` would then describe different addresses.
    #[inline]
    pub(crate) fn resolve(baked: BakedManifest, geo: Option<SpinKvGeo>) -> Result<Self, EdgeError> {
        let direct_ingress = match baked {
            BakedManifest::Absent => false,
            BakedManifest::Present(manifest) => manifest.client_info_direct_ingress("spin"),
            BakedManifest::Malformed(_) | _ => return Err(invalid_selection()),
        };
        match (direct_ingress, geo) {
            // A deployment conflict, never a client error: assembly renders it as a redacted 500.
            (true, Some(_)) => Err(EdgeError::internal(anyhow::anyhow!(
                "Spin client_info direct_ingress cannot be combined with authenticated-header geo"
            ))),
            (true, None) => Ok(Self::DirectIngress),
            (false, Some(selection)) => Ok(Self::AuthenticatedGeo(selection)),
            (false, None) => Ok(Self::Off),
        }
    }
}

fn valid_variable(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.ends_with('_')
        && !name.contains("__")
        && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
use {
    bytes::Bytes,
    edgezero_core::{
        client_info::{Capture, ClientAddress, ClientInfo, ClientIpSource, UnavailableReason},
        geo::{GeoOutcome, GeoStatus},
        key_value_store::{KvError, KvHandle, KvPage, KvStore},
        logging::BOOT_LOG_TARGET,
        secret_store::{SecretError, SecretStore},
        time::{Deadline, MonotonicClock},
    },
    std::{cell::Cell, future::Future, net::IpAddr, sync::Arc},
};

/// The ingress credential as captured, before any secret comparison.
#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
pub(crate) enum TokenCapture {
    /// No credential header.
    Absent,
    /// A malformed or repeated credential header.
    Invalid,
    /// Exactly one syntactically valid credential.
    Valid(Bytes),
}

#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
pub(crate) struct CapturedGeo {
    ip: Result<Option<IpAddr>, ()>,
    token: TokenCapture,
}

/// The authenticated-header result shared by Geo lookup and `ClientInfo`.
#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpinIpAdmission {
    Admitted(IpAddr),
    InvalidIp,
    InvalidToken,
    MissingIp,
    NoToken,
    SecretFailure,
    TokenMismatch,
}

#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
impl SpinIpAdmission {
    /// Project the admission into the portable snapshot. Spin exposes no peer or viewer TLS here.
    pub(crate) fn client_info(self) -> ClientInfo {
        let effective_client = match self {
            Self::Admitted(ip) => {
                Capture::Captured(ClientAddress::new(ip, ClientIpSource::AuthenticatedHeader))
            }
            Self::MissingIp | Self::NoToken => Capture::Unavailable(UnavailableReason::Missing),
            Self::InvalidIp | Self::InvalidToken | Self::SecretFailure | Self::TokenMismatch => {
                Capture::Unavailable(UnavailableReason::Rejected)
            }
        };
        ClientInfo::new(
            Capture::Unavailable(UnavailableReason::NotExposed),
            effective_client,
            Capture::Unavailable(UnavailableReason::NotExposed),
            Capture::Unavailable(UnavailableReason::NotExposed),
        )
    }
}

/// Why a lookup failed for a deployment reason, logged as a fixed `reason=` value.
#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
#[derive(Clone, Copy)]
enum LookupFailure {
    /// The credential variable is missing, unreadable or not a valid token.
    Credential,
    /// No KV handle for the selected store reached the request.
    Binding,
    /// The secret read or the lookup reached its deadline.
    Timeout,
    /// A store read failed, or a pinned object was missing or invalid.
    Store,
}

#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
thread_local! {
    // A Spin component instance runs on one thread, so this guard is per instance, like the
    // declared KV store open warning. Native tests get one guard per test thread.
    static REPORTED: Cell<u8> = const { Cell::new(0) };
}

#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
impl LookupFailure {
    /// Warn once per reason per component instance. The line carries only the fixed reason,
    /// never the visitor IP, the token, a store key or error text.
    fn report(self) {
        let (reason, bit) = match self {
            Self::Credential => ("credential", 1_u8),
            Self::Binding => ("binding", 2),
            Self::Timeout => ("timeout", 4),
            Self::Store => ("store", 8),
        };
        if REPORTED.with(|reported| reported.replace(reported.get() | bit)) & bit == 0 {
            log::warn!(target: BOOT_LOG_TARGET, "event=geo_lookup_failed reason={reason}");
        }
    }
}

#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
pub(crate) mod ingress {
    use super::{CapturedGeo, TokenCapture};
    use bytes::Bytes;
    use edgezero_core::http::HeaderMap;
    use std::net::IpAddr;

    pub(crate) const IP_HEADER: &str = "x-edgezero-geo-ip";
    pub(crate) const TOKEN_HEADER: &str = "x-edgezero-geo-token";

    pub(crate) fn valid_token(token: &[u8]) -> bool {
        (32..=128).contains(&token.len()) && token.iter().all(u8::is_ascii_graphic)
    }

    pub(crate) fn capture_inputs(headers: &mut HeaderMap) -> CapturedGeo {
        let mut tokens = headers.get_all(TOKEN_HEADER).iter();
        let token = match (tokens.next(), tokens.next()) {
            (None, _) => TokenCapture::Absent,
            (Some(value), None) if valid_token(value.as_bytes()) => {
                TokenCapture::Valid(Bytes::copy_from_slice(value.as_bytes()))
            }
            (Some(_), _) => TokenCapture::Invalid,
        };
        let mut ips = headers.get_all(IP_HEADER).iter();
        let ip = match ips.next() {
            None => Ok(None),
            Some(value) if ips.next().is_none() && value.as_bytes().len() <= 45 => {
                value.to_str().map_err(|_error| ()).and_then(|text| {
                    text.parse::<IpAddr>()
                        .map(|ip| Some(ip.to_canonical()))
                        .map_err(|_error| ())
                })
            }
            Some(_) => Err(()),
        };
        headers.remove(TOKEN_HEADER);
        headers.remove(IP_HEADER);
        CapturedGeo { ip, token }
    }
}

#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
#[expect(
    clippy::multiple_inherent_impl,
    reason = "request resolution is gated to Spin and portable tests"
)]
impl SpinKvGeo {
    /// Verify the ingress credential and the asserted visitor IP. No KV is read.
    pub(crate) async fn authenticate(
        &self,
        input: CapturedGeo,
        clock: &MonotonicClock,
        admitted_deadline: Deadline,
        secrets: &dyn SecretStore,
    ) -> SpinIpAdmission {
        let token = match input.token {
            TokenCapture::Absent => return SpinIpAdmission::NoToken,
            TokenCapture::Invalid => return SpinIpAdmission::InvalidToken,
            TokenCapture::Valid(token) => token,
        };
        if admitted_deadline.is_expired_at(clock.now()) {
            LookupFailure::Timeout.report();
            return SpinIpAdmission::SecretFailure;
        }
        let read = match secrets
            .get_bytes_bounded(
                "",
                &self.credential_variable,
                clock,
                admitted_deadline,
                128,
                128,
            )
            .await
        {
            Ok(read) => read,
            Err(SecretError::DeadlineExceeded) => {
                LookupFailure::Timeout.report();
                return SpinIpAdmission::SecretFailure;
            }
            Err(_) => {
                LookupFailure::Credential.report();
                return SpinIpAdmission::SecretFailure;
            }
        };
        let Some(expected) = read.value.filter(|value| ingress::valid_token(value)) else {
            LookupFailure::Credential.report();
            return SpinIpAdmission::SecretFailure;
        };
        if !same_credential(&token, &expected) {
            return SpinIpAdmission::TokenMismatch;
        }
        match input.ip {
            Ok(Some(ip)) => SpinIpAdmission::Admitted(ip),
            Ok(None) => SpinIpAdmission::MissingIp,
            Err(()) => SpinIpAdmission::InvalidIp,
        }
    }

    /// Look up an admitted visitor IP in the pinned dataset. Other admission results map to
    /// the same Geo outcomes as before the split.
    pub(crate) async fn lookup<Timer, MakeTimer>(
        &self,
        admission: SpinIpAdmission,
        clock: &MonotonicClock,
        admitted_deadline: Deadline,
        handle: Option<KvHandle>,
        make_timer: MakeTimer,
    ) -> GeoOutcome
    where
        Timer: Future<Output = ()>,
        MakeTimer: Fn(Duration) -> Timer,
    {
        use edgezero_core::geo::kv::{IndexLimits, Resolver};
        use edgezero_core::geo::{GeoError, GeoSource, GeoTrustBasis, GeoUnavailableReason};
        let failure = |reason: LookupFailure| {
            reason.report();
            self.outcome(GeoStatus::Error(GeoError::ProviderFailure))
        };
        let ip = match admission {
            SpinIpAdmission::Admitted(ip) => ip,
            // authenticate already reported the credential or timeout reason.
            SpinIpAdmission::SecretFailure => {
                return self.outcome(GeoStatus::Error(GeoError::ProviderFailure));
            }
            SpinIpAdmission::MissingIp => {
                return self.outcome(GeoStatus::Unavailable(
                    GeoUnavailableReason::MissingReaderIp,
                ));
            }
            SpinIpAdmission::InvalidIp
            | SpinIpAdmission::InvalidToken
            | SpinIpAdmission::NoToken
            | SpinIpAdmission::TokenMismatch => {
                return self.outcome(GeoStatus::Unavailable(
                    GeoUnavailableReason::UntrustedIngress,
                ));
            }
        };
        let Some(kv) = handle else {
            return failure(LookupFailure::Binding);
        };
        let deadline = Deadline::at_instant(
            admitted_deadline
                .instant()
                .min(clock.deadline_after(self.lookup_timeout).instant()),
        );
        if deadline.is_expired_at(clock.now()) {
            return failure(LookupFailure::Timeout);
        }
        let bounded_kv = KvHandle::new(Arc::new(DeadlineKv {
            inner: kv,
            clock: clock.clone(),
            deadline,
        }));
        let lookup = async {
            let resolver = Resolver::open(
                bounded_kv,
                &self.receipt,
                IndexLimits {
                    max_object_bytes: 384 * 1024,
                    max_path_objects: 3,
                    cache_bytes: 1024 * 1024,
                    cache_entries: 16,
                },
            )
            .await?;
            resolver.verify_roots().await?;
            resolver.lookup(ip).await
        };
        match before_deadline(lookup, clock, deadline, &make_timer).await {
            Some(Ok(found)) => self.outcome(match found {
                None => GeoStatus::Unavailable(GeoUnavailableReason::NoMatch),
                Some(raw_location) => match raw_location.geo_location() {
                    Some(location) => GeoStatus::Located {
                        location,
                        source: GeoSource::Kv,
                        trust_basis: GeoTrustBasis::AuthenticatedIngressHeader,
                    },
                    None => GeoStatus::Unavailable(GeoUnavailableReason::UnsupportedGeography),
                },
            }),
            Some(Err(_)) => failure(LookupFailure::Store),
            None => failure(LookupFailure::Timeout),
        }
    }

    fn outcome(&self, status: GeoStatus) -> GeoOutcome {
        GeoOutcome::Selected {
            provider: self.provider.clone(),
            status,
        }
    }

    /// Authenticate and look up in one step.
    #[cfg(test)]
    pub(crate) async fn resolve<Timer, MakeTimer>(
        &self,
        input: CapturedGeo,
        clock: &MonotonicClock,
        admitted_deadline: Deadline,
        secrets: &dyn SecretStore,
        handle: Option<KvHandle>,
        make_timer: MakeTimer,
    ) -> GeoOutcome
    where
        Timer: Future<Output = ()>,
        MakeTimer: Fn(Duration) -> Timer,
    {
        let admission = self
            .authenticate(input, clock, admitted_deadline, secrets)
            .await;
        self.lookup(admission, clock, admitted_deadline, handle, make_timer)
            .await
    }

    #[cfg(all(feature = "spin", target_arch = "wasm32"))]
    pub(crate) fn handle(&self, configured_registry: Option<&KvRegistry>) -> Option<KvHandle> {
        let registry = configured_registry?;
        registry.named(&self.store_id)
    }
}

#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
fn same_credential(token: &[u8], expected: &[u8]) -> bool {
    use subtle::ConstantTimeEq as _;
    let mut supplied = [0_u8; 128];
    let mut configured = [0_u8; 128];
    let (Some(supplied_bytes), Some(configured_bytes)) = (
        supplied.get_mut(..token.len()),
        configured.get_mut(..expected.len()),
    ) else {
        return false;
    };
    supplied_bytes.copy_from_slice(token);
    configured_bytes.copy_from_slice(expected);
    bool::from(supplied.ct_eq(&configured) & token.len().ct_eq(&expected.len()))
}

/// Polls `work` until it completes before `deadline`, or `None` once the deadline passes.
///
/// A timer that fires while time remains is an early wake: re-arm it for the remaining time
/// and keep polling the same in-flight `work`, as the Spin config and secret reads do.
#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
async fn before_deadline<Work, Timer, MakeTimer>(
    work: Work,
    clock: &MonotonicClock,
    deadline: Deadline,
    make_timer: &MakeTimer,
) -> Option<Work::Output>
where
    Work: Future,
    Timer: Future<Output = ()>,
    MakeTimer: Fn(Duration) -> Timer,
{
    use futures_util::future::{Either, select};
    futures_util::pin_mut!(work);
    loop {
        let timer = make_timer(deadline.remaining_at(clock.now())?);
        futures_util::pin_mut!(timer);
        if let Either::Right((output, _timer)) = select(timer, work.as_mut()).await {
            return (!deadline.is_expired_at(clock.now())).then_some(output);
        }
    }
}

#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
struct DeadlineKv {
    inner: KvHandle,
    clock: MonotonicClock,
    deadline: Deadline,
}

#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
#[async_trait::async_trait(?Send)]
#[expect(
    clippy::missing_trait_methods,
    reason = "read-only resolver wrapper uses default record methods"
)]
impl KvStore for DeadlineKv {
    async fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, KvError> {
        if self.deadline.is_expired_at(self.clock.now()) {
            return Err(KvError::Unavailable);
        }
        self.inner.get_bytes(key).await
    }
    async fn delete(&self, _: &str) -> Result<(), KvError> {
        Err(read_only())
    }
    async fn put_bytes(&self, _: &str, _: Bytes) -> Result<(), KvError> {
        Err(read_only())
    }
    async fn put_bytes_with_ttl(&self, _: &str, _: Bytes, _: Duration) -> Result<(), KvError> {
        Err(read_only())
    }
    async fn list_keys_page(&self, _: &str, _: Option<&str>, _: usize) -> Result<KvPage, KvError> {
        Err(read_only())
    }
}

#[cfg(any(test, all(feature = "spin", target_arch = "wasm32")))]
fn read_only() -> KvError {
    KvError::Unsupported {
        operation: "geo resolver mutation or listing".into(),
    }
}

#[cfg(test)]
mod kv_tests {
    #![expect(
        clippy::missing_trait_methods,
        clippy::too_many_lines,
        clippy::unnecessary_wraps,
        clippy::shadow_unrelated,
        clippy::assertions_on_result_states,
        clippy::clone_on_ref_ptr,
        clippy::default_numeric_fallback,
        clippy::absolute_paths,
        reason = "colocated fault matrices use explicit test providers, default record methods and compact repeated fixtures"
    )]
    use super::*;
    use edgezero_core::app::StoreMetadata;
    use edgezero_core::env_config::EnvConfig;
    use edgezero_core::manifest::{BakedManifest, Manifest};
    use std::time::Duration;

    const PIN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa@bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn metadata() -> Option<StoreMetadata> {
        Some(StoreMetadata {
            ids: &["geo"],
            default: "geo",
        })
    }

    #[test]
    fn kv_selection_uses_manifest_and_validated_overrides() {
        let json: &'static str = Box::leak(format!(r#"{{"stores":{{"kv":{{"ids":["geo"]}}}},"adapters":{{"spin":{{"geo":{{"provider":"kv","store_id":"geo","pin":"{PIN}","reader_ip":"authenticated-header","credential_variable":"geo_token"}}}}}}}}"#).into_boxed_str());
        let baked = Manifest::from_baked_json(json);
        assert!(matches!(baked, BakedManifest::Present(_)));
        let selected = SpinKvGeo::from_config(baked, &EnvConfig::default(), metadata())
            .unwrap()
            .unwrap();
        assert_eq!(selected.store_id, "geo");
        assert_eq!(selected.lookup_timeout, Duration::from_millis(250));
        let env = EnvConfig::from_vars([("EDGEZERO__ADAPTER__GEO__LOOKUP_TIMEOUT_MS", "17")]);
        assert_eq!(
            SpinKvGeo::from_config(baked, &env, metadata())
                .unwrap()
                .unwrap()
                .lookup_timeout,
            Duration::from_millis(17)
        );
        // A settings `off` turns the baked selection off; settings beside it stay rejected.
        let env = EnvConfig::from_vars([("EDGEZERO__ADAPTER__GEO__PROVIDER", "off")]);
        assert!(
            SpinKvGeo::from_config(baked, &env, metadata())
                .unwrap()
                .is_none()
        );
        let env = EnvConfig::from_vars([
            ("EDGEZERO__ADAPTER__GEO__PROVIDER", "off"),
            ("EDGEZERO__ADAPTER__GEO__STORE_ID", "geo"),
        ]);
        assert_deployment_error(
            SpinKvGeo::from_config(baked, &env, metadata()),
            "settings beside a settings off",
        );
        let baked_off: &'static str = Box::leak(format!(r#"{{"stores":{{"kv":{{"ids":["geo"]}}}},"adapters":{{"spin":{{"geo":{{"provider":"off","store_id":"geo","pin":"{PIN}"}}}}}}}}"#).into_boxed_str());
        assert_deployment_error(
            SpinKvGeo::from_config(
                Manifest::from_baked_json(baked_off),
                &EnvConfig::default(),
                metadata(),
            ),
            "manifest settings beside a manifest off",
        );
        for (key, value) in [
            ("PROVIDER", "cloudfront"),
            ("STORE_ID", "missing"),
            ("PIN", "bad"),
            ("CREDENTIAL_VARIABLE", "bad__key"),
            ("READER_IP", "direct-peer"),
            ("LOOKUP_TIMEOUT_MS", "0"),
            ("LOOKUP_TIMEOUT_MS", "30001"),
            ("TYPO", "private"),
            ("PIN__", "private"),
            ("__PIN", "private"),
            ("", "private"),
        ] {
            let env = EnvConfig::from_vars([(format!("EDGEZERO__ADAPTER__GEO__{key}"), value)]);
            assert_deployment_error(SpinKvGeo::from_config(baked, &env, metadata()), key);
        }
        assert_deployment_error(
            SpinKvGeo::from_config(baked, &EnvConfig::default(), None),
            "undeclared store",
        );
        assert_deployment_error(
            SpinKvGeo::from_config(
                BakedManifest::Malformed("broken"),
                &EnvConfig::default(),
                metadata(),
            ),
            "malformed manifest",
        );
        assert!(
            SpinKvGeo::from_config(BakedManifest::Absent, &EnvConfig::default(), metadata())
                .unwrap()
                .is_none()
        );
        let env = EnvConfig::from_vars([("EDGEZERO__ADAPTER__GEO__STORE_ID", "geo")]);
        assert_deployment_error(
            SpinKvGeo::from_config(BakedManifest::Absent, &env, metadata()),
            "settings without a provider",
        );
    }

    /// Selection errors come from the deployment, so assembly answers every request with a 500
    /// whose body the default renderer redacts, never a 4xx that blames the visitor.
    fn assert_deployment_error(result: Result<Option<SpinKvGeo>, EdgeError>, case: &str) {
        let error = result.expect_err(case);
        assert_eq!(
            error.status(),
            edgezero_core::http::StatusCode::INTERNAL_SERVER_ERROR,
            "{case}"
        );
    }

    use bytes::Bytes;
    use edgezero_core::geo::kv::{Location, Range, Source, build, hex};
    use edgezero_core::geo::{
        GeoOutcome, GeoSource, GeoStatus, GeoTrustBasis, GeoUnavailableReason,
    };
    use edgezero_core::http::{HeaderMap, HeaderValue};
    use edgezero_core::key_value_store::{KvError, KvHandle, KvPage, KvStore};
    use edgezero_core::secret_store::{SecretError, SecretStore};
    use edgezero_core::time::MonotonicClock;
    use futures::executor::block_on;
    use std::collections::BTreeMap;
    use std::future::pending;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Memory {
        data: Mutex<BTreeMap<String, Bytes>>,
        reads: AtomicUsize,
        writes: AtomicUsize,
    }
    #[async_trait::async_trait(?Send)]
    impl KvStore for Memory {
        async fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, KvError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(self.data.lock().unwrap().get(key).cloned())
        }
        async fn put_bytes(&self, key: &str, value: Bytes) -> Result<(), KvError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            self.data.lock().unwrap().insert(key.to_owned(), value);
            Ok(())
        }
        async fn delete(&self, key: &str) -> Result<(), KvError> {
            self.data.lock().unwrap().remove(key);
            Ok(())
        }
        async fn list_keys_page(
            &self,
            _: &str,
            _: Option<&str>,
            _: usize,
        ) -> Result<KvPage, KvError> {
            panic!("serving must not list")
        }
        async fn put_bytes_with_ttl(&self, _: &str, _: Bytes, _: Duration) -> Result<(), KvError> {
            panic!("serving must not write TTL")
        }
    }
    struct Secret;
    #[async_trait::async_trait(?Send)]
    impl SecretStore for Secret {
        async fn get_bytes(&self, _: &str, _: &str) -> Result<Option<Bytes>, SecretError> {
            Ok(Some(Bytes::from_static(
                b"0123456789abcdef0123456789abcdef",
            )))
        }
        async fn get_bytes_bounded(
            &self,
            store_name: &str,
            key: &str,
            clock: &MonotonicClock,
            deadline: edgezero_core::time::Deadline,
            max_backend_bytes: u64,
            max_value_bytes: u64,
        ) -> Result<edgezero_core::config_store::BoundedStoreRead<Bytes>, SecretError> {
            edgezero_core::secret_store::finish_bounded_secret_read(
                self.get_bytes(store_name, key).await,
                clock,
                deadline,
                max_backend_bytes,
                max_value_bytes,
            )
        }
    }

    fn inputs(ip: Option<&str>, token: &str) -> CapturedGeo {
        let mut headers = HeaderMap::new();
        headers.insert(ingress::TOKEN_HEADER, HeaderValue::from_str(token).unwrap());
        if let Some(address) = ip {
            headers.insert(ingress::IP_HEADER, HeaderValue::from_str(address).unwrap());
        }
        let input = ingress::capture_inputs(&mut headers);
        assert!(headers.is_empty());
        input
    }

    #[test]
    fn pinned_lookup_reaches_real_objects_and_never_writes() {
        block_on(async {
            let memory = Arc::new(Memory::default());
            let kv = KvHandle::new(memory.clone());
            let (receipt, _, _) = build(
                &kv,
                Source {
                    edition: "synthetic".into(),
                    files: vec![],
                },
                &[
                    Range {
                        start: 1,
                        end: 10,
                        location: Location::new("US", "CA").unwrap(),
                    },
                    Range {
                        start: 20,
                        end: 30,
                        location: Location::new("GB", "").unwrap(),
                    },
                    Range {
                        start: 40,
                        end: 50,
                        location: Location::new("XK", "").unwrap(),
                    },
                ],
                &[Range {
                    start: 1,
                    end: 10,
                    location: Location::new("US", "CA").unwrap(),
                }],
                1024,
            )
            .await
            .unwrap();
            let pin = format!(
                "{}@{}",
                receipt.manifest_key.split('/').nth(2).unwrap(),
                hex(&receipt.manifest_hash)
            );
            let env = EnvConfig::from_vars([
                ("EDGEZERO__ADAPTER__GEO__PROVIDER", "kv"),
                ("EDGEZERO__ADAPTER__GEO__STORE_ID", "geo"),
                ("EDGEZERO__ADAPTER__GEO__PIN", pin.as_str()),
                ("EDGEZERO__ADAPTER__GEO__READER_IP", "authenticated-header"),
                ("EDGEZERO__ADAPTER__GEO__CREDENTIAL_VARIABLE", "geo_token"),
            ]);
            let selected = SpinKvGeo::from_config(BakedManifest::Absent, &env, metadata())
                .unwrap()
                .unwrap();
            let clock = MonotonicClock::default();
            let token = "0123456789abcdef0123456789abcdef";
            let writes = memory.writes.load(Ordering::SeqCst);
            for ip in ["0.0.0.1", "::1", "::ffff:0.0.0.1"] {
                let outcome = selected
                    .resolve(
                        inputs(Some(ip), token),
                        &clock,
                        clock.deadline_after(Duration::from_secs(1)),
                        &Secret,
                        Some(kv.clone()),
                        |_| pending(),
                    )
                    .await;
                assert!(
                    matches!(outcome, GeoOutcome::Selected { status: GeoStatus::Located { location, source: GeoSource::Kv, trust_basis: GeoTrustBasis::AuthenticatedIngressHeader }, .. } if location.country().as_str() == "US" && location.subdivision().unwrap().as_str() == "CA")
                );
            }
            let country_only = selected
                .resolve(
                    inputs(Some("0.0.0.20"), token),
                    &clock,
                    clock.deadline_after(Duration::from_secs(1)),
                    &Secret,
                    Some(kv.clone()),
                    |_| pending(),
                )
                .await;
            assert!(
                matches!(country_only, GeoOutcome::Selected { status: GeoStatus::Located { location, .. }, .. } if location.country().as_str() == "GB" && location.subdivision().is_none())
            );
            for (ip, reason) in [
                (Some("0.0.0.40"), GeoUnavailableReason::UnsupportedGeography),
                (Some("0.0.0.11"), GeoUnavailableReason::NoMatch),
                (None, GeoUnavailableReason::MissingReaderIp),
            ] {
                let result = selected
                    .resolve(
                        inputs(ip, token),
                        &clock,
                        clock.deadline_after(Duration::from_secs(1)),
                        &Secret,
                        Some(kv.clone()),
                        |_| pending(),
                    )
                    .await;
                assert!(
                    matches!(result, GeoOutcome::Selected { status: GeoStatus::Unavailable(actual), .. } if actual == reason)
                );
            }
            let reads = memory.reads.load(Ordering::SeqCst);
            for (ip, token) in [
                (Some("0.0.0.1"), "ffffffffffffffffffffffffffffffff"),
                (Some("0.0.0.1, 0.0.0.2"), token),
                (Some("0.0.0.1:80"), token),
            ] {
                let result = selected
                    .resolve(
                        inputs(ip, token),
                        &clock,
                        clock.deadline_after(Duration::from_secs(1)),
                        &Secret,
                        Some(kv.clone()),
                        |_| pending(),
                    )
                    .await;
                assert!(matches!(
                    result,
                    GeoOutcome::Selected {
                        status: GeoStatus::Unavailable(GeoUnavailableReason::UntrustedIngress),
                        ..
                    }
                ));
            }
            assert_eq!(reads, memory.reads.load(Ordering::SeqCst));
            assert_eq!(writes, memory.writes.load(Ordering::SeqCst));
            let elapsed = Arc::new(AtomicUsize::new(0));
            let observed = elapsed.clone();
            let started = clock.now();
            let advancing_clock = MonotonicClock::new(move || {
                started
                    + Duration::from_millis(u64::try_from(observed.load(Ordering::SeqCst)).unwrap())
            });
            let slow = KvHandle::new(Arc::new(AdvancingKv {
                inner: kv.clone(),
                elapsed: elapsed.clone(),
                step_ms: 100,
                yield_before_read: false,
            }));
            let result = selected
                .resolve(
                    inputs(Some("0.0.0.1"), token),
                    &advancing_clock,
                    advancing_clock.deadline_after(Duration::from_secs(1)),
                    &Secret,
                    Some(slow),
                    |_| pending(),
                )
                .await;
            assert!(
                matches!(
                    result,
                    GeoOutcome::Selected {
                        status: GeoStatus::Error(_),
                        ..
                    }
                ),
                "four individually short reads must exceed one aggregate 250ms budget"
            );
            assert_eq!(
                elapsed.load(Ordering::SeqCst),
                300,
                "a fourth read must not start after expiry"
            );
            elapsed.store(0, Ordering::SeqCst);
            let result = selected
                .resolve(
                    inputs(Some("0.0.0.1"), token),
                    &advancing_clock,
                    advancing_clock.deadline_after(Duration::from_millis(150)),
                    &Secret,
                    Some(KvHandle::new(Arc::new(AdvancingKv {
                        inner: kv.clone(),
                        elapsed: elapsed.clone(),
                        step_ms: 100,
                        yield_before_read: false,
                    }))),
                    |_| pending(),
                )
                .await;
            assert!(matches!(
                result,
                GeoOutcome::Selected {
                    status: GeoStatus::Error(_),
                    ..
                }
            ));
            assert_eq!(
                elapsed.load(Ordering::SeqCst),
                200,
                "the admitted deadline caps read admission"
            );
            elapsed.store(0, Ordering::SeqCst);
            let late = selected
                .resolve(
                    inputs(Some("0.0.0.1"), token),
                    &advancing_clock,
                    advancing_clock.deadline_after(Duration::from_secs(1)),
                    &Secret,
                    Some(KvHandle::new(Arc::new(AdvancingKv {
                        inner: kv.clone(),
                        elapsed: elapsed.clone(),
                        step_ms: 300,
                        yield_before_read: true,
                    }))),
                    |_| pending(),
                )
                .await;
            assert!(matches!(
                late,
                GeoOutcome::Selected {
                    status: GeoStatus::Error(_),
                    ..
                }
            ));
            assert_eq!(
                elapsed.load(Ordering::SeqCst),
                300,
                "a read resumed after expiry must not start another read"
            );
            let secret = YieldingSecret(AtomicUsize::new(0));
            let reads_before = memory.reads.load(Ordering::SeqCst);
            let expired = selected
                .resolve(
                    inputs(Some("0.0.0.1"), token),
                    &clock,
                    edgezero_core::time::Deadline::at_instant(clock.now()),
                    &secret,
                    Some(kv.clone()),
                    |_| pending(),
                )
                .await;
            assert!(matches!(
                expired,
                GeoOutcome::Selected {
                    status: GeoStatus::Error(_),
                    ..
                }
            ));
            assert_eq!(secret.0.load(Ordering::SeqCst), 0);
            assert_eq!(memory.reads.load(Ordering::SeqCst), reads_before);
            memory.data.lock().unwrap().remove(&receipt.manifest_key);
            let result = selected
                .resolve(
                    inputs(Some("0.0.0.1"), token),
                    &clock,
                    clock.deadline_after(Duration::from_secs(1)),
                    &Secret,
                    Some(kv),
                    |_| pending(),
                )
                .await;
            assert!(matches!(
                result,
                GeoOutcome::Selected {
                    status: GeoStatus::Error(_),
                    ..
                }
            ));
        });
    }

    #[test]
    fn duplicate_credentials_and_ip_assertions_are_rejected_and_removed() {
        for header in [ingress::TOKEN_HEADER, ingress::IP_HEADER] {
            let mut headers = HeaderMap::new();
            headers.insert(
                ingress::TOKEN_HEADER,
                HeaderValue::from_static("0123456789abcdef0123456789abcdef"),
            );
            headers.insert(ingress::IP_HEADER, HeaderValue::from_static("192.0.2.1"));
            let duplicate = headers[header].clone();
            headers.append(header, duplicate);
            let captured = ingress::capture_inputs(&mut headers);
            assert!(headers.is_empty());
            if header == ingress::TOKEN_HEADER {
                assert!(matches!(captured.token, TokenCapture::Invalid));
            } else {
                assert!(captured.ip.is_err());
            }
        }
        for ip in [
            " 192.0.2.1",
            "192.0.2.1 ",
            "192.0.2.1,192.0.2.2",
            "[::1]",
            "fe80::1%eth0",
            "192.0.2.1:80",
        ] {
            assert!(
                inputs(Some(ip), "0123456789abcdef0123456789abcdef")
                    .ip
                    .is_err()
            );
        }
    }

    struct PendingKv(Arc<AtomicUsize>);
    struct Dropped(Arc<AtomicUsize>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    #[async_trait::async_trait(?Send)]
    impl KvStore for PendingKv {
        async fn get_bytes(&self, _: &str) -> Result<Option<Bytes>, KvError> {
            let _guard = Dropped(self.0.clone());
            pending().await
        }
        async fn put_bytes(&self, _: &str, _: Bytes) -> Result<(), KvError> {
            panic!("read only")
        }
        async fn delete(&self, _: &str) -> Result<(), KvError> {
            panic!("read only")
        }
        async fn list_keys_page(
            &self,
            _: &str,
            _: Option<&str>,
            _: usize,
        ) -> Result<KvPage, KvError> {
            panic!("read only")
        }
        async fn put_bytes_with_ttl(&self, _: &str, _: Bytes, _: Duration) -> Result<(), KvError> {
            panic!("read only")
        }
    }

    #[test]
    fn lookup_timeout_drops_pending_backend_work() {
        block_on(async {
            let env = EnvConfig::from_vars([
                ("EDGEZERO__ADAPTER__GEO__PROVIDER", "kv"),
                ("EDGEZERO__ADAPTER__GEO__STORE_ID", "geo"),
                ("EDGEZERO__ADAPTER__GEO__PIN", PIN),
                ("EDGEZERO__ADAPTER__GEO__READER_IP", "authenticated-header"),
                ("EDGEZERO__ADAPTER__GEO__CREDENTIAL_VARIABLE", "geo_token"),
            ]);
            let selection = SpinKvGeo::from_config(BakedManifest::Absent, &env, metadata())
                .unwrap()
                .unwrap();
            // The clock advances only when a timer fires, by exactly the time it was armed for.
            let elapsed = Arc::new(AtomicU64::new(0));
            let observed = elapsed.clone();
            let started = MonotonicClock::default().now();
            let clock = MonotonicClock::new(move || {
                started + Duration::from_nanos(observed.load(Ordering::SeqCst))
            });
            let drops = Arc::new(AtomicUsize::new(0));
            let timers = std::cell::Cell::new(0);
            let outcome = selection
                .resolve(
                    inputs(Some("192.0.2.1"), "0123456789abcdef0123456789abcdef"),
                    &clock,
                    clock.deadline_after(Duration::from_secs(1)),
                    &Secret,
                    Some(KvHandle::new(Arc::new(PendingKv(drops.clone())))),
                    |remaining: Duration| {
                        timers.set(timers.get() + 1);
                        let advance = elapsed.clone();
                        async move {
                            yield_once().await;
                            let nanos = u64::try_from(remaining.as_nanos()).unwrap();
                            advance.fetch_add(nanos, Ordering::SeqCst);
                        }
                    },
                )
                .await;
            assert!(matches!(
                outcome,
                GeoOutcome::Selected {
                    status: GeoStatus::Error(_),
                    ..
                }
            ));
            assert_eq!(timers.get(), 1);
            assert_eq!(
                drops.load(Ordering::SeqCst),
                1,
                "guest cancellation drops its pending read"
            );
        });
    }

    struct AdvancingKv {
        inner: KvHandle,
        elapsed: Arc<AtomicUsize>,
        step_ms: usize,
        yield_before_read: bool,
    }
    #[async_trait::async_trait(?Send)]
    impl KvStore for AdvancingKv {
        async fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, KvError> {
            if self.yield_before_read {
                yield_once().await;
            }
            self.elapsed.fetch_add(self.step_ms, Ordering::SeqCst);
            self.inner.get_bytes(key).await
        }
        async fn put_bytes(&self, _: &str, _: Bytes) -> Result<(), KvError> {
            panic!("read only")
        }
        async fn delete(&self, _: &str) -> Result<(), KvError> {
            panic!("read only")
        }
        async fn list_keys_page(
            &self,
            _: &str,
            _: Option<&str>,
            _: usize,
        ) -> Result<KvPage, KvError> {
            panic!("read only")
        }
        async fn put_bytes_with_ttl(&self, _: &str, _: Bytes, _: Duration) -> Result<(), KvError> {
            panic!("read only")
        }
    }

    struct UnreadableSecret;
    #[async_trait::async_trait(?Send)]
    impl SecretStore for UnreadableSecret {
        async fn get_bytes(&self, _: &str, _: &str) -> Result<Option<Bytes>, SecretError> {
            Ok(None)
        }
        async fn get_bytes_bounded(
            &self,
            store_name: &str,
            key: &str,
            clock: &MonotonicClock,
            deadline: edgezero_core::time::Deadline,
            max_backend_bytes: u64,
            max_value_bytes: u64,
        ) -> Result<edgezero_core::config_store::BoundedStoreRead<Bytes>, SecretError> {
            edgezero_core::secret_store::finish_bounded_secret_read(
                self.get_bytes(store_name, key).await,
                clock,
                deadline,
                max_backend_bytes,
                max_value_bytes,
            )
        }
    }

    fn authenticated_selection() -> SpinKvGeo {
        let env = EnvConfig::from_vars([
            ("EDGEZERO__ADAPTER__GEO__PROVIDER", "kv"),
            ("EDGEZERO__ADAPTER__GEO__STORE_ID", "geo"),
            ("EDGEZERO__ADAPTER__GEO__PIN", PIN),
            ("EDGEZERO__ADAPTER__GEO__READER_IP", "authenticated-header"),
            ("EDGEZERO__ADAPTER__GEO__CREDENTIAL_VARIABLE", "geo_token"),
        ]);
        SpinKvGeo::from_config(BakedManifest::Absent, &env, metadata())
            .unwrap()
            .unwrap()
    }

    type AdmissionCase<'case> = (
        &'case [(&'static str, &'static str)],
        SpinIpAdmission,
        edgezero_core::client_info::Capture<edgezero_core::client_info::ClientAddress>,
    );

    fn header_admission(
        fields: &[(&'static str, &'static str)],
        secrets: &dyn SecretStore,
    ) -> SpinIpAdmission {
        let mut headers = HeaderMap::new();
        for (name, value) in fields {
            headers.append(*name, HeaderValue::from_static(value));
        }
        let input = ingress::capture_inputs(&mut headers);
        assert!(headers.is_empty(), "credential headers must be removed");
        let clock = MonotonicClock::default();
        block_on(authenticated_selection().authenticate(
            input,
            &clock,
            clock.deadline_after(Duration::from_secs(1)),
            secrets,
        ))
    }

    #[test]
    fn authenticated_header_client_info_starts_from_request_headers() {
        use edgezero_core::client_info::{
            Capture, ClientAddress, ClientIpSource, UnavailableReason,
        };
        const TOKEN: &str = "0123456789abcdef0123456789abcdef";
        const WRONG: &str = "ffffffffffffffffffffffffffffffff";
        let token = ingress::TOKEN_HEADER;
        let ip = ingress::IP_HEADER;
        let admitted = |address: &str| {
            Capture::Captured(ClientAddress::new(
                address.parse().unwrap(),
                ClientIpSource::AuthenticatedHeader,
            ))
        };
        let missing = Capture::Unavailable(UnavailableReason::Missing);
        let rejected = Capture::Unavailable(UnavailableReason::Rejected);
        let cases: [AdmissionCase<'_>; 10] = [
            (
                &[(ip, "192.0.2.1")],
                SpinIpAdmission::NoToken,
                missing.clone(),
            ),
            (
                &[(token, "short"), (ip, "192.0.2.1")],
                SpinIpAdmission::InvalidToken,
                rejected.clone(),
            ),
            (
                &[(token, TOKEN), (token, TOKEN), (ip, "192.0.2.1")],
                SpinIpAdmission::InvalidToken,
                rejected.clone(),
            ),
            (
                &[(token, WRONG), (ip, "192.0.2.1")],
                SpinIpAdmission::TokenMismatch,
                rejected.clone(),
            ),
            (&[(token, TOKEN)], SpinIpAdmission::MissingIp, missing),
            (
                &[(token, TOKEN), (ip, "192.0.2.1"), (ip, "192.0.2.2")],
                SpinIpAdmission::InvalidIp,
                rejected.clone(),
            ),
            (
                &[(token, TOKEN), (ip, "192.0.2.1:80")],
                SpinIpAdmission::InvalidIp,
                rejected,
            ),
            (
                &[(token, TOKEN), (ip, "192.0.2.1")],
                SpinIpAdmission::Admitted("192.0.2.1".parse().unwrap()),
                admitted("192.0.2.1"),
            ),
            (
                &[(token, TOKEN), (ip, "2001:db8::1")],
                SpinIpAdmission::Admitted("2001:db8::1".parse().unwrap()),
                admitted("2001:db8::1"),
            ),
            (
                &[(token, TOKEN), (ip, "::ffff:192.0.2.7")],
                SpinIpAdmission::Admitted("192.0.2.7".parse().unwrap()),
                admitted("192.0.2.7"),
            ),
        ];
        for (fields, expected_admission, expected_client) in cases {
            let admission = header_admission(fields, &Secret);
            assert_eq!(admission, expected_admission, "{fields:?}");
            let info = admission.client_info();
            assert_eq!(info.effective_client(), &expected_client, "{fields:?}");
            assert_eq!(
                info.direct_peer(),
                &Capture::Unavailable(UnavailableReason::NotExposed)
            );
            assert_eq!(
                info.tls_cipher(),
                &Capture::Unavailable(UnavailableReason::NotExposed)
            );
        }
        let unreadable = header_admission(&[(token, TOKEN), (ip, "192.0.2.1")], &UnreadableSecret);
        assert_eq!(unreadable, SpinIpAdmission::SecretFailure);
        assert_eq!(
            unreadable.client_info().effective_client(),
            &Capture::Unavailable(UnavailableReason::Rejected)
        );
    }

    #[test]
    fn every_admission_keeps_its_previous_geo_outcome_without_reading_kv() {
        let selection = authenticated_selection();
        let clock = MonotonicClock::default();
        let untrusted = GeoStatus::Unavailable(GeoUnavailableReason::UntrustedIngress);
        for (admission, expected) in [
            (SpinIpAdmission::NoToken, untrusted.clone()),
            (SpinIpAdmission::InvalidToken, untrusted.clone()),
            (SpinIpAdmission::TokenMismatch, untrusted.clone()),
            (SpinIpAdmission::InvalidIp, untrusted),
            (
                SpinIpAdmission::MissingIp,
                GeoStatus::Unavailable(GeoUnavailableReason::MissingReaderIp),
            ),
            (
                SpinIpAdmission::SecretFailure,
                GeoStatus::Error(edgezero_core::geo::GeoError::ProviderFailure),
            ),
        ] {
            let outcome = block_on(selection.lookup(
                admission,
                &clock,
                clock.deadline_after(Duration::from_secs(1)),
                None,
                |_| pending(),
            ));
            assert!(
                matches!(&outcome, GeoOutcome::Selected { status, .. } if *status == expected),
                "{admission:?}: {outcome:?}"
            );
        }
    }

    #[test]
    fn direct_ingress_is_declared_and_conflicts_with_authenticated_geo() {
        let direct = Manifest::from_baked_json(
            r#"{"adapters":{"spin":{"client_info":{"direct_ingress":true}}}}"#,
        );
        let off = Manifest::from_baked_json(r#"{"adapters":{"spin":{"client_info":{}}}}"#);
        assert!(matches!(
            SpinClientSource::resolve(BakedManifest::Absent, None),
            Ok(SpinClientSource::Off)
        ));
        assert!(matches!(
            SpinClientSource::resolve(off, None),
            Ok(SpinClientSource::Off)
        ));
        assert!(matches!(
            SpinClientSource::resolve(direct, None),
            Ok(SpinClientSource::DirectIngress)
        ));
        assert!(matches!(
            SpinClientSource::resolve(off, Some(authenticated_selection())),
            Ok(SpinClientSource::AuthenticatedGeo(_))
        ));
        let error = SpinClientSource::resolve(direct, Some(authenticated_selection())).unwrap_err();
        assert!(error.to_string().contains("direct_ingress"), "{error}");
        assert_eq!(
            error.status(),
            edgezero_core::http::StatusCode::INTERNAL_SERVER_ERROR,
            "a deployment conflict must not answer visitors with a 4xx"
        );
        assert!(
            SpinClientSource::resolve(Manifest::from_baked_json("{"), None).is_err(),
            "a malformed manifest must not silently turn the source off"
        );
    }

    /// Pending on its first poll, so a timer polled after it can complete first.
    async fn yield_once() {
        let mut yielded = false;
        std::future::poll_fn(|cx| {
            if yielded {
                std::task::Poll::Ready(())
            } else {
                yielded = true;
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            }
        })
        .await;
    }

    struct YieldingSecret(AtomicUsize);
    #[async_trait::async_trait(?Send)]
    impl SecretStore for YieldingSecret {
        async fn get_bytes(
            &self,
            store_name: &str,
            key: &str,
        ) -> Result<Option<Bytes>, SecretError> {
            Secret.get_bytes(store_name, key).await
        }
        async fn get_bytes_bounded(
            &self,
            store_name: &str,
            key: &str,
            clock: &MonotonicClock,
            deadline: edgezero_core::time::Deadline,
            max_backend_bytes: u64,
            max_value_bytes: u64,
        ) -> Result<edgezero_core::config_store::BoundedStoreRead<Bytes>, SecretError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            yield_once().await;
            Secret
                .get_bytes_bounded(
                    store_name,
                    key,
                    clock,
                    deadline,
                    max_backend_bytes,
                    max_value_bytes,
                )
                .await
        }
    }

    struct YieldingKv(KvHandle);
    #[async_trait::async_trait(?Send)]
    impl KvStore for YieldingKv {
        async fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, KvError> {
            yield_once().await;
            self.0.get_bytes(key).await
        }
        async fn put_bytes(&self, _: &str, _: Bytes) -> Result<(), KvError> {
            panic!("read only")
        }
        async fn delete(&self, _: &str) -> Result<(), KvError> {
            panic!("read only")
        }
        async fn list_keys_page(
            &self,
            _: &str,
            _: Option<&str>,
            _: usize,
        ) -> Result<KvPage, KvError> {
            panic!("read only")
        }
        async fn put_bytes_with_ttl(&self, _: &str, _: Bytes, _: Duration) -> Result<(), KvError> {
            panic!("read only")
        }
    }

    #[test]
    fn early_timer_wakes_rearm_and_keep_in_flight_reads() {
        block_on(async {
            let memory = Arc::new(Memory::default());
            let kv = KvHandle::new(memory.clone());
            let location = Range {
                start: 1,
                end: 10,
                location: Location::new("US", "CA").unwrap(),
            };
            let (receipt, _, _) = build(
                &kv,
                Source {
                    edition: "synthetic".into(),
                    files: vec![],
                },
                &[location],
                &[location],
                1024,
            )
            .await
            .unwrap();
            let pin = format!(
                "{}@{}",
                receipt.manifest_key.split('/').nth(2).unwrap(),
                hex(&receipt.manifest_hash)
            );
            let env = EnvConfig::from_vars([
                ("EDGEZERO__ADAPTER__GEO__PROVIDER", "kv"),
                ("EDGEZERO__ADAPTER__GEO__STORE_ID", "geo"),
                ("EDGEZERO__ADAPTER__GEO__PIN", pin.as_str()),
                ("EDGEZERO__ADAPTER__GEO__READER_IP", "authenticated-header"),
                ("EDGEZERO__ADAPTER__GEO__CREDENTIAL_VARIABLE", "geo_token"),
            ]);
            let selected = SpinKvGeo::from_config(BakedManifest::Absent, &env, metadata())
                .unwrap()
                .unwrap();
            let clock = MonotonicClock::default();
            let token = "0123456789abcdef0123456789abcdef";
            let before = memory.reads.load(Ordering::SeqCst);
            let baseline = selected
                .resolve(
                    inputs(Some("0.0.0.1"), token),
                    &clock,
                    clock.deadline_after(Duration::from_secs(1)),
                    &Secret,
                    Some(kv.clone()),
                    |_| pending(),
                )
                .await;
            let lookup_reads = memory.reads.load(Ordering::SeqCst) - before;

            // The first timer of each race fires at once, with nearly all of its budget left.
            let secret = YieldingSecret(AtomicUsize::new(0));
            let timers = std::cell::Cell::new(0_usize);
            let before = memory.reads.load(Ordering::SeqCst);
            let outcome = selected
                .resolve(
                    inputs(Some("0.0.0.1"), token),
                    &clock,
                    clock.deadline_after(Duration::from_secs(1)),
                    &secret,
                    Some(KvHandle::new(Arc::new(YieldingKv(kv)))),
                    |_| {
                        let call = timers.get();
                        timers.set(call + 1);
                        if call.is_multiple_of(2) {
                            futures::future::Either::Left(futures::future::ready(()))
                        } else {
                            futures::future::Either::Right(pending())
                        }
                    },
                )
                .await;

            assert!(
                matches!(&outcome, GeoOutcome::Selected { status: GeoStatus::Located { location, .. }, .. } if location.country().as_str() == "US"),
                "{outcome:?}"
            );
            assert_eq!(outcome, baseline);
            assert_eq!(
                timers.get(),
                2,
                "the KV race re-arms once after its early wake"
            );
            assert_eq!(
                secret.0.load(Ordering::SeqCst),
                1,
                "the secret read is not restarted"
            );
            assert_eq!(
                memory.reads.load(Ordering::SeqCst) - before,
                lookup_reads,
                "the KV lookup is not restarted"
            );
        });
    }

    thread_local! {
        static BOOT_RECORDS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Records boot-target lines per test thread, so tests running in parallel stay apart.
    struct BootCapture;
    impl log::Log for BootCapture {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.target() == edgezero_core::logging::BOOT_LOG_TARGET
        }
        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata()) {
                BOOT_RECORDS.with(|records| {
                    records
                        .borrow_mut()
                        .push(format!("{} {}", record.level(), record.args()));
                });
            }
        }
        fn flush(&self) {}
    }

    #[derive(Debug)]
    enum BrokenSecret {
        Missing,
        TrailingNewline,
        Unreadable,
        Late,
    }
    #[async_trait::async_trait(?Send)]
    impl SecretStore for BrokenSecret {
        async fn get_bytes(&self, _: &str, _: &str) -> Result<Option<Bytes>, SecretError> {
            match self {
                Self::Missing => Ok(None),
                Self::TrailingNewline => Ok(Some(Bytes::from_static(
                    b"0123456789abcdef0123456789abcdef\n",
                ))),
                Self::Unreadable => Err(SecretError::Unavailable),
                Self::Late => Err(SecretError::DeadlineExceeded),
            }
        }
        async fn get_bytes_bounded(
            &self,
            store_name: &str,
            key: &str,
            clock: &MonotonicClock,
            deadline: edgezero_core::time::Deadline,
            max_backend_bytes: u64,
            max_value_bytes: u64,
        ) -> Result<edgezero_core::config_store::BoundedStoreRead<Bytes>, SecretError> {
            edgezero_core::secret_store::finish_bounded_secret_read(
                self.get_bytes(store_name, key).await,
                clock,
                deadline,
                max_backend_bytes,
                max_value_bytes,
            )
        }
    }

    /// Resolves the same request twice under a fresh guard and returns the boot lines logged.
    fn boot_lines(
        selection: &SpinKvGeo,
        input: impl Fn() -> CapturedGeo,
        secrets: &dyn SecretStore,
        handle: impl Fn() -> Option<KvHandle>,
        admitted: Duration,
    ) -> Vec<String> {
        REPORTED.with(|reported| reported.set(0));
        BOOT_RECORDS.with(|records| records.borrow_mut().clear());
        // The clock advances only when a timer fires, by exactly the time it was armed for.
        let elapsed = Arc::new(AtomicU64::new(0));
        let observed = elapsed.clone();
        let started = MonotonicClock::default().now();
        let clock = MonotonicClock::new(move || {
            started
                .checked_add(Duration::from_nanos(observed.load(Ordering::SeqCst)))
                .unwrap()
        });
        for _ in 0..2 {
            let outcome = block_on(selection.resolve(
                input(),
                &clock,
                clock.deadline_after(admitted),
                secrets,
                handle(),
                |remaining: Duration| {
                    let advance = elapsed.clone();
                    async move {
                        yield_once().await;
                        let nanos = u64::try_from(remaining.as_nanos()).unwrap();
                        advance.fetch_add(nanos, Ordering::SeqCst);
                    }
                },
            ));
            assert!(matches!(outcome, GeoOutcome::Selected { .. }));
        }
        BOOT_RECORDS.with(|records| records.borrow().clone())
    }

    #[test]
    fn deployment_failures_log_a_fixed_reason_once() {
        static INSTALL: std::sync::Once = std::sync::Once::new();
        INSTALL.call_once(|| {
            log::set_logger(&BootCapture).unwrap();
            log::set_max_level(log::LevelFilter::Warn);
        });
        let env = EnvConfig::from_vars([
            ("EDGEZERO__ADAPTER__GEO__PROVIDER", "kv"),
            ("EDGEZERO__ADAPTER__GEO__STORE_ID", "geo"),
            ("EDGEZERO__ADAPTER__GEO__PIN", PIN),
            ("EDGEZERO__ADAPTER__GEO__READER_IP", "authenticated-header"),
            ("EDGEZERO__ADAPTER__GEO__CREDENTIAL_VARIABLE", "geo_token"),
        ]);
        let selection = SpinKvGeo::from_config(BakedManifest::Absent, &env, metadata())
            .unwrap()
            .unwrap();
        let token = "0123456789abcdef0123456789abcdef";
        let request = || inputs(Some("192.0.2.1"), token);
        let empty = || Some(KvHandle::new(Arc::new(Memory::default())));
        let budget = Duration::from_secs(1);
        // Exact lines: one per reason despite two failures, and never the token or the IP.
        let warned = |reason: &str| vec![format!("WARN event=geo_lookup_failed reason={reason}")];
        for (secret, reason) in [
            (BrokenSecret::Missing, "credential"),
            (BrokenSecret::TrailingNewline, "credential"),
            (BrokenSecret::Unreadable, "credential"),
            (BrokenSecret::Late, "timeout"),
        ] {
            assert_eq!(
                boot_lines(&selection, request, &secret, empty, budget),
                warned(reason),
                "{secret:?}"
            );
        }
        assert_eq!(
            boot_lines(&selection, request, &Secret, || None, budget),
            warned("binding")
        );
        assert_eq!(
            boot_lines(&selection, request, &Secret, empty, budget),
            warned("store"),
            "a missing pinned manifest"
        );
        assert_eq!(
            boot_lines(
                &selection,
                request,
                &Secret,
                || Some(KvHandle::new(Arc::new(PendingKv(Arc::default())))),
                budget
            ),
            warned("timeout"),
            "a stalled lookup"
        );
        assert_eq!(
            boot_lines(&selection, request, &Secret, empty, Duration::ZERO),
            warned("timeout"),
            "an expired admitted deadline"
        );
        // Visitor input problems are not deployment faults.
        let wrong_token = || inputs(Some("192.0.2.1"), "ffffffffffffffffffffffffffffffff");
        assert!(
            boot_lines(&selection, wrong_token, &Secret, empty, budget).is_empty(),
            "{:?}",
            boot_lines(&selection, wrong_token, &Secret, empty, budget)
        );
        let missing_ip = || inputs(None, token);
        assert!(
            boot_lines(&selection, missing_ip, &Secret, empty, budget).is_empty(),
            "{:?}",
            boot_lines(&selection, missing_ip, &Secret, empty, budget)
        );
    }
}
