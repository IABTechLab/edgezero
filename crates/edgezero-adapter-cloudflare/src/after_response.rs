//! Request-local after-response release and bounded Workers tasks.

#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
mod platform {
    use super::{AssertUnwindSafe, Gate, LocalBoxFuture, ReleaseGuard, oneshot, run_bounded};
    use std::sync::Arc;
    use std::time::Duration;

    use edgezero_core::after_response::{AfterResponseHandle, AfterResponseScheduler};
    use edgezero_core::error::EdgeError;
    use edgezero_core::time::MonotonicClock;
    use worker::Context;
    use worker::wasm_bindgen::JsValue;
    use worker::wasm_bindgen_futures::future_to_promise;
    use worker::worker_sys::Context as JsContext;

    use crate::outbound::{native_time, yield_to_host};

    struct Scheduler {
        context: Arc<Context>,
        gate: Arc<Gate>,
    }

    /// A `waitUntil` registration the host accepted, waiting for the task it keeps alive.
    pub(crate) struct WaitUntilSlot(oneshot::Sender<LocalBoxFuture<'static, ()>>);

    impl WaitUntilSlot {
        pub(crate) fn start(self, task: LocalBoxFuture<'static, ()>) {
            let _unreceived = self.0.send(task);
        }
    }

    impl AfterResponseScheduler for Scheduler {
        fn schedule(
            &self,
            budget: Duration,
            task: LocalBoxFuture<'static, ()>,
        ) -> Result<(), EdgeError> {
            self.gate.check_current()?;
            let released = self.gate.register()?;
            let slot = reserve_wait_until(&self.context).map_err(|error| {
                log::warn!("Workers waitUntil rejected an after-response task: {error:?}");
                EdgeError::internal(anyhow::anyhow!(
                    "Workers waitUntil rejected the after-response task"
                ))
            })?;
            let clock = self.gate.clock.clone();
            slot.start(Box::pin(async move {
                let Ok(released_at) = released.await else {
                    return;
                };
                if let Err(error) = yield_to_host().await {
                    log::warn!(
                        "after-response task host handoff failed; the task was cancelled: {error}"
                    );
                    return;
                }
                run_bounded(task, budget, released_at, native_time(clock)).await;
            }));
            Ok(())
        }
    }

    pub(crate) fn arm(
        context: Arc<Context>,
        clock: MonotonicClock,
    ) -> (AfterResponseHandle, ReleaseGuard) {
        let release = ReleaseGuard::new(clock);
        let handle = AfterResponseHandle::new(Scheduler {
            context,
            gate: Arc::clone(&release.0),
        });
        (handle, release)
    }

    /// Registers a promise through the raw `waitUntil` that runs the task later passed to
    /// [`WaitUntilSlot::start`].
    ///
    /// `worker::Context::wait_until` re-enters the caller's Workers Observability span on every
    /// poll, which imports `tracing` from `cloudflare:workers`. That module exists only in
    /// workerd, so the import would keep the adapter's wasm-bindgen tests (run under Node and
    /// headless Chrome) from loading. Tasks scheduled here are polled under whatever span the
    /// executor's microtask carries.
    ///
    /// `future_to_promise` spawns its future before `waitUntil` runs, so the promise holds only
    /// the receiving end. When the host rejects the registration, the slot is dropped, the
    /// promise settles, and no task reaches the executor.
    pub(crate) fn reserve_wait_until(context: &Context) -> Result<WaitUntilSlot, JsValue> {
        let (sender, receiver) = oneshot::channel::<LocalBoxFuture<'static, ()>>();
        let promise = future_to_promise(AssertUnwindSafe(async move {
            if let Ok(task) = receiver.await {
                task.await;
            }
            Ok(JsValue::UNDEFINED)
        }));
        let raw: &JsContext = context.as_ref();
        raw.wait_until(&promise)?;
        Ok(WaitUntilSlot(sender))
    }
}

#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub(crate) use platform::{WaitUntilSlot, arm, reserve_wait_until};

use std::cell::RefCell;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use edgezero_core::error::EdgeError;
use edgezero_core::outbound::{OutboundScopeOwner, OutboundTime};
use edgezero_core::time::{Deadline, MonotonicClock, MonotonicInstant};
use futures::channel::oneshot;
use futures_util::future::{Either, FutureExt as _, LocalBoxFuture, poll_fn, select};

const REGISTRATION_ERROR: &str =
    "after-response tasks can only be registered by their own request while it is handled";

std::thread_local! {
    static ACTIVE_DISPATCH: RefCell<Option<Weak<Gate>>> = const { RefCell::new(None) };
}

struct Gate {
    clock: MonotonicClock,
    waiters: Mutex<Option<Vec<oneshot::Sender<MonotonicInstant>>>>,
}

impl Gate {
    fn check_current(self: &Arc<Self>) -> Result<(), EdgeError> {
        if ACTIVE_DISPATCH.with(|current| {
            current
                .borrow()
                .as_ref()
                .is_some_and(|active| Weak::ptr_eq(active, &Arc::downgrade(self)))
        }) {
            Ok(())
        } else {
            Err(EdgeError::internal(anyhow::anyhow!(REGISTRATION_ERROR)))
        }
    }

    fn close_and_release(&self) {
        let released_at = self.clock.now();
        let waiters = self
            .waiters
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        for sender in waiters.unwrap_or_default() {
            let _closed = sender.send(released_at);
        }
    }

    fn register(&self) -> Result<oneshot::Receiver<MonotonicInstant>, EdgeError> {
        let mut state = self.waiters.lock().unwrap_or_else(PoisonError::into_inner);
        let waiters = state
            .as_mut()
            .ok_or_else(|| EdgeError::internal(anyhow::anyhow!(REGISTRATION_ERROR)))?;
        let (sender, receiver) = oneshot::channel();
        waiters.push(sender);
        Ok(receiver)
    }
}

/// Sole release owner, retained through conversion and the terminal response pump.
pub(crate) struct ReleaseGuard(Arc<Gate>);

impl ReleaseGuard {
    pub(crate) fn identity(&self) -> DispatchIdentity {
        DispatchIdentity(Arc::downgrade(&self.0))
    }

    fn new(clock: MonotonicClock) -> Self {
        Self(Arc::new(Gate {
            clock,
            waiters: Mutex::new(Some(Vec::new())),
        }))
    }
}

impl Drop for ReleaseGuard {
    fn drop(&mut self) {
        self.0.close_and_release();
    }
}

/// Activates exactly one dispatch during a poll, including its response-body polls.
#[derive(Clone)]
pub(crate) struct DispatchIdentity(Weak<Gate>);

impl DispatchIdentity {
    pub(crate) async fn run<F>(&self, future: F) -> F::Output
    where
        F: Future,
    {
        let mut pinned = std::pin::pin!(future);
        poll_fn(|cx| {
            let _restore = RestoreDispatchIdentity(
                ACTIVE_DISPATCH.with(|current| current.replace(Some(Weak::clone(&self.0)))),
            );
            pinned.as_mut().poll(cx)
        })
        .await
    }
}

struct RestoreDispatchIdentity(Option<Weak<Gate>>);

impl Drop for RestoreDispatchIdentity {
    fn drop(&mut self) {
        ACTIVE_DISPATCH.with(|current| current.replace(self.0.take()));
    }
}

async fn run_bounded(
    task: LocalBoxFuture<'static, ()>,
    budget: Duration,
    released_at: MonotonicInstant,
    time: OutboundTime,
) {
    if time.clock().now() < released_at {
        log::warn!("after-response clock moved backwards; the task was cancelled");
        return;
    }
    let deadline = Deadline::at_instant(released_at.checked_add(budget).unwrap_or(released_at));
    let callback = OutboundScopeOwner::callback();
    let result = callback
        .run(
            AssertUnwindSafe(async move {
                match select(time.wait_until(deadline), task).await {
                    Either::Left((Ok(()), _task)) => {
                        log::warn!(
                            "after-response task exceeded its {budget:?} budget and was cancelled"
                        );
                    }
                    Either::Left((Err(error), _task)) => {
                        log::warn!(
                            "after-response task timer failed; the task was cancelled: {error}"
                        );
                    }
                    Either::Right(((), _timer)) => {}
                }
            })
            .catch_unwind(),
        )
        .await;
    if result.is_err() {
        log::error!("after-response task panicked");
    }
}

#[cfg(test)]
mod tests {
    #[cfg(all(test, feature = "cloudflare", target_arch = "wasm32"))]
    mod guest_tests {
        use super::super::arm;
        use crate::test_runtime::{NumericTimeoutGuard, recording_context, rejecting_context};
        use edgezero_core::time::{MonotonicClock, MonotonicInstant};
        use std::cell::Cell;
        use std::rc::Rc;
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        use wasm_bindgen_test::wasm_bindgen_test;
        use worker::js_sys::{Array, Promise};
        use worker::wasm_bindgen::JsValue;
        use worker::wasm_bindgen_futures::JsFuture;

        fn context() -> (Arc<worker::Context>, Array) {
            let (context, tasks) = recording_context();
            (Arc::new(context), tasks)
        }

        fn manual_clock() -> (MonotonicClock, Arc<Mutex<MonotonicInstant>>) {
            let now = Arc::new(Mutex::new(MonotonicClock::default().now()));
            let observed = Arc::clone(&now);
            let clock = MonotonicClock::new(move || *observed.lock().unwrap());
            (clock, now)
        }

        #[wasm_bindgen_test]
        async fn release_yields_to_host_before_first_user_poll() {
            let _timers = NumericTimeoutGuard::install();
            let (context, tasks) = context();
            let (handle, release) = arm(context, MonotonicClock::default());
            let polled = Rc::new(Cell::new(false));
            let observed = Rc::clone(&polled);
            release
                .identity()
                .run(async {
                    handle
                        .schedule(Duration::from_secs(1), async move {
                            observed.set(true);
                        })
                        .unwrap();
                })
                .await;
            drop(release);
            // Promise reactions, including native response handoff, precede the next host turn.
            for _ in 0..4_u8 {
                JsFuture::from(Promise::resolve(&JsValue::UNDEFINED))
                    .await
                    .unwrap();
            }
            assert!(
                !polled.get(),
                "user work must yield past response Promise reactions"
            );
            JsFuture::from(Promise::all(&tasks)).await.unwrap();
            assert!(polled.get(), "accepted work must still run");
        }

        #[wasm_bindgen_test]
        async fn failed_host_turn_drops_task_without_user_poll() {
            use worker::js_sys::Function;
            struct DropProbe(Rc<Cell<bool>>);
            impl Drop for DropProbe {
                fn drop(&mut self) {
                    self.0.set(true);
                }
            }
            use worker::wasm_bindgen::JsCast as _;
            let _timers = NumericTimeoutGuard::install();
            let (context, tasks) = context();
            let (handle, release) = arm(context, MonotonicClock::default());
            let dropped = Rc::new(Cell::new(false));
            let probe = DropProbe(Rc::clone(&dropped));
            let polled = Rc::new(Cell::new(false));
            let observed = Rc::clone(&polled);
            release
                .identity()
                .run(async {
                    handle
                        .schedule(Duration::from_secs(1), async move {
                            let _probe = probe;
                            observed.set(true);
                        })
                        .unwrap();
                })
                .await;
            let restore = Function::new_no_args(
                "const saved = globalThis.setTimeout; globalThis.setTimeout = undefined; return () => {globalThis.setTimeout = saved;};"
            ).call0(&JsValue::UNDEFINED).unwrap();
            drop(release);
            let completed = JsFuture::from(Promise::all(&tasks)).await;
            restore
                .unchecked_into::<Function>()
                .call0(&JsValue::UNDEFINED)
                .unwrap();
            completed.unwrap();
            assert!(
                !polled.get(),
                "host scheduling failure must cancel user work"
            );
            assert!(
                dropped.get(),
                "the cancelled future must release its captures"
            );
        }

        #[wasm_bindgen_test]
        async fn late_first_poll_does_not_renew_release_budget() {
            let _timers = NumericTimeoutGuard::install();
            let (context, tasks) = context();
            let (clock, now) = manual_clock();
            let start = clock.now();
            let (handle, release) = arm(context, clock);
            let polled = Rc::new(Cell::new(false));
            let observed = Rc::clone(&polled);
            release
                .identity()
                .run(async {
                    handle
                        .schedule(Duration::from_millis(5), async move {
                            observed.set(true);
                        })
                        .unwrap();
                })
                .await;
            drop(release);
            *now.lock().unwrap() = start.checked_add(Duration::from_secs(1)).unwrap();
            JsFuture::from(Promise::all(&tasks)).await.unwrap();
            assert!(
                !polled.get(),
                "an expired task must be dropped without its first poll"
            );
        }

        #[wasm_bindgen_test]
        async fn slow_sibling_cannot_renew_another_tasks_budget() {
            let _timers = NumericTimeoutGuard::install();
            let (context, tasks) = context();
            let (clock, now) = manual_clock();
            let start = clock.now();
            let (handle, release) = arm(context, clock);
            let expired_polled = Rc::new(Cell::new(false));
            let valid_polled = Rc::new(Cell::new(false));
            release
                .identity()
                .run(async {
                    let advanced = Arc::clone(&now);
                    handle
                        .schedule(Duration::from_secs(1), async move {
                            *advanced.lock().unwrap() =
                                start.checked_add(Duration::from_millis(200)).unwrap();
                        })
                        .unwrap();
                    let expired = Rc::clone(&expired_polled);
                    handle
                        .schedule(Duration::from_millis(5), async move {
                            expired.set(true);
                        })
                        .unwrap();
                    let valid = Rc::clone(&valid_polled);
                    handle
                        .schedule(Duration::from_secs(1), async move {
                            valid.set(true);
                        })
                        .unwrap();
                })
                .await;
            drop(release);
            JsFuture::from(Promise::all(&tasks)).await.unwrap();
            assert!(
                !expired_polled.get(),
                "the short sibling expired before its first poll"
            );
            assert!(
                valid_polled.get(),
                "a sibling with remaining time must still run"
            );
        }

        #[wasm_bindgen_test]
        async fn rejected_wait_until_fails_scheduling_and_drops_task_unpolled() {
            struct DropProbe(Rc<Cell<bool>>);
            impl Drop for DropProbe {
                fn drop(&mut self) {
                    self.0.set(true);
                }
            }
            let _timers = NumericTimeoutGuard::install();
            let (context, tasks) = rejecting_context();
            let (handle, release) = arm(Arc::new(context), MonotonicClock::default());
            let dropped = Rc::new(Cell::new(false));
            let probe = DropProbe(Rc::clone(&dropped));
            let polled = Rc::new(Cell::new(false));
            let observed = Rc::clone(&polled);
            let result = release
                .identity()
                .run(async {
                    handle.schedule(Duration::from_secs(1), async move {
                        let _probe = probe;
                        observed.set(true);
                    })
                })
                .await;
            assert!(
                result.is_err(),
                "a rejected registration must not report the task as scheduled"
            );
            assert!(dropped.get(), "the rejected task must release its captures");
            drop(release);
            JsFuture::from(Promise::all(&tasks))
                .await
                .expect("the rejected registration's promise settles");
            assert!(!polled.get(), "the rejected task must never be polled");
        }

        #[wasm_bindgen_test]
        async fn foreign_request_cannot_register_on_open_gate() {
            let _timers = NumericTimeoutGuard::install();
            let (context, tasks) = context();
            let (first, release) = arm(Arc::clone(&context), MonotonicClock::default());
            let (_second, second_release) = arm(context, MonotonicClock::default());
            let polled = Rc::new(Cell::new(false));
            let observed = Rc::clone(&polled);
            let result = second_release
                .identity()
                .run(async {
                    first.schedule(Duration::from_secs(1), async move {
                        observed.set(true);
                    })
                })
                .await;
            assert!(
                result.is_err(),
                "another invocation cannot use the still-open handle"
            );
            assert_eq!(tasks.length(), 0, "rejection must precede native waitUntil");
            drop(release);
            drop(second_release);
            assert!(!polled.get());
        }
    }

    use super::{AssertUnwindSafe, ReleaseGuard, run_bounded};
    use edgezero_core::after_response::MAX_AFTER_RESPONSE_BUDGET;
    use edgezero_core::error::EdgeError;
    use edgezero_core::outbound::OutboundTime;
    use edgezero_core::time::MonotonicClock;
    use futures::executor::block_on;
    use futures::future::{join_all, pending};
    use futures_util::FutureExt as _;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn dispatch_identity_restores_after_nested_pending_completed_and_panicking_polls() {
        let first = ReleaseGuard::new(MonotonicClock::default());
        let second = ReleaseGuard::new(MonotonicClock::default());
        assert!(first.0.check_current().is_err());
        block_on(first.identity().run(async {
            first.0.check_current().unwrap();
            assert!(second.0.check_current().is_err());
            assert!(
                second
                    .identity()
                    .run(async {
                        second.0.check_current().unwrap();
                        assert!(first.0.check_current().is_err());
                        pending::<()>().await;
                    })
                    .now_or_never()
                    .is_none()
            );
            first.0.check_current().unwrap();
            second
                .identity()
                .run(async {
                    second.0.check_current().unwrap();
                })
                .await;
            first.0.check_current().unwrap();
            let panicked = AssertUnwindSafe(second.identity().run(async {
                second.0.check_current().unwrap();
                panic!("dispatch panic");
            }))
            .catch_unwind()
            .await;
            assert!(panicked.is_err());
            first.0.check_current().unwrap();
        }));
        assert!(first.0.check_current().is_err());
        assert!(second.0.check_current().is_err());
    }

    #[test]
    fn registration_errors_explain_ownership_and_handling_window() {
        block_on(async {
            const EXPECTED: &str = "internal error: after-response tasks can only be registered by their own request while it is handled";
            let release = ReleaseGuard::new(MonotonicClock::default());
            let gate = Arc::clone(&release.0);
            let outside = gate.check_current().expect_err("no active dispatch");
            assert!(
                outside.message() == EXPECTED,
                "explain the owning request and handling window"
            );
            let mut waiter = None;
            release
                .identity()
                .run(async {
                    gate.check_current().expect("own dispatch can register");
                    waiter = Some(gate.register().expect("open gate"));
                })
                .await;
            drop(release);
            assert!(
                waiter.expect("accepted registration").await.is_ok(),
                "accepted registration is released"
            );
            let closed = gate.register().expect_err("closed gate");
            assert!(
                closed.message() == EXPECTED,
                "explain the closed handling window"
            );
            let late = gate.check_current().expect_err("dispatch ended");
            assert!(
                late.message() == EXPECTED,
                "late registration explains the handling window"
            );
        });
    }

    #[test]
    fn release_uses_one_clock_snapshot_for_all_waiters() {
        block_on(async {
            use std::sync::atomic::{AtomicU64, Ordering};
            let samples = Arc::new(AtomicU64::new(0));
            let observed = Arc::clone(&samples);
            let start = MonotonicClock::default().now();
            let clock = MonotonicClock::new(move || {
                start
                    .checked_add(Duration::from_secs(observed.fetch_add(1, Ordering::SeqCst)))
                    .unwrap()
            });
            let release = ReleaseGuard::new(clock);
            let first = release.0.register().unwrap();
            let second = release.0.register().unwrap();
            drop(release);
            assert_eq!(first.await.unwrap(), start);
            assert_eq!(second.await.unwrap(), start);
            assert_eq!(samples.load(Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn release_is_request_local_and_closes_registration() {
        block_on(async {
            let first = ReleaseGuard::new(MonotonicClock::default());
            let second = ReleaseGuard::new(MonotonicClock::default());
            let retained = Arc::clone(&first.0);
            let first_receiver = first.0.register().unwrap();
            let second_receiver = first.0.register().unwrap();
            let mut other = second.0.register().unwrap();
            assert!(other.try_recv().unwrap().is_none());
            drop(first);
            let released_at = first_receiver.await.unwrap();
            assert_eq!(second_receiver.await, Ok(released_at));
            retained.register().unwrap_err();
            assert!(other.try_recv().unwrap().is_none());
            drop(second);
            other.await.unwrap();
        });
    }

    #[test]
    fn panicking_task_does_not_prevent_a_sibling_from_running() {
        block_on(async {
            let ran = Rc::new(Cell::new(false));
            let observed = Rc::clone(&ran);
            let time = || OutboundTime::new(MonotonicClock::default(), |_, _| Box::pin(pending()));
            let tasks = [
                run_bounded(
                    async { panic!("task failure") }.boxed_local(),
                    Duration::from_secs(1),
                    MonotonicClock::default().now(),
                    time(),
                ),
                run_bounded(
                    async move {
                        observed.set(true);
                    }
                    .boxed_local(),
                    Duration::from_secs(1),
                    MonotonicClock::default().now(),
                    time(),
                ),
            ];
            join_all(tasks).await;
            assert!(ran.get());
        });
    }

    #[test]
    fn expired_release_budget_neither_polls_task_nor_arms_a_timer() {
        block_on(async {
            use std::sync::atomic::{AtomicUsize, Ordering};
            let start = MonotonicClock::default().now();
            let expired = start.checked_add(Duration::from_secs(1)).unwrap();
            let timer_arms = Arc::new(AtomicUsize::new(0));
            let recorded_arms = Arc::clone(&timer_arms);
            let time = OutboundTime::new(MonotonicClock::new(move || expired), move |_, _| {
                recorded_arms.fetch_add(1, Ordering::SeqCst);
                Box::pin(pending())
            });
            let polled = Rc::new(Cell::new(false));
            let observed = Rc::clone(&polled);
            run_bounded(
                async move {
                    observed.set(true);
                }
                .boxed_local(),
                Duration::from_millis(5),
                start,
                time,
            )
            .await;
            assert!(!polled.get());
            assert_eq!(
                timer_arms.load(Ordering::SeqCst),
                0,
                "an expired budget must not arm a timer"
            );
        });
    }

    #[test]
    fn timer_failure_drops_local_task_unpolled() {
        block_on(async {
            struct Probe(Rc<Cell<bool>>);
            impl Drop for Probe {
                fn drop(&mut self) {
                    self.0.set(true);
                }
            }
            let dropped = Rc::new(Cell::new(false));
            let polled = Rc::new(Cell::new(false));
            let observed = Rc::clone(&polled);
            let probe = Probe(Rc::clone(&dropped));
            let clock = MonotonicClock::default();
            let start = clock.now();
            let time = OutboundTime::new(
                MonotonicClock::new(move || start),
                move |deadline, paired_clock| {
                    assert_eq!(
                        deadline.remaining_at(paired_clock.now()),
                        Some(MAX_AFTER_RESPONSE_BUDGET)
                    );
                    Box::pin(async { Err(EdgeError::internal(anyhow::anyhow!("timer failure"))) })
                },
            );
            run_bounded(
                async move {
                    let _probe = probe;
                    observed.set(true);
                    pending::<()>().await;
                }
                .boxed_local(),
                MAX_AFTER_RESPONSE_BUDGET,
                start,
                time,
            )
            .await;
            assert!(dropped.get());
            assert!(!polled.get());
        });
    }
}
