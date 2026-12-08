//! Lazy, successful-only state retention for custom Fastly dispatch.
//!
//! Only application-owned state belongs here. Native request handles, bodies,
//! metadata, extensions, and pending work must remain local to each callback.

#[cfg(any(feature = "fastly", test))]
use crate::context::observation::Guard as ObservationGuard;
#[cfg(any(feature = "fastly", test))]
use crate::delivery::FastlyRequestDelivery;
#[cfg(feature = "fastly")]
use crate::logger::initialize_for_app;
#[cfg(any(feature = "fastly", test))]
use crate::outbound::scope;
#[cfg(feature = "fastly")]
use crate::request::send_assembly_error;
#[cfg(any(feature = "fastly", test))]
use edgezero_core::OutboundScopeOwner;
#[cfg(feature = "fastly")]
use edgezero_core::app::Hooks;
#[cfg(any(feature = "fastly", test))]
use edgezero_core::logging::ManagedLoggerError;
#[cfg(feature = "fastly")]
use fastly::http::serve::{HandlerResult, Serve, ServeSummary};
#[cfg(any(feature = "fastly", test))]
use std::io::{self, Write};

/// State owned by one invocation of a custom serving entry point.
///
/// A new sandbox can start at any request. Initialization must therefore be
/// repeatable; retaining state never guarantees its lifetime or persistence.
pub struct Sandbox<T> {
    initialization_attempts: u64,
    requests: u64,
    setup_complete: bool,
    state: Option<T>,
}

#[cfg(any(feature = "fastly", test))]
struct DeliveryResult<E>(Result<(), E>);

#[cfg(feature = "fastly")]
impl<E> HandlerResult for DeliveryResult<E> {
    type Error = E;

    fn send(self) -> Result<(), E> {
        self.0
    }
}

impl<T> Default for Sandbox<T> {
    #[inline]
    fn default() -> Self {
        Self {
            state: None,
            requests: 0,
            initialization_attempts: 0,
            setup_complete: false,
        }
    }
}

#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "group accessors before lifecycle operations"
)]
impl<T> Sandbox<T> {
    /// Successfully initialized application state, if any.
    #[inline]
    pub fn state(&self) -> Option<&T> {
        self.state.as_ref()
    }

    /// Attempted callbacks, including the current callback and early returns.
    #[inline]
    pub fn requests(&self) -> u64 {
        self.requests
    }

    /// Builder invocations, including failed attempts.
    #[inline]
    pub fn initialization_attempts(&self) -> u64 {
        self.initialization_attempts
    }

    /// Build only when empty; retain only success and return errors unchanged.
    ///
    /// An error can carry a request-local fallback router. The callback decides
    /// how to respond and whether to continue serving. A later call retries an
    /// unsuccessful build. Panics propagate normally.
    ///
    /// # Errors
    /// Returns the builder error unchanged without retaining it.
    #[inline]
    pub fn initialize<E, F>(&mut self, build: F) -> Result<(), E>
    where
        F: FnOnce() -> Result<T, E>,
    {
        if self.state.is_none() {
            self.initialization_attempts = self.initialization_attempts.saturating_add(1);
            self.state = Some(build()?);
        }
        Ok(())
    }

    /// Run setup until it succeeds, independently of application initialization.
    ///
    /// For example, install logging after its configuration becomes available.
    /// This guard belongs to this `Sandbox`, not the process. Callers must make
    /// failed setup safe to retry: partial side effects are not rolled back.
    ///
    /// # Errors
    /// Returns the setup error, leaving setup eligible for retry.
    #[inline]
    pub fn setup_once<E, F>(&mut self, setup: F) -> Result<(), E>
    where
        F: FnOnce() -> Result<(), E>,
    {
        if !self.setup_complete {
            setup()?;
            self.setup_complete = true;
        }
        Ok(())
    }

    #[cfg(any(feature = "fastly", test))]
    fn handle<Q, R, F>(&mut self, request: Q, handler: F) -> R
    where
        F: FnOnce(Q, &mut Self) -> R,
    {
        self.requests = self.requests.saturating_add(1);
        let scope = OutboundScopeOwner::callback();
        scope.with(|| {
            let _observation = ObservationGuard::enter();
            handler(request, self)
        })
    }
}

#[cfg(any(feature = "fastly", test))]
pub(crate) fn with_callback<R>(action: impl FnOnce() -> R) -> R {
    if scope::capture().is_managed() {
        action()
    } else {
        OutboundScopeOwner::callback().with(|| {
            let _observation = ObservationGuard::enter();
            action()
        })
    }
}

#[cfg(any(feature = "fastly", test))]
fn with_managed_logging<Q, E>(
    request: Q,
    initialize: impl FnOnce() -> Result<(), ManagedLoggerError>,
    reject: impl FnOnce(Q, ManagedLoggerError) -> FastlyRequestDelivery<()>,
    handler: impl FnOnce(Q) -> Result<(), E>,
) -> Result<(), E>
where
    E: From<ManagedLoggerError>,
{
    if let Err(error) = initialize() {
        let delivery = reject(request, error);
        let _diagnostic = write_logger_failure_diagnostic(error, &delivery, &mut io::stderr());
        return Err(error.into());
    }
    handler(request)
}

#[cfg(any(feature = "fastly", test))]
#[expect(
    clippy::use_debug,
    reason = "only fixed, payload-free category enums are formatted; no provider or request text"
)]
fn write_logger_failure_diagnostic(
    error: ManagedLoggerError,
    result: &FastlyRequestDelivery<()>,
    output: &mut impl Write,
) -> io::Result<()> {
    use crate::delivery::FastlyResponseCommitState;
    use edgezero_core::response_egress::{ResponseEgressBodyKind, ResponseEgressOutcome};

    match result {
        FastlyRequestDelivery::Detached(delivery)
        | FastlyRequestDelivery::Routed { delivery, .. } => {
            let report = delivery.report();
            if delivery.error().is_some()
                || delivery.commitment() != FastlyResponseCommitState::Committed
                || report.body_kind == ResponseEgressBodyKind::Fallback
                || report.fallback_disposition.is_some()
                || !matches!(
                    report.outcome,
                    ResponseEgressOutcome::Completed | ResponseEgressOutcome::HostHandoff
                )
            {
                writeln!(
                    output,
                    "edgezero managed logging rejection: setup={error:?} commitment={:?} outcome={:?} body={:?} fallback={:?} error={:?}",
                    delivery.commitment(),
                    report.outcome,
                    report.body_kind,
                    report.fallback_disposition,
                    delivery.error(),
                )?;
            }
            Ok(())
        }
        FastlyRequestDelivery::Aborted => writeln!(
            output,
            "edgezero managed logging rejection: setup={error:?} disposition=aborted"
        ),
        FastlyRequestDelivery::NoAttempt(_) => writeln!(
            output,
            "edgezero managed logging rejection: setup={error:?} disposition=no-attempt"
        ),
    }
}

#[cfg(feature = "fastly")]
fn reject_logging_failure(
    request: fastly::Request,
    error: ManagedLoggerError,
) -> FastlyRequestDelivery<()> {
    let clock = edgezero_core::MonotonicClock::default();
    let request_start = clock.now();
    send_assembly_error(
        request,
        edgezero_core::EdgeError::internal(error),
        request_start,
        clock,
    )
}

/// Serve custom callbacks with lazy retained state and the supplied SDK limits.
///
/// The callback controls initialization, dispatch, finalization and streaming.
/// The callback owns sending and returns only a terminal `Result<(), E>`. The
/// SDK records that result without sending a synthetic error response. Errors
/// terminate serving, including failures after commitment, without a second send.
/// Callback-owned batch drivers are released at callback exit, even if a batch is retained.
/// Batches created while polling a response body have an independent delivery lifetime.
///
/// SDK limits are upper bounds, not a guarantee of reuse. This function does not
/// enable reuse in existing entry points. `A` supplies the managed logging policy,
/// initialized before the callback unless `A::owns_logging()` is true. `E` must
/// accept its fixed typed setup error. Failed setup attempts one bounded, redacted 500
/// before returning that error unchanged; HEAD transmits no payload. The callback does
/// not run. A callback error, even a logger error, never causes an automatic response.
#[cfg(feature = "fastly")]
#[must_use = "inspect the serving summary or call into_result() to handle terminal errors"]
#[inline]
pub fn serve_custom<A, T, F, E>(serve: Serve, mut handler: F) -> ServeSummary<E>
where
    A: Hooks,
    E: From<ManagedLoggerError>,
    F: FnMut(fastly::Request, &mut Sandbox<T>) -> Result<(), E>,
{
    crate::init_fastly_abi();
    let mut sandbox = Sandbox::default();
    serve.run_with_context(
        |incoming, retained: &mut Sandbox<T>| {
            DeliveryResult(retained.handle(incoming, |request, context| {
                with_managed_logging(
                    request,
                    initialize_for_app::<A>,
                    reject_logging_failure,
                    |ready| handler(ready, context),
                )
            }))
        },
        &mut sandbox,
    )
}

/// Handle one request with fresh state, without entering the SDK serving loop.
///
/// Takes a request already received by the caller. Sending remains owned by the
/// callback; this function never asks the SDK to render an error. Use an ordinary `main`.
/// `A` supplies the same managed logging policy as standard serving. Install an
/// application-owned logger before entry when `A::owns_logging()` is true.
/// Callback exit releases its batch drivers without waiting for retained handles to drop.
///
/// # Errors
/// Failed managed setup attempts one bounded, redacted 500 and returns the original
/// logger error without invoking the callback. Returns callback errors unchanged
/// without another response attempt, including after commitment.
#[cfg(feature = "fastly")]
#[inline]
pub fn run_custom<A, T, E, F>(incoming: fastly::Request, handler: F) -> Result<(), E>
where
    A: Hooks,
    E: From<ManagedLoggerError>,
    F: FnOnce(fastly::Request, &mut Sandbox<T>) -> Result<(), E>,
{
    crate::init_fastly_abi();
    Sandbox::default().handle(incoming, |request, context| {
        with_managed_logging(
            request,
            initialize_for_app::<A>,
            reject_logging_failure,
            |ready| handler(ready, context),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{DeliveryResult, Sandbox};
    use crate::delivery::{
        DeliveryError, FastlyRequestDelivery, FastlyResponseCommitState, FastlyResponseDelivery,
    };
    #[cfg(feature = "fastly")]
    use crate::outbound::native_time;
    use crate::outbound::scope::bind_batch;
    use crate::outbound::testing;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use edgezero_core::logging::ManagedLoggerError;
    use edgezero_core::{EdgeError, OutboundBatch, OutboundBatchDriverEvent};
    // Exercise the Fastly callback path without a Tokio runtime.
    use futures::executor::block_on;
    use futures_util::stream::poll_fn;
    use std::task::Poll;

    // Neither the retained value nor an error payload needs framework traits.
    struct App(u64);
    struct Fallback(&'static str);

    struct DriverOwner(Rc<Cell<usize>>);

    struct RequestData(Arc<AtomicUsize>);

    impl AsRef<[u8]> for RequestData {
        fn as_ref(&self) -> &[u8] {
            b"buffered"
        }
    }

    #[expect(clippy::missing_trait_methods, reason = "Drop::pin_drop is unstable")]
    impl Drop for RequestData {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[expect(clippy::missing_trait_methods, reason = "Drop::pin_drop is unstable")]
    impl Drop for DriverOwner {
        fn drop(&mut self) {
            self.0.set(self.0.get().saturating_add(1));
        }
    }

    fn logger_rejection_delivery(
        commitment: FastlyResponseCommitState,
        error: Option<DeliveryError>,
        fallback: bool,
    ) -> FastlyRequestDelivery<()> {
        use edgezero_core::response_egress::{
            ResponseEgressBodyKind, ResponseEgressFallbackDisposition,
            ResponseEgressFramingFailures, ResponseEgressOutcome, ResponseEgressReport,
        };
        let report = ResponseEgressReport {
            body_kind: if fallback {
                ResponseEgressBodyKind::Fallback
            } else {
                ResponseEgressBodyKind::Application
            },
            bytes_written: 0,
            elapsed: Duration::ZERO,
            fallback_disposition: fallback.then_some(ResponseEgressFallbackDisposition::Completed),
            framing_failures: ResponseEgressFramingFailures::default(),
            outcome: if fallback {
                ResponseEgressOutcome::ConversionError
            } else {
                ResponseEgressOutcome::HostHandoff
            },
            request_start: edgezero_core::MonotonicInstant::now(),
            route: None,
            source_failure: None,
        };
        FastlyRequestDelivery::Detached(FastlyResponseDelivery::new(
            commitment,
            report,
            error.map_or(Ok(()), Err),
        ))
    }

    #[test]
    fn managed_logging_setup_failure_rejects_once_without_calling_callback() {
        struct RequestDrop(Rc<Cell<usize>>);
        #[expect(clippy::missing_trait_methods, reason = "Drop::pin_drop is unstable")]
        impl Drop for RequestDrop {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        for error in [
            ManagedLoggerError::AlreadyInstalled,
            ManagedLoggerError::ConfigurationChanged,
            ManagedLoggerError::ConfigurationUnavailable,
            ManagedLoggerError::InvalidConfiguration,
            ManagedLoggerError::UnsupportedTarget,
        ] {
            let rejected = Cell::new(0_usize);
            let dropped = Rc::new(Cell::new(0));
            let result: Result<(), ManagedLoggerError> = super::with_managed_logging(
                RequestDrop(Rc::clone(&dropped)),
                || Err(error),
                |request, original| {
                    assert_eq!(original, error);
                    rejected.set(rejected.get() + 1);
                    drop(request);
                    logger_rejection_delivery(FastlyResponseCommitState::Committed, None, false)
                },
                |_| panic!("callback must not run after failed setup"),
            );
            assert_eq!(result, Err(error));
            assert_eq!(rejected.get(), 1);
            assert_eq!(dropped.get(), 1);
        }
    }

    #[test]
    fn managed_logging_does_not_reinterpret_callback_logger_errors() {
        for result in [Ok(()), Err(ManagedLoggerError::AlreadyInstalled)] {
            let called = Cell::new(0_usize);
            let actual = super::with_managed_logging(
                (),
                || Ok(()),
                |(), _| panic!("callback results must not send automatic errors"),
                |()| {
                    called.set(called.get() + 1);
                    result
                },
            );
            assert_eq!(actual, result);
            assert_eq!(called.get(), 1);
        }
    }

    #[test]
    fn managed_logging_delivery_failure_keeps_original_error_without_retry() {
        for commitment in [
            FastlyResponseCommitState::NotCommitted,
            FastlyResponseCommitState::Unknown,
            FastlyResponseCommitState::Committed,
        ] {
            for failure in [
                DeliveryError::Conversion,
                DeliveryError::Deadline,
                DeliveryError::Source,
                DeliveryError::Transport,
            ] {
                let rejected = Cell::new(0_usize);
                let result: Result<(), ManagedLoggerError> = super::with_managed_logging(
                    (),
                    || Err(ManagedLoggerError::ConfigurationUnavailable),
                    |(), _| {
                        rejected.set(rejected.get() + 1);
                        logger_rejection_delivery(commitment, Some(failure), false)
                    },
                    |()| panic!("no callback after failed setup"),
                );
                assert_eq!(result, Err(ManagedLoggerError::ConfigurationUnavailable));
                assert_eq!(rejected.get(), 1);
            }
        }
    }

    #[test]
    fn managed_logging_delivery_diagnostic_includes_degraded_fallback_without_payloads() {
        for (commitment, label) in [
            (FastlyResponseCommitState::Committed, "Committed"),
            (FastlyResponseCommitState::NotCommitted, "NotCommitted"),
            (FastlyResponseCommitState::Unknown, "Unknown"),
        ] {
            for (error, fallback) in [
                (None, false),
                (Some(DeliveryError::Transport), false),
                (None, true),
                (Some(DeliveryError::Source), true),
            ] {
                let delivery = logger_rejection_delivery(commitment, error, fallback);
                let mut bytes = Vec::new();
                super::write_logger_failure_diagnostic(
                    ManagedLoggerError::AlreadyInstalled,
                    &delivery,
                    &mut bytes,
                )
                .unwrap();
                let expected = commitment != FastlyResponseCommitState::Committed
                    || error.is_some()
                    || fallback;
                assert_eq!(!bytes.is_empty(), expected);
                assert!(bytes.len() < 512, "diagnostic must remain bounded");
                if expected {
                    let text = String::from_utf8(bytes).unwrap();
                    assert!(text.contains("AlreadyInstalled"));
                    assert!(text.contains(label));
                    assert!(text.contains(if fallback {
                        "ConversionError"
                    } else {
                        "HostHandoff"
                    }));
                    if error.is_some() {
                        assert!(text.contains(if fallback { "Source" } else { "Transport" }));
                    }
                }
            }
        }
        let mut unavailable: &mut [u8] = &mut [];
        let delivery = logger_rejection_delivery(
            FastlyResponseCommitState::Unknown,
            Some(DeliveryError::Transport),
            false,
        );
        assert!(
            super::write_logger_failure_diagnostic(
                ManagedLoggerError::AlreadyInstalled,
                &delivery,
                &mut unavailable
            )
            .is_err()
        );
    }

    fn pending_batch(released: Rc<Cell<usize>>) -> OutboundBatch {
        let owner = DriverOwner(released);
        let source = poll_fn(move |_cx| {
            let _keep_owner = &owner;
            Poll::<Option<OutboundBatchDriverEvent>>::Pending
        });
        let context = testing::batch_context(1);
        let driver = bind_batch(context.scope(), source);
        OutboundBatch::from_driver(context, driver, testing::owner())
    }

    #[test]
    fn nested_callbacks_restore_separate_registration_observations() {
        use crate::context::{FastlyOutboundObservation, observation};

        let mut sandbox = Sandbox::<()>::default();
        let outer = sandbox.handle((), |(), _| {
            let record = observation::current().unwrap();
            record.configuration("outer".into());
            let outer = FastlyOutboundObservation::current().unwrap();
            let inner = Sandbox::<()>::default().handle((), |(), _| {
                let inner_record = observation::current().unwrap();
                inner_record.configuration("inner-one".into());
                inner_record.configuration("inner-two".into());
                FastlyOutboundObservation::current().unwrap()
            });
            assert_eq!(inner.snapshot().configuration_count(), 2);
            assert_eq!(outer.snapshot().configuration_count(), 1);
            record.configuration("post-inner".into());
            assert_eq!(
                FastlyOutboundObservation::current().unwrap().snapshot(),
                outer.snapshot()
            );
            assert_eq!(inner.snapshot().configuration_count(), 2);
            outer
        });
        assert_eq!(outer.snapshot().configuration_count(), 2);
        sandbox.handle((), |(), _| {
            assert_eq!(
                FastlyOutboundObservation::current()
                    .unwrap()
                    .snapshot()
                    .configuration_count(),
                0
            );
        });
        assert!(FastlyOutboundObservation::current().is_none());
    }

    #[test]
    fn callback_scope_exit_releases_retained_exchange() {
        let mut sandbox = Sandbox::<()>::default();
        for failed in [false, true] {
            let released = Rc::new(Cell::new(0));
            let saved = Rc::new(RefCell::new(None));
            let result = sandbox.handle((), |(), _| {
                *saved.borrow_mut() = Some(pending_batch(Rc::clone(&released)));
                assert_eq!(released.get(), 0);
                if failed {
                    Err("original callback error")
                } else {
                    Ok(())
                }
            });
            assert_eq!(result.is_err(), failed);
            if failed {
                assert_eq!(result, Err("original callback error"));
            }
            assert_eq!(released.get(), 1);
            let batch = saved.borrow_mut().take().expect("retained batch");
            assert!(matches!(
                block_on(batch.collect()).unwrap_err().error(),
                EdgeError::Internal { .. }
            ));
            assert_eq!(released.get(), 1);
        }
        assert_eq!(sandbox.requests(), 2);
    }

    #[cfg(panic = "unwind")]
    #[test]
    fn callback_unwind_releases_retained_exchange() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let released = Rc::new(Cell::new(0));
        let saved = Rc::new(RefCell::new(None));
        let mut sandbox = Sandbox::<()>::default();
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                sandbox.handle((), |(), _| {
                    *saved.borrow_mut() = Some(pending_batch(Rc::clone(&released)));
                    panic!("original callback panic");
                });
            }))
            .is_err()
        );
        assert_eq!(released.get(), 1);
        let batch = saved.borrow_mut().take().expect("retained batch");
        assert!(matches!(
            block_on(batch.collect()).unwrap_err().error(),
            EdgeError::Internal { .. }
        ));
        assert_eq!(released.get(), 1);
    }

    #[test]
    fn callback_scope_exit_releases_unpolled_send_and_begin_before_cross_scope_polling() {
        #[cfg(feature = "fastly")]
        use crate::outbound::FastlyOutboundClient;
        use bytes::Bytes;
        #[cfg(feature = "fastly")]
        use edgezero_core::HttpClient;
        use edgezero_core::{
            Body, MonotonicClock, OutboundFuture, OutboundRequest, OutboundScopeOwner, OutboundTime,
        };

        let time = OutboundTime::new(MonotonicClock::default(), |_, _| {
            panic!("closed unpolled roots must not register timers")
        });
        #[cfg(feature = "fastly")]
        let client = HttpClient::with_client(FastlyOutboundClient::with_time(time));
        #[cfg(not(feature = "fastly"))]
        let client = testing::client(time);
        let mut sandbox = Sandbox::<()>::default();
        for begun in [false, true] {
            for failed in [false, true] {
                let released = Arc::new(AtomicUsize::new(0));
                let reads = Rc::new(Cell::new(0_usize));
                let source_reads = Rc::clone(&reads);
                let owner = RequestData(Arc::clone(&released));
                let payload = if begun {
                    Body::from(Bytes::from_owner(owner))
                } else {
                    Body::from_stream(poll_fn(move |_cx| {
                        let _owner = &owner;
                        source_reads.set(source_reads.get().saturating_add(1));
                        Poll::Pending
                    }))
                };
                let request = OutboundRequest::post("http://127.0.0.1:9/unpolled-root")
                    .unwrap()
                    .body(payload);
                let mut retained = None;
                let result = sandbox.handle((), |(), _| {
                    let future: OutboundFuture<()> = if begun {
                        let pending = client.begin(request);
                        Box::pin(async move { pending.await.map(drop) })
                    } else {
                        let send = client.send(request);
                        Box::pin(async move { send.await.map(drop) })
                    };
                    retained = Some(future);
                    assert_eq!(
                        released.load(Ordering::SeqCst),
                        0,
                        "valid invocation retains its data before callback exit"
                    );
                    if failed {
                        Err("original callback error")
                    } else {
                        Ok(())
                    }
                });
                assert_eq!(result.is_err(), failed);
                assert_eq!(
                    released.load(Ordering::SeqCst),
                    1,
                    "callback exit revokes unpolled request data"
                );
                assert_eq!(reads.get(), 0);
                let later = OutboundScopeOwner::callback();
                let body = later.with(OutboundScopeOwner::response_body);
                let error = body
                    .with(|| block_on(retained.take().unwrap()))
                    .unwrap_err();
                assert!(
                    matches!(error, EdgeError::Internal { .. }),
                    "original callback closure must stay typed Internal: {error:?}"
                );
                assert_eq!(released.load(Ordering::SeqCst), 1);
                assert_eq!(reads.get(), 0);
            }
        }
        assert_eq!(sandbox.requests(), 4);
    }

    #[cfg(feature = "fastly")]
    #[test]
    fn retained_client_resolves_fresh_callback_scope() {
        use crate::outbound::FastlyOutboundClient;
        use edgezero_core::{Body, Deadline, OutboundBatchNext, OutboundRequest};
        use futures::stream::pending;
        use std::time::Duration;

        let client = edgezero_core::HttpClient::with_client(FastlyOutboundClient::new());
        let mut sandbox = Sandbox::<()>::default();
        let mut previous = None;
        for _ in 0_u8..2 {
            let batch = sandbox.handle((), |(), _| {
                if let Some(stale) = previous.take() {
                    let error = block_on(OutboundBatch::collect(stale)).unwrap_err();
                    assert!(matches!(error.error(), EdgeError::Internal { .. }));
                }
                let request = OutboundRequest::get("https://example.com")
                    .unwrap()
                    .stream_response();
                let mut batch = client
                    .start_batch_until(vec![request], Deadline::after(Duration::from_secs(1)));
                let OutboundBatchNext::Item(_) = block_on(batch.next()).unwrap() else {
                    panic!("fresh scope");
                };
                drop(batch);
                // A never-ready upload keeps this batch pending without depending on host I/O.
                client.start_batch_until(
                    vec![
                        OutboundRequest::post("http://127.0.0.1:9/callback-scope")
                            .unwrap()
                            .body(Body::from_stream(pending())),
                    ],
                    Deadline::after(Duration::from_secs(1)),
                )
            });
            previous = Some(batch);
        }
        let failure = block_on(previous.unwrap().collect()).unwrap_err();
        assert!(matches!(failure.error(), EdgeError::Internal { .. }));
        assert_eq!(sandbox.requests(), 2);
    }

    #[cfg(feature = "fastly")]
    #[test]
    fn callback_scope_exit_releases_retained_batch_driver() {
        use crate::outbound::FastlyOutboundClient;
        use edgezero_core::OutboundRequest;
        use edgezero_core::{Deadline, MonotonicClock, MonotonicInstant};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        struct ClockOwner(Arc<AtomicUsize>);

        #[expect(clippy::missing_trait_methods, reason = "Drop::pin_drop is unstable")]
        impl Drop for ClockOwner {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let released = Arc::new(AtomicUsize::new(0));
        let owner = ClockOwner(Arc::clone(&released));
        let now = MonotonicInstant::now();
        let clock = MonotonicClock::new(move || {
            let _keep_owner = &owner;
            now
        });
        let mut sandbox = Sandbox::<()>::default();
        let batch = sandbox.handle((), move |(), _| {
            let client = edgezero_core::HttpClient::with_client(FastlyOutboundClient::with_time(
                native_time(clock),
            ));
            let request = OutboundRequest::post("http://127.0.0.1:9/callback-release")
                .unwrap()
                .body("pending");
            client.start_batch_until(vec![request], Deadline::after(Duration::from_secs(1)))
        });

        assert_eq!(
            released.load(Ordering::SeqCst),
            0,
            "the opaque batch context retains its clock metadata"
        );
        let failure = block_on(batch.collect()).expect_err("closed callback scope");
        assert!(matches!(failure.error(), EdgeError::Internal { .. }));
        assert_eq!(released.load(Ordering::SeqCst), 1, "release exactly once");
    }

    #[test]
    fn owned_delivery_retains_terminal_error_without_synthetic_send() {
        let result = DeliveryResult(Err::<(), _>("post-commit error"));
        assert_eq!(result.0, Err("post-commit error"));
    }

    #[cfg(feature = "fastly")]
    #[test]
    fn sdk_delivery_result_returns_terminal_error_without_synthetic_send() {
        use fastly::http::serve::HandlerResult as _;

        assert_eq!(
            DeliveryResult(Err::<(), _>("post-commit error")).send(),
            Err("post-commit error")
        );
        assert_eq!(DeliveryResult(Ok::<(), &str>(())).send(), Ok(()));
    }

    #[test]
    fn early_return_counts_request_without_setup_or_build() {
        let mut sandbox = Sandbox::<App>::default();
        sandbox.handle("health", |request, state| {
            assert_eq!(request, "health");
            assert_eq!(state.requests(), 1);
            assert_eq!(state.initialization_attempts(), 0);
            assert!(state.state().is_none());
            assert!(!state.setup_complete);
        });
    }

    #[test]
    fn failed_build_returns_payload_then_success_is_retained() {
        let mut sandbox = Sandbox::<App>::default();
        sandbox.handle("first", |_, state| {
            assert!(state.setup_once(|| Ok::<_, ()>(())).is_ok());
            let result = state.initialize(|| Err(Fallback("current request only")));
            assert!(matches!(result, Err(Fallback("current request only"))));
            assert!(state.state().is_none());
            assert_eq!(state.initialization_attempts(), 1);
        });
        for ordinal in 2..=4 {
            sandbox.handle(ordinal, |request, state| {
                assert!(
                    state
                        .setup_once::<(), _>(|| panic!("setup repeated"))
                        .is_ok()
                );
                assert!(
                    state
                        .initialize::<(), _>(|| {
                            assert_eq!(request, 2, "successful initialization repeated");
                            Ok(App(request))
                        })
                        .is_ok()
                );
                assert_eq!(state.state().unwrap().0, 2);
                assert_eq!(state.requests(), request);
                assert_eq!(state.initialization_attempts(), 2);
            });
        }
        let fresh = Sandbox::<App>::default();
        assert!(fresh.state().is_none());
        assert_eq!(fresh.requests(), 0);
        assert_eq!(fresh.initialization_attempts(), 0);
    }

    #[test]
    fn failed_app_assembly_retries_without_retaining_partial_state() {
        use edgezero_core::EdgeError;
        use edgezero_core::app::{App as AssembledApp, Hooks};
        use edgezero_core::router::RouterService;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        static BUILDS: AtomicUsize = AtomicUsize::new(0);
        static CONFIGURES: AtomicUsize = AtomicUsize::new(0);
        static DROPS: AtomicUsize = AtomicUsize::new(0);
        struct StateProbe;
        struct RetryHooks;

        #[expect(clippy::missing_trait_methods, reason = "Drop::pin_drop is unstable")]
        impl Drop for StateProbe {
            fn drop(&mut self) {
                DROPS.fetch_add(1, Ordering::SeqCst);
            }
        }

        #[expect(
            clippy::missing_trait_methods,
            reason = "tests route and configure failure retention"
        )]
        impl Hooks for RetryHooks {
            fn configure(app: &mut AssembledApp) -> Result<(), EdgeError> {
                if app.state::<Arc<StateProbe>>().is_none() {
                    return Err(EdgeError::service_unavailable("registered state missing"));
                }
                if CONFIGURES.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(EdgeError::service_unavailable("configuration unavailable"));
                }
                Ok(())
            }

            fn routes() -> Result<RouterService, EdgeError> {
                if BUILDS.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(EdgeError::service_unavailable("routes unavailable"));
                }
                Ok(RouterService::builder()
                    .with_state(Arc::new(StateProbe))
                    .build())
            }
        }

        let mut sandbox = Sandbox::<AssembledApp>::default();
        for (attempt, message) in [(1, "routes unavailable"), (2, "configuration unavailable")] {
            let error = sandbox
                .initialize(|| AssembledApp::build::<RetryHooks>(crate::FASTLY_PLATFORM))
                .unwrap_err();
            assert_eq!(error.message(), message);
            assert!(sandbox.state().is_none());
            assert_eq!(sandbox.initialization_attempts(), attempt);
        }
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        sandbox
            .initialize(|| AssembledApp::build::<RetryHooks>(crate::FASTLY_PLATFORM))
            .unwrap();
        let retained = Arc::clone(sandbox.state().unwrap().state::<Arc<StateProbe>>().unwrap());
        sandbox
            .initialize::<EdgeError, _>(|| panic!("successful app must not be rebuilt"))
            .unwrap();
        assert_eq!(sandbox.initialization_attempts(), 3);
        assert_eq!(BUILDS.load(Ordering::SeqCst), 3);
        assert_eq!(CONFIGURES.load(Ordering::SeqCst), 2);
        assert!(Arc::ptr_eq(
            &retained,
            sandbox.state().unwrap().state::<Arc<StateProbe>>().unwrap()
        ));
        drop(retained);
        drop(sandbox);
        assert_eq!(DROPS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn failed_setup_can_retry_without_initializing_the_app() {
        let mut sandbox = Sandbox::<App>::default();
        assert_eq!(sandbox.setup_once(|| Err("not ready")), Err("not ready"));
        assert!(!sandbox.setup_complete);
        assert!(sandbox.setup_once(|| Ok::<_, ()>(())).is_ok());
        assert!(
            sandbox
                .setup_once::<(), _>(|| panic!("setup repeated"))
                .is_ok()
        );
        assert_eq!(sandbox.initialization_attempts(), 0);
        assert_eq!(sandbox.requests(), 0);
    }
}
