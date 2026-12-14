//! Fastly after-response tasks: queued during one request lifecycle, then driven after the
//! response is sent, inside the same callback scope, each bounded by its budget.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use edgezero_core::after_response::{AfterResponseHandle, AfterResponseScheduler};
use edgezero_core::error::EdgeError;
use edgezero_core::outbound::OutboundTime;
#[cfg(feature = "fastly")]
use edgezero_core::time::MonotonicClock;
use edgezero_core::time::MonotonicInstant;
use futures_util::future::LocalBoxFuture;

type Queued = (Duration, LocalBoxFuture<'static, ()>);

/// One armed request lifecycle: its unique generation and its queued tasks.
struct Lifecycle {
    generation: u64,
    tasks: Vec<Queued>,
}

thread_local! {
    /// `Some` while a request lifecycle accepts tasks; `None` otherwise.
    static QUEUE: RefCell<Option<Lifecycle>> = const { RefCell::new(None) };
    /// Source of lifecycle generations; a handle only queues into the lifecycle that issued it.
    static NEXT_GENERATION: Cell<u64> = const { Cell::new(0) };
}

/// Request-lifecycle guard. Restores the previously armed lifecycle when dropped.
pub(crate) struct ArmedQueue {
    previous: Option<Lifecycle>,
}

struct FastlyAfterResponse {
    generation: u64,
}

impl ArmedQueue {
    /// Closes registration and returns the queued tasks; the guard still restores on drop.
    #[expect(
        clippy::unused_self,
        reason = "taking the guard by reference ties draining to an armed lifecycle"
    )]
    pub(crate) fn take(&self) -> Vec<Queued> {
        QUEUE.with(|queue| match queue.try_borrow_mut() {
            Ok(mut queued) => queued
                .take()
                .map(|lifecycle| lifecycle.tasks)
                .unwrap_or_default(),
            Err(_borrowed) => {
                log::warn!("after-response queue was busy; queued tasks were dropped");
                Vec::new()
            }
        })
    }
}

#[expect(
    clippy::missing_trait_methods,
    reason = "`Drop::pin_drop` is unstable (`pin_ergonomics`) and conflicts with `drop`"
)]
impl Drop for ArmedQueue {
    fn drop(&mut self) {
        let previous = self.previous.take();
        QUEUE.with(|queue| {
            if let Ok(mut queued) = queue.try_borrow_mut() {
                *queued = previous;
            }
        });
    }
}

impl AfterResponseScheduler for FastlyAfterResponse {
    fn schedule(
        &self,
        budget: Duration,
        task: LocalBoxFuture<'static, ()>,
    ) -> Result<(), EdgeError> {
        QUEUE.with(|queue| match queue.try_borrow_mut().as_deref_mut() {
            Ok(Some(lifecycle)) if lifecycle.generation == self.generation => {
                lifecycle.tasks.push((budget, task));
                Ok(())
            }
            Ok(_) | Err(_) => Err(EdgeError::internal(anyhow::anyhow!(
                "after-response tasks can only be registered while the request is handled"
            ))),
        })
    }
}

/// Opens a fresh queue for one request lifecycle.
pub(crate) fn arm() -> ArmedQueue {
    let generation = NEXT_GENERATION.with(|next| {
        let issued = next.get();
        next.set(issued.wrapping_add(1));
        issued
    });
    let previous = QUEUE.with(|queue| {
        queue.replace(Some(Lifecycle {
            generation,
            tasks: Vec::new(),
        }))
    });
    ArmedQueue { previous }
}

/// Returns the current lifecycle's handle while one is armed.
pub(crate) fn handle_if_armed() -> Option<AfterResponseHandle> {
    QUEUE
        .with(|queue| -> Option<u64> { Some(queue.try_borrow().ok()?.as_ref()?.generation) })
        .map(|generation| AfterResponseHandle::new(FastlyAfterResponse { generation }))
}

/// Drives `tasks` to completion or their budgets inside the current callback scope.
///
/// Each budget starts when the drain starts, right after the response attempt ended. The deadline
/// is checked before every poll of a task, and a timer wakes pending tasks at their deadlines.
#[cfg(feature = "fastly")]
pub(crate) fn drain(tasks: Vec<Queued>, clock: MonotonicClock) {
    use futures::executor;
    use futures_util::future::join_all;

    use crate::outbound::{drive_callback, native_time};

    if tasks.is_empty() {
        return;
    }
    let start = clock.now();
    let time = native_time(clock.clone());
    let bounded = tasks
        .into_iter()
        .map(|queued| bounded_task(queued, start, &time));
    if executor::block_on(drive_callback(join_all(bounded), clock, start)).is_err() {
        log::warn!("after-response tasks could not be driven and were cancelled");
    }
}

/// Applies the production deadline and paired timer to one queued task.
fn bounded_task(
    (budget, task): Queued,
    start: MonotonicInstant,
    time: &OutboundTime,
) -> impl Future<Output = ()> {
    use edgezero_core::after_response::{BudgetOutcome, run_within_budget};
    use edgezero_core::time::{DEADLINE_FAR_FUTURE, Deadline};

    let deadline = Deadline::at_instant(
        start
            .checked_add(budget.min(DEADLINE_FAR_FUTURE))
            .unwrap_or(start),
    );
    let timer = time.wait_until(deadline);
    let task_clock = time.clock().clone();
    async move {
        let deadline_passed = || deadline.is_expired_at(task_clock.now());
        match run_within_budget(task, timer, deadline_passed).await {
            BudgetOutcome::Completed => {}
            BudgetOutcome::TimerFired(Err(_error)) => {
                log::warn!("after-response task timer failed; the task was cancelled");
            }
            BudgetOutcome::DeadlinePassed | BudgetOutcome::TimerFired(Ok(())) => {
                log::warn!("after-response task exceeded its {budget:?} budget and was cancelled");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{arm, bounded_task, handle_if_armed};
    use edgezero_core::outbound::OutboundTime;
    use edgezero_core::time::{MonotonicClock, MonotonicInstant};
    use futures_util::task::noop_waker;
    use std::cell::Cell;
    use std::future::{Future, pending};
    use std::pin::{Pin, pin};
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};
    use std::time::Duration;

    struct TaskProbe {
        drops: Rc<Cell<u32>>,
        polls: Rc<Cell<u32>>,
        ready: Rc<Cell<bool>>,
        writes: Rc<Cell<bool>>,
    }

    #[expect(clippy::missing_trait_methods, reason = "pin_drop is unstable")]
    impl Drop for TaskProbe {
        fn drop(&mut self) {
            self.drops.set(self.drops.get().saturating_add(1));
        }
    }

    impl Future for TaskProbe {
        type Output = ();

        fn poll(self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<()> {
            self.polls.set(self.polls.get().saturating_add(1));
            if self.ready.get() {
                self.writes.set(true);
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }
    }

    #[test]
    fn unarmed_requests_get_no_handle() {
        assert!(handle_if_armed().is_none());
    }

    #[test]
    fn armed_queue_collects_tasks_then_closes_registration() {
        let armed = arm();
        let handle = handle_if_armed().expect("armed lifecycle installs a handle");
        let polled = Rc::new(Cell::new(false));
        let observed = Rc::clone(&polled);
        handle
            .schedule(Duration::from_millis(5), async move { observed.set(true) })
            .unwrap();
        let tasks = armed.take();
        assert_eq!(tasks.len(), 1);
        assert_eq!(
            tasks.first().map(|(budget, _task)| *budget),
            Some(Duration::from_millis(5))
        );
        assert!(
            handle.schedule(Duration::from_secs(1), async {}).is_err(),
            "a task cannot register more tasks once the queue is taken"
        );
        assert!(!polled.get());
        drop(armed);
        assert!(handle_if_armed().is_none());
    }

    #[test]
    fn a_retained_handle_cannot_queue_into_a_later_lifecycle() {
        let first = arm();
        let retained = handle_if_armed().expect("first handle");
        drop(first);
        let second = arm();
        assert!(
            retained.schedule(Duration::from_secs(1), async {}).is_err(),
            "a handle from an earlier request is rejected"
        );
        assert!(second.take().is_empty());
    }

    #[test]
    fn nested_lifecycle_restores_the_outer_queue() {
        let outer = arm();
        let outer_handle = handle_if_armed().expect("outer handle");
        outer_handle
            .schedule(Duration::from_secs(1), async {})
            .unwrap();
        let inner = arm();
        assert!(inner.take().is_empty(), "the inner lifecycle starts empty");
        drop(inner);
        assert_eq!(
            outer.take().len(),
            1,
            "the outer queue survives the inner lifecycle"
        );
    }

    fn observe_task_budget(elapsed: Duration, poll_before_advance: bool) -> (bool, u32, u32) {
        let start = MonotonicInstant::now()
            .checked_add(Duration::from_hours(1))
            .expect("test clock offset");
        let budget = Duration::from_millis(50);
        let now = Arc::new(Mutex::new(start));
        let clock_now = Arc::clone(&now);
        let clock = MonotonicClock::new(move || *clock_now.lock().expect("clock"));
        let time = OutboundTime::new(clock, move |deadline, _clock| {
            assert_eq!(
                deadline.instant(),
                start.checked_add(budget).expect("test deadline")
            );
            Box::pin(pending())
        });
        let ready = Rc::new(Cell::new(false));
        let polls = Rc::new(Cell::new(0_u32));
        let writes = Rc::new(Cell::new(false));
        let drops = Rc::new(Cell::new(0_u32));
        let armed = arm();
        handle_if_armed()
            .expect("request handle")
            .schedule(
                budget,
                TaskProbe {
                    ready: Rc::clone(&ready),
                    polls: Rc::clone(&polls),
                    writes: Rc::clone(&writes),
                    drops: Rc::clone(&drops),
                },
            )
            .expect("register task");
        let queued = armed.take().pop().expect("registered task");
        let task = bounded_task(queued, start, &time);
        let mut bounded = pin!(task);
        let waker = noop_waker();
        let mut context = Context::from_waker(&waker);
        if poll_before_advance {
            assert_eq!(bounded.as_mut().poll(&mut context), Poll::Pending);
            assert_eq!(polls.get(), 1);
        }
        *now.lock().expect("clock") = start.checked_add(elapsed).expect("test clock advance");
        ready.set(true);
        assert_eq!(bounded.as_mut().poll(&mut context), Poll::Ready(()));
        (writes.get(), polls.get(), drops.get())
    }

    #[test]
    fn ready_task_at_its_deadline_is_cancelled_before_its_next_poll() {
        assert_eq!(
            observe_task_budget(Duration::from_millis(50), true),
            (false, 1, 1)
        );
    }

    #[test]
    fn ready_task_before_its_deadline_completes() {
        assert_eq!(
            observe_task_budget(Duration::from_millis(49), true),
            (true, 2, 1)
        );
    }

    #[test]
    fn expired_budget_before_the_first_executor_turn_drops_unpolled() {
        assert_eq!(
            observe_task_budget(Duration::from_millis(50), false),
            (false, 0, 1)
        );
    }
}
