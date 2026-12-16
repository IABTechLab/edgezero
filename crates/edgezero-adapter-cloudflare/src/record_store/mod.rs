//! Cloudflare native record store over fixed-bucket sharded SQLite Durable Objects.
//!
//! Pure routing, cursor encoding, prefix bounds, and wire protocol types live in
//! this module so they compile and are unit-tested on both host and `wasm32`.
//! The Cloudflare Workers runtime Durable Object (`EdgeZeroRecordShard`) and
//! `KvStore` implementation (`CloudflareRecordStore`) compile under
//! `#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]`.

#![expect(
    clippy::mod_module_files,
    reason = "keep the Cloudflare record store root and its wasm32 shard/store submodules together under record_store/"
)]
#![cfg_attr(
    all(feature = "cloudflare", target_arch = "wasm32"),
    expect(
        clippy::pub_use,
        reason = "expose Durable Object shard and record store at the record_store module root"
    )
)]

#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
mod shard;
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
mod store;

#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub use shard::EdgeZeroRecordShard;
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub use store::CloudflareRecordStore;

#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
use std::collections::BTreeMap;
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
use std::time::Duration;

#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
use base64::Engine as _;
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
use edgezero_core::key_value_store::KvError;
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
use edgezero_core::record_store::RecordStoreRequirements;
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// Maximum body size accepted by a Cloudflare record shard (1 MiB).
pub const MAX_BODY_BYTES: usize = 1024 * 1024;

/// Maximum UTF-8 metadata length accepted by a Cloudflare record shard.
pub const MAX_METADATA_BYTES: usize = 1_024;

/// Maximum TTL accepted for record writes (365 days in milliseconds).
pub const MAX_TTL_MS: u64 = 31_536_000_000;

/// Storage format identifier reported by `RecordBinding::format`.
pub const RECORD_FORMAT: &str = "cf-rows-v1";

/// Fixed power-of-two Durable Object shard count per logical record store in
/// format [`RECORD_FORMAT`].
///
/// Embedded in every Durable Object instance name and cursor. Changing this
/// constant requires an explicit format/store cutover once live data exists.
pub const SHARD_COUNT: u16 = 64;

#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
pub(crate) const CURSOR_VERSION: u8 = 1;
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub(crate) const HEADER_GENERATION: &str = "x-ez-gen";
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub(crate) const HEADER_PROTOCOL: &str = "x-ez-record-protocol";
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub(crate) const HEADER_METADATA: &str = "x-ez-meta";
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub(crate) const HEADER_ROLLBACK: &str = "x-ez-rollback";
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub(crate) const HEADER_WRITE_META: &str = "x-ez-write-meta";
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub(crate) const INTERNAL_ORIGIN: &str = "https://edgezero-record.internal";

/// Pagination mode bound into every shard cursor so partition and ordinary
/// cursors can never be exchanged.
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CursorMode {
    Ordinary,
    Partition,
}

/// Inner continuation token exchanged between `CloudflareRecordStore` and its
/// callers.
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShardCursor {
    pub after_key: Option<String>,
    pub instance: Option<String>,
    pub layout_id: String,
    pub layout_version: u32,
    pub mode: CursorMode,
    pub prefix: String,
    pub shard: u16,
    pub shard_count: u16,
    pub store: String,
    #[serde(rename = "v")]
    pub version: u8,
}

/// Validation scope for decoding a [`ShardCursor`].
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
#[derive(Clone, Copy, Debug)]
pub(crate) struct CursorScope<'scope> {
    pub layout_id: &'scope str,
    pub layout_version: u32,
    pub mode: CursorMode,
    pub prefix: &'scope str,
    pub store: &'scope str,
}

/// Request payload for `POST /v1/lookup` and `POST /v1/exists-strong` and
/// `POST /v1/delete`.
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct KeyRequest {
    pub key: String,
}

/// Request payload for `POST /v1/list`.
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct ListRequest {
    pub after_key: Option<String>,
    pub expected_instance: Option<String>,
    pub limit: usize,
    pub prefix: String,
}

/// Response payload for `POST /v1/list`.
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct ListResponse {
    pub instance: Option<String>,
    pub keys: Vec<String>,
    pub next_after_key: Option<String>,
}

/// Write mode transmitted to `POST /v1/insert`.
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum WireWriteMode {
    Add,
    IfGenerationMatch,
    Overwrite,
}

/// Control envelope carried in [`HEADER_WRITE_META`] on `POST /v1/insert`,
/// paired with raw body bytes in the HTTP request body.
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct InsertMeta {
    pub expected_generation: Option<String>,
    pub key: String,
    pub metadata: Option<String>,
    pub mode: WireWriteMode,
    pub ttl_ms: Option<u64>,
}

/// Encode a [`ShardCursor`] into an opaque URL-safe base64 string.
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
pub(crate) fn encode_cursor(cursor: &ShardCursor) -> Result<String, KvError> {
    let json = serde_json::to_vec(cursor)
        .map_err(|err| KvError::Internal(anyhow::anyhow!("encode record cursor failed: {err}")))?;
    Ok(URL_SAFE_NO_PAD.encode(json))
}

/// Decode and strictly validate a [`ShardCursor`] against `scope`.
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
pub(crate) fn decode_cursor(
    raw: &str,
    scope: CursorScope<'_>,
    expected_shard: Option<u16>,
) -> Result<ShardCursor, KvError> {
    let decoded = URL_SAFE_NO_PAD
        .decode(raw)
        .map_err(|_err| KvError::Validation("malformed record cursor encoding".to_owned()))?;
    let cursor: ShardCursor = serde_json::from_slice(&decoded)
        .map_err(|_err| KvError::Validation("malformed record cursor payload".to_owned()))?;
    if cursor.version != CURSOR_VERSION
        || cursor.shard_count != SHARD_COUNT
        || cursor.shard >= SHARD_COUNT
        || cursor.mode != scope.mode
        || cursor.store != scope.store
        || cursor.layout_id != scope.layout_id
        || cursor.layout_version != scope.layout_version
        || cursor.prefix != scope.prefix
    {
        return Err(KvError::Validation(
            "record cursor does not match binding, layout, or query".to_owned(),
        ));
    }
    if let Some(shard) = expected_shard
        && cursor.shard != shard
    {
        return Err(KvError::Validation(
            "record cursor shard does not match partition".to_owned(),
        ));
    }
    match (cursor.after_key.as_deref(), cursor.instance.as_deref()) {
        (Some(key), Some(instance))
            if !instance.is_empty() && !key.is_empty() && key.starts_with(scope.prefix) =>
        {
            Ok(cursor)
        }
        // Only an ordinary scan can advance to the start of a new shard.
        (None, None) if cursor.mode == CursorMode::Ordinary && cursor.shard > 0 => Ok(cursor),
        _ => Err(KvError::Validation(
            "invalid record cursor position".to_owned(),
        )),
    }
}

/// Convert a record write TTL into positive integer milliseconds (rounding
/// sub-millisecond durations upward) within [`MAX_TTL_MS`].
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
pub(crate) fn normalize_record_ttl_ms(ttl: Option<Duration>) -> Result<Option<u64>, KvError> {
    let Some(duration) = ttl else {
        return Ok(None);
    };
    if duration.is_zero() {
        return Err(KvError::Validation(
            "record TTL must be positive when provided".to_owned(),
        ));
    }
    let millis = duration.as_millis();
    let mut ttl_ms = u64::try_from(millis)
        .map_err(|_err| KvError::Validation("record TTL exceeds supported maximum".to_owned()))?;
    if duration > Duration::from_millis(ttl_ms) {
        ttl_ms = ttl_ms.saturating_add(1);
    }
    if ttl_ms == 0 || ttl_ms > MAX_TTL_MS {
        return Err(KvError::Validation(format!(
            "record TTL must be between 1ms and {MAX_TTL_MS}ms"
        )));
    }
    Ok(Some(ttl_ms))
}

/// Compute the exclusive UTF-8 / Unicode scalar upper bound for a SQLite
/// `BINARY`-collated prefix range query (`key >= prefix AND key < upper`).
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
#[must_use]
pub(crate) fn prefix_upper_bound(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(last) = chars.pop() {
        let mut next = u32::from(last).checked_add(1)?;
        if next == 0xD800 {
            next = 0xE000;
        }
        if let Some(ch) = char::from_u32(next) {
            let mut out: String = chars.into_iter().collect();
            out.push(ch);
            return Some(out);
        }
    }
    None
}

/// Deterministically map a validated partition prefix to a shard index in
/// `0..SHARD_COUNT`.
#[must_use]
#[inline]
pub fn shard_for_partition(partition: &str) -> u16 {
    let shard_mask = SHARD_COUNT.saturating_sub(1);
    // Low bits of the first big-endian u64, not of the first two bytes.
    let [_, _, _, _, _, _, hi, lo, ..]: [u8; 32] = Sha256::digest(partition.as_bytes()).into();
    ((u16::from(hi) << 8_u16) | u16::from(lo)) & shard_mask
}

/// Deterministic Durable Object instance name for one shard of one record store.
#[must_use]
#[inline]
pub fn shard_object_name(
    store_name: &str,
    layout_id: &str,
    layout_version: u32,
    shard: u16,
) -> String {
    // Both selectors are application supplied and may contain a separator.
    let store_segment = store_name.replace('%', "%25").replace('/', "%2F");
    let layout_segment = layout_id.replace('%', "%25").replace('/', "%2F");
    format!(
        "edgezero-record/v1/{store_segment}/{layout_segment}/v{layout_version}/s{SHARD_COUNT}/{shard:02}"
    )
}

/// Stable, non-secret scope string for `RecordBinding::scope`.
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
#[must_use]
pub(crate) fn record_binding_scope(do_binding: &str, store_name: &str) -> String {
    format!("cloudflare-do:{do_binding}:{store_name}:s{SHARD_COUNT}")
}

/// Enforce `docs/guide/kv-records.md`'s aliasing invariant across logical KV
/// store IDs that resolve to the same backing store name.
///
/// Local IDs sharing one backing store name must either all be ordinary-only
/// or all require records with the exact same `(layout_id, layout_version)`.
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
pub(crate) fn validate_store_aliases<'entry>(
    resolved_ids: impl IntoIterator<Item = (&'entry str, &'entry str)>,
    requirements: &RecordStoreRequirements,
) -> Result<(), KvError> {
    let mut by_backing: BTreeMap<&str, Option<(&str, u32)>> = BTreeMap::new();
    for (logical_id, backing_name) in resolved_ids {
        let layout_key = requirements
            .get(logical_id)
            .map(|layout| (layout.id(), layout.version()));
        if let Some(existing) = by_backing.get(backing_name) {
            if *existing != layout_key {
                return Err(KvError::Validation(format!(
                    "KV backing store `{backing_name}` is aliased across incompatible ordinary/record layouts"
                )));
            }
        } else {
            by_backing.insert(backing_name, layout_key);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Duration;

    use edgezero_core::key_value_store::KvError;
    use edgezero_core::record_store::{RecordKeyLayout, RecordLayout, RecordStoreRequirements};

    use super::{
        CURSOR_VERSION, CursorMode, CursorScope, MAX_TTL_MS, SHARD_COUNT, ShardCursor,
        decode_cursor, encode_cursor, normalize_record_ttl_ms, prefix_upper_bound,
        shard_for_partition, shard_object_name, validate_store_aliases,
    };

    struct TestLayout(&'static str, u32);

    impl RecordKeyLayout for TestLayout {
        fn id(&self) -> &str {
            self.0
        }

        fn partition_prefix<'key>(&self, key: &'key str) -> Result<&'key str, KvError> {
            let slash = key
                .find('/')
                .ok_or_else(|| KvError::Validation("missing slash".to_owned()))?;
            key.get(..=slash)
                .ok_or_else(|| KvError::Validation("bad slice".to_owned()))
        }

        fn validate(&self) -> Result<(), KvError> {
            Ok(())
        }

        fn validate_partition(&self, prefix: &str) -> Result<(), KvError> {
            if prefix.ends_with('/') && prefix.len() > 1 {
                Ok(())
            } else {
                Err(KvError::Validation("bad partition".to_owned()))
            }
        }

        fn version(&self) -> u32 {
            self.1
        }
    }

    #[test]
    fn shard_routing_is_deterministic_and_spreads_across_shards() {
        let first = shard_for_partition("abcdef0123456789.");
        // SHA-256 starts with 7e943d26727c56da; 0xda % 64 == 26.
        assert_eq!(first, 26);
        assert!(first < SHARD_COUNT);

        let mut seen = BTreeSet::new();
        for idx in 0_u32..512_u32 {
            let shard = shard_for_partition(&format!("partition-{idx}/"));
            assert!(shard < SHARD_COUNT);
            seen.insert(shard);
        }
        assert!(
            seen.len() >= 56,
            "512 distinct partitions should cover most of the {SHARD_COUNT} shards, got {}",
            seen.len()
        );
    }

    #[test]
    fn shard_object_name_encodes_store_layout_version_and_shard() {
        assert_eq!(
            shard_object_name("identity", "trusted-server-ec", 1, 7),
            "edgezero-record/v1/identity/trusted-server-ec/v1/s64/07"
        );
        assert_ne!(
            shard_object_name("a/b", "c", 1, 0),
            shard_object_name("a", "b/c", 1, 0)
        );
        assert_ne!(
            shard_object_name("a/b", "c", 1, 0),
            shard_object_name("a%2Fb", "c", 1, 0)
        );
    }

    #[test]
    fn prefix_upper_bound_handles_ascii_unicode_and_max_scalar() {
        assert_eq!(prefix_upper_bound(""), None);
        assert_eq!(prefix_upper_bound("session/"), Some("session0".to_owned()));
        assert_eq!(prefix_upper_bound("\u{D7FF}"), Some("\u{E000}".to_owned()));
        assert_eq!(prefix_upper_bound("\u{10FFFF}"), None);
        assert_eq!(prefix_upper_bound("a\u{10FFFF}"), Some("b".to_owned()));
        let key = "session/\u{6587}";
        let upper = prefix_upper_bound("session/").expect("upper");
        assert!(key >= "session/" && key < upper.as_str());
    }

    #[test]
    fn cursor_roundtrip_and_tamper_rejections() {
        let scope = CursorScope {
            layout_id: "ec",
            layout_version: 1,
            mode: CursorMode::Partition,
            prefix: "p1/",
            store: "identity",
        };
        let shard = shard_for_partition("p1/");
        let cursor = ShardCursor {
            after_key: Some("p1/k1".to_owned()),
            instance: Some("inst-abc".to_owned()),
            layout_id: "ec".to_owned(),
            layout_version: 1,
            mode: CursorMode::Partition,
            prefix: "p1/".to_owned(),
            shard,
            shard_count: SHARD_COUNT,
            store: "identity".to_owned(),
            version: CURSOR_VERSION,
        };
        let encoded = encode_cursor(&cursor).expect("encode");
        let decoded = decode_cursor(&encoded, scope, Some(shard)).expect("decode");
        assert_eq!(decoded, cursor);

        // Wrong mode (partition cursor used in ordinary list)
        let ordinary_scope = CursorScope {
            mode: CursorMode::Ordinary,
            ..scope
        };
        assert!(matches!(
            decode_cursor(&encoded, ordinary_scope, None),
            Err(KvError::Validation(_))
        ));

        // Wrong prefix
        let other_prefix = CursorScope {
            prefix: "p2/",
            ..scope
        };
        assert!(matches!(
            decode_cursor(&encoded, other_prefix, None),
            Err(KvError::Validation(_))
        ));

        // Wrong layout version
        let other_version = CursorScope {
            layout_version: 2,
            ..scope
        };
        assert!(matches!(
            decode_cursor(&encoded, other_version, Some(shard)),
            Err(KvError::Validation(_))
        ));

        // Wrong store
        let other_store = CursorScope {
            store: "other",
            ..scope
        };
        assert!(matches!(
            decode_cursor(&encoded, other_store, Some(shard)),
            Err(KvError::Validation(_))
        ));

        // Wrong shard
        let wrong_shard = u16::from(shard == 0);
        assert!(matches!(
            decode_cursor(&encoded, scope, Some(wrong_shard)),
            Err(KvError::Validation(_))
        ));

        // Missing instance when after_key is set
        let mut missing_instance = cursor.clone();
        missing_instance.instance = None;
        let bad_encoded = encode_cursor(&missing_instance).expect("encode");
        assert!(matches!(
            decode_cursor(&bad_encoded, scope, Some(shard)),
            Err(KvError::Validation(_))
        ));
        missing_instance.after_key = None;
        let restart = encode_cursor(&missing_instance).expect("encode");
        assert!(matches!(
            decode_cursor(&restart, scope, Some(shard)),
            Err(KvError::Validation(_))
        ));

        let prefix = "\"".repeat(511);
        let long = ShardCursor {
            after_key: Some(format!("{prefix}a")),
            prefix: prefix.clone(),
            shard: shard_for_partition(&prefix),
            ..cursor
        };
        let long_encoded = encode_cursor(&long).expect("512-byte key with JSON escaping");
        let long_scope = CursorScope {
            prefix: &prefix,
            ..scope
        };
        assert_eq!(
            decode_cursor(&long_encoded, long_scope, Some(long.shard)).expect("decode"),
            long
        );
    }

    #[test]
    fn ttl_normalization_rounds_up_sub_ms_and_enforces_bounds() {
        assert_eq!(normalize_record_ttl_ms(None).expect("none"), None);
        assert_eq!(
            normalize_record_ttl_ms(Some(Duration::from_nanos(1))).expect("1ns -> 1ms"),
            Some(1)
        );
        assert_eq!(
            normalize_record_ttl_ms(Some(Duration::from_millis(1500))).expect("exact ms"),
            Some(1500)
        );
        assert!(matches!(
            normalize_record_ttl_ms(Some(Duration::ZERO)),
            Err(KvError::Validation(_))
        ));
        assert!(matches!(
            normalize_record_ttl_ms(Some(Duration::from_millis(MAX_TTL_MS + 1))),
            Err(KvError::Validation(_))
        ));
    }

    #[test]
    fn alias_validation_rejects_mixed_ordinary_and_record_or_mismatched_layouts() {
        let mut reqs = RecordStoreRequirements::new();
        reqs.insert(
            "a".to_owned(),
            RecordLayout::new(TestLayout("layout-a", 1)).expect("layout a"),
        );
        reqs.insert(
            "b".to_owned(),
            RecordLayout::new(TestLayout("layout-a", 1)).expect("layout a copy"),
        );
        reqs.insert(
            "c".to_owned(),
            RecordLayout::new(TestLayout("layout-a", 2)).expect("layout v2"),
        );

        // Two record IDs with identical layout sharing one backing store -> OK
        validate_store_aliases([("a", "shared"), ("b", "shared")], &reqs)
            .expect("matching record aliases should succeed");
        // Record ID and ordinary ID sharing one backing store -> Rejected
        assert!(matches!(
            validate_store_aliases([("a", "shared"), ("ordinary", "shared")], &reqs),
            Err(KvError::Validation(_))
        ));
        // Two record IDs with different layout versions sharing one backing store -> Rejected
        assert!(matches!(
            validate_store_aliases([("a", "shared"), ("c", "shared")], &reqs),
            Err(KvError::Validation(_))
        ));
    }
}
