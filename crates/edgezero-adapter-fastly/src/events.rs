//! Application event submission to Fastly Compute named logging endpoints.

use edgezero_core::events::{EventBindingError, EventBindings, EventRegistry};

#[cfg(all(feature = "fastly", target_arch = "wasm32", target_env = "p1"))]
mod abi {
    #![allow(
        unsafe_code,
        reason = "Fastly SDK endpoint resolution panics on unrecognized host statuses"
    )]

    use fastly_shared::FastlyStatus;
    use fastly_sys::fastly_log;

    pub(super) fn open(endpoint: &str) -> (FastlyStatus, u32) {
        let mut handle = 0;
        // SAFETY: the endpoint bytes and writable output storage remain live for this
        // synchronous call. Only an OK status makes the returned handle usable.
        let status =
            unsafe { fastly_log::endpoint_get(endpoint.as_ptr(), endpoint.len(), &raw mut handle) };
        (status, handle)
    }

    pub(super) fn write(handle: u32, record: &[u8]) -> (FastlyStatus, usize) {
        let mut written = 0;
        // SAFETY: the caller checked the handle's callback scope; the input and writable
        // output storage remain live for this synchronous call.
        let status =
            unsafe { fastly_log::write(handle, record.as_ptr(), record.len(), &raw mut written) };
        (status, written)
    }
}

#[cfg(all(
    feature = "fastly",
    any(test, all(target_arch = "wasm32", target_env = "p1"))
))]
mod writer {
    use std::cmp::Ordering;
    use std::rc::Rc;

    use async_trait::async_trait;
    use edgezero_core::events::{
        EventBindings, EventCapabilities, EventError, EventRegistry, EventWriter,
    };
    use edgezero_core::{IndependentOutboundProgress, OutboundScope, OutboundScopeKind};
    use fastly_shared::FastlyStatus;

    struct FastlyWriter<F> {
        scope: OutboundScope,
        submit: F,
    }

    #[async_trait(?Send)]
    impl<F> EventWriter for FastlyWriter<F>
    where
        F: Fn(&[u8]) -> (FastlyStatus, usize),
    {
        #[inline]
        fn capabilities(&self) -> EventCapabilities {
            // The published 64 KB description does not establish the exact hostcall boundary.
            EventCapabilities::default()
        }

        #[inline]
        async fn write(&self, record: &str) -> Result<(), EventError> {
            self.scope
                .check()
                .map_err(|_closed| EventError::ScopeClosed)?;
            if record.as_bytes().contains(&b'\n') {
                return Err(EventError::UnrepresentableRecord);
            }
            let (status, written) = (self.submit)(record.as_bytes());
            match status {
                FastlyStatus::OK => match written.cmp(&record.len()) {
                    Ordering::Equal => Ok(()),
                    Ordering::Less => Err(EventError::ShortWrite {
                        expected: record.len(),
                        written,
                    }),
                    Ordering::Greater => Err(EventError::SubmissionFailed),
                },
                FastlyStatus::BUFLEN => Err(EventError::RecordTooLarge { limit: None }),
                FastlyStatus::BADF => Err(EventError::EndpointUnavailable),
                _ => Err(EventError::SubmissionFailed),
            }
        }
    }
    pub(super) fn registry(
        bindings: &EventBindings,
        open: impl Fn(&str) -> (FastlyStatus, u32) + Send + Sync + 'static,
        submit: impl Fn(u32, &[u8]) -> (FastlyStatus, usize) + Clone + Send + Sync + 'static,
    ) -> EventRegistry {
        let snapshot = bindings.clone();
        EventRegistry::new(move |name| {
            let endpoint = snapshot
                .destinations
                .get(name)
                .and_then(|destination| destination.fastly.as_ref())
                .ok_or(EventError::MissingBinding)?;
            // Fastly's callback owner is also the lifetime boundary of log endpoint handles.
            let scope = OutboundScope::capture(Rc::new(IndependentOutboundProgress));
            if scope.kind() != Some(OutboundScopeKind::Callback) {
                return Err(EventError::ScopeClosed);
            }
            scope.check().map_err(|_closed| EventError::ScopeClosed)?;
            let (status, handle) = open(&endpoint.endpoint);
            status
                .result()
                .map_err(|_status| EventError::ResolutionFailed)?;

            let submit_record = submit.clone();
            Ok(Box::new(FastlyWriter {
                scope,
                submit: move |record: &[u8]| submit_record(handle, record),
            }))
        })
    }
}

/// Build a registry from the application's current event bindings. Use
/// [`EventBindings::resolve_fastly`] first to validate each stream's selections.
///
/// This captures configuration, not endpoint handles. Insert a clone into
/// request extensions to expose it via `RequestContext::events`, or resolve a
/// writer directly inside an `EdgeZero` Fastly serving callback. Resolution and
/// writes are valid until that callback returns, including after dispatch.
/// Outside Compute the returned registry explicitly reports unsupported.
/// Opening a writer is not a check that the endpoint exists on the service.
///
/// # Errors
/// Rejects structurally invalid declarations even when no records will be written.
#[inline]
pub fn event_registry(bindings: &EventBindings) -> Result<EventRegistry, EventBindingError> {
    bindings.validate()?;
    #[cfg(all(feature = "fastly", target_arch = "wasm32", target_env = "p1"))]
    {
        Ok(writer::registry(bindings, abi::open, abi::write))
    }
    #[cfg(not(all(feature = "fastly", target_arch = "wasm32", target_env = "p1")))]
    {
        Ok(EventRegistry::default())
    }
}

#[cfg(test)]
#[cfg(feature = "fastly")]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use edgezero_core::events::testing::{UTF8_RECORDS, submit_utf8_records};
    use edgezero_core::events::{EventBindings, EventDestination, EventError, FastlyEventBinding};
    use fastly_shared::FastlyStatus;
    use futures::executor::block_on;

    use super::writer;
    use crate::lifecycle::with_callback;

    fn bindings(endpoint: &str) -> EventBindings {
        EventBindings {
            destinations: [(
                "warehouse".to_owned(),
                EventDestination {
                    fastly: Some(FastlyEventBinding {
                        endpoint: endpoint.to_owned(),
                    }),
                },
            )]
            .into(),
        }
    }

    #[test]
    fn writes_exact_bytes_once_and_recovers_after_host_failures() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let host_records = Arc::clone(&recorded);
        let replies = Arc::new(Mutex::new(VecDeque::new()));
        let host_replies = Arc::clone(&replies);
        let registry = writer::registry(
            &bindings("WarehouseSink"),
            |name| {
                assert_eq!(name, "WarehouseSink");
                (FastlyStatus::OK, 7)
            },
            move |handle, record| {
                assert_eq!(handle, 7);
                host_records
                    .lock()
                    .expect("test lock")
                    .push(record.to_vec());
                host_replies
                    .lock()
                    .expect("test lock")
                    .pop_front()
                    .unwrap_or((FastlyStatus::OK, record.len()))
            },
        );

        let writer = with_callback(|| {
            let writer = registry.writer("warehouse").expect("bound Fastly writer");
            assert_eq!(writer.capabilities().max_record_bytes, None);
            block_on(submit_utf8_records(writer.as_ref())).expect("shared records accepted");
            for (actual, expected) in recorded.lock().expect("test lock").iter().zip(UTF8_RECORDS) {
                assert_eq!(actual, expected.as_bytes());
            }
            assert_eq!(
                recorded.lock().expect("test lock").len(),
                UTF8_RECORDS.len()
            );

            for record in ["literal\nLF", "trailing LF\n"] {
                assert_eq!(
                    block_on(writer.write(record)),
                    Err(EventError::UnrepresentableRecord)
                );
            }
            assert_eq!(
                recorded.lock().expect("test lock").len(),
                UTF8_RECORDS.len()
            );
            for ((status, written), expected) in [
                (
                    (FastlyStatus::OK, 1),
                    EventError::ShortWrite {
                        expected: 4,
                        written: 1,
                    },
                ),
                ((FastlyStatus::OK, 5), EventError::SubmissionFailed),
                (
                    (FastlyStatus::BUFLEN, 4),
                    EventError::RecordTooLarge { limit: None },
                ),
                ((FastlyStatus::BADF, 4), EventError::EndpointUnavailable),
                ((FastlyStatus::UNSUPPORTED, 4), EventError::SubmissionFailed),
            ] {
                replies
                    .lock()
                    .expect("test lock")
                    .push_back((status, written));
                let before = recorded.lock().expect("test lock").len();
                assert_eq!(block_on(writer.write("\u{1f30d}")), Err(expected));
                let after = recorded.lock().expect("test lock");
                assert_eq!(after.len(), before + 1);
                assert_eq!(after.last().expect("one write"), "\u{1f30d}".as_bytes());
            }
            block_on(writer.write("another record")).expect("subsequent record independent");
            writer
        });

        let before = recorded.lock().expect("test lock").len();
        assert_eq!(
            block_on(writer.write("invalid after callback")),
            Err(EventError::ScopeClosed)
        );
        with_callback(|| {
            assert_eq!(
                block_on(writer.write("invalid in next callback")),
                Err(EventError::ScopeClosed)
            );
            let next = registry
                .writer("warehouse")
                .expect("fresh writer in next callback");
            block_on(next.write("valid in next callback")).expect("new callback may submit");
        });
        assert_eq!(recorded.lock().expect("test lock").len(), before + 1);
    }

    #[test]
    fn uses_utf8_byte_length_at_the_host_boundary() {
        let registry = writer::registry(
            &bindings("sink"),
            |_name| (FastlyStatus::OK, 1),
            |_handle, record| {
                // Inject a small host limit; this does not assert a real Fastly byte boundary.
                if record.len() <= 4 {
                    (FastlyStatus::OK, record.len())
                } else {
                    (FastlyStatus::BUFLEN, 0)
                }
            },
        );
        with_callback(|| {
            let writer = registry.writer("warehouse").expect("writer");
            assert_eq!(block_on(writer.write("\u{e9}x")), Ok(()));
            assert_eq!(block_on(writer.write("\u{e9}\u{e9}")), Ok(()));
            assert_eq!(
                block_on(writer.write("\u{e9}\u{e9}x")),
                Err(EventError::RecordTooLarge { limit: None })
            );
        });
    }

    #[test]
    fn distinguishes_missing_binding_scope_and_unexpected_open_status() {
        let registry = writer::registry(
            &bindings("sink"),
            |_name| (FastlyStatus::UNSUPPORTED, 1),
            |_handle, _record| panic!("failed resolution must not submit a record"),
        );
        assert!(matches!(
            registry.writer("warehouse"),
            Err(EventError::ScopeClosed)
        ));
        with_callback(|| {
            assert!(matches!(
                registry.writer("other"),
                Err(EventError::MissingBinding)
            ));
            assert!(matches!(
                registry.writer("warehouse"),
                Err(EventError::ResolutionFailed)
            ));
        });
    }
}
