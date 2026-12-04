//! Axum-owned preparation and execution budgets for a portable KV resolver.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use edgezero_core::geo::kv::{IndexLimits, Location, Receipt, Resolver};
use edgezero_core::geo::{GeoError, GeoSource, GeoStatus, GeoTrustBasis, GeoUnavailableReason};
use edgezero_core::ingress::CheckedHostSource;
use edgezero_core::store_registry::KvRegistry;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use super::NativeGeoConfigError;
use crate::diagnostics::NativeIngressMetadata;
use crate::trusted_proxy::TrustedProxyPolicy;

// The 16 KiB production-size prototype needed up to three nodes; the 64 KiB
// index needed two. The cache payload budget is the measured prototype budget.
const MAX_PATH_OBJECTS: usize = 3;
const CACHE_BYTES: usize = 4 * 1024 * 1024;
// 4 MiB holds 256 objects at the smaller measured object budget (16 KiB).
const CACHE_ENTRIES: usize = 256;
// Do not exceed the smaller qualified backend ceiling (ordinary DynamoDB).
pub(crate) const MAX_OBJECT_BYTES: usize = 384 * 1024;
// Use the native celld preparation window for the bounded manifest/root probe.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
// A completed lookup this long after the last failure ends a degraded episode.
const RECOVERY_QUIET: Duration = Duration::from_secs(60);

/// How this listener acquires a reader IP for KV geography.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KvGeoReaderIp {
    /// This listener receives reader connections directly.
    DirectPeer,
    /// Only the client approved by the trusted proxy policy is usable.
    ForwardedRequired,
}

impl KvGeoReaderIp {
    pub(crate) const fn trust_basis(self) -> GeoTrustBasis {
        match self {
            Self::DirectPeer => GeoTrustBasis::CheckedDirectPeer,
            Self::ForwardedRequired => GeoTrustBasis::CheckedForwardedClient,
        }
    }

    fn address(
        self,
        peer: Option<SocketAddr>,
        checked: Option<&NativeIngressMetadata>,
    ) -> Option<IpAddr> {
        match self {
            Self::DirectPeer => peer.map(|address| address.ip().to_canonical()),
            Self::ForwardedRequired => checked
                .filter(|metadata| {
                    matches!(
                        metadata.client_source(),
                        CheckedHostSource::TrustedForwarded | CheckedHostSource::TrustedXForwarded
                    )
                })
                .and_then(NativeIngressMetadata::effective_client),
        }
    }
}

/// Validated KV Geo selection. The serving credential comes from the named KV binding.
#[derive(Clone)]
pub struct KvGeoSelection {
    store_id: String,
    receipt: Receipt,
    reader_ip: KvGeoReaderIp,
    lookup_timeout: Duration,
    max_in_flight: usize,
}

impl fmt::Debug for KvGeoSelection {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KvGeoSelection")
            .field("reader_ip", &self.reader_ip)
            .finish_non_exhaustive()
    }
}

impl KvGeoSelection {
    /// Capture an explicit `<generation>@<manifest-sha256>` pin and request budgets.
    ///
    /// # Errors
    /// Rejects missing/invalid configuration and a malformed pin.
    #[inline]
    pub fn new(
        store_id: &str,
        pin: &str,
        reader_ip: KvGeoReaderIp,
        lookup_timeout_ms: u32,
        max_in_flight: usize,
    ) -> Result<Self, NativeGeoConfigError> {
        if store_id.is_empty()
            || lookup_timeout_ms == 0
            || !(1..=Semaphore::MAX_PERMITS).contains(&max_in_flight)
        {
            return Err(NativeGeoConfigError::InvalidSelection);
        }
        let receipt =
            Receipt::from_pin(pin).map_err(|_error| NativeGeoConfigError::InvalidSelection)?;
        Ok(Self {
            store_id: store_id.into(),
            receipt,
            reader_ip,
            lookup_timeout: Duration::from_millis(lookup_timeout_ms.into()),
            max_in_flight,
        })
    }

    pub(super) const fn trust_basis(&self) -> GeoTrustBasis {
        self.reader_ip.trust_basis()
    }

    pub(super) fn validate_proxy_policy(
        &self,
        policy: &TrustedProxyPolicy,
    ) -> Result<(), NativeGeoConfigError> {
        if self.reader_ip == KvGeoReaderIp::ForwardedRequired && !policy.has_trusted_peers() {
            return Err(NativeGeoConfigError::InvalidSelection);
        }
        Ok(())
    }

    pub(super) fn store_id(&self) -> &str {
        &self.store_id
    }

    pub(super) async fn prepare(
        self,
        stores: Option<&KvRegistry>,
        max_object_bytes: usize,
    ) -> Result<PreparedKvGeo, NativeGeoConfigError> {
        let handle = stores
            .and_then(|registry| registry.named(&self.store_id))
            .ok_or(NativeGeoConfigError::MissingKvBinding)?;
        let index = timeout(STARTUP_TIMEOUT, async {
            let index = Resolver::open(
                handle,
                &self.receipt,
                IndexLimits {
                    max_object_bytes,
                    max_path_objects: MAX_PATH_OBJECTS,
                    cache_bytes: CACHE_BYTES,
                    cache_entries: CACHE_ENTRIES,
                },
            )
            .await?;
            index.verify_roots().await?;
            Ok::<_, anyhow::Error>(index)
        })
        .await
        .map_err(|_error| NativeGeoConfigError::KvPreparationDeadline)?
        .map_err(|_error| NativeGeoConfigError::KvPreparationFailed)?;
        log::info!(target: "edgezero::native", "event=geo_ready schema={} generation={}", index.manifest().schema, index.manifest().generation);
        Ok(PreparedKvGeo {
            index,
            reader_ip: self.reader_ip,
            lookup_timeout: self.lookup_timeout,
            slots: Semaphore::new(self.max_in_flight),
            health: LookupHealth::new(Instant::now()),
        })
    }
}

/// Why a request-time lookup failed, logged as a fixed `reason=` value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LookupFailure {
    /// Every lookup slot was busy.
    Saturated,
    /// The lookup exceeded its budget.
    Timeout,
    /// A store read failed, or a required object was missing or invalid.
    Store,
}

impl LookupFailure {
    const fn reason(self) -> &'static str {
        match self {
            Self::Saturated => "saturated",
            Self::Timeout => "timeout",
            Self::Store => "store",
        }
    }

    const fn bit(self) -> u8 {
        match self {
            Self::Saturated => 1,
            Self::Timeout => 2,
            Self::Store => 4,
        }
    }
}

/// An operator log line owed for one lookup outcome.
#[derive(Debug, Eq, PartialEq)]
enum HealthEvent {
    Failed(LookupFailure),
    Recovered,
}

impl HealthEvent {
    fn log(self) {
        match self {
            Self::Failed(failure) => log::warn!(
                target: "edgezero::native",
                "event=geo_lookup_failed reason={}",
                failure.reason()
            ),
            Self::Recovered => log::info!(target: "edgezero::native", "event=geo_lookup_recovered"),
        }
    }
}

/// Turns request-time lookup outcomes into degraded-episode transitions.
///
/// Each failure reason is reported once per episode. The episode ends at the first
/// completed lookup [`RECOVERY_QUIET`] after the last failure, so failures interleaved
/// with successes, such as one missing leaf, are not reported per request.
struct LookupHealth {
    epoch: Instant,
    reported: AtomicU8,
    last_failure_ms: AtomicU64,
}

impl LookupHealth {
    const fn new(epoch: Instant) -> Self {
        Self {
            epoch,
            reported: AtomicU8::new(0),
            last_failure_ms: AtomicU64::new(0),
        }
    }

    fn millis(&self, now: Instant) -> u64 {
        u64::try_from(now.saturating_duration_since(self.epoch).as_millis()).unwrap_or(u64::MAX)
    }

    fn failed(&self, failure: LookupFailure, now: Instant) -> Option<HealthEvent> {
        self.last_failure_ms
            .fetch_max(self.millis(now), Ordering::Relaxed);
        let bit = failure.bit();
        (self.reported.fetch_or(bit, Ordering::Relaxed) & bit == 0)
            .then_some(HealthEvent::Failed(failure))
    }

    fn completed(&self, now: Instant) -> Option<HealthEvent> {
        if self.reported.load(Ordering::Relaxed) == 0 {
            return None;
        }
        let quiet = self
            .millis(now)
            .saturating_sub(self.last_failure_ms.load(Ordering::Relaxed));
        if u128::from(quiet) < RECOVERY_QUIET.as_millis() {
            return None;
        }
        (self.reported.swap(0, Ordering::Relaxed) != 0).then_some(HealthEvent::Recovered)
    }
}

pub(crate) struct PreparedKvGeo {
    index: Resolver,
    reader_ip: KvGeoReaderIp,
    lookup_timeout: Duration,
    slots: Semaphore,
    health: LookupHealth,
}

impl PreparedKvGeo {
    pub(super) const fn trust_basis(&self) -> GeoTrustBasis {
        self.reader_ip.trust_basis()
    }
    pub(super) async fn resolve(
        &self,
        peer: Option<SocketAddr>,
        checked: Option<&NativeIngressMetadata>,
    ) -> GeoStatus {
        let Some(ip) = self.reader_ip.address(peer, checked) else {
            return GeoStatus::Unavailable(GeoUnavailableReason::MissingReaderIp);
        };
        let found = self.lookup(ip).await;
        // Operator events carry only the fixed reason, never the reader IP or a key.
        let event = match found {
            Ok(_) => self.health.completed(Instant::now()),
            Err(failure) => self.health.failed(failure, Instant::now()),
        };
        if let Some(health_event) = event {
            health_event.log();
        }
        match found {
            Ok(Some(source)) => match source.geo_location() {
                Some(location) => GeoStatus::Located {
                    location,
                    source: GeoSource::Kv,
                    trust_basis: self.reader_ip.trust_basis(),
                },
                None => GeoStatus::Unavailable(GeoUnavailableReason::UnsupportedGeography),
            },
            Ok(None) => GeoStatus::Unavailable(GeoUnavailableReason::NoMatch),
            Err(_failure) => GeoStatus::Error(GeoError::ProviderFailure),
        }
    }

    async fn lookup(&self, ip: IpAddr) -> Result<Option<Location>, LookupFailure> {
        let Ok(_slot) = self.slots.try_acquire() else {
            return Err(LookupFailure::Saturated);
        };
        match timeout(self.lookup_timeout, self.index.lookup(ip)).await {
            Ok(Ok(found)) => Ok(found),
            Ok(Err(_error)) => Err(LookupFailure::Store),
            Err(_elapsed) => Err(LookupFailure::Timeout),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::future::pending;
    use std::net::Ipv4Addr;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use bytes::Bytes;
    use edgezero_core::geo::kv::{Range, Source, build};
    use edgezero_core::key_value_store::{KvError, KvHandle, KvPage, KvStore};

    /// An in-memory dataset whose reads can stall or lose objects after preparation.
    #[derive(Default)]
    struct Dataset {
        objects: Mutex<HashMap<String, Bytes>>,
        stalled: AtomicBool,
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "fixture has no record operations"
    )]
    #[async_trait(?Send)]
    impl KvStore for Dataset {
        async fn delete(&self, _key: &str) -> Result<(), KvError> {
            panic!("lookup must not delete")
        }

        async fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, KvError> {
            if self.stalled.load(Ordering::Relaxed) {
                pending::<()>().await;
            }
            Ok(self.objects.lock().unwrap().get(key).cloned())
        }

        async fn list_keys_page(
            &self,
            _prefix: &str,
            _cursor: Option<&str>,
            _limit: usize,
        ) -> Result<KvPage, KvError> {
            panic!("lookup must not list")
        }

        async fn put_bytes(&self, key: &str, value: Bytes) -> Result<(), KvError> {
            self.objects.lock().unwrap().insert(key.into(), value);
            Ok(())
        }

        async fn put_bytes_with_ttl(
            &self,
            _key: &str,
            _value: Bytes,
            _ttl: Duration,
        ) -> Result<(), KvError> {
            panic!("the dataset has no TTL")
        }
    }

    async fn prepared(dataset: &Arc<Dataset>) -> PreparedKvGeo {
        let handle = KvHandle::new(Arc::<Dataset>::clone(dataset));
        let start = u128::from(u32::from(Ipv4Addr::new(192, 0, 2, 0)));
        let ranges = [Range {
            start,
            end: start + 255,
            location: Location::new("US", "CA").unwrap(),
        }];
        let source = Source {
            edition: "fixture".into(),
            files: vec![],
        };
        let (receipt, _manifest, _inventory) =
            build(&handle, source, &ranges, &[], 1024).await.unwrap();
        let limits = IndexLimits {
            max_object_bytes: 1024,
            max_path_objects: MAX_PATH_OBJECTS,
            cache_bytes: CACHE_BYTES,
            cache_entries: CACHE_ENTRIES,
        };
        PreparedKvGeo {
            index: Resolver::open(handle, &receipt, limits).await.unwrap(),
            reader_ip: KvGeoReaderIp::DirectPeer,
            lookup_timeout: Duration::from_millis(100),
            slots: Semaphore::new(1),
            health: LookupHealth::new(Instant::now()),
        }
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn lookup_failures_name_their_reason() {
        let dataset = Arc::new(Dataset::default());
        let geo = prepared(&dataset).await;
        let ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7));

        let held = geo.slots.try_acquire().unwrap();
        assert_eq!(geo.lookup(ip).await, Err(LookupFailure::Saturated));
        drop(held);

        dataset.stalled.store(true, Ordering::Relaxed);
        assert_eq!(geo.lookup(ip).await, Err(LookupFailure::Timeout));
        dataset.stalled.store(false, Ordering::Relaxed);

        let objects = dataset.objects.lock().unwrap().clone();
        dataset.objects.lock().unwrap().clear();
        assert_eq!(geo.lookup(ip).await, Err(LookupFailure::Store));
        *dataset.objects.lock().unwrap() = objects;

        let peer = SocketAddr::new(ip, 443);
        assert!(matches!(
            geo.resolve(Some(peer), None).await,
            GeoStatus::Located { .. }
        ));
    }

    #[test]
    fn failure_reasons_use_the_shared_vocabulary() {
        assert_eq!(
            [
                LookupFailure::Saturated,
                LookupFailure::Timeout,
                LookupFailure::Store
            ]
            .map(LookupFailure::reason),
            ["saturated", "timeout", "store"]
        );
    }

    #[test]
    fn lookup_health_reports_each_reason_once_per_episode() {
        let epoch = Instant::now();
        let at = |seconds| epoch + Duration::from_secs(seconds);
        let health = LookupHealth::new(epoch);
        assert_eq!(health.completed(at(0)), None);
        assert_eq!(
            health.failed(LookupFailure::Store, at(1)),
            Some(HealthEvent::Failed(LookupFailure::Store))
        );
        // Failures interleaved with successes, as with one missing leaf, stay one episode.
        for second in 2..10 {
            assert_eq!(health.completed(at(second)), None);
            assert_eq!(health.failed(LookupFailure::Store, at(second)), None);
        }
        assert_eq!(
            health.failed(LookupFailure::Timeout, at(10)),
            Some(HealthEvent::Failed(LookupFailure::Timeout))
        );
        assert_eq!(
            health.failed(LookupFailure::Saturated, at(10)),
            Some(HealthEvent::Failed(LookupFailure::Saturated))
        );
        assert_eq!(health.failed(LookupFailure::Timeout, at(11)), None);
        assert_eq!(health.completed(at(70)), None);
        assert_eq!(health.completed(at(71)), Some(HealthEvent::Recovered));
        assert_eq!(health.completed(at(72)), None);
        assert_eq!(
            health.failed(LookupFailure::Store, at(73)),
            Some(HealthEvent::Failed(LookupFailure::Store))
        );
    }
}
