//! Persistent KV store for local development and testing.
//!
//! Values are stored in a `redb` embedded database with TTL support.
//! Data persists across server restarts, providing parity with edge provider
//! KV stores (Cloudflare Workers KV, Fastly KV Store).
//!
//! ## Storage Location
//!
//! The development server stores each declared KV store in its own file,
//! `.edgezero/kv-<slug>-<hash>.redb`, derived from the resolved store name
//! (see `kv_store_path` in `dev_server.rs`). Add this path to your `.gitignore`:
//!
//! ```gitignore
//! .edgezero/
//! ```
//!
//! ## TTL and Cleanup
//!
//! Expired entries are lazily evicted when accessed via `get_bytes`.
//! Entries that are never accessed after expiration will remain in the
//! database until explicitly deleted.
//!
//! ## Database File Management
//!
//! The redb database file will grow over time and does not automatically
//! shrink after deletions. For development, this is typically not an issue.
//! To reclaim space, delete the corresponding file in `.edgezero/`
//! (data will be lost).
//!
//! ## Concurrent Access
//!
//! The database uses exclusive file locking. Only one process can access
//! a database file at a time. If you need to run multiple dev servers
//! simultaneously, use different database paths (e.g., by running them
//! in separate project directories).
//!
//! Within a single process, the store is thread-safe and supports
//! concurrent access via redb's transaction system.
//!
//! ## Performance Notes
//!
//! - All operations are ACID-compliant via redb's transaction system.
//! - The database file path acts as the namespace identifier, similar to
//!   how Cloudflare uses bindings and Fastly uses store names.

#[path = "key_value_store_records.rs"]
mod records;

use std::io;
use std::ops::Bound;
use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use edgezero_core::key_value_store::{KvError, KvHandle, KvPage, KvStore};
use edgezero_core::record_store::{
    Record, RecordBinding, RecordLayout, RecordPage, RecordPartition, RecordWrite,
    RecordWriteOutcome,
};
use redb::{
    Database, DatabaseError, ReadableDatabase as _, ReadableTable as _, StorageError,
    TableDefinition,
};
use std::time::SystemTime;

/// Table definition for the KV store.
/// Key: `String`, Value: `(Bytes, Option<expiration_timestamp_millis>)`.
const KV_TABLE: TableDefinition<&str, (&[u8], Option<u128>)> = TableDefinition::new("kv");

/// Type alias for a writable KV table handle.
type KvTable<'txn> = redb::Table<'txn, &'static str, (&'static [u8], Option<u128>)>;

/// A persistent KV store backed by `redb`.
///
/// Suitable for local development where data persistence across restarts is needed.
/// TTL-expired entries are lazily evicted (checked on read/list).
pub struct PersistentKvStore {
    db: Database,
    record_binding: Option<RecordBinding>,
}

#[derive(Debug)]
pub(crate) enum KvOpenFailure {
    Corrupted,
    DirectoryUnavailable,
    Initialize(KvError),
    Locked,
    PermissionDenied,
    Unavailable,
    UpgradeRequired,
}

/// A records table that an earlier release wrote in the encoding redb 5 no longer opens.
#[derive(Debug, thiserror::Error)]
#[error("file format upgrade required")]
pub(crate) struct RecordsUpgradeRequired;

impl KvOpenFailure {
    pub(crate) fn category(&self) -> &'static str {
        match self {
            Self::Corrupted => "database corrupted",
            Self::DirectoryUnavailable => "database directory unavailable",
            Self::Initialize(_) => "database initialization failed",
            Self::Locked => "locked by another owner",
            Self::PermissionDenied => "permission denied",
            Self::Unavailable => "database unavailable",
            Self::UpgradeRequired => "file format upgrade required",
        }
    }

    pub(crate) fn create_directory(kind: io::ErrorKind) -> Self {
        if kind == io::ErrorKind::PermissionDenied {
            Self::PermissionDenied
        } else {
            Self::DirectoryUnavailable
        }
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "unclassified and future redb errors share a redacted fallback"
    )]
    fn from_database(error: &DatabaseError) -> Self {
        match error {
            DatabaseError::DatabaseAlreadyOpen => Self::Locked,
            DatabaseError::UpgradeRequired(_) => Self::UpgradeRequired,
            DatabaseError::Storage(StorageError::Corrupted(_)) => Self::Corrupted,
            DatabaseError::Storage(StorageError::Io(io_error))
                if io_error.kind() == io::ErrorKind::PermissionDenied =>
            {
                Self::PermissionDenied
            }
            _ => Self::Unavailable,
        }
    }

    fn into_kv_error(self) -> KvError {
        if let Self::Initialize(error) = self {
            error
        } else {
            KvError::Internal(anyhow::anyhow!(self.category()))
        }
    }
}

impl PersistentKvStore {
    /// Entries scanned per read transaction. Lowered under `cfg(test)` so the
    /// scan-cap path is reachable with a small fixture; pagination correctness
    /// does not depend on the batch size.
    const LIST_SCAN_BATCH_SIZE: usize = if cfg!(test) { 16 } else { 256 };
    /// Maximum number of scan batches before returning a partial page.
    ///
    /// Each batch scans up to `LIST_SCAN_BATCH_SIZE` entries, so this caps
    /// a single `list_keys_page` call at scanning ~25,600 entries regardless
    /// of how many are expired. Without this guard, a database that has
    /// accumulated large numbers of expired entries (common in long-running
    /// dev sessions) can produce unbounded scan latency.
    ///
    /// When the limit is hit the partial page is returned with a cursor
    /// positioned at the last scanned key, so callers can resume pagination
    /// instead of stopping. A warning is logged so operators know cleanup
    /// is needed.
    ///
    /// Lowered under `cfg(test)` so the scan-cap path is reachable without
    /// inserting tens of thousands of entries.
    const MAX_SCAN_BATCHES: usize = if cfg!(test) { 2 } else { 100 };

    fn begin_write(&self) -> Result<redb::WriteTransaction, KvError> {
        self.db
            .begin_write()
            .map_err(|err| KvError::Internal(anyhow::anyhow!("failed to begin write txn: {err}")))
    }

    fn cleanup_expired_keys(&self, expired_keys: &[String]) -> Result<(), KvError> {
        if expired_keys.is_empty() {
            return Ok(());
        }

        let write_txn = self.begin_write()?;
        {
            let mut table = Self::open_table(&write_txn)?;
            for key in expired_keys {
                let still_expired = table
                    .get(key.as_str())
                    .map_err(|err| KvError::Internal(anyhow::anyhow!("failed to get key: {err}")))?
                    .is_some_and(|entry| {
                        let (_, expires_at) = entry.value();
                        Self::is_expired(expires_at)
                    });
                if still_expired {
                    table.remove(key.as_str()).map_err(|err| {
                        KvError::Internal(anyhow::anyhow!("failed to remove: {err}"))
                    })?;
                }
            }
        }
        Self::commit(write_txn)
    }

    fn commit(txn: redb::WriteTransaction) -> Result<(), KvError> {
        txn.commit()
            .map_err(|err| KvError::Internal(anyhow::anyhow!("failed to commit: {err}")))
    }

    /// Check if an entry is expired based on its expiration timestamp.
    ///
    /// If the system clock is before UNIX epoch (highly unlikely), treats entries
    /// as not expired to avoid incorrectly deleting data.
    fn is_expired(expires_at_millis: Option<u128>) -> bool {
        if let Some(exp) = expires_at_millis {
            match SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) {
                Ok(now) => now.as_millis() >= exp,
                Err(_) => {
                    // System clock is before UNIX epoch - treat as not expired
                    // to avoid incorrectly deleting data
                    false
                }
            }
        } else {
            false
        }
    }

    /// Create a new persistent KV store at the given path.
    ///
    /// # Behavior
    ///
    /// - If the file does not exist, a new database will be initialized
    /// - If the file exists and is a valid redb database, it will be opened with existing data preserved
    /// - If the file exists but is not a valid redb database, returns an error
    ///
    /// # Errors
    /// Returns an error if the database file cannot be opened or initialised (corrupted file, locked by another process, or insufficient permissions).
    #[inline]
    pub fn new<P>(path: P) -> Result<Self, KvError>
    where
        P: AsRef<Path>,
    {
        Self::open(path.as_ref()).map_err(KvOpenFailure::into_kv_error)
    }

    /// Opens an explicit record format without converting ordinary-only rows.
    ///
    /// All ordinary methods on this binding access these record rows. Generation
    /// history remains outside value deletion and expiry.
    ///
    /// # Errors
    /// Returns an error for unavailable storage, incompatible layout or incomplete
    /// persistent format state. Existing state is never reset to repair an error.
    #[inline]
    #[expect(
        clippy::unnecessary_debug_formatting,
        reason = "Path Debug preserves and escapes non-UTF-8 path bytes for cursor scope identity"
    )]
    pub fn new_records<P>(path: P, layout: RecordLayout) -> Result<Self, KvError>
    where
        P: AsRef<Path>,
    {
        let db = Database::create(path.as_ref()).map_err(|_error| KvError::Unavailable)?;
        let absolute = path
            .as_ref()
            .canonicalize()
            .map_err(|_error| KvError::Unavailable)?;
        let record_binding = RecordBinding {
            format: records::FORMAT.to_owned(),
            layout,
            max_metadata_bytes: KvHandle::MAX_VALUE_SIZE,
            scope: format!("redb:{absolute:?}"),
        };
        let store = Self {
            db,
            record_binding: Some(record_binding),
        };
        records::initialize(&store)?;
        Ok(store)
    }

    pub(crate) fn open(path: &Path) -> Result<Self, KvOpenFailure> {
        let db = Database::create(path).map_err(|error| KvOpenFailure::from_database(&error))?;
        let store = Self {
            db,
            record_binding: None,
        };
        let write_txn = store.begin_write().map_err(KvOpenFailure::Initialize)?;
        {
            let _table = Self::open_table(&write_txn).map_err(KvOpenFailure::Initialize)?;
        }
        Self::commit(write_txn).map_err(KvOpenFailure::Initialize)?;

        Ok(store)
    }

    fn open_table(txn: &redb::WriteTransaction) -> Result<KvTable<'_>, KvError> {
        txn.open_table(KV_TABLE)
            .map_err(|err| KvError::Internal(anyhow::anyhow!("failed to open table: {err}")))
    }

    /// Convert `SystemTime` to milliseconds since UNIX epoch.
    ///
    /// Returns 0 if the time is before UNIX epoch (should never happen in practice).
    fn system_time_to_millis(time: SystemTime) -> u128 {
        time.duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis())
    }
}

#[async_trait(?Send)]
impl KvStore for PersistentKvStore {
    #[inline]
    async fn delete(&self, key: &str) -> Result<(), KvError> {
        if self.record_binding.is_some() {
            return records::ordinary_delete(self, key);
        }
        let write_txn = self.begin_write()?;
        let mut table = Self::open_table(&write_txn)?;
        table
            .remove(key)
            .map_err(|err| KvError::Internal(anyhow::anyhow!("failed to remove: {err}")))?;
        drop(table);
        Self::commit(write_txn)
    }

    #[inline]
    async fn exists(&self, key: &str) -> Result<bool, KvError> {
        Ok(self.get_bytes(key).await?.is_some())
    }

    #[inline]
    async fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, KvError> {
        if self.record_binding.is_some() {
            return records::ordinary_lookup(self, key);
        }
        let read_txn = self
            .db
            .begin_read()
            .map_err(|err| KvError::Internal(anyhow::anyhow!("failed to begin read txn: {err}")))?;

        let table = read_txn
            .open_table(KV_TABLE)
            .map_err(|err| KvError::Internal(anyhow::anyhow!("failed to open table: {err}")))?;

        // redb asserts that no read reference outlives its transaction, so the
        // `AccessGuard` borrow has to end before the drops below.
        let live_value = match table
            .get(key)
            .map_err(|err| KvError::Internal(anyhow::anyhow!("failed to get key: {err}")))?
        {
            None => return Ok(None),
            Some(entry) => {
                let (value_bytes, expires_at) = entry.value();
                if Self::is_expired(expires_at) {
                    None
                } else {
                    Some(Bytes::copy_from_slice(value_bytes))
                }
            }
        };

        if let Some(value) = live_value {
            return Ok(Some(value));
        }

        // Expired: drop the read transaction before opening the write one.
        drop(table);
        drop(read_txn);

        let write_txn = self.begin_write()?;
        {
            let mut write_table = Self::open_table(&write_txn)?;
            // Re-check expiry inside write txn to avoid TOCTOU race:
            // a concurrent put_bytes may have overwritten the key with
            // a fresh value between our read and this write.
            let still_expired = write_table
                .get(key)
                .map_err(|err| KvError::Internal(anyhow::anyhow!("failed to get key: {err}")))?
                .is_some_and(|fresh_entry| {
                    let (_, exp) = fresh_entry.value();
                    Self::is_expired(exp)
                });
            if still_expired {
                write_table
                    .remove(key)
                    .map_err(|err| KvError::Internal(anyhow::anyhow!("failed to remove: {err}")))?;
            }
        }
        Self::commit(write_txn)?;

        Ok(None)
    }

    #[inline]
    async fn list_keys_page(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<KvPage, KvError> {
        if self.record_binding.is_some() {
            return records::ordinary_page(self, prefix, cursor, limit);
        }
        let mut live_keys = Vec::with_capacity(limit.saturating_add(1));
        let mut scan_cursor = cursor.map(str::to_owned);
        let mut reached_end = false;
        let mut hit_scan_cap = false;
        let mut batch_count: usize = 0;

        while live_keys.len() < limit.saturating_add(1) && !reached_end {
            if batch_count >= Self::MAX_SCAN_BATCHES {
                log::warn!(
                    "list_keys_page: scanned {} batches ({} entries) without filling the \
                     requested page; the database likely contains a large number of expired \
                     entries. Returning partial page. Run a KV cleanup to improve performance.",
                    Self::MAX_SCAN_BATCHES,
                    Self::MAX_SCAN_BATCHES.saturating_mul(Self::LIST_SCAN_BATCH_SIZE),
                );
                hit_scan_cap = true;
                break;
            }
            batch_count = batch_count.saturating_add(1);
            let mut expired_keys = Vec::new();

            {
                let read_txn = self.db.begin_read().map_err(|err| {
                    KvError::Internal(anyhow::anyhow!("failed to begin read txn: {err}"))
                })?;

                let table = read_txn.open_table(KV_TABLE).map_err(|err| {
                    KvError::Internal(anyhow::anyhow!("failed to open table: {err}"))
                })?;

                let mut iter = if prefix.is_empty() {
                    match scan_cursor.as_deref() {
                        Some(scan_from) => {
                            table.range((Bound::Excluded(scan_from), Bound::Unbounded))
                        }
                        None => table.iter(),
                    }
                } else {
                    match scan_cursor.as_deref() {
                        Some(scan_from) if scan_from >= prefix => {
                            table.range((Bound::Excluded(scan_from), Bound::Unbounded))
                        }
                        _ => table.range(prefix..),
                    }
                }
                .map_err(|err| {
                    KvError::Internal(anyhow::anyhow!("failed to create range: {err}"))
                })?;

                for _ in 0..Self::LIST_SCAN_BATCH_SIZE {
                    let Some(entry) = iter.next() else {
                        reached_end = true;
                        break;
                    };

                    let (key_handle, value) = entry.map_err(|err| {
                        KvError::Internal(anyhow::anyhow!("failed to read range entry: {err}"))
                    })?;
                    let key = key_handle.value().to_owned();

                    if !prefix.is_empty() && !key.starts_with(prefix) {
                        reached_end = true;
                        break;
                    }

                    scan_cursor = Some(key.clone());
                    let (_, expires_at) = value.value();

                    if Self::is_expired(expires_at) {
                        expired_keys.push(key);
                        continue;
                    }

                    live_keys.push(key);
                    if live_keys.len() == limit.saturating_add(1) {
                        break;
                    }
                }
            }

            self.cleanup_expired_keys(&expired_keys)?;
        }

        let has_more = live_keys.len() > limit;
        if has_more {
            live_keys.truncate(limit);
        }

        // Cursor resolution:
        // - `has_more`: a full page plus one — resume from the last returned key.
        // - `hit_scan_cap`: the page is under-filled because the scan cap was
        //   reached while skipping a long run of expired keys. There are still
        //   unscanned keys past `scan_cursor`; emit it so the caller resumes
        //   instead of stopping on a spurious `cursor: None`.
        // - otherwise: the table (or prefix range) is genuinely exhausted.
        let next_cursor = if has_more {
            live_keys.last().cloned()
        } else if hit_scan_cap {
            scan_cursor
        } else {
            None
        };

        Ok(KvPage {
            cursor: next_cursor,
            keys: live_keys,
        })
    }

    #[inline]
    async fn put_bytes(&self, key: &str, value: Bytes) -> Result<(), KvError> {
        if self.record_binding.is_some() {
            return records::ordinary_put(self, key, value.as_ref(), None);
        }
        let write_txn = self.begin_write()?;
        let mut table = Self::open_table(&write_txn)?;
        table
            .insert(key, (value.as_ref(), None))
            .map_err(|err| KvError::Internal(anyhow::anyhow!("failed to insert: {err}")))?;
        drop(table);
        Self::commit(write_txn)
    }

    #[inline]
    async fn put_bytes_with_ttl(
        &self,
        key: &str,
        value: Bytes,
        ttl: Duration,
    ) -> Result<(), KvError> {
        if self.record_binding.is_some() {
            return records::ordinary_put(self, key, value.as_ref(), Some(ttl));
        }
        let expires_at = SystemTime::now()
            .checked_add(ttl)
            .ok_or_else(|| KvError::Internal(anyhow::anyhow!("ttl overflows system time")))?;
        let expires_at_millis = Self::system_time_to_millis(expires_at);

        let write_txn = self.begin_write()?;
        let mut table = Self::open_table(&write_txn)?;
        table
            .insert(key, (value.as_ref(), Some(expires_at_millis)))
            .map_err(|err| KvError::Internal(anyhow::anyhow!("failed to insert: {err}")))?;
        drop(table);
        Self::commit(write_txn)
    }

    #[inline]
    fn record_binding(&self) -> Option<RecordBinding> {
        self.record_binding.clone()
    }

    #[inline]
    async fn record_delete(&self, key: &str, partition: &RecordPartition) -> Result<(), KvError> {
        records::delete(self, key, partition)
    }

    #[inline]
    async fn record_exists_strong(
        &self,
        key: &str,
        partition: &RecordPartition,
    ) -> Result<bool, KvError> {
        records::exists(self, key, partition)
    }

    #[inline]
    async fn record_insert(
        &self,
        key: &str,
        partition: &RecordPartition,
        write: RecordWrite<'_>,
    ) -> Result<RecordWriteOutcome, KvError> {
        records::insert(self, key, partition, write)
    }

    #[inline]
    async fn record_list_partition(
        &self,
        partition: &RecordPartition,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<RecordPage, KvError> {
        let binding = self
            .record_binding
            .as_ref()
            .ok_or_else(|| KvError::Unsupported {
                operation: "records".to_owned(),
            })?;
        if binding.layout.partition(partition.prefix())? != *partition {
            return Err(KvError::Validation(
                "record partition does not match".to_owned(),
            ));
        }
        records::page(self, partition.prefix(), cursor, limit, "partition")
    }

    #[inline]
    async fn record_lookup(
        &self,
        key: &str,
        partition: &RecordPartition,
    ) -> Result<Option<Record>, KvError> {
        records::lookup(self, key, partition)
    }
}

#[cfg(test)]
mod tests {
    // Run the shared contract tests against PersistentKvStore.
    // `Box::leak` intentionally extends the TempDir's lifetime to 'static so
    // it remains alive for the duration of the test process. The directory is
    // deleted when the process exits, unlike `.keep()` which leaves it behind
    // permanently.
    edgezero_core::key_value_store_contract_tests!(persistent_kv_contract, {
        let dir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
        let db_path = dir.path().join("contract.redb");
        PersistentKvStore::new(db_path).unwrap()
    });

    use super::*;
    use edgezero_core::key_value_store::KvHandle;
    use futures::executor;
    use std::sync::Arc;
    use std::thread;

    #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
    struct Config {
        enabled: bool,
        name: String,
    }

    fn store() -> (KvHandle, tempfile::TempDir) {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("test.redb");
        let store = PersistentKvStore::new(db_path).unwrap();
        (KvHandle::new(Arc::new(store)), temp_dir)
    }

    #[tokio::test]
    async fn put_bytes_with_ttl_propagates_overflow_as_internal_error() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("ttl-overflow.redb");
        let store = PersistentKvStore::new(db_path).unwrap();

        let err = store
            .put_bytes_with_ttl("key", Bytes::from("value"), Duration::MAX)
            .await
            .expect_err("Duration::MAX must overflow SystemTime");
        assert!(matches!(err, KvError::Internal(_)));
        assert!(
            err.to_string().contains("ttl overflows system time"),
            "expected ttl-overflow error message, got: {err}"
        );
    }

    #[tokio::test]
    async fn cleanup_expired_keys_does_not_delete_fresh_overwrite() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("test.redb");
        let kv_store = PersistentKvStore::new(db_path).unwrap();

        kv_store
            .put_bytes_with_ttl("race/key", Bytes::from("stale"), Duration::from_millis(1))
            .await
            .unwrap();
        thread::sleep(Duration::from_millis(200));
        kv_store
            .put_bytes("race/key", Bytes::from("fresh"))
            .await
            .unwrap();

        kv_store
            .cleanup_expired_keys(&["race/key".to_owned()])
            .unwrap();

        assert_eq!(
            kv_store.get_bytes("race/key").await.unwrap(),
            Some(Bytes::from("fresh"))
        );
    }

    #[test]
    fn concurrent_writes_dont_panic() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("test.redb");
        let kv_store = PersistentKvStore::new(db_path).unwrap();
        let handle = KvHandle::new(Arc::new(kv_store));

        // KvHandle futures are !Send (async_trait(?Send) for WASM compat), so
        // tokio::spawn is off-limits. Use OS threads instead — KvHandle is
        // Send + Sync, so each thread moves its own clone and runs its own
        // executor. This is genuinely concurrent at the OS level.
        let threads: Vec<_> = (0_i32..100_i32)
            .map(|idx| {
                let kv_handle = handle.clone();
                thread::spawn(move || {
                    executor::block_on(async move {
                        let key = format!("key:{idx}");
                        kv_handle.put(&key, &idx).await.unwrap();
                    });
                })
            })
            .collect();

        for thread in threads {
            thread.join().expect("writer thread panicked");
        }

        // Verify all 100 keys survived concurrent writes with correct values.
        executor::block_on(async {
            for idx in 0_i32..100_i32 {
                let key = format!("key:{idx}");
                let val: i32 = handle.get_or(&key, -1_i32).await.unwrap();
                assert_eq!(
                    val, idx,
                    "key:{idx} has wrong value after concurrent writes"
                );
            }
        });
    }

    #[tokio::test]
    async fn data_persists_across_reopens() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("test.redb");

        // Write data
        let store = PersistentKvStore::new(&db_path).unwrap();
        store
            .put_bytes("persistent", Bytes::from("value"))
            .await
            .unwrap();
        drop(store);

        // Reopen and verify data persists
        {
            let reopened = PersistentKvStore::new(&db_path).unwrap();
            let value = reopened.get_bytes("persistent").await.unwrap();
            assert_eq!(value, Some(Bytes::from("value")));
        }
    }

    #[tokio::test]
    async fn delete_nonexistent_is_ok() {
        let (kv_store, _dir) = store();
        kv_store.delete("nope").await.unwrap();
    }

    #[tokio::test]
    async fn delete_removes_key() {
        let (kv_store, _dir) = store();
        kv_store.put_bytes("k", Bytes::from("v")).await.unwrap();
        kv_store.delete("k").await.unwrap();
        assert_eq!(kv_store.get_bytes("k").await.unwrap(), None);
    }

    #[tokio::test]
    async fn exists_helper() {
        let (kv_store, _dir) = store();
        assert!(!kv_store.exists("nope").await.unwrap());
        kv_store.put_bytes("k", Bytes::from("v")).await.unwrap();
        assert!(kv_store.exists("k").await.unwrap());
    }

    #[tokio::test]
    async fn get_missing_key_returns_none() {
        let (kv_store, _dir) = store();
        assert_eq!(kv_store.get_bytes("missing").await.unwrap(), None);
    }

    #[tokio::test]
    async fn list_keys_page_skips_expired_entries() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("test.redb");
        let kv_store = PersistentKvStore::new(db_path).unwrap();

        kv_store
            .put_bytes("app/live", Bytes::from("value"))
            .await
            .unwrap();
        kv_store
            .put_bytes_with_ttl("app/expired", Bytes::from("gone"), Duration::from_millis(1))
            .await
            .unwrap();

        thread::sleep(Duration::from_millis(200));

        let page = kv_store.list_keys_page("app/", None, 10).await.unwrap();
        assert_eq!(page.keys, vec!["app/live".to_owned()]);
        assert_eq!(page.cursor, None);
    }

    #[tokio::test]
    async fn list_keys_page_returns_resume_cursor_when_scan_cap_is_hit() {
        // Under `cfg(test)` the scan cap is 2 batches × 16 entries = 32. Insert
        // 40 expired keys (so the cap is hit before the table is exhausted)
        // followed by 3 live keys that sort after them.
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("test.redb");
        let kv_store = PersistentKvStore::new(db_path).unwrap();

        for index in 0_i32..40_i32 {
            kv_store
                .put_bytes_with_ttl(
                    &format!("expired-{index:02}"),
                    Bytes::from("gone"),
                    Duration::from_millis(1),
                )
                .await
                .unwrap();
        }
        for index in 0_i32..3_i32 {
            kv_store
                .put_bytes(&format!("live-{index}"), Bytes::from("value"))
                .await
                .unwrap();
        }
        thread::sleep(Duration::from_millis(200));

        // First page: the cap is hit while skipping the expired run, so no live
        // keys are collected — but the cursor must be `Some` so the caller
        // resumes instead of stopping on a spurious `None`.
        let first = kv_store.list_keys_page("", None, 10).await.unwrap();
        assert!(
            first.keys.is_empty(),
            "expected an under-filled page, got {:?}",
            first.keys
        );
        let resume = first
            .cursor
            .expect("scan-cap page must carry a resume cursor");

        // Resuming from the cursor reaches the live keys past the expired run.
        let second = kv_store
            .list_keys_page("", Some(&resume), 10)
            .await
            .unwrap();
        assert_eq!(
            second.keys,
            vec![
                "live-0".to_owned(),
                "live-1".to_owned(),
                "live-2".to_owned()
            ],
        );
        assert_eq!(second.cursor, None);
    }

    #[tokio::test]
    async fn new_store_is_empty() {
        let (kv_store, _dir) = store();
        assert!(!kv_store.exists("anything").await.unwrap());
    }

    #[tokio::test]
    async fn put_and_get_bytes() {
        let (kv_store, _dir) = store();
        kv_store.put_bytes("k", Bytes::from("hello")).await.unwrap();
        assert_eq!(
            kv_store.get_bytes("k").await.unwrap(),
            Some(Bytes::from("hello"))
        );
    }

    #[tokio::test]
    async fn put_overwrites_existing() {
        let (kv_store, _dir) = store();
        kv_store.put_bytes("k", Bytes::from("first")).await.unwrap();
        kv_store
            .put_bytes("k", Bytes::from("second"))
            .await
            .unwrap();
        assert_eq!(
            kv_store.get_bytes("k").await.unwrap(),
            Some(Bytes::from("second"))
        );
    }

    #[tokio::test]
    async fn ttl_expires_entry() {
        // Use the store impl directly to bypass validation limits (min TTL 60s)
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("test.redb");
        let kv_store = PersistentKvStore::new(db_path).unwrap();
        kv_store
            .put_bytes_with_ttl("temp", Bytes::from("val"), Duration::from_millis(1))
            .await
            .unwrap();
        // 200ms gives the OS scheduler enough headroom on busy CI runners.
        thread::sleep(Duration::from_millis(200));
        assert_eq!(kv_store.get_bytes("temp").await.unwrap(), None);
    }

    #[tokio::test]
    async fn ttl_not_expired_returns_value() {
        let (kv_store, _dir) = store();
        kv_store
            .put_bytes_with_ttl("temp", Bytes::from("val"), Duration::from_mins(1))
            .await
            .unwrap();
        assert_eq!(
            kv_store.get_bytes("temp").await.unwrap(),
            Some(Bytes::from("val"))
        );
    }

    #[tokio::test]
    async fn typed_roundtrip() {
        let (kv_store, _dir) = store();
        let cfg = Config {
            enabled: true,
            name: "test".into(),
        };
        kv_store.put("config", &cfg).await.unwrap();
        let out: Option<Config> = kv_store.get("config").await.unwrap();
        assert_eq!(out, Some(cfg));
    }

    #[tokio::test]
    async fn update_helper() {
        let (kv_store, _dir) = store();
        kv_store.put("counter", &0_i32).await.unwrap();
        let val = kv_store
            .read_modify_write("counter", 0_i32, |num| num + 5_i32)
            .await
            .unwrap();
        assert_eq!(val, 5_i32);
    }
}
