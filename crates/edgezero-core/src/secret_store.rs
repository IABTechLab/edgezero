//! Provider-neutral secret store abstraction.
//!
//! # Architecture
//!
//! ```text
//!  Handler code         SecretHandle (get_bytes / require_bytes / require_str)
//!      │                       │
//!      └── Secrets extractor ─►│  UTF-8 / bytes layer
//!                              │
//!                  Arc<dyn SecretStore>
//!                              │
//!               ┌──────────────┼──────────────┐
//!               ▼              ▼              ▼
//!         EnvSecretStore  FastlySecretStore  CloudflareSecretStore
//! ```
//!
//! Secrets are read-only — this API only retrieves values,
//! it never writes or deletes them. Provisioning secrets is the
//! responsibility of each platform's deployment toolchain.

#[cfg(any(test, feature = "test-utils"))]
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;

use crate::config_store::BoundedStoreRead;
use crate::error::EdgeError;
use crate::time::{Deadline, MonotonicClock};

// ---------------------------------------------------------------------------
// Contract test macro
// ---------------------------------------------------------------------------

/// Generate a suite of contract tests for any [`SecretStore`] implementation.
///
/// The factory expression must produce a provider pre-populated with these
/// entries in the `"mystore"` store:
/// - `"contract_key"` → `Bytes::from("contract_value")`
/// - `"contract_key_2"` → `Bytes::from("another_value")`
/// - `"missing_key"` must NOT be present.
#[macro_export]
macro_rules! secret_store_contract_tests {
    ($mod_name:ident, $factory:expr) => {
        mod $mod_name {
            use super::*;
            use bytes::Bytes;
            use $crate::secret_store::SecretStore;

            fn run<Fut>(future: Fut) -> Fut::Output
            where
                Fut: std::future::Future,
            {
                futures::executor::block_on(future)
            }

            #[test]
            fn contract_get_existing_returns_bytes() {
                let provider = $factory;
                run(async {
                    let result = provider.get_bytes("mystore", "contract_key").await.unwrap();
                    assert_eq!(result, Some(Bytes::from("contract_value")));
                });
            }

            #[test]
            fn contract_get_second_key_returns_bytes() {
                let provider = $factory;
                run(async {
                    let result = provider
                        .get_bytes("mystore", "contract_key_2")
                        .await
                        .unwrap();
                    assert_eq!(result, Some(Bytes::from("another_value")));
                });
            }

            #[test]
            fn contract_get_missing_returns_none() {
                let provider = $factory;
                run(async {
                    let result = provider.get_bytes("mystore", "missing_key").await.unwrap();
                    assert!(result.is_none());
                });
            }

            #[test]
            fn contract_wrong_store_returns_none() {
                let provider = $factory;
                run(async {
                    let result = provider
                        .get_bytes("other_store", "contract_key")
                        .await
                        .unwrap();
                    assert!(result.is_none());
                });
            }
        }
    };
}

// ---------------------------------------------------------------------------
// Maximum name length
// ---------------------------------------------------------------------------

/// Maximum length in bytes for any secret name or store name.
pub const MAX_NAME_LEN: usize = 512;

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

/// Errors returned by secret store operations.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SecretError {
    /// The absolute read deadline expired before a complete value was available.
    #[error("secret store read deadline exceeded")]
    DeadlineExceeded,

    /// A general internal error.
    #[error("secret store error: {0}")]
    Internal(#[from] anyhow::Error),

    /// The requested secret was not found.
    #[error("secret not found: {name}")]
    NotFound { name: String },

    /// The secret store backend is temporarily unavailable.
    #[error("secret store unavailable")]
    Unavailable,

    /// A validation error (e.g., invalid secret name).
    #[error("validation error: {0}")]
    Validation(String),

    /// The value or guest-visible backend read exceeded its supplied allowance.
    #[error("secret value exceeds configured byte limit")]
    ValueTooLarge,
}

impl From<SecretError> for EdgeError {
    #[inline]
    fn from(err: SecretError) -> Self {
        match err {
            SecretError::DeadlineExceeded => {
                EdgeError::service_unavailable("secret store read deadline exceeded")
            }
            SecretError::NotFound { .. } => {
                EdgeError::internal(anyhow::anyhow!("required secret is not configured"))
            }
            SecretError::Unavailable => EdgeError::service_unavailable("secret store unavailable"),
            SecretError::Validation(..) => {
                EdgeError::internal(anyhow::anyhow!("secret lookup failed"))
            }
            SecretError::ValueTooLarge => {
                EdgeError::internal(anyhow::anyhow!("secret value too large"))
            }
            SecretError::Internal(..) => {
                EdgeError::internal(anyhow::anyhow!("secret store operation failed"))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// In-memory provider (test-utils)
// ---------------------------------------------------------------------------

/// An in-memory [`SecretStore`] keyed by `"{store_name}/{key}"`.
///
/// Useful for contract tests and unit tests that need deterministic values
/// across multiple named stores.
#[cfg(any(test, feature = "test-utils"))]
pub struct InMemorySecretStore {
    secrets: HashMap<String, Bytes>,
}

#[cfg(any(test, feature = "test-utils"))]
impl InMemorySecretStore {
    /// Build with entries of the form `("{store_name}/{key}", value)`.
    #[inline]
    pub fn new<I, K, V>(entries: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<Bytes>,
    {
        Self {
            secrets: entries
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        }
    }
}

#[cfg(any(test, feature = "test-utils"))]
#[async_trait(?Send)]
impl SecretStore for InMemorySecretStore {
    #[inline]
    async fn get_bytes(&self, store_name: &str, key: &str) -> Result<Option<Bytes>, SecretError> {
        let compound = format!("{store_name}/{key}");
        Ok(self.secrets.get(&compound).cloned())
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
        if deadline.is_expired_at(clock.now()) {
            return Err(SecretError::DeadlineExceeded);
        }
        let result = self.get_bytes(store_name, key).await;
        finish_bounded_secret_read(result, clock, deadline, max_backend_bytes, max_value_bytes)
    }
}

// ---------------------------------------------------------------------------
// No-op provider (test-utils)
// ---------------------------------------------------------------------------

/// A no-op [`SecretStore`] for tests that don't need secrets.
///
/// All reads return `None`.
#[cfg(any(test, feature = "test-utils"))]
pub struct NoopSecretStore;

#[cfg(any(test, feature = "test-utils"))]
#[async_trait(?Send)]
impl SecretStore for NoopSecretStore {
    #[inline]
    async fn get_bytes(&self, _store_name: &str, _key: &str) -> Result<Option<Bytes>, SecretError> {
        Ok(None)
    }

    #[inline]
    async fn get_bytes_bounded(
        &self,
        _store_name: &str,
        _key: &str,
        clock: &MonotonicClock,
        deadline: Deadline,
        _max_backend_bytes: u64,
        _max_value_bytes: u64,
    ) -> Result<BoundedStoreRead<Bytes>, SecretError> {
        if deadline.is_expired_at(clock.now()) {
            return Err(SecretError::DeadlineExceeded);
        }
        Ok(BoundedStoreRead {
            backend_bytes: 0,
            value: None,
        })
    }
}

// ---------------------------------------------------------------------------
// Provider handle
// ---------------------------------------------------------------------------

/// A cloneable, ergonomic handle to a multi-store [`SecretStore`].
///
/// Validates both `store_name` and `key` before delegating to the provider.
#[derive(Clone)]
pub struct SecretHandle {
    provider: Arc<dyn SecretStore>,
}

impl fmt::Debug for SecretHandle {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretHandle").finish_non_exhaustive()
    }
}

impl SecretHandle {
    /// Retrieve a secret from a named store. Returns `Ok(None)` if not found.
    ///
    /// # Errors
    /// Returns [`SecretError::Validation`] for invalid `store_name`/`key`, [`SecretError::Unavailable`] if the backend is offline, or [`SecretError::Internal`] on backend failure.
    #[inline]
    pub async fn get_bytes(
        &self,
        store_name: &str,
        key: &str,
    ) -> Result<Option<Bytes>, SecretError> {
        validate_name(store_name)?;
        validate_name(key)?;
        self.provider.get_bytes(store_name, key).await
    }

    /// Retrieve a secret under one absolute deadline and two byte limits.
    ///
    /// # Errors
    /// Preserves validation and the provider's typed bounded-read errors.
    #[inline]
    pub async fn get_bytes_bounded(
        &self,
        store_name: &str,
        key: &str,
        clock: &MonotonicClock,
        deadline: Deadline,
        max_backend_bytes: u64,
        max_value_bytes: u64,
    ) -> Result<BoundedStoreRead<Bytes>, SecretError> {
        validate_name(store_name)?;
        validate_name(key)?;
        self.provider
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

    /// Create a new handle wrapping a multi-store provider.
    #[inline]
    pub fn new(provider: Arc<dyn SecretStore>) -> Self {
        Self { provider }
    }

    /// Retrieve a secret as raw bytes. Returns `SecretError::NotFound` if absent.
    ///
    /// # Errors
    /// Returns [`SecretError::NotFound`] if the secret is absent, plus the same errors as [`SecretHandle::get_bytes`].
    #[inline]
    pub async fn require_bytes(&self, store_name: &str, key: &str) -> Result<Bytes, SecretError> {
        self.get_bytes(store_name, key)
            .await?
            .ok_or_else(|| SecretError::NotFound {
                name: format!("{store_name}/{key}"),
            })
    }

    /// Retrieve a secret as a UTF-8 string. Returns `SecretError::NotFound` if absent.
    ///
    /// # Errors
    /// Returns [`SecretError::Internal`] if the secret bytes are not valid UTF-8, plus the same errors as [`SecretHandle::require_bytes`].
    #[inline]
    pub async fn require_str(&self, store_name: &str, key: &str) -> Result<String, SecretError> {
        let bytes = self.require_bytes(store_name, key).await?;
        String::from_utf8(bytes.into()).map_err(|err| {
            SecretError::Internal(anyhow::anyhow!("secret is not valid UTF-8: {err}"))
        })
    }
}

// ---------------------------------------------------------------------------
// Multi-store provider trait
// ---------------------------------------------------------------------------

/// Access secrets across multiple named stores.
///
/// Platforms with a single flat namespace implement this differently:
/// - In-memory test stores key values on `"{store_name}/{key}"`.
/// - Axum's env store ignores `store_name` and reads `key` from
///   `EDGEZERO__SECRETS__<KEY>`, with `key` in ASCII uppercase.
/// - Cloudflare and Spin ignore `store_name`; each platform exposes one flat
///   runtime namespace. Spin reads component variables, which must be declared
///   with lowercase variable names in `spin.toml`.
///
/// Platforms with named stores, such as Fastly, open a store-specific handle
/// per `store_name`.
#[async_trait(?Send)]
pub trait SecretStore: Send + Sync {
    /// Retrieve a secret from a named store. Returns `Ok(None)` if not found.
    async fn get_bytes(&self, store_name: &str, key: &str) -> Result<Option<Bytes>, SecretError>;

    /// Retrieves one value under an absolute deadline and independent backend/value caps.
    ///
    /// Implementations must define their deadline and allocation behavior explicitly. There is
    /// no compatibility default because awaiting an unbounded provider call can hide a
    /// never-ready future.
    async fn get_bytes_bounded(
        &self,
        store_name: &str,
        key: &str,
        clock: &MonotonicClock,
        deadline: Deadline,
        max_backend_bytes: u64,
        max_value_bytes: u64,
    ) -> Result<BoundedStoreRead<Bytes>, SecretError>;
}

#[cfg(test)]
macro_rules! ready_secret_store_bounded_read {
    () => {
        fn get_bytes_bounded<'life0, 'life1, 'life2, 'life3, 'async_trait>(
            &'life0 self,
            store_name: &'life1 str,
            key: &'life2 str,
            clock: &'life3 $crate::time::MonotonicClock,
            deadline: $crate::time::Deadline,
            max_backend_bytes: u64,
            max_value_bytes: u64,
        ) -> ::std::pin::Pin<
            Box<
                dyn ::std::future::Future<
                        Output = Result<
                            $crate::config_store::BoundedStoreRead<::bytes::Bytes>,
                            $crate::secret_store::SecretError,
                        >,
                    > + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            'life3: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                if deadline.is_expired_at(clock.now()) {
                    return Err($crate::secret_store::SecretError::DeadlineExceeded);
                }
                let Some(result) =
                    ::futures_util::FutureExt::now_or_never(self.get_bytes(store_name, key))
                else {
                    return Err($crate::secret_store::SecretError::Internal(
                        ::anyhow::anyhow!("ready secret-store test fixture returned pending"),
                    ));
                };
                $crate::secret_store::finish_bounded_secret_read(
                    result,
                    clock,
                    deadline,
                    max_backend_bytes,
                    max_value_bytes,
                )
            })
        }
    };
}

// ---------------------------------------------------------------------------
// Shared validation
// ---------------------------------------------------------------------------

/// Applies post-read deadline precedence and byte caps to one materialized secret result.
///
/// This helper does not dispatch, await, cancel, or time out the provider operation. A
/// [`SecretStore::get_bytes_bounded`] implementation must still reject an already-expired
/// deadline and arrange any target-specific timer race before calling it.
///
/// # Errors
/// Returns the provider error, [`SecretError::DeadlineExceeded`], or
/// [`SecretError::ValueTooLarge`] according to post-read precedence.
#[inline]
pub fn finish_bounded_secret_read(
    result: Result<Option<Bytes>, SecretError>,
    clock: &MonotonicClock,
    deadline: Deadline,
    max_backend_bytes: u64,
    max_value_bytes: u64,
) -> Result<BoundedStoreRead<Bytes>, SecretError> {
    if deadline.is_expired_at(clock.now()) {
        return Err(SecretError::DeadlineExceeded);
    }
    let value = result?;
    let backend_bytes = value.as_ref().map_or(Ok(0_u64), |stored_value| {
        u64::try_from(stored_value.len()).map_err(|_length_error| SecretError::ValueTooLarge)
    })?;
    if backend_bytes > max_backend_bytes || backend_bytes > max_value_bytes {
        return Err(SecretError::ValueTooLarge);
    }
    Ok(BoundedStoreRead {
        backend_bytes,
        value,
    })
}

fn validate_name(name: &str) -> Result<(), SecretError> {
    if name.is_empty() {
        return Err(SecretError::Validation(
            "secret name cannot be empty".to_owned(),
        ));
    }
    if name.len() > MAX_NAME_LEN {
        return Err(SecretError::Validation(format!(
            "secret name length {} exceeds limit of {} bytes",
            name.len(),
            MAX_NAME_LEN
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(SecretError::Validation(
            "secret name contains invalid control characters".to_owned(),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    secret_store_contract_tests!(in_memory_provider_contract, {
        InMemorySecretStore::new([
            ("mystore/contract_key", Bytes::from("contract_value")),
            ("mystore/contract_key_2", Bytes::from("another_value")),
        ])
    });

    use super::*;
    use crate::http::StatusCode;
    use crate::time::{MonotonicClock, MonotonicInstant};
    use bytes::Bytes;
    use futures::executor::block_on;
    use std::sync::Mutex;
    use std::time::Duration;

    fn provider_handle_with(entries: &[(&str, &str)]) -> SecretHandle {
        let provider = InMemorySecretStore::new(
            entries
                .iter()
                .map(|(key, value)| ((*key).to_owned(), Bytes::from((*value).to_owned()))),
        );
        SecretHandle::new(Arc::new(provider))
    }

    #[test]
    fn noop_provider_always_returns_none() {
        let provider = NoopSecretStore;
        block_on(async {
            let result = provider.get_bytes("any_store", "any_key").await.unwrap();
            assert!(result.is_none());
        });
    }

    #[test]
    fn provider_handle_get_bytes_returns_none_for_missing() {
        let handle = provider_handle_with(&[]);
        block_on(async {
            let result = handle.get_bytes("store", "missing").await.unwrap();
            assert!(result.is_none());
        });
    }

    #[test]
    fn provider_handle_get_bytes_returns_value() {
        let handle = provider_handle_with(&[("signing-keys/current", "abc123")]);
        block_on(async {
            let result = handle.get_bytes("signing-keys", "current").await.unwrap();
            assert_eq!(result, Some(Bytes::from("abc123")));
        });
    }

    #[test]
    fn bounded_secret_exact_cap_succeeds_and_over_cap_discards_value() {
        use crate::time::Deadline;

        let handle = provider_handle_with(&[("signing-keys/current", "abc123")]);
        let clock = MonotonicClock::default();
        let exact = block_on(handle.get_bytes_bounded(
            "signing-keys",
            "current",
            &clock,
            Deadline::after(Duration::from_secs(1)),
            6,
            6,
        ))
        .expect("exact bounded read");
        assert_eq!(exact.backend_bytes, 6);
        assert_eq!(exact.value, Some(Bytes::from_static(b"abc123")));

        let error = block_on(handle.get_bytes_bounded(
            "signing-keys",
            "current",
            &clock,
            Deadline::after(Duration::from_secs(1)),
            6,
            5,
        ))
        .expect_err("value cap");
        assert!(matches!(error, SecretError::ValueTooLarge));
    }

    #[test]
    fn bounded_secret_read_uses_injected_clock() {
        let handle = provider_handle_with(&[("signing-keys/current", "abc123")]);
        let process_now = MonotonicInstant::now();
        let injected_now = process_now
            .checked_sub(Duration::from_mins(1))
            .expect("injected instant");
        let deadline = Deadline::at_instant(
            injected_now
                .checked_add(Duration::from_secs(1))
                .expect("deadline instant"),
        );
        let clock = MonotonicClock::new(move || injected_now);

        let read =
            block_on(handle.get_bytes_bounded("signing-keys", "current", &clock, deadline, 6, 6))
                .expect("the application clock is still before its deadline");

        assert_eq!(read.value, Some(Bytes::from_static(b"abc123")));
    }

    #[test]
    fn bounded_secret_read_deadline_wins_ready_provider_error() {
        struct AdvancingErrorStore {
            now: Arc<Mutex<MonotonicInstant>>,
            terminal: MonotonicInstant,
        }

        #[async_trait(?Send)]
        impl SecretStore for AdvancingErrorStore {
            async fn get_bytes(
                &self,
                _store_name: &str,
                _key: &str,
            ) -> Result<Option<Bytes>, SecretError> {
                *self.now.lock().expect("clock lock") = self.terminal;
                Err(SecretError::Unavailable)
            }

            ready_secret_store_bounded_read!();
        }

        let start = MonotonicInstant::now();
        let terminal = start
            .checked_add(Duration::from_secs(1))
            .expect("terminal instant");
        let now = Arc::new(Mutex::new(start));
        let clock_now = Arc::clone(&now);
        let clock = MonotonicClock::new(move || *clock_now.lock().expect("clock lock"));
        let handle = SecretHandle::new(Arc::new(AdvancingErrorStore { now, terminal }));

        let error = block_on(handle.get_bytes_bounded(
            "signing-keys",
            "current",
            &clock,
            Deadline::at_instant(terminal),
            6,
            6,
        ))
        .expect_err("equality expiry must beat a ready provider error");

        assert!(matches!(error, SecretError::DeadlineExceeded));
    }

    #[test]
    fn finish_bounded_secret_read_applies_deadline_before_result_and_caps() {
        let terminal = MonotonicInstant::now();
        let clock = MonotonicClock::new(move || terminal);
        let expired = Deadline::at_instant(terminal);
        let live = Deadline::at_instant(
            terminal
                .checked_add(Duration::from_secs(1))
                .expect("live deadline"),
        );
        let value = || Ok(Some(Bytes::from_static(b"abc123")));

        for result in [value(), Err(SecretError::Unavailable)] {
            let error = finish_bounded_secret_read(result, &clock, expired, 6, 6)
                .expect_err("equality expiry wins");
            assert!(matches!(error, SecretError::DeadlineExceeded));
        }
        let live_error =
            finish_bounded_secret_read(Err(SecretError::Unavailable), &clock, live, 6, 6)
                .expect_err("live provider error");
        assert!(matches!(live_error, SecretError::Unavailable));
        for (max_backend_bytes, max_value_bytes) in [(5, 6), (6, 5)] {
            let error = finish_bounded_secret_read(
                value(),
                &clock,
                live,
                max_backend_bytes,
                max_value_bytes,
            )
            .expect_err("either cap rejects");
            assert!(matches!(error, SecretError::ValueTooLarge));
        }
        let exact = finish_bounded_secret_read(value(), &clock, live, 6, 6).expect("exact caps");
        assert_eq!(exact.backend_bytes, 6);
        assert_eq!(exact.value, Some(Bytes::from_static(b"abc123")));
        let missing = finish_bounded_secret_read(Ok(None), &clock, live, 0, 0).expect("missing");
        assert_eq!(missing.backend_bytes, 0);
        assert_eq!(missing.value, None);
    }

    #[test]
    fn provider_handle_require_bytes_errors_for_missing() {
        let handle = provider_handle_with(&[]);
        block_on(async {
            let err = handle.require_bytes("store", "missing").await.unwrap_err();
            assert!(matches!(err, SecretError::NotFound { .. }));
        });
    }

    #[test]
    fn provider_handle_require_str_returns_value() {
        let handle = provider_handle_with(&[("api-keys/prod", "secret_val")]);
        block_on(async {
            let val = handle.require_str("api-keys", "prod").await.unwrap();
            assert_eq!(val, "secret_val");
        });
    }

    #[test]
    fn provider_handle_validates_control_chars_in_key() {
        let handle = provider_handle_with(&[]);
        block_on(async {
            let err = handle.get_bytes("store", "bad\x00key").await.unwrap_err();
            assert!(matches!(err, SecretError::Validation(_)));
        });
    }

    #[test]
    fn provider_handle_validates_control_chars_in_store_name() {
        let handle = provider_handle_with(&[]);
        block_on(async {
            let err = handle.get_bytes("bad\x00store", "key").await.unwrap_err();
            assert!(matches!(err, SecretError::Validation(_)));
        });
    }

    #[test]
    fn provider_handle_validates_empty_key() {
        let handle = provider_handle_with(&[]);
        block_on(async {
            let err = handle.get_bytes("store", "").await.unwrap_err();
            assert!(matches!(err, SecretError::Validation(_)));
        });
    }

    #[test]
    fn provider_handle_validates_empty_store_name() {
        let handle = provider_handle_with(&[]);
        block_on(async {
            let err = handle.get_bytes("", "key").await.unwrap_err();
            assert!(matches!(err, SecretError::Validation(_)));
        });
    }

    #[test]
    fn provider_handle_validates_oversized_name() {
        let handle = provider_handle_with(&[]);
        block_on(async {
            let name = "x".repeat(MAX_NAME_LEN + 1);
            let err = handle.get_bytes(&name, "key").await.unwrap_err();
            assert!(matches!(err, SecretError::Validation(_)));
        });
    }

    #[test]
    fn provider_in_memory_returns_none_for_missing_key() {
        let provider = InMemorySecretStore::new([("store/key", Bytes::from("hello"))]);
        block_on(async {
            let result = provider.get_bytes("store", "missing").await.unwrap();
            assert!(result.is_none());
        });
    }

    #[test]
    fn provider_in_memory_returns_none_for_wrong_store() {
        let provider = InMemorySecretStore::new([("store/key", Bytes::from("hello"))]);
        block_on(async {
            let result = provider.get_bytes("other", "key").await.unwrap();
            assert!(result.is_none());
        });
    }

    #[test]
    fn provider_in_memory_returns_value_for_existing_key() {
        let provider = InMemorySecretStore::new([("store/key", Bytes::from("hello"))]);
        block_on(async {
            let result = provider.get_bytes("store", "key").await.unwrap();
            assert_eq!(result, Some(Bytes::from("hello")));
        });
    }

    #[test]
    fn secret_error_not_found_does_not_leak_secret_name() {
        let err: EdgeError = SecretError::NotFound {
            name: "API_KEY".to_owned(),
        }
        .into();
        assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!err.message().contains("API_KEY"));
    }

    #[test]
    fn secret_error_validation_does_not_leak_details() {
        let err: EdgeError = SecretError::Validation("bad\x00name".to_owned()).into();
        assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!err.message().contains("bad"));
    }
}
