//! Fastly secret store adapter.
//!
//! Implements `edgezero_core::secret_store::SecretStore` via
//! `FastlySecretStore`, which opens a named Fastly `SecretStore` on
//! each lookup.

use crate::chunked_config::{SyncHostCallError, exact_fastly_read, run_sync_host_call};
use async_trait::async_trait;
use bytes::Bytes;
use edgezero_core::config_store::BoundedStoreRead;
use edgezero_core::secret_store::{SecretError, SecretStore};
use edgezero_core::{Deadline, MonotonicClock};
use fastly::secret_store::SecretStore as FastlyNativeSecretStore;

/// Internal helper that opens a single named Fastly `SecretStore`.
pub struct FastlyNamedStore {
    store: FastlyNativeSecretStore,
}

impl FastlyNamedStore {
    fn get_bytes_bounded_sync(
        &self,
        key: &str,
        clock: &MonotonicClock,
        deadline: Deadline,
        max_backend_bytes: u64,
        max_value_bytes: u64,
    ) -> Result<BoundedStoreRead<Bytes>, SecretError> {
        bounded_secret_lookup(
            clock,
            deadline,
            max_backend_bytes,
            max_value_bytes,
            || {
                self.store.try_get(key).map_err(|err| {
                    SecretError::Internal(anyhow::anyhow!("secret lookup failed: {err}"))
                })
            },
            |secret| {
                secret.try_plaintext().map_err(|err| {
                    SecretError::Internal(anyhow::anyhow!("secret decryption failed: {err}"))
                })
            },
        )
    }

    pub(crate) fn get_bytes_sync(&self, key: &str) -> Result<Option<Bytes>, SecretError> {
        let lookup = self
            .store
            .try_get(key)
            .map_err(|err| SecretError::Internal(anyhow::anyhow!("secret lookup failed: {err}")))?;

        match lookup {
            Some(secret) => secret.try_plaintext().map(Some).map_err(|err| {
                SecretError::Internal(anyhow::anyhow!("secret decryption failed: {err}"))
            }),
            None => Ok(None),
        }
    }

    /// Open a Fastly `SecretStore` by name.
    ///
    /// Returns `SecretError::Internal` if the store does not exist or cannot
    /// be opened. Unlike `KVStore::open`, the Fastly `SecretStore` API returns
    /// `Result<Self, OpenError>` (not `Result<Option<Self>, _>`), so there
    /// is no `ok_or` unwrap here.
    ///
    /// # Errors
    /// Returns [`SecretError::Internal`] if the named secret store cannot be opened.
    #[inline]
    pub fn open(name: &str) -> Result<Self, SecretError> {
        let store = FastlyNativeSecretStore::open(name).map_err(|err| {
            SecretError::Internal(anyhow::anyhow!(
                "failed to open secret store '{name}': {err}"
            ))
        })?;
        Ok(Self { store })
    }

    fn open_bounded(
        name: &str,
        clock: &MonotonicClock,
        deadline: Deadline,
    ) -> Result<Self, SecretError> {
        run_sync_host_call(clock, deadline, || Self::open(name)).map_err(map_sync_secret_error)
    }
}

/// Multi-store provider backed by Fastly's `SecretStore` API.
///
/// Opens the named store per call — `FastlyNamedStore::open` is cheap
/// (no network; just a handle) so there is no caching.
pub struct FastlySecretStore;

#[async_trait(?Send)]
impl SecretStore for FastlySecretStore {
    #[inline]
    async fn get_bytes(&self, store_name: &str, key: &str) -> Result<Option<Bytes>, SecretError> {
        let store = FastlyNamedStore::open(store_name)?;
        store.get_bytes_sync(key)
    }

    #[inline]
    async fn get_bytes_bounded(
        &self,
        store_name: &str,
        key: &str,
        clock: &MonotonicClock,
        deadline: Deadline,
        max_backend_bytes: u64,
        max_value_bytes: u64,
    ) -> Result<BoundedStoreRead<Bytes>, SecretError> {
        let store = FastlyNamedStore::open_bounded(store_name, clock, deadline)?;
        store.get_bytes_bounded_sync(key, clock, deadline, max_backend_bytes, max_value_bytes)
    }
}

/// Runs the lookup and decryption host calls under the deadline, then applies both byte caps.
fn bounded_secret_lookup<Secret>(
    clock: &MonotonicClock,
    deadline: Deadline,
    max_backend_bytes: u64,
    max_value_bytes: u64,
    lookup: impl FnOnce() -> Result<Option<Secret>, SecretError>,
    plaintext: impl FnOnce(Secret) -> Result<Bytes, SecretError>,
) -> Result<BoundedStoreRead<Bytes>, SecretError> {
    let Some(secret) =
        run_sync_host_call(clock, deadline, lookup).map_err(map_sync_secret_error)?
    else {
        return Ok(BoundedStoreRead {
            backend_bytes: 0,
            value: None,
        });
    };
    let value =
        run_sync_host_call(clock, deadline, || plaintext(secret)).map_err(map_sync_secret_error)?;
    exact_fastly_read(Some(value), max_backend_bytes.min(max_value_bytes))
        .map_err(|_size_error| SecretError::ValueTooLarge)
}

fn map_sync_secret_error(call_error: SyncHostCallError<SecretError>) -> SecretError {
    match call_error {
        SyncHostCallError::Backend(backend_error) => backend_error,
        SyncHostCallError::DeadlineExceeded => SecretError::DeadlineExceeded,
    }
}

// TODO: integration tests require the Fastly compute environment.
// Test `FastlyNamedStore` and `FastlySecretStore` as part of the
// Fastly adapter E2E test suite.

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use edgezero_core::{Deadline, MonotonicClock, MonotonicInstant};
    // Exercise the Fastly callback path without a Tokio runtime.
    use futures::executor::block_on;

    use super::*;

    #[test]
    fn bounded_secret_read_checks_the_injected_clock_before_opening_the_store() {
        let real_now = MonotonicInstant::now();
        let deadline = Deadline::at_instant(
            real_now
                .checked_add(Duration::from_secs(1))
                .expect("deadline instant"),
        );
        let expired_now = real_now
            .checked_add(Duration::from_mins(1))
            .expect("injected instant");
        let expired = MonotonicClock::new(move || expired_now);
        let expired_error = block_on(FastlySecretStore.get_bytes_bounded(
            "edgezero-missing",
            "key",
            &expired,
            deadline,
            64,
            64,
        ))
        .expect_err("the injected clock is past the deadline");
        assert!(matches!(expired_error, SecretError::DeadlineExceeded));

        let live = MonotonicClock::new(move || real_now);
        let live_error = block_on(FastlySecretStore.get_bytes_bounded(
            "edgezero-missing",
            "key",
            &live,
            deadline,
            64,
            64,
        ))
        .expect_err("the live read reaches the missing store");
        assert!(matches!(live_error, SecretError::Internal(_)));
    }

    #[test]
    fn bounded_secret_lookup_applies_both_caps_and_post_call_deadlines() {
        let start = MonotonicInstant::now();
        let clock = MonotonicClock::new(move || start);
        let live = Deadline::at_instant(
            start
                .checked_add(Duration::from_secs(1))
                .expect("live deadline"),
        );
        let found = || Ok(Some("secret"));
        let decrypt = |_secret: &str| Ok(Bytes::from_static(b"12345"));

        let read = bounded_secret_lookup(&clock, live, 5, 5, found, decrypt).expect("exact caps");
        assert_eq!(read.backend_bytes, 5);
        assert_eq!(read.value, Some(Bytes::from_static(b"12345")));
        for (max_backend_bytes, max_value_bytes) in [(4, 5), (5, 4)] {
            let error = bounded_secret_lookup(
                &clock,
                live,
                max_backend_bytes,
                max_value_bytes,
                found,
                decrypt,
            )
            .expect_err("either cap rejects");
            assert!(matches!(error, SecretError::ValueTooLarge));
        }
        let missing = bounded_secret_lookup(&clock, live, 0, 0, || Ok(None::<&str>), decrypt)
            .expect("missing secret");
        assert_eq!(missing.backend_bytes, 0);
        assert_eq!(missing.value, None);

        let terminal = start
            .checked_add(Duration::from_secs(1))
            .expect("terminal instant");
        for expire_on_lookup in [true, false] {
            let now = Arc::new(Mutex::new(start));
            let clock_now = Arc::clone(&now);
            let advancing = MonotonicClock::new(move || *clock_now.lock().expect("clock lock"));
            let lookup_now = Arc::clone(&now);
            let decrypt_now = Arc::clone(&now);
            let error = bounded_secret_lookup(
                &advancing,
                Deadline::at_instant(terminal),
                64,
                64,
                move || {
                    if expire_on_lookup {
                        *lookup_now.lock().expect("clock lock") = terminal;
                    }
                    Ok(Some("secret"))
                },
                move |_secret| {
                    *decrypt_now.lock().expect("clock lock") = terminal;
                    Err(SecretError::Unavailable)
                },
            )
            .expect_err("equality expiry beats a ready host result");
            assert!(matches!(error, SecretError::DeadlineExceeded));
        }
    }
}
