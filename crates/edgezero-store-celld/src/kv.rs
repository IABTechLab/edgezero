//! Live byte-oriented KV. Each method performs at most one bounded exchange.
//!
//! A handle records the store instance from its first response and rejects any
//! later response from a different instance, so a reset or replaced store cannot
//! silently answer for the old one.

#![expect(
    clippy::arbitrary_source_item_ordering,
    reason = "group the live store and its operations before private wire models and cursor helpers"
)]

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use edgezero_core::key_value_store::{KvError, KvPage, KvStore};
use edgezero_core::time::Deadline;
use reqwest::Method;
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest as _, Sha256};
use url::Url;

use crate::PreparationError;
use crate::client::{Exchange, ResponseKind, ScopedClient};
use crate::settings::{CelldPreparationLimits, valid_key};

const MAX_PROVIDER_CURSOR: usize = 8_192;
const MAX_SERVICE_CURSOR: usize = 2_048;

pub(crate) struct CelldKvStore {
    client: Arc<ScopedClient>,
    endpoint: Url,
    instance: OnceLock<String>,
    limits: CelldPreparationLimits,
    store: String,
}

impl CelldKvStore {
    pub(crate) const fn new(
        client: Arc<ScopedClient>,
        endpoint: Url,
        store: String,
        limits: CelldPreparationLimits,
    ) -> Self {
        Self {
            client,
            endpoint,
            instance: OnceLock::new(),
            limits,
            store,
        }
    }

    async fn exchange(
        &self,
        method: Method,
        url: Url,
        body: Option<Bytes>,
        cap: usize,
        deadline: Deadline,
        kind: ResponseKind,
    ) -> Result<Option<Vec<u8>>, PreparationError> {
        let Exchange {
            body: response,
            instance,
        } = self
            .client
            .execute(method, url, body, cap, deadline, kind)
            .await?;
        if let Some(observed) = instance
            && *self.instance.get_or_init(|| observed.clone()) != observed
        {
            return Err(PreparationError::InstanceChanged);
        }
        Ok(response)
    }

    fn mutation_url(&self, resource: &str, key: &str) -> Result<Url, PreparationError> {
        if !valid_key(key, false) {
            return Err(PreparationError::InvalidResource);
        }
        let mut url = self.client.url(&self.store, resource)?;
        url.query_pairs_mut().append_pair("key", key);
        Ok(url)
    }

    fn value_url(&self, key: &str) -> Result<Url, PreparationError> {
        if !valid_key(key, false) {
            return Err(PreparationError::InvalidResource);
        }
        let mut url = self.client.url(&self.store, "value")?;
        url.query_pairs_mut().append_pair("key", key);
        Ok(url)
    }

    #[expect(
        clippy::big_endian_bytes,
        reason = "cursor fingerprints frame each field with a canonical big-endian u64 length"
    )]
    fn fingerprint(&self, prefix: &str) -> Result<String, PreparationError> {
        let mut digest = Sha256::new();
        for part in [
            "edgezero-celld-store-v1",
            self.endpoint.as_str(),
            &self.store,
            prefix,
        ] {
            let size = u64::try_from(part.len()).map_err(|_error| PreparationError::SizeLimit)?;
            digest.update(size.to_be_bytes());
            digest.update(part.as_bytes());
        }
        Ok(URL_SAFE_NO_PAD.encode(digest.finalize()))
    }

    async fn put(
        &self,
        key: &str,
        value: Bytes,
        ttl: Option<Duration>,
    ) -> Result<(), PreparationError> {
        let deadline = self.client.deadline()?;
        let mut url = self.mutation_url("put", key)?;
        if u64::try_from(value.len()).map_err(|_error| PreparationError::InvalidResource)?
            > self.limits.max_value_bytes
        {
            return Err(PreparationError::InvalidResource);
        }
        if let Some(duration) = ttl {
            url.query_pairs_mut()
                .append_pair("ttl_seconds", &ttl_seconds(duration)?.to_string());
        }
        self.exchange(
            Method::POST,
            url,
            Some(value),
            0,
            deadline,
            ResponseKind::Mutation,
        )
        .await?;
        Ok(())
    }

    async fn page(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<KvPage, PreparationError> {
        let deadline = self.client.deadline()?;
        if !valid_key(prefix, true) || !(1..=1_000).contains(&limit) {
            return Err(PreparationError::InvalidResource);
        }
        let fingerprint = self.fingerprint(prefix)?;
        let prior = cursor
            .map(|encoded| decode_cursor(encoded, &fingerprint, prefix))
            .transpose()?;
        let mut url = self.client.url(&self.store, "keys")?;
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("prefix", prefix)
                .append_pair("limit", &limit.to_string());
            if let Some(previous) = &prior {
                query.append_pair("cursor", &previous.service);
            }
        }
        let cap = usize::try_from(self.limits.max_page_bytes)
            .map_err(|_error| PreparationError::InvalidLimits)?;
        let body = self
            .exchange(Method::GET, url, None, cap, deadline, ResponseKind::Page)
            .await?
            .ok_or(PreparationError::Malformed)?;
        let result = (|| {
            let page: WirePage =
                serde_json::from_slice(&body).map_err(|_error| PreparationError::Malformed)?;
            if page.keys.len() > limit {
                return Err(PreparationError::SizeLimit);
            }
            let mut last = prior.as_ref().and_then(|previous| previous.last.as_deref());
            for key in &page.keys {
                if !valid_key(key, false)
                    || !key.starts_with(prefix)
                    || last.is_some_and(|previous_key| key.as_str() <= previous_key)
                {
                    return Err(PreparationError::Malformed);
                }
                last = Some(key);
            }
            let next = if let Some(service) = page.cursor {
                if service.is_empty()
                    || service.len() > MAX_SERVICE_CURSOR
                    || prior
                        .as_ref()
                        .is_some_and(|previous| service == previous.service)
                {
                    return Err(PreparationError::Malformed);
                }
                let envelope = Cursor {
                    version: 1,
                    fingerprint,
                    last: last.map(str::to_owned),
                    service,
                };
                let bytes =
                    serde_json::to_vec(&envelope).map_err(|_error| PreparationError::Malformed)?;
                let encoded = URL_SAFE_NO_PAD.encode(bytes);
                if encoded.len() > MAX_PROVIDER_CURSOR {
                    return Err(PreparationError::SizeLimit);
                }
                Some(encoded)
            } else {
                None
            };
            Ok(KvPage {
                keys: page.keys,
                cursor: next,
            })
        })();
        // Includes parsing/validation time and gives deadline precedence.
        self.client.check(deadline)?;
        result
    }
}

#[async_trait::async_trait(?Send)]
#[expect(
    clippy::missing_trait_methods,
    reason = "ordinary-only raw KV inherits Unsupported record defaults; it must not advertise record capability"
)]
impl KvStore for CelldKvStore {
    async fn delete(&self, key: &str) -> Result<(), KvError> {
        let deadline = self.client.deadline().map_err(kv_error)?;
        let url = self.mutation_url("delete", key).map_err(kv_error)?;
        self.exchange(Method::POST, url, None, 0, deadline, ResponseKind::Mutation)
            .await
            .map_err(kv_error)?;
        Ok(())
    }

    async fn exists(&self, key: &str) -> Result<bool, KvError> {
        let deadline = self.client.deadline().map_err(kv_error)?;
        let url = self.value_url(key).map_err(kv_error)?;
        self.exchange(Method::HEAD, url, None, 0, deadline, ResponseKind::Exists)
            .await
            .map(|body| body.is_some())
            .map_err(kv_error)
    }

    async fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, KvError> {
        let deadline = self.client.deadline().map_err(kv_error)?;
        let url = self.value_url(key).map_err(kv_error)?;
        let cap = usize::try_from(self.limits.max_value_bytes)
            .map_err(|_error| kv_error(PreparationError::InvalidLimits))?;
        self.exchange(Method::GET, url, None, cap, deadline, ResponseKind::Value)
            .await
            .map(|body| body.map(Bytes::from))
            .map_err(kv_error)
    }

    async fn list_keys_page(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<KvPage, KvError> {
        self.page(prefix, cursor, limit).await.map_err(kv_error)
    }

    async fn put_bytes(&self, key: &str, value: Bytes) -> Result<(), KvError> {
        self.put(key, value, None).await.map_err(kv_error)
    }

    async fn put_bytes_with_ttl(
        &self,
        key: &str,
        value: Bytes,
        ttl: Duration,
    ) -> Result<(), KvError> {
        self.put(key, value, Some(ttl)).await.map_err(kv_error)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WirePage {
    keys: Vec<String>,
    #[serde(deserialize_with = "optional_string")]
    cursor: Option<String>,
}

fn optional_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    version: u8,
    fingerprint: String,
    last: Option<String>,
    service: String,
}

fn decode_cursor(text: &str, fingerprint: &str, prefix: &str) -> Result<Cursor, PreparationError> {
    if text.is_empty() || text.len() > MAX_PROVIDER_CURSOR {
        return Err(PreparationError::InvalidResource);
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_error| PreparationError::InvalidResource)?;
    let cursor: Cursor =
        serde_json::from_slice(&bytes).map_err(|_error| PreparationError::InvalidResource)?;
    if cursor.version != 1
        || cursor.fingerprint != fingerprint
        || cursor.service.is_empty()
        || cursor.service.len() > MAX_SERVICE_CURSOR
        || cursor
            .last
            .as_deref()
            .is_some_and(|last| !valid_key(last, false) || !last.starts_with(prefix))
    {
        return Err(PreparationError::InvalidResource);
    }
    Ok(cursor)
}

fn ttl_seconds(ttl: Duration) -> Result<u64, PreparationError> {
    // Validate the direct trait input BEFORE rounding. A sub-minimum or
    // maximum-plus-one-nanosecond duration must not become a valid wire TTL.
    if ttl < Duration::from_mins(1) || ttl > Duration::from_hours(8_760) {
        return Err(PreparationError::InvalidResource);
    }
    ttl.as_secs()
        .checked_add(u64::from(ttl.subsec_nanos() != 0))
        .ok_or(PreparationError::InvalidResource)
}

fn kv_error(error: PreparationError) -> KvError {
    match error {
        #[cfg(feature = "records")]
        PreparationError::MutationUncertain => KvError::MutationUncertain,
        #[cfg(feature = "records")]
        PreparationError::PreconditionFailed => KvError::Unavailable,
        PreparationError::InvalidBinding
        | PreparationError::InvalidEndpoint
        | PreparationError::InvalidLimits
        | PreparationError::InvalidResource => KvError::Validation(error.to_string()),
        PreparationError::SizeLimit => KvError::LimitExceeded {
            message: "celld size limit".to_owned(),
        },
        // Core has no typed auth/protocol/deadline variants. Do not smuggle
        // remote JSON or transport source chains into its generic error variants.
        PreparationError::Credentials
        | PreparationError::Unauthenticated
        | PreparationError::Forbidden
        | PreparationError::Missing
        | PreparationError::Malformed
        | PreparationError::UnsupportedVersion
        | PreparationError::InstanceChanged
        | PreparationError::Unavailable
        | PreparationError::Deadline => KvError::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use bytes::Bytes;
    use edgezero_core::key_value_store::{KvError, KvStore as _};
    use edgezero_core::time::{MonotonicClock, MonotonicInstant};
    use url::Url;

    use super::{CelldKvStore, ttl_seconds};
    use crate::client::ScopedClient;
    use crate::settings::{CelldAccess, CelldKvSettings, CelldPreparationLimits};
    use crate::test_support::{Fixture, Reply};
    use crate::{CelldPreparation, PreparationError};

    fn store(fixture: &Fixture, alias: &str) -> CelldKvStore {
        let endpoint = Url::parse(fixture.endpoint()).unwrap();
        let limits = CelldPreparationLimits::default();
        let client = Arc::new(
            ScopedClient::new(endpoint.clone(), None, MonotonicClock::default(), limits).unwrap(),
        );
        CelldKvStore::new(client, endpoint, alias.to_owned(), limits)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn public_setup_is_probe_free_and_runtime_deadlines_are_fresh() {
        let fixture = Fixture::new(vec![]).await;
        let now = MonotonicInstant::now();
        let elapsed = Arc::new(AtomicU64::new(0));
        let ticks = Arc::clone(&elapsed);
        let clock = MonotonicClock::new(move || {
            now.checked_add(Duration::from_millis(ticks.load(Ordering::SeqCst)))
                .unwrap()
        });
        let settings = CelldKvSettings {
            endpoint: fixture.endpoint().to_owned(),
            access: CelldAccess::TrustedNetwork {
                allow_remote_http: false,
            },
            store: "state".to_owned(),
        };
        let mut preparation =
            CelldPreparation::new(clock, CelldPreparationLimits::default()).unwrap();
        let kv = preparation.prepare_kv(&settings, None).await.unwrap();
        assert_eq!(fixture.count().await, 0);
        assert_eq!(preparation.stats().mappings, 1);
        elapsed.store(60_000, Ordering::SeqCst);
        kv.put_bytes("k", Bytes::from_static(&[0, 255, 7]))
            .await
            .unwrap();
        assert_eq!(
            kv.get_bytes("k").await.unwrap().unwrap(),
            Bytes::from_static(&[0, 255, 7])
        );
        assert!(kv.exists("k").await.unwrap());
        kv.put_bytes("k", Bytes::new()).await.unwrap();
        assert_eq!(kv.get_bytes("k").await.unwrap(), Some(Bytes::new()));
        kv.delete("k").await.unwrap();
        kv.delete("k").await.unwrap();
        assert!(!kv.exists("k").await.unwrap());
        assert_eq!(kv.get_bytes("k").await.unwrap(), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn public_put_distinguishes_local_value_validation_from_remote_size_limit() {
        let fixture = Fixture::new(vec![Reply::response(
            413,
            "application/json",
            br#"{"error":"limit_exceeded"}"#,
        )])
        .await;
        let limits = CelldPreparationLimits {
            max_value_bytes: 2,
            ..CelldPreparationLimits::default()
        };
        let settings = CelldKvSettings {
            endpoint: fixture.endpoint().to_owned(),
            access: CelldAccess::TrustedNetwork {
                allow_remote_http: false,
            },
            store: "state".to_owned(),
        };
        let mut preparation = CelldPreparation::new(MonotonicClock::default(), limits).unwrap();
        let kv = preparation.prepare_kv(&settings, None).await.unwrap();
        let oversized = Bytes::from_static(b"123");
        let plain = kv.put_bytes("k", oversized.clone()).await;
        let with_ttl = kv
            .put_bytes_with_ttl("k", oversized, Duration::from_mins(1))
            .await;
        assert_eq!(fixture.count().await, 0);
        assert!(
            matches!((&plain, &with_ttl), (Err(KvError::Validation(plain_message)), Err(KvError::Validation(ttl_message)))
                if plain_message == "invalid resource" && ttl_message == "invalid resource"),
            "expected validation errors for both local writes, got {plain:?} and {with_ttl:?}"
        );

        let at_cap = Bytes::from_static(b"12");
        assert!(matches!(
            kv.put_bytes("k", at_cap.clone()).await,
            Err(KvError::LimitExceeded { message }) if message == "celld size limit"
        ));
        assert_eq!(fixture.count().await, 1);
        kv.put_bytes_with_ttl("k", at_cap, Duration::from_mins(1))
            .await
            .unwrap();
        assert_eq!(fixture.count().await, 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn aliases_isolate_and_explicit_sharing_preserves_exact_unicode_keys() {
        let fixture = Fixture::new(vec![]).await;
        let first = store(&fixture, "first");
        let shared = store(&fixture, "first");
        let second = store(&fixture, "second");
        for key in ["\u{e9}", "e\u{301}", &"\u{e9}".repeat(256)] {
            first
                .put_bytes(key, Bytes::copy_from_slice(key.as_bytes()))
                .await
                .unwrap();
            assert_eq!(
                shared.get_bytes(key).await.unwrap().unwrap().as_ref(),
                key.as_bytes()
            );
            assert_eq!(second.get_bytes(key).await.unwrap(), None);
        }
        let count = fixture.count().await;
        first
            .get_bytes(&"x".repeat(513))
            .await
            .expect_err("overlong key must be rejected before transport");
        first
            .get_bytes("control\n")
            .await
            .expect_err("control character in key must be rejected before transport");
        assert_eq!(fixture.count().await, count);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pagination_is_one_page_and_cursors_bind_origin_store_prefix_and_progress() {
        let fixture = Fixture::new(vec![]).await;
        for key in ["app/a", "app/b", "app/c", "other"] {
            fixture.seed("state", key, b"v").await;
        }
        let kv = store(&fixture, "state");
        let page = kv.list_keys_page("app/", None, 1).await.unwrap();
        assert_eq!(page.keys, ["app/a"]);
        let cursor = page.cursor.unwrap();
        let next = kv.list_keys_page("app/", Some(&cursor), 1).await.unwrap();
        assert_eq!(next.keys, ["app/b"]);
        assert_eq!(fixture.count().await, 2);
        let other_fixture = Fixture::new(vec![]).await;
        store(&other_fixture, "state")
            .list_keys_page("app/", Some(&cursor), 1)
            .await
            .expect_err("cursor from another origin must be rejected");
        assert_eq!(other_fixture.count().await, 0);
        store(&fixture, "other")
            .list_keys_page("app/", Some(&cursor), 1)
            .await
            .expect_err("cursor from another store must be rejected");
        kv.list_keys_page("different", Some(&cursor), 1)
            .await
            .expect_err("cursor from another prefix must be rejected");
        kv.list_keys_page("app/", Some(&"x".repeat(8_193)), 1)
            .await
            .expect_err("overlong provider cursor must be rejected");
        assert_eq!(fixture.count().await, 2);
        let last = kv
            .list_keys_page("app/", next.cursor.as_deref(), 1)
            .await
            .unwrap();
        assert_eq!(last.keys, ["app/c"]);
        assert_eq!(last.cursor, None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn empty_changed_continuation_is_returned_once_and_retains_last_key() {
        let fixture = Fixture::new(vec![
            Reply::response(
                200,
                "application/json",
                br#"{"keys":["p/a"],"cursor":"one"}"#,
            ),
            Reply::response(200, "application/json", br#"{"keys":[],"cursor":"two"}"#),
            Reply::response(
                200,
                "application/json",
                br#"{"keys":["p/a"],"cursor":null}"#,
            ),
        ])
        .await;
        let kv = store(&fixture, "state");
        let first = kv.list_keys_page("p/", None, 10).await.unwrap();
        let empty = kv
            .list_keys_page("p/", first.cursor.as_deref(), 10)
            .await
            .unwrap();
        assert!(empty.keys.is_empty(), "{:?}", empty.keys);
        assert!(empty.cursor.is_some());
        assert_eq!(fixture.count().await, 2);
        kv.list_keys_page("p/", empty.cursor.as_deref(), 10)
            .await
            .expect_err("continuation must not repeat the previous page's last key");
        assert_eq!(fixture.count().await, 3);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pages_reject_unknown_duplicate_missing_malformed_and_unordered_fields() {
        for bytes in [
            br#"{"keys":["z"],"cursor":null}"#.as_slice(),
            br#"{"keys":["p/b","p/a"],"cursor":null}"#,
            br#"{"keys":["p/a","p/a"],"cursor":null}"#,
            br#"{"keys":[],"cursor":""}"#,
            br#"{"keys":[],"cursor":null,"extra":1}"#,
            br#"{"keys":[],"keys":[],"cursor":null}"#,
            br#"{"keys":[]}"#,
            b"not json",
        ] {
            let fixture = Fixture::new(vec![Reply::response(200, "application/json", bytes)]).await;
            store(&fixture, "state")
                .list_keys_page("p/", None, 100)
                .await
                .expect_err("malformed or unordered page must be rejected");
        }
        let too_large_cursor =
            serde_json::to_vec(&serde_json::json!({"keys":[], "cursor":"x".repeat(2_049)}))
                .unwrap();
        let fixture = Fixture::new(vec![Reply::response(
            200,
            "application/json",
            &too_large_cursor,
        )])
        .await;
        store(&fixture, "state")
            .list_keys_page("", None, 1_000)
            .await
            .expect_err("overlong service cursor must be rejected");
        let repeated_cursor_fixture = Fixture::new(vec![
            Reply::response(200, "application/json", br#"{"keys":[],"cursor":"same"}"#),
            Reply::response(200, "application/json", br#"{"keys":[],"cursor":"same"}"#),
        ])
        .await;
        let kv = store(&repeated_cursor_fixture, "state");
        let first = kv.list_keys_page("", None, 1).await.unwrap();
        kv.list_keys_page("", first.cursor.as_deref(), 1)
            .await
            .expect_err("unchanged service cursor must be rejected");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ttl_wire_rounding_renewal_and_plain_reset_are_explicit() {
        let fixture = Fixture::new(vec![]).await;
        let kv = store(&fixture, "state");
        kv.put_bytes_with_ttl("k", Bytes::new(), Duration::from_millis(1))
            .await
            .expect_err("sub-minimum TTL must be rejected before transport");
        assert_eq!(fixture.count().await, 0);
        kv.put_bytes_with_ttl(
            "k",
            Bytes::new(),
            Duration::from_mins(1) + Duration::from_nanos(1),
        )
        .await
        .unwrap();
        kv.put_bytes_with_ttl("k", Bytes::new(), Duration::from_mins(2))
            .await
            .unwrap();
        kv.put_bytes("k", Bytes::new()).await.unwrap();
        let requests = fixture.requests().await;
        assert!(requests[0].target.contains("ttl_seconds=61"));
        assert!(requests[1].target.contains("ttl_seconds=120"));
        assert!(!requests[2].target.contains("ttl_seconds"));
        // These are wire assertions, not proof of real service elapsed expiry.
    }

    #[tokio::test(flavor = "current_thread")]
    async fn applied_mutations_with_lost_replies_are_not_replayed() {
        for (case, reused, delete, stall) in [
            ("fresh Put", false, false, false),
            ("fresh Delete", false, true, false),
            ("reused Put", true, false, false),
            ("reused Delete", true, true, false),
            ("timed-out Put", false, false, true),
        ] {
            let mut replies = Vec::new();
            if reused {
                replies.push(Reply::response(404, "application/json", b""));
            }
            replies.push(if stall { Reply::Stall } else { Reply::Drop });
            let fixture = Fixture::new(replies).await;
            fixture.seed("state", "mut", b"original").await;
            let kv = if stall {
                let limits = CelldPreparationLimits {
                    operation_timeout_ms: 40,
                    connect_timeout_ms: 10,
                    ..CelldPreparationLimits::default()
                };
                let endpoint = Url::parse(fixture.endpoint()).unwrap();
                let client = Arc::new(
                    ScopedClient::new(endpoint.clone(), None, MonotonicClock::default(), limits)
                        .unwrap(),
                );
                CelldKvStore::new(client, endpoint, "state".to_owned(), limits)
            } else {
                store(&fixture, "state")
            };
            if reused {
                assert!(
                    !kv.exists("warm").await.expect(case),
                    "{case}: warm connection"
                );
            }
            let started = MonotonicInstant::now();
            let result = if delete {
                kv.delete("mut").await
            } else {
                kv.put_bytes("mut", Bytes::from_static(b"applied")).await
            };
            let error = result.expect_err(case);
            if stall {
                assert!(
                    matches!(error, KvError::Unavailable),
                    "{case}: typed transport timeout"
                );
                assert!(
                    (Duration::from_millis(40)..Duration::from_secs(5))
                        .contains(&started.elapsed()),
                    "{case}: deadline wins before the fixture closes"
                );
            }
            let expected = if delete {
                None
            } else {
                Some(b"applied".to_vec())
            };
            assert_eq!(
                fixture.value("state", "mut").await,
                expected,
                "{case}: mutation applied"
            );
            assert_eq!(
                fixture.count().await,
                if reused { 2 } else { 1 },
                "{case}: no replay"
            );
            if reused {
                let requests = fixture.requests().await;
                assert_eq!(
                    requests[0].connection, requests[1].connection,
                    "{case}: reused connection"
                );
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn provider_caps_and_direct_trait_input_checks_precede_requests() {
        let fixture = Fixture::new(vec![]).await;
        let endpoint = Url::parse(fixture.endpoint()).unwrap();
        let limits = CelldPreparationLimits {
            max_value_bytes: 2,
            max_page_bytes: 4,
            ..CelldPreparationLimits::default()
        };
        let client = Arc::new(
            ScopedClient::new(endpoint.clone(), None, MonotonicClock::default(), limits).unwrap(),
        );
        let kv = CelldKvStore::new(client, endpoint, "state".to_owned(), limits);
        kv.get_bytes("")
            .await
            .expect_err("empty value key must be rejected before transport");
        kv.list_keys_page("", None, 0)
            .await
            .expect_err("zero page size must be rejected before transport");
        kv.list_keys_page("", None, 1_001)
            .await
            .expect_err("page size above the service maximum must be rejected before transport");
        assert_eq!(fixture.count().await, 0);
        fixture.seed("state", "k", b"123").await;
        assert!(matches!(
            kv.get_bytes("k").await,
            Err(KvError::LimitExceeded { .. })
        ));
        assert!(matches!(
            kv.list_keys_page("", None, 1).await,
            Err(KvError::LimitExceeded { .. })
        ));
        assert_eq!(fixture.count().await, 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn head_and_mutations_require_version_and_their_exact_success_status() {
        for reply in [
            Reply::custom(404, "application/json", "", b""),
            Reply::response(204, "application/octet-stream", b""),
        ] {
            let fixture = Fixture::new(vec![reply]).await;
            store(&fixture, "state")
                .exists("k")
                .await
                .expect_err("HEAD with invalid version or status must be rejected");
        }
        for reply in [
            Reply::custom(204, "application/octet-stream", "", b""),
            Reply::response(200, "application/octet-stream", b""),
            Reply::response(201, "application/octet-stream", b""),
        ] {
            let fixture = Fixture::new(vec![reply]).await;
            store(&fixture, "state")
                .delete("k")
                .await
                .expect_err("mutation with invalid version or status must be rejected");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn every_mutation_is_a_post_with_a_fresh_unique_id_and_reads_carry_none() {
        let fixture = Fixture::new(vec![]).await;
        let endpoint = Url::parse(fixture.endpoint()).unwrap();
        let now = MonotonicInstant::now();
        let limits = CelldPreparationLimits {
            operation_timeout_ms: 4_321,
            ..CelldPreparationLimits::default()
        };
        let client = Arc::new(
            ScopedClient::new(
                endpoint.clone(),
                None,
                MonotonicClock::new(move || now),
                limits,
            )
            .unwrap(),
        );
        let kv = CelldKvStore::new(client, endpoint, "state".to_owned(), limits);
        kv.put_bytes("k", Bytes::from_static(b"v")).await.unwrap();
        kv.put_bytes("k", Bytes::from_static(b"v")).await.unwrap();
        kv.put_bytes_with_ttl("k", Bytes::from_static(b"v"), Duration::from_mins(1))
            .await
            .unwrap();
        kv.delete("k").await.unwrap();
        kv.get_bytes("k").await.unwrap();
        kv.exists("k").await.unwrap();
        kv.list_keys_page("", None, 1).await.unwrap();
        let requests = fixture.requests().await;
        let mutations: Vec<_> = requests
            .iter()
            .filter(|request| request.method == "POST")
            .collect();
        assert_eq!(mutations.len(), 4);
        let budgets: Vec<_> = requests
            .iter()
            .map(|request| (request.method.as_str(), request.apply_before.as_deref()))
            .collect();
        assert_eq!(
            budgets,
            [
                ("POST", Some("4321")),
                ("POST", Some("4321")),
                ("POST", Some("4321")),
                ("POST", Some("4321")),
                ("GET", None),
                ("HEAD", None),
                ("GET", None),
            ]
        );
        assert!(
            mutations[..3]
                .iter()
                .all(|request| request.target.starts_with("/v1/stores/state/put?"))
        );
        assert!(mutations[3].target.starts_with("/v1/stores/state/delete?"));
        let mut ids: Vec<_> = mutations
            .iter()
            .map(|request| request.mutation_id.clone().unwrap())
            .collect();
        assert!(ids.iter().all(|id| {
            id.len() == 22
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        }));
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 4, "a repeated operation must not reuse an ID");
        assert!(
            requests
                .iter()
                .filter(|request| request.method != "POST")
                .all(|request| request.mutation_id.is_none())
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_changed_or_missing_store_instance_fails_instead_of_answering() {
        let other =
            "x-edgezero-store-version: 1\r\nx-edgezero-store-instance: BBBBBBBBBBBBBBBBBBBBBB\r\n";
        let fixture = Fixture::new(vec![
            Reply::response(200, "application/octet-stream", b"first"),
            Reply::custom(200, "application/octet-stream", other, b"second"),
            Reply::custom(404, "application/json", other, br#"{"error":"not_found"}"#),
        ])
        .await;
        let kv = store(&fixture, "state");
        assert_eq!(
            kv.get_bytes("k").await.unwrap(),
            Some(Bytes::from_static(b"first"))
        );
        assert!(matches!(kv.get_bytes("k").await, Err(KvError::Unavailable)));
        kv.get_bytes("k")
            .await
            .expect_err("a miss from another instance must not count as absence");
        let routed = Fixture::new(vec![
            Reply::response(200, "application/octet-stream", b"present"),
            Reply::custom(
                404,
                "application/json",
                "x-edgezero-store-version: 1\r\n",
                br#"{"error":"not_found"}"#,
            ),
            Reply::custom(
                404,
                "application/json",
                "x-edgezero-store-version: 1\r\n",
                b"",
            ),
        ])
        .await;
        let pinned = store(&routed, "state");
        assert!(pinned.get_bytes("k").await.unwrap().is_some());
        pinned
            .get_bytes("k")
            .await
            .expect_err("a routing 404 without an instance is not an absent key");
        pinned
            .exists("k")
            .await
            .expect_err("a routing HEAD 404 without an instance is not an absent key");
        for headers in [
            "x-edgezero-store-version: 1\r\n",
            "x-edgezero-store-version: 1\r\nx-edgezero-store-instance: short\r\n",
            "x-edgezero-store-version: 1\r\nx-edgezero-store-instance: AAAAAAAAAAAAAAAAAAAAAA\r\nx-edgezero-store-instance: AAAAAAAAAAAAAAAAAAAAAA\r\n",
        ] {
            let invalid = Fixture::new(vec![Reply::custom(
                204,
                "application/octet-stream",
                headers,
                b"",
            )])
            .await;
            store(&invalid, "state")
                .delete("k")
                .await
                .expect_err("success without exactly one valid instance must be rejected");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_write_from_a_new_instance_commits_and_later_calls_keep_failing() {
        let other =
            "x-edgezero-store-version: 1\r\nx-edgezero-store-instance: BBBBBBBBBBBBBBBBBBBBBB\r\n";
        let fixture = Fixture::new(vec![
            Reply::response(204, "application/octet-stream", b""),
            Reply::custom(204, "application/octet-stream", other, b""),
            Reply::custom(204, "application/octet-stream", other, b""),
            Reply::custom(
                200,
                "application/json",
                other,
                br#"{"keys":["k"],"cursor":null}"#,
            ),
        ])
        .await;
        let kv = store(&fixture, "state");
        kv.put("k", Bytes::from_static(b"old"), None).await.unwrap();
        assert_eq!(
            kv.put("k", Bytes::from_static(b"new"), None).await,
            Err(PreparationError::InstanceChanged)
        );
        assert_eq!(
            fixture.value("state", "k").await.as_deref(),
            Some(&b"new"[..]),
            "the service committed the write before the client saw the new instance"
        );
        assert_eq!(
            kv.put("k", Bytes::from_static(b"later"), None).await,
            Err(PreparationError::InstanceChanged),
            "the handle keeps its first instance"
        );
        assert_eq!(
            fixture.value("state", "k").await.as_deref(),
            Some(&b"later"[..])
        );
        assert!(matches!(
            kv.page("", None, 10).await,
            Err(PreparationError::InstanceChanged)
        ));
    }

    #[test]
    fn ttl_validates_then_rounds_up_without_shortening() {
        assert_eq!(ttl_seconds(Duration::from_mins(1)).unwrap(), 60);
        assert_eq!(
            ttl_seconds(Duration::from_mins(1) + Duration::from_nanos(1)).unwrap(),
            61
        );
        assert_eq!(
            ttl_seconds(Duration::from_hours(8_760)).unwrap(),
            31_536_000
        );
        for ttl in [
            Duration::ZERO,
            Duration::from_millis(59_999),
            Duration::from_hours(8_760) + Duration::from_nanos(1),
            Duration::MAX,
        ] {
            ttl_seconds(ttl).expect_err("out-of-range TTL must be rejected before rounding");
        }
    }
}
