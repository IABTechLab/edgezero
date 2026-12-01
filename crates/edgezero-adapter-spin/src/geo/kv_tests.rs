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
    for (key, value) in [
        ("PROVIDER", "cloudfront"),
        ("STORE_ID", "missing"),
        ("PIN", "bad"),
        ("CREDENTIAL_VARIABLE", "bad__key"),
        ("READER_IP", "direct-peer"),
        ("LOOKUP_TIMEOUT_MS", "0"),
        ("LOOKUP_TIMEOUT_MS", "30001"),
        ("TYPO", "private"),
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
use edgezero_core::geo::{GeoOutcome, GeoSource, GeoStatus, GeoTrustBasis, GeoUnavailableReason};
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
    async fn list_keys_page(&self, _: &str, _: Option<&str>, _: usize) -> Result<KvPage, KvError> {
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
            started + Duration::from_millis(u64::try_from(observed.load(Ordering::SeqCst)).unwrap())
        });
        let slow = KvHandle::new(Arc::new(AdvancingKv {
            inner: kv.clone(),
            elapsed: elapsed.clone(),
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
        assert_eq!(elapsed.load(Ordering::SeqCst), 320);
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
    async fn list_keys_page(&self, _: &str, _: Option<&str>, _: usize) -> Result<KvPage, KvError> {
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
        assert_eq!(timers.get(), 2);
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
}
#[async_trait::async_trait(?Send)]
impl KvStore for AdvancingKv {
    async fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, KvError> {
        self.elapsed.fetch_add(80, Ordering::SeqCst);
        self.inner.get_bytes(key).await
    }
    async fn put_bytes(&self, _: &str, _: Bytes) -> Result<(), KvError> {
        panic!("read only")
    }
    async fn delete(&self, _: &str) -> Result<(), KvError> {
        panic!("read only")
    }
    async fn list_keys_page(&self, _: &str, _: Option<&str>, _: usize) -> Result<KvPage, KvError> {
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
        |_| pending(),
    ))
}

#[test]
fn authenticated_header_client_info_starts_from_request_headers() {
    use edgezero_core::client_info::{Capture, ClientAddress, ClientIpSource, UnavailableReason};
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
    async fn get_bytes(&self, store_name: &str, key: &str) -> Result<Option<Bytes>, SecretError> {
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
    async fn list_keys_page(&self, _: &str, _: Option<&str>, _: usize) -> Result<KvPage, KvError> {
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
            4,
            "each race re-arms once after its early wake"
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
