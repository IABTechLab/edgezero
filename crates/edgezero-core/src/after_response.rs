//! Portable after-response tasks.
//!
//! A handler registers a task through [`RequestContext::after_response`](crate::context::RequestContext::after_response).
//! The task becomes eligible once the request's response attempt ends at the adapter's terminal
//! egress boundary, and its budget starts at that point. Once the budget expires, the adapter
//! cancels the task before its next poll; it cannot interrupt a running poll. Adapters without
//! support install either no handle or one that rejects every task. Without a handle,
//! registration returns [`EdgeError::NotImplemented`] for any budget. An installed handle first
//! checks the budget and task limit, returning an internal error if either is invalid. A
//! rejecting scheduler returns [`EdgeError::NotImplemented`] after those checks pass.

use std::fmt;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;
use std::time::Duration;

use futures_util::future::LocalBoxFuture;

use crate::error::EdgeError;

/// Message returned when no after-response scheduler is installed for the request. Adapters that
/// install a rejecting scheduler may use their own message.
pub const AFTER_RESPONSE_UNSUPPORTED: &str =
    "after-response tasks are not supported by this adapter";

/// Most after-response tasks one request may register.
pub const MAX_AFTER_RESPONSE_TASKS: usize = 64;

/// Longest budget one after-response task may request.
pub const MAX_AFTER_RESPONSE_BUDGET: Duration = Duration::from_secs(30);

/// Adapter-owned scheduler for one request's after-response tasks.
///
/// The scheduler is shared through request extensions, so it is `Send + Sync`. The tasks are local
/// futures; each adapter keeps them on the thread that owns the request.
pub trait AfterResponseScheduler: Send + Sync {
    /// Queues `task` to become eligible once the response attempt ends.
    ///
    /// The budget starts when the response attempt ends, not when the adapter first polls the
    /// task. The adapter checks the deadline before each poll and cancels the task once it has
    /// passed; it cannot interrupt a running poll. [`run_within_budget`] implements that rule.
    ///
    /// # Errors
    /// Returns an error when the adapter cannot accept the task. The task is dropped unpolled.
    fn schedule(
        &self,
        budget: Duration,
        task: LocalBoxFuture<'static, ()>,
    ) -> Result<(), EdgeError>;
}

/// Cloneable handle that adapters insert into request extensions, one per request.
///
/// Clones share the request's task count, which is capped at [`MAX_AFTER_RESPONSE_TASKS`].
#[derive(Clone)]
pub struct AfterResponseHandle {
    accepted: Arc<AtomicUsize>,
    scheduler: Arc<dyn AfterResponseScheduler>,
}

impl AfterResponseHandle {
    /// Wraps an adapter scheduler.
    #[must_use]
    #[inline]
    pub fn new<S>(scheduler: S) -> Self
    where
        S: AfterResponseScheduler + 'static,
    {
        Self {
            accepted: Arc::new(AtomicUsize::new(0)),
            scheduler: Arc::new(scheduler),
        }
    }

    /// Registers `task` with a positive `budget` of at most [`MAX_AFTER_RESPONSE_BUDGET`].
    ///
    /// # Errors
    /// Returns an internal error for a zero or over-limit budget, once the request already
    /// registered [`MAX_AFTER_RESPONSE_TASKS`] tasks, or the adapter's scheduling error. The task
    /// is dropped unpolled on error.
    #[inline]
    pub fn schedule<F>(&self, budget: Duration, task: F) -> Result<(), EdgeError>
    where
        F: Future<Output = ()> + 'static,
    {
        if budget.is_zero() {
            return Err(EdgeError::internal(anyhow::anyhow!(
                "after-response task budget must be positive"
            )));
        }
        if budget > MAX_AFTER_RESPONSE_BUDGET {
            return Err(EdgeError::internal(anyhow::anyhow!(
                "after-response task budget exceeds {MAX_AFTER_RESPONSE_BUDGET:?}"
            )));
        }
        if self
            .accepted
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |accepted| {
                (accepted < MAX_AFTER_RESPONSE_TASKS).then(|| accepted.saturating_add(1))
            })
            .is_err()
        {
            return Err(EdgeError::internal(anyhow::anyhow!(
                "a request may register at most {MAX_AFTER_RESPONSE_TASKS} after-response tasks"
            )));
        }
        let scheduled = self.scheduler.schedule(budget, Box::pin(task));
        if scheduled.is_err() {
            // The adapter refused the task, so it does not use one of the request's slots.
            self.accepted.fetch_sub(1, Ordering::SeqCst);
        }
        scheduled
    }
}

impl fmt::Debug for AfterResponseHandle {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AfterResponseHandle")
            .finish_non_exhaustive()
    }
}

/// How a task driven by [`run_within_budget`] ended.
#[derive(Debug, PartialEq, Eq)]
pub enum BudgetOutcome<T> {
    /// The task finished within its budget.
    Completed,
    /// The deadline had passed before the next poll, so the task was cancelled unpolled.
    DeadlinePassed,
    /// The wake timer fired while the task was pending, so the task was cancelled.
    TimerFired(T),
}

/// Drives `task` until it completes or its deadline passes, then drops it.
///
/// `deadline_passed` is checked before every poll of `task`, so a task is never polled once its
/// deadline has passed, even when the task and the deadline become ready together, or when the
/// executor first reaches the task after the budget ran out. `timer` only wakes a pending task at
/// the deadline. A running poll is never interrupted.
#[inline]
pub async fn run_within_budget<F, T, D>(
    task: F,
    timer: T,
    deadline_passed: D,
) -> BudgetOutcome<T::Output>
where
    F: Future<Output = ()>,
    T: Future,
    D: Fn() -> bool,
{
    let mut pinned_task = pin!(task);
    let mut pinned_timer = pin!(timer);
    poll_fn(|cx| {
        if deadline_passed() {
            return Poll::Ready(BudgetOutcome::DeadlinePassed);
        }
        if pinned_task.as_mut().poll(cx).is_ready() {
            return Poll::Ready(BudgetOutcome::Completed);
        }
        pinned_timer
            .as_mut()
            .poll(cx)
            .map(BudgetOutcome::TimerFired)
    })
    .await
}

/// Registers `task` through `handle`, or reports the portable capability error.
pub(crate) fn schedule_with<F>(
    handle: Option<&AfterResponseHandle>,
    budget: Duration,
    task: F,
) -> Result<(), EdgeError>
where
    F: Future<Output = ()> + 'static,
{
    handle.map_or_else(
        || Err(EdgeError::not_implemented(AFTER_RESPONSE_UNSUPPORTED)),
        |scheduler| scheduler.schedule(budget, task),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        AFTER_RESPONSE_UNSUPPORTED, AfterResponseHandle, AfterResponseScheduler, BudgetOutcome,
        MAX_AFTER_RESPONSE_BUDGET, MAX_AFTER_RESPONSE_TASKS, run_within_budget,
    };
    use crate::context::RequestContext;
    use crate::error::EdgeError;
    use crate::http::{Method, StatusCode, request_builder};
    use crate::{Body, params::PathParams};
    use futures::executor::block_on;
    use futures_util::future::{LocalBoxFuture, pending, poll_fn};
    use futures_util::task::noop_waker_ref;
    use std::cell::{Cell, RefCell};
    use std::pin::pin;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};
    use std::time::Duration;

    struct DropProbe(Rc<Cell<bool>>);

    #[expect(
        clippy::missing_trait_methods,
        reason = "`Drop::pin_drop` is unstable (`pin_ergonomics`) and conflicts with `drop`"
    )]
    impl Drop for DropProbe {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    #[derive(Default)]
    struct Recording {
        budgets: Mutex<Vec<Duration>>,
    }

    thread_local! {
        static RECORDED: RefCell<Vec<LocalBoxFuture<'static, ()>>> =
            const { RefCell::new(Vec::new()) };
    }

    impl AfterResponseScheduler for Arc<Recording> {
        #[inline]
        fn schedule(
            &self,
            budget: Duration,
            task: LocalBoxFuture<'static, ()>,
        ) -> Result<(), EdgeError> {
            if let Ok(mut budgets) = self.budgets.lock() {
                budgets.push(budget);
            }
            RECORDED.with(|recorded| recorded.borrow_mut().push(task));
            Ok(())
        }
    }

    struct Refusing;

    impl AfterResponseScheduler for Refusing {
        #[inline]
        fn schedule(
            &self,
            _budget: Duration,
            _task: LocalBoxFuture<'static, ()>,
        ) -> Result<(), EdgeError> {
            Err(EdgeError::internal(anyhow::anyhow!("adapter refused")))
        }
    }

    fn context_with(scheduler: Option<AfterResponseHandle>) -> RequestContext {
        let mut request = request_builder()
            .method(Method::GET)
            .uri("/")
            .body(Body::empty())
            .unwrap();
        if let Some(handle) = scheduler {
            request.extensions_mut().insert(handle);
        }
        RequestContext::new(request, PathParams::default())
    }

    #[test]
    fn missing_scheduler_reports_not_implemented_and_never_polls() {
        let ctx = context_with(None);
        let polled = Rc::new(Cell::new(false));
        let dropped = Rc::new(Cell::new(false));
        let probe = DropProbe(Rc::clone(&dropped));
        let observed = Rc::clone(&polled);
        let error = ctx
            .after_response(Duration::from_secs(1), async move {
                let _probe = probe;
                observed.set(true);
            })
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::NOT_IMPLEMENTED);
        assert_eq!(error.message(), AFTER_RESPONSE_UNSUPPORTED);
        assert!(!polled.get(), "an unsupported task is never polled");
        assert!(
            dropped.get(),
            "an unsupported task is dropped at registration"
        );
    }

    #[test]
    fn zero_budget_is_rejected_before_the_scheduler() {
        let recording = Arc::new(Recording::default());
        let ctx = context_with(Some(AfterResponseHandle::new(Arc::clone(&recording))));
        let error = ctx.after_response(Duration::ZERO, async {}).unwrap_err();
        assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(recording.budgets.lock().unwrap().is_empty());
    }

    #[test]
    fn scheduler_receives_the_exact_budget_and_a_runnable_task() {
        let recording = Arc::new(Recording::default());
        let ctx = context_with(Some(AfterResponseHandle::new(Arc::clone(&recording))));
        let ran = Rc::new(Cell::new(false));
        let observed = Rc::clone(&ran);
        ctx.after_response(Duration::from_millis(250), async move {
            observed.set(true);
        })
        .unwrap();
        assert_eq!(
            *recording.budgets.lock().unwrap(),
            [Duration::from_millis(250)]
        );
        assert!(!ran.get(), "registration does not run the task");
        let task = RECORDED
            .with(|recorded| recorded.borrow_mut().pop())
            .unwrap();
        block_on(task);
        assert!(ran.get());
    }

    #[test]
    fn budget_over_the_limit_is_rejected_before_the_scheduler() {
        let recording = Arc::new(Recording::default());
        let ctx = context_with(Some(AfterResponseHandle::new(Arc::clone(&recording))));
        let polled = Rc::new(Cell::new(false));
        let observed = Rc::clone(&polled);
        let over = MAX_AFTER_RESPONSE_BUDGET + Duration::from_nanos(1);
        let error = ctx
            .after_response(over, async move { observed.set(true) })
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(recording.budgets.lock().unwrap().is_empty());
        assert!(!polled.get());
        ctx.after_response(MAX_AFTER_RESPONSE_BUDGET, async {})
            .expect("the maximum budget itself is accepted");
        RECORDED.with(|recorded| recorded.borrow_mut().clear());
    }

    #[test]
    fn a_request_accepts_at_most_the_task_limit_across_handle_clones() {
        let recording = Arc::new(Recording::default());
        let handle = AfterResponseHandle::new(Arc::clone(&recording));
        let clone = handle.clone();
        for registering in [&handle, &clone]
            .into_iter()
            .cycle()
            .take(MAX_AFTER_RESPONSE_TASKS)
        {
            registering
                .schedule(Duration::from_secs(1), async {})
                .expect("tasks within the limit are accepted");
        }
        let polled = Rc::new(Cell::new(false));
        let observed = Rc::clone(&polled);
        let error = clone
            .schedule(Duration::from_secs(1), async move { observed.set(true) })
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            recording.budgets.lock().unwrap().len(),
            MAX_AFTER_RESPONSE_TASKS
        );
        assert!(!polled.get(), "a task over the limit is never polled");
        let fresh = AfterResponseHandle::new(Arc::clone(&recording));
        fresh
            .schedule(Duration::from_secs(1), async {})
            .expect("the next request starts with its own count");
        RECORDED.with(|recorded| recorded.borrow_mut().clear());
    }

    #[test]
    fn a_refused_task_does_not_use_a_slot() {
        let refusing = AfterResponseHandle::new(Refusing);
        for _ in 0..=MAX_AFTER_RESPONSE_TASKS {
            let error = refusing
                .schedule(Duration::from_secs(1), async {})
                .unwrap_err();
            assert_eq!(error.message(), "internal error: adapter refused");
        }
    }

    #[test]
    fn a_task_is_never_polled_once_its_deadline_has_passed() {
        let polled = Rc::new(Cell::new(false));
        let observed = Rc::clone(&polled);
        let outcome = block_on(run_within_budget(
            async move { observed.set(true) },
            pending::<()>(),
            || true,
        ));
        assert_eq!(outcome, BudgetOutcome::DeadlinePassed);
        assert!(!polled.get());
    }

    #[test]
    fn the_deadline_wins_when_it_and_the_task_become_ready_together() {
        let deadline_passed = Rc::new(Cell::new(false));
        let task_ready = Rc::new(Cell::new(false));
        let wrote = Rc::new(Cell::new(false));
        let task = {
            let ready = Rc::clone(&task_ready);
            let recorded_write = Rc::clone(&wrote);
            async move {
                poll_fn(|_cx| {
                    if ready.get() {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                })
                .await;
                recorded_write.set(true);
            }
        };
        let timer = {
            let reached = Rc::clone(&deadline_passed);
            poll_fn(move |_cx| {
                if reached.get() {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
        };
        let check = Rc::clone(&deadline_passed);
        let mut budgeted = pin!(run_within_budget(task, timer, move || check.get()));
        let mut cx = Context::from_waker(noop_waker_ref());
        assert!(budgeted.as_mut().poll(&mut cx).is_pending());
        deadline_passed.set(true);
        task_ready.set(true);
        assert_eq!(
            budgeted.as_mut().poll(&mut cx),
            Poll::Ready(BudgetOutcome::DeadlinePassed)
        );
        assert!(
            !wrote.get(),
            "the ready task is not polled past its deadline"
        );
    }

    #[test]
    fn a_task_completes_within_its_budget_and_a_timer_cancels_a_pending_one() {
        let ran = Rc::new(Cell::new(false));
        let observed = Rc::clone(&ran);
        let completed = block_on(run_within_budget(
            async move { observed.set(true) },
            pending::<()>(),
            || false,
        ));
        assert_eq!(completed, BudgetOutcome::Completed);
        assert!(ran.get());
        let cancelled = block_on(run_within_budget(pending::<()>(), async { 7_u8 }, || false));
        assert_eq!(cancelled, BudgetOutcome::TimerFired(7));
    }
}
