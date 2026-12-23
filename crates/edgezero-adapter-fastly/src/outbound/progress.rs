use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::Future;
use std::mem::{swap, take};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use async_stream::stream;
use bytes::Bytes;
#[cfg(feature = "test-utils")]
use edgezero_core::outbound::test_support::{
    NativeBodyOwner, NativeBodyRecorder, NativeBodyWaitOutcome, NativeSdkWaitKind,
    observe_sdk_wait, own_sdk_operation,
};
use edgezero_core::{
    BodyStream, Deadline, DispatchBudget, EdgeError, MonotonicClock, MonotonicInstant,
    OutboundExchangeFailure, OutboundFuture,
};
use futures_util::StreamExt as _;
use futures_util::future::poll_fn;
use futures_util::task::{ArcWake, waker};

const READ_BYTES: usize = 16 * 1024;

type WaitFactory = Rc<dyn Fn(Deadline, MonotonicClock) -> OutboundFuture<()>>;
type WaitLimit = Rc<dyn Fn() -> Result<Option<Duration>, EdgeError>>;
std::thread_local! {
    static CURRENT_WAIT: RefCell<Option<WaitFactory>> = const { RefCell::new(None) };
    static CURRENT_DRIVER: RefCell<Option<Rc<DriverContext>>> = const { RefCell::new(None) };
}

struct DriverContext {
    limit: WaitLimit,
    parent: Option<Rc<Self>>,
    repoll: Rc<Cell<bool>>,
    waker: Waker,
}

impl DriverContext {
    fn ancestor_limit(&self) -> Result<Option<Duration>, EdgeError> {
        let mut remaining = None;
        let mut ancestor = self.parent.as_ref();
        while let Some(parent) = ancestor {
            if let Some(limit) = (parent.limit)()? {
                remaining = Some(remaining.map_or(limit, |prior: Duration| prior.min(limit)));
            }
            ancestor = parent.parent.as_ref();
        }
        Ok(remaining)
    }

    fn repoll_parent(&self) {
        if let Some(parent) = &self.parent {
            self.repoll.set(true);
            parent.waker.wake_by_ref();
        }
    }
}

struct Timer {
    clock: MonotonicClock,
    deadline: Deadline,
    outcome: Option<Result<(), EdgeError>>,
    previous: MonotonicInstant,
    waker: Option<Waker>,
}

struct TimerLease<T: Transport> {
    id: u64,
    progress: Progress<T>,
}

pub(super) enum HeadPoll<Pending, Head> {
    Pending(Pending),
    Ready(Result<Head, EdgeError>),
}

pub(super) trait Transport {
    type Body;
    type Head;
    type Pending;

    fn body_handle(body: &Self::Body) -> u32;
    #[cfg(feature = "test-utils")]
    fn body_recorder(body: &Self::Body) -> Option<NativeBodyRecorder>;
    fn head_handle(pending: &Self::Pending) -> Option<u32>;
    fn is_ready(&mut self, handle: u32) -> Result<bool, EdgeError>;
    fn poll_head(
        &mut self,
        pending: Self::Pending,
        budget: DispatchBudget,
        clock: &MonotonicClock,
    ) -> HeadPoll<Self::Pending, Self::Head>;
    fn read_body(
        &mut self,
        body: &mut Self::Body,
        maximum: usize,
        budget: DispatchBudget,
        clock: &MonotonicClock,
    ) -> Result<Bytes, EdgeError>;
    fn select(&mut self, handles: &[u32], timeout_ms: u32) -> Result<Option<usize>, EdgeError>;
}

enum Phase<T: Transport> {
    Body {
        handle: Option<T::Body>,
        next: Option<Result<Bytes, EdgeError>>,
        requested: bool,
    },
    Head(
        #[cfg(feature = "test-utils")] NativeBodyOwner<Option<T::Pending>>,
        #[cfg(not(feature = "test-utils"))] Option<T::Pending>,
    ),
    HeadReady(Option<Result<T::Head, EdgeError>>),
}

impl<T: Transport> Phase<T> {
    fn head_pending(&self) -> Option<&T::Pending> {
        let Self::Head(owned) = self else {
            return None;
        };
        #[cfg(feature = "test-utils")]
        {
            owned.get_ref().as_ref()
        }
        #[cfg(not(feature = "test-utils"))]
        {
            owned.as_ref()
        }
    }
}

struct Slot<T: Transport> {
    budget: DispatchBudget,
    clock: MonotonicClock,
    exchange_failure: Option<OutboundExchangeFailure>,
    expired: bool,
    phase: Phase<T>,
    previous: MonotonicInstant,
    waker: Option<Waker>,
}

struct State<T: Transport> {
    boundary: Option<Deadline>,
    clock: MonotonicClock,
    cursor: usize,
    opaque_cursor: usize,
    previous: MonotonicInstant,
    slots: Vec<Option<Slot<T>>>,
    timer_id: u64,
    timers: BTreeMap<u64, Timer>,
    transport: T,
    wakes: Vec<Waker>,
}

pub(super) struct Progress<T: Transport> {
    clock: MonotonicClock,
    driving: Rc<Cell<bool>>,
    entered: MonotonicInstant,
    exchange_failure: Option<OutboundExchangeFailure>,
    state: Rc<RefCell<State<T>>>,
    wake_requested: Arc<AtomicBool>,
}

pub(super) struct SourceWake {
    parent: Waker,
    requested: Arc<AtomicBool>,
}

impl SourceWake {
    pub(super) fn waker(parent: &Waker, requested: &Arc<AtomicBool>) -> Waker {
        waker(Arc::new(Self {
            parent: parent.clone(),
            requested: Arc::clone(requested),
        }))
    }
}

impl ArcWake for SourceWake {
    fn wake(self: Arc<Self>) {
        Self::wake_by_ref(&self);
    }

    fn wake_by_ref(arc_self: &Arc<Self>) {
        arc_self.requested.store(true, Ordering::Relaxed);
        arc_self.parent.wake_by_ref();
    }
}

pub(super) struct Lease<T: Transport> {
    index: usize,
    progress: Progress<T>,
}

struct Driving {
    active: Rc<Cell<bool>>,
    previous: bool,
    previous_driver: Option<Rc<DriverContext>>,
    previous_wait: Option<WaitFactory>,
}

impl Drop for Driving {
    fn drop(&mut self) {
        self.active.set(self.previous);
        let retired = CURRENT_WAIT.with(|active| active.replace(self.previous_wait.take()));
        let retired_driver =
            CURRENT_DRIVER.with(|active| active.replace(self.previous_driver.take()));
        drop(retired);
        drop(retired_driver);
    }
}

impl<T: Transport> Clone for Progress<T> {
    fn clone(&self) -> Self {
        Self {
            clock: self.clock.clone(),
            driving: Rc::clone(&self.driving),
            entered: self.entered,
            exchange_failure: self.exchange_failure.clone(),
            state: Rc::clone(&self.state),
            wake_requested: Arc::clone(&self.wake_requested),
        }
    }

    fn clone_from(&mut self, source: &Self) {
        self.clock.clone_from(&source.clock);
        self.driving.clone_from(&source.driving);
        self.entered = source.entered;
        self.exchange_failure.clone_from(&source.exchange_failure);
        self.state.clone_from(&source.state);
        self.wake_requested.clone_from(&source.wake_requested);
    }
}

impl<T: Transport + 'static> Progress<T> {
    pub(super) fn body(&self, handle: T::Body, budget: DispatchBudget) -> BodyStream {
        let lease = self.register(
            budget,
            Phase::Body {
                handle: Some(handle),
                next: None,
                requested: false,
            },
        );
        let progress = self.clone();
        stream! {
            loop {
                let read = poll_fn(|cx| lease.poll_body(cx));
                let bytes = if progress.driving.get() { read.await } else { progress.drive(read).await? }?;
                if bytes.is_empty() { return; }
                yield Ok(bytes);
            }
        }.boxed_local()
    }

    pub(super) fn clock(&self) -> MonotonicClock {
        self.clock.clone()
    }

    pub(super) async fn drive<F>(&self, future: F) -> Result<F::Output, EdgeError>
    where
        F: Future,
    {
        futures_util::pin_mut!(future);
        poll_fn(|cx| self.poll_once(cx, &mut |inner_cx| future.as_mut().poll(inner_cx))).await
    }

    #[cfg(any(test, not(feature = "test-utils")))]
    pub(super) fn head(&self, pending: T::Pending, budget: DispatchBudget) -> Lease<T> {
        #[cfg(feature = "test-utils")]
        {
            self.head_observed(pending, budget, None)
        }
        #[cfg(not(feature = "test-utils"))]
        {
            self.register(budget, Phase::Head(Some(pending)))
        }
    }

    #[cfg(feature = "test-utils")]
    pub(super) fn head_observed(
        &self,
        pending: T::Pending,
        budget: DispatchBudget,
        recorder: Option<NativeBodyRecorder>,
    ) -> Lease<T> {
        self.head_owned(own_sdk_operation(Some(pending), recorder), budget)
    }

    #[cfg(feature = "test-utils")]
    pub(super) fn head_owned(
        &self,
        pending: NativeBodyOwner<Option<T::Pending>>,
        budget: DispatchBudget,
    ) -> Lease<T> {
        self.register(budget, Phase::Head(pending))
    }

    pub(super) fn new(
        transport: T,
        clock: MonotonicClock,
        previous: MonotonicInstant,
        boundary: Option<Deadline>,
    ) -> Self {
        Self {
            clock: clock.clone(),
            driving: Rc::new(Cell::new(false)),
            entered: previous,
            exchange_failure: None,
            state: Rc::new(RefCell::new(State {
                boundary,
                clock,
                cursor: 0,
                opaque_cursor: 0,
                previous,
                slots: Vec::new(),
                timer_id: 0,
                timers: BTreeMap::new(),
                transport,
                wakes: Vec::new(),
            })),
            wake_requested: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(super) fn observe_ready(&self) -> Result<bool, EdgeError> {
        let (result, wakes) = {
            let mut state = self.state.borrow_mut();
            let observed = state.observe_ready();
            (observed, take(&mut state.wakes))
        };
        for waiting in wakes {
            waiting.wake();
        }
        result
    }

    pub(super) fn observed_exchange_failure_at(&self) -> Option<MonotonicInstant> {
        self.exchange_failure
            .as_ref()
            .and_then(OutboundExchangeFailure::observed_at)
    }

    pub(super) fn poll_once<Output>(
        &self,
        cx: &mut Context<'_>,
        step: &mut dyn FnMut(&mut Context<'_>) -> Poll<Output>,
    ) -> Poll<Result<Output, EdgeError>> {
        let nested = self.driving.get();
        let polled_waker = if nested {
            cx.waker().clone()
        } else {
            self.wake_requested.store(false, Ordering::Relaxed);
            SourceWake::waker(cx.waker(), &self.wake_requested)
        };
        let mut inner_cx = Context::from_waker(&polled_waker);
        let progress = self.clone();
        let wait: WaitFactory = Rc::new(move |deadline, clock| progress.waiter(deadline, clock));
        let parent = CURRENT_DRIVER.with(|active| active.borrow().clone());
        let repoll = parent.as_ref().map_or_else(
            || Rc::new(Cell::new(false)),
            |ancestor| Rc::clone(&ancestor.repoll),
        );
        let state = Rc::clone(&self.state);
        let current = Rc::new(DriverContext {
            limit: Rc::new(move || state.borrow_mut().wait_limit()),
            parent,
            repoll,
            waker: cx.waker().clone(),
        });
        let guard = Driving {
            previous: self.driving.replace(true),
            active: Rc::clone(&self.driving),
            previous_wait: CURRENT_WAIT.with(|active| active.replace(Some(Rc::clone(&wait)))),
            previous_driver: CURRENT_DRIVER
                .with(|active| active.replace(Some(Rc::clone(&current)))),
        };
        super::scope::poll_current(&mut inner_cx);
        let result = step(&mut inner_cx);
        drop(guard);
        if let Poll::Ready(output) = result {
            current.repoll_parent();
            return Poll::Ready(Ok(output));
        }
        if nested {
            return Poll::Pending;
        }
        if self.wake_requested.load(Ordering::Relaxed) {
            // A cooperative yield is runnable work, not permission to block in host selection.
            current.repoll.set(true);
            current.repoll_parent();
            cx.waker().wake_by_ref();
        }
        let (turned, wakes) = {
            let mut shared = self.state.borrow_mut();
            let turned = shared.turn(!current.repoll.get(), || current.ancestor_limit());
            (turned, take(&mut shared.wakes))
        };
        if turned.as_ref().is_ok_and(|made_progress| *made_progress) || turned.is_err() {
            current.repoll.set(true);
            current.repoll_parent();
            cx.waker().wake_by_ref();
        }
        for waiting in wakes {
            waiting.wake();
        }
        turned?;
        Poll::Pending
    }

    fn register(&self, budget: DispatchBudget, phase: Phase<T>) -> Lease<T> {
        let mut state = self.state.borrow_mut();
        let index = state
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(state.slots.len());
        // Only Lease::drop relinquishes an index; live leases never move or alias a new slot.
        let slot = Some(Slot {
            budget,
            clock: self.clock.clone(),
            exchange_failure: Some(self.exchange_failure.clone().unwrap_or_default()),
            expired: false,
            phase,
            previous: self.entered,
            waker: None,
        });
        if let Some(vacant) = state.slots.get_mut(index) {
            *vacant = slot;
        } else {
            state.slots.push(slot);
        }
        Lease {
            index,
            progress: self.clone(),
        }
    }

    fn waiter(&self, deadline: Deadline, clock: MonotonicClock) -> OutboundFuture<()> {
        let mut state = self.state.borrow_mut();
        let id = state.timer_id;
        let Some(next) = id.checked_add(1) else {
            return Box::pin(async {
                Err(EdgeError::internal(anyhow::anyhow!(
                    "Fastly timer registration exhausted"
                )))
            });
        };
        state.timer_id = next;
        state.timers.insert(
            id,
            Timer {
                previous: clock.now(),
                clock,
                deadline,
                outcome: None,
                waker: None,
            },
        );
        let lease = TimerLease {
            id,
            progress: self.clone(),
        };
        Box::pin(async move {
            poll_fn(|cx| {
                let replacement = cx.waker().clone();
                let (observation, previous) = {
                    let mut shared = lease.progress.state.borrow_mut();
                    let timer = shared.timers.get_mut(&lease.id).ok_or_else(missing_slot)?;
                    let prior = timer.waker.replace(replacement);
                    (
                        timer.outcome.take().map_or(Poll::Pending, Poll::Ready),
                        prior,
                    )
                };
                drop(previous);
                observation
            })
            .await
        })
    }

    pub(super) fn with_clock(&self, clock: MonotonicClock, entered: MonotonicInstant) -> Self {
        Self {
            clock,
            driving: Rc::clone(&self.driving),
            entered,
            exchange_failure: self.exchange_failure.clone(),
            state: Rc::clone(&self.state),
            wake_requested: Arc::clone(&self.wake_requested),
        }
    }

    pub(super) fn with_current<Output>(&self, operation: impl FnOnce() -> Output) -> Output {
        let progress = self.clone();
        let wait: WaitFactory = Rc::new(move |deadline, clock| progress.waiter(deadline, clock));
        let _guard = Driving {
            previous: self.driving.replace(true),
            active: Rc::clone(&self.driving),
            previous_wait: CURRENT_WAIT.with(|active| active.replace(Some(wait))),
            previous_driver: CURRENT_DRIVER.with(|active| active.borrow().clone()),
        };
        operation()
    }

    pub(super) fn with_exchange_failure(&self, failure: OutboundExchangeFailure) -> Self {
        Self {
            exchange_failure: Some(failure),
            ..self.clone()
        }
    }
}

impl<T: Transport> Drop for TimerLease<T> {
    fn drop(&mut self) {
        let retired = self.progress.state.borrow_mut().timers.remove(&self.id);
        drop(retired);
    }
}

impl<T: Transport + 'static> Lease<T> {
    fn poll_body(&self, cx: &mut Context<'_>) -> Poll<Result<Bytes, EdgeError>> {
        let mut replacement = Some(cx.waker().clone());
        let observation = {
            let mut state = self.progress.state.borrow_mut();
            let slot = state
                .slots
                .get_mut(self.index)
                .and_then(Option::as_mut)
                .ok_or_else(missing_slot)?;
            if let Some(error) = slot
                .exchange_failure
                .as_ref()
                .and_then(OutboundExchangeFailure::take)
            {
                return Poll::Ready(Err(error));
            }
            let Phase::Body {
                next, requested, ..
            } = &mut slot.phase
            else {
                return Poll::Ready(Err(missing_slot()));
            };
            if let Some(result) = next.take() {
                return Poll::Ready(result);
            }
            *requested = true;
            swap(&mut slot.waker, &mut replacement);
            Poll::Pending
        };
        drop(replacement);
        observation
    }

    pub(super) async fn receive(self) -> Result<T::Head, EdgeError> {
        poll_fn(|cx| {
            let mut replacement = Some(cx.waker().clone());
            let observation = {
                let mut state = self.progress.state.borrow_mut();
                let slot = state
                    .slots
                    .get_mut(self.index)
                    .and_then(Option::as_mut)
                    .ok_or_else(missing_slot)?;
                if let Some(error) = slot
                    .exchange_failure
                    .as_ref()
                    .and_then(OutboundExchangeFailure::take)
                {
                    return Poll::Ready(Err(error));
                }
                match &mut slot.phase {
                    Phase::HeadReady(result) => {
                        Poll::Ready(result.take().ok_or_else(missing_slot)?)
                    }
                    Phase::Head(_) => {
                        swap(&mut slot.waker, &mut replacement);
                        Poll::Pending
                    }
                    Phase::Body { .. } => Poll::Ready(Err(missing_slot())),
                }
            };
            drop(replacement);
            observation
        })
        .await
    }
}

impl<T: Transport> Drop for Lease<T> {
    fn drop(&mut self) {
        let retired = self
            .progress
            .state
            .borrow_mut()
            .slots
            .get_mut(self.index)
            .and_then(Option::take);
        drop(retired);
    }
}

impl<T: Transport> State<T> {
    fn observe_ready(&mut self) -> Result<bool, EdgeError> {
        let (expired, _remaining) = self.timers();
        let count = self.slots.len();
        let first = self.cursor.min(count);
        for index in (first..count).chain(0..first) {
            let Some(slot) = self.slots.get_mut(index).and_then(Option::as_mut) else {
                continue;
            };
            let observed_at = slot.sample()?;
            if slot.budget.deadline.is_expired_at(observed_at) && expire(slot, &mut self.wakes) {
                self.cursor = index.saturating_add(1);
                return Ok(true);
            }
        }
        for index in (first..count).chain(0..first) {
            let Some(slot) = self.slots.get(index).and_then(Option::as_ref) else {
                continue;
            };
            let ready = match &slot.phase {
                Phase::Head(_) => true,
                Phase::Body {
                    handle: Some(body),
                    next: None,
                    requested: true,
                } => self.transport.is_ready(T::body_handle(body))?,
                Phase::Body { .. } | Phase::HeadReady(_) => false,
            };
            if ready {
                self.cursor = index.saturating_add(1);
                self.service(index)?;
                if self
                    .slots
                    .get(index)
                    .and_then(Option::as_ref)
                    .is_some_and(|serviced| !matches!(serviced.phase, Phase::Head(_)))
                {
                    return Ok(true);
                }
            }
        }
        Ok(expired)
    }

    fn opaque_head(&self) -> Option<usize> {
        self.slots
            .iter()
            .enumerate()
            .skip(self.opaque_cursor)
            .chain(self.slots.iter().enumerate().take(self.opaque_cursor))
            .find_map(|(index, entry)| {
                entry
                    .as_ref()
                    .is_some_and(|slot| {
                        slot.phase
                            .head_pending()
                            .is_some_and(|pending| T::head_handle(pending).is_none())
                    })
                    .then_some(index)
            })
    }

    fn poll_head(&mut self, index: usize) -> Result<(), EdgeError> {
        let slot = self
            .slots
            .get_mut(index)
            .and_then(Option::as_mut)
            .ok_or_else(missing_slot)?;
        let Phase::Head(owned) = &mut slot.phase else {
            return Err(missing_slot());
        };
        #[cfg(feature = "test-utils")]
        let recorder = owned.recorder().cloned();
        #[cfg(feature = "test-utils")]
        let pending = owned.get_mut().take().ok_or_else(missing_slot)?;
        #[cfg(not(feature = "test-utils"))]
        let pending = owned.take().ok_or_else(missing_slot)?;
        let poll = || self.transport.poll_head(pending, slot.budget, &slot.clock);
        #[cfg(feature = "test-utils")]
        let result = match recorder {
            Some(observation) => observation
                .observe_operation_poll(poll, |result| matches!(result, HeadPoll::Pending(_))),
            None => poll(),
        };
        #[cfg(not(feature = "test-utils"))]
        let result = poll();
        match result {
            HeadPoll::Pending(waiting) => {
                #[cfg(feature = "test-utils")]
                {
                    *owned.get_mut() = Some(waiting);
                }
                #[cfg(not(feature = "test-utils"))]
                {
                    *owned = Some(waiting);
                }
            }
            HeadPoll::Ready(head) => {
                slot.phase = Phase::HeadReady(Some(head));
                if let Some(waker) = slot.waker.take() {
                    self.wakes.push(waker);
                }
            }
        }
        let polled = self
            .slots
            .get_mut(index)
            .and_then(Option::as_mut)
            .ok_or_else(missing_slot)?;
        let now = polled.sample()?;
        if polled.budget.deadline.is_expired_at(now) {
            expire(polled, &mut self.wakes);
        }
        polled.capture_failure();
        Ok(())
    }

    fn sample(&mut self) -> Result<MonotonicInstant, EdgeError> {
        let now = self.clock.now();
        if now < self.previous {
            return Err(EdgeError::internal(anyhow::anyhow!(
                "outbound clock moved backwards during Fastly progress"
            )));
        }
        self.previous = now;
        Ok(now)
    }

    fn select_ready(
        &mut self,
        remaining: Duration,
        active: &[(usize, u32)],
    ) -> Result<bool, EdgeError> {
        let milliseconds = u32::try_from(remaining.as_millis())
            .unwrap_or(u32::MAX)
            .max(1);
        let handles = active.iter().map(|(_, handle)| *handle).collect::<Vec<_>>();
        #[cfg(feature = "test-utils")]
        let observations = active
            .iter()
            .enumerate()
            .filter_map(|(submitted, (index, _))| {
                let slot = self.slots.get(*index)?.as_ref()?;
                match &slot.phase {
                    Phase::Head(owned) => owned
                        .recorder()
                        .cloned()
                        .map(|recorder| (submitted, recorder, NativeSdkWaitKind::HeadReadiness)),
                    Phase::Body {
                        handle: Some(body),
                        requested: true,
                        next: None,
                    } => T::body_recorder(body)
                        .map(|recorder| (submitted, recorder, NativeSdkWaitKind::BodyReadiness)),
                    Phase::Body { .. } | Phase::HeadReady(_) => None,
                }
            })
            .collect::<Vec<_>>();
        #[cfg(feature = "test-utils")]
        let selection = observe_sdk_wait(
            &observations,
            || self.transport.select(&handles, milliseconds),
            |result, submitted| match result {
                Err(_) => NativeBodyWaitOutcome::Failed,
                Ok(None) => NativeBodyWaitOutcome::TimedOut,
                Ok(Some(selected)) if *selected >= handles.len() => NativeBodyWaitOutcome::Failed,
                Ok(Some(selected)) if *selected == submitted => NativeBodyWaitOutcome::Ready,
                Ok(Some(_)) => NativeBodyWaitOutcome::OtherReady,
            },
        )?;
        #[cfg(not(feature = "test-utils"))]
        let selection = self.transport.select(&handles, milliseconds)?;
        let Some(selected) = selection else {
            return Ok(true);
        };
        let (index, _) = *active.get(selected).ok_or_else(|| {
            EdgeError::internal(anyhow::anyhow!(
                "Fastly readiness returned an invalid handle index"
            ))
        })?;
        self.cursor = index.saturating_add(1);
        self.service(index)?;
        Ok(true)
    }

    fn service(&mut self, index: usize) -> Result<(), EdgeError> {
        let slot = self
            .slots
            .get_mut(index)
            .and_then(Option::as_mut)
            .ok_or_else(missing_slot)?;
        let now = slot.sample()?;
        if slot.budget.deadline.is_expired_at(now) {
            expire(slot, &mut self.wakes);
            return Ok(());
        }
        match slot.phase {
            Phase::Head(_) => self.poll_head(index)?,
            Phase::Body { .. } => {
                let Phase::Body {
                    handle,
                    next,
                    requested,
                } = &mut slot.phase
                else {
                    return Err(missing_slot());
                };
                let body = handle.as_mut().ok_or_else(missing_slot)?;
                let result = self
                    .transport
                    .read_body(body, READ_BYTES, slot.budget, &slot.clock);
                *requested = false;
                if result.as_ref().map_or(true, Bytes::is_empty) {
                    *handle = None;
                }
                *next = Some(result);
                if let Some(waker) = slot.waker.take() {
                    self.wakes.push(waker);
                }
            }
            Phase::HeadReady(_) => return Err(missing_slot()),
        }
        let serviced = self
            .slots
            .get_mut(index)
            .and_then(Option::as_mut)
            .ok_or_else(missing_slot)?;
        let observed_at = serviced.sample()?;
        if serviced.budget.deadline.is_expired_at(observed_at) {
            expire(serviced, &mut self.wakes);
        }
        serviced.capture_failure();
        Ok(())
    }

    fn timers(&mut self) -> (bool, Option<Duration>) {
        let mut newly_expired = false;
        let mut timer_remaining = None;
        for timer in self
            .timers
            .values_mut()
            .filter(|timer| timer.outcome.is_none())
        {
            let observed = timer.clock.now();
            let outcome = if observed < timer.previous {
                Some(Err(EdgeError::internal(anyhow::anyhow!(
                    "Fastly timer clock moved backwards"
                ))))
            } else if let Some(remaining) = timer.deadline.remaining_at(observed) {
                timer_remaining =
                    Some(timer_remaining.map_or(remaining, |prior: Duration| prior.min(remaining)));
                None
            } else {
                Some(Ok(()))
            };
            timer.previous = observed;
            if let Some(result) = outcome {
                timer.outcome = Some(result);
                newly_expired = true;
                if let Some(waiting) = timer.waker.take() {
                    self.wakes.push(waiting);
                }
            }
        }
        (newly_expired, timer_remaining)
    }

    fn turn(
        &mut self,
        allow_wait: bool,
        mut ancestor_limit: impl FnMut() -> Result<Option<Duration>, EdgeError>,
    ) -> Result<bool, EdgeError> {
        let (mut newly_expired, timer_remaining) = self.timers();
        for slot in self.slots.iter_mut().flatten() {
            let now = slot.sample()?;
            if slot.budget.deadline.is_expired_at(now) {
                newly_expired |= expire(slot, &mut self.wakes);
            }
        }
        // Publish a new timeout promptly, but an occupied mailbox backpressures only its slot.
        if newly_expired {
            return Ok(true);
        }

        // A child turn still permits expiry publication, but never a second host wait.
        if !allow_wait {
            return Ok(false);
        }

        let boundary_remaining = if let Some(deadline) = self.boundary {
            Some(deadline.remaining_at(self.sample()?).unwrap_or_default())
        } else {
            None
        };
        if boundary_remaining.is_some_and(|remaining| remaining.is_zero()) {
            return Ok(true);
        }
        if self.slots.is_empty() && timer_remaining.is_none() && boundary_remaining.is_none() {
            return Ok(false);
        }
        if ancestor_limit()?.is_some_and(|remaining| remaining.is_zero()) {
            return Ok(true);
        }
        let opaque = self.opaque_head();
        if let Some(index) = opaque {
            self.opaque_cursor = index.saturating_add(1);
            self.poll_head(index)?;
            if matches!(
                self.slots
                    .get(index)
                    .and_then(Option::as_ref)
                    .map(|slot| &slot.phase),
                Some(Phase::HeadReady(_))
            ) {
                return Ok(true);
            }
        }

        let mut earliest = timer_remaining.into_iter().chain(boundary_remaining).min();
        let mut active = Vec::new();
        for (index, entry) in self
            .slots
            .iter()
            .enumerate()
            .skip(self.cursor)
            .chain(self.slots.iter().enumerate().take(self.cursor))
        {
            let Some(slot) = entry else {
                continue;
            };
            if let Some(duration) = slot.budget.deadline.remaining_at(slot.previous) {
                earliest = Some(earliest.map_or(duration, |prior: Duration| prior.min(duration)));
            }
            let handle = match &slot.phase {
                Phase::Head(_) => slot.phase.head_pending().and_then(T::head_handle),
                Phase::Body {
                    handle: Some(handle),
                    requested: true,
                    next: None,
                } => Some(T::body_handle(handle)),
                Phase::Body { .. } | Phase::HeadReady(_) => None,
            };
            if let Some(id) = handle {
                active.push((index, id));
            }
        }
        let Some(mut remaining) = earliest else {
            return Ok(false);
        };
        if active.is_empty()
            && opaque.is_none()
            && timer_remaining.is_none()
            && boundary_remaining.is_none()
        {
            return Ok(false);
        }
        // Opaque SDK cache stages expose nonblocking poll, but not their changing wait handle.
        // One shared pulse services them without changing caching policy or sleeping per slot.
        if opaque.is_some() {
            remaining = remaining.min(Duration::from_millis(1));
        }
        if let Some(limit) = ancestor_limit()? {
            if limit.is_zero() {
                return Ok(true);
            }
            remaining = remaining.min(limit);
        }
        if let Some(limit) = self.wait_limit()? {
            if limit.is_zero() {
                return Ok(true);
            }
            remaining = remaining.min(limit);
        }
        self.select_ready(remaining, &active)
    }

    fn wait_limit(&mut self) -> Result<Option<Duration>, EdgeError> {
        let mut remaining = if let Some(deadline) = self.boundary {
            Some(deadline.remaining_at(self.sample()?).unwrap_or_default())
        } else {
            None
        };
        for slot in self.slots.iter_mut().flatten().filter(|slot| {
            !slot.expired
                && (slot.phase.head_pending().is_some()
                    || matches!(
                        &slot.phase,
                        Phase::Body {
                            handle: Some(_),
                            next: None,
                            requested: true
                        }
                    ))
        }) {
            let now = slot.sample()?;
            let limit = slot.budget.deadline.remaining_at(now).unwrap_or_default();
            remaining = Some(remaining.map_or(limit, |prior| prior.min(limit)));
        }
        for timer in self
            .timers
            .values_mut()
            .filter(|timer| timer.outcome.is_none())
        {
            let observed = timer.clock.now();
            if observed < timer.previous {
                return Err(EdgeError::internal(anyhow::anyhow!(
                    "Fastly timer clock moved backwards"
                )));
            }
            timer.previous = observed;
            let limit = timer.deadline.remaining_at(observed).unwrap_or_default();
            remaining = Some(remaining.map_or(limit, |prior| prior.min(limit)));
        }
        Ok(remaining)
    }
}

impl<T: Transport> Slot<T> {
    fn capture_failure(&mut self) {
        let Some(saved) = &self.exchange_failure else {
            return;
        };
        let error = match &mut self.phase {
            Phase::HeadReady(result) if result.as_ref().is_some_and(Result::is_err) => {
                result.take().and_then(Result::err)
            }
            Phase::Body { next, .. } if next.as_ref().is_some_and(Result::is_err) => {
                next.take().and_then(Result::err)
            }
            Phase::Body { .. } | Phase::Head(_) | Phase::HeadReady(_) => None,
        };
        if let Some(observed) = error {
            saved.record(self.previous, observed);
        }
    }

    fn sample(&mut self) -> Result<MonotonicInstant, EdgeError> {
        let now = self.clock.now();
        if now < self.previous {
            return Err(EdgeError::internal(anyhow::anyhow!(
                "outbound clock moved backwards during Fastly progress"
            )));
        }
        self.previous = now;
        Ok(now)
    }
}

fn expire<T>(slot: &mut Slot<T>, wakes: &mut Vec<Waker>) -> bool
where
    T: Transport,
{
    if slot.expired
        || slot
            .exchange_failure
            .as_ref()
            .and_then(OutboundExchangeFailure::observed_at)
            .is_some()
    {
        return false;
    }
    slot.expired = true;
    let detail = match &slot.phase {
        Phase::HeadReady(Some(Err(error)))
        | Phase::Body {
            next: Some(Err(error)),
            ..
        } => error.provider_failure_detail().copied(),
        Phase::Head(_) | Phase::HeadReady(_) | Phase::Body { .. } => None,
    };
    let mut error = super::timeout_error(slot.budget.cause);
    if let EdgeError::GatewayTimeout {
        provider_detail, ..
    } = &mut error
    {
        *provider_detail = detail;
    }
    match &mut slot.phase {
        Phase::Head(_) | Phase::HeadReady(_) => slot.phase = Phase::HeadReady(Some(Err(error))),
        Phase::Body {
            handle,
            next,
            requested,
        } => {
            *handle = None;
            *next = Some(Err(error));
            *requested = false;
        }
    }
    slot.capture_failure();
    if let Some(waker) = slot.waker.take() {
        wakes.push(waker);
    }
    true
}

fn missing_slot() -> EdgeError {
    EdgeError::internal(anyhow::anyhow!(
        "Fastly progress exchange is no longer owned"
    ))
}

pub(super) fn wait_current(deadline: Deadline, clock: MonotonicClock) -> OutboundFuture<()> {
    let factory = CURRENT_WAIT.with(|active| active.borrow().clone());
    factory.map_or_else(
        || -> OutboundFuture<()> {
            Box::pin(async {
                Err(EdgeError::internal(anyhow::anyhow!(
                    "Fastly timer requires an active outbound progress scope"
                )))
            })
        },
        |wait| wait(deadline, clock),
    )
}

#[cfg(test)]
#[expect(
    clippy::arithmetic_side_effects,
    clippy::decimal_literal_representation,
    clippy::panic_in_result_fn,
    clippy::shadow_reuse,
    clippy::unwrap_in_result,
    reason = "deterministic test transport asserts scheduling invariants with small bounded counters and byte sizes"
)]
mod tests {
    use std::io::ErrorKind;
    use std::iter::repeat_with;
    use std::pin::Pin;
    use std::ptr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::Wake;

    use edgezero_core::{
        BadGatewayReason, BudgetSource, Deadline, FastlyFailureCause, ProviderFailureDetail,
        ProviderFailurePhase,
    };
    // Exercise the Fastly callback path without a Tokio runtime.
    use futures::executor::block_on;
    use futures_util::future::{join, pending};
    use futures_util::task::{AtomicWaker, noop_waker_ref};

    use super::*;

    struct Handle {
        id: u32,
        opaque: bool,
        released: Rc<Cell<usize>>,
        remaining: usize,
    }
    impl Drop for Handle {
        fn drop(&mut self) {
            self.released.set(self.released.get() + 1);
        }
    }

    #[derive(Default)]
    struct Observations {
        advance_on_head: Option<(u32, MonotonicInstant)>,
        blocked_body: Option<u32>,
        clock_samples: Vec<MonotonicInstant>,
        complete_at: Option<MonotonicInstant>,
        domains: Vec<Vec<u32>>,
        invalid_index: bool,
        permission: Option<u32>,
        polls: Vec<u32>,
        reads: Vec<u32>,
        source_error: bool,
        spurious_heads: usize,
        terminal_bodies: Vec<(u32, MonotonicInstant)>,
        terminal_heads: Vec<(u32, MonotonicInstant)>,
        waits: Vec<u32>,
    }
    struct TestTransport {
        now: Arc<Mutex<MonotonicInstant>>,
        observations: Rc<RefCell<Observations>>,
    }

    #[cfg(feature = "fastly")]
    struct SendFixture {
        progress: Progress<TestTransport>,
        released: Rc<Cell<usize>>,
    }

    struct WakeCount(AtomicUsize);

    #[expect(
        clippy::missing_trait_methods,
        reason = "default wake_by_ref delegates to wake"
    )]
    impl Wake for WakeCount {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    std::thread_local! {
        static CANCEL_TIMER: RefCell<Option<OutboundFuture<()>>> = const { RefCell::new(None) };
        static WAKER_ACTION: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        #[cfg(feature = "fastly")]
        static SEND_FIXTURE: RefCell<Option<SendFixture>> = const { RefCell::new(None) };
    }

    struct CancelTimer;

    struct ReentrantWake;

    impl Drop for ReentrantWake {
        fn drop(&mut self) {
            run_waker_action();
        }
    }

    impl Wake for ReentrantWake {
        fn wake(self: Arc<Self>) {
            Self::wake_by_ref(&self);
        }
        fn wake_by_ref(self: &Arc<Self>) {
            run_waker_action();
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "default wake_by_ref delegates to wake"
    )]
    impl Wake for CancelTimer {
        fn wake(self: Arc<Self>) {
            let retired = CANCEL_TIMER.with(|slot| slot.borrow_mut().take());
            drop(retired);
        }
    }
    impl Transport for TestTransport {
        type Body = Handle;
        type Head = u32;
        type Pending = Handle;
        fn body_handle(body: &Handle) -> u32 {
            body.id
        }
        #[cfg(feature = "test-utils")]
        fn body_recorder(_body: &Handle) -> Option<NativeBodyRecorder> {
            None
        }
        fn head_handle(pending: &Handle) -> Option<u32> {
            (!pending.opaque).then_some(pending.id)
        }
        fn is_ready(&mut self, handle: u32) -> Result<bool, EdgeError> {
            let ready = handle != 0 && self.observations.borrow().blocked_body != Some(handle);
            if ready {
                self.observations.borrow_mut().permission = Some(handle);
            }
            Ok(ready)
        }
        fn poll_head(
            &mut self,
            pending: Handle,
            _budget: DispatchBudget,
            clock: &MonotonicClock,
        ) -> HeadPoll<Handle, u32> {
            let mut observed = self.observations.borrow_mut();
            observed.clock_samples.push(clock.now());
            observed.polls.push(pending.id);
            if pending.id == 0 || observed.spurious_heads > 0 {
                observed.spurious_heads = observed.spurious_heads.saturating_sub(1);
                HeadPoll::Pending(pending)
            } else {
                if let Some((id, at)) = observed.advance_on_head
                    && id == pending.id
                {
                    *self.now.lock().expect("clock") = at;
                }
                if let Some(at) = observed.complete_at {
                    *self.now.lock().expect("clock") = at;
                }
                observed.terminal_heads.push((pending.id, clock.now()));
                HeadPoll::Ready(if observed.source_error {
                    Err(source_failure())
                } else {
                    Ok(pending.id)
                })
            }
        }
        fn read_body(
            &mut self,
            body: &mut Handle,
            maximum: usize,
            _budget: DispatchBudget,
            clock: &MonotonicClock,
        ) -> Result<Bytes, EdgeError> {
            let mut observed = self.observations.borrow_mut();
            observed.clock_samples.push(clock.now());
            assert_eq!(
                observed.permission.take(),
                Some(body.id),
                "every read needs its own same-slot selection"
            );
            assert_eq!(maximum, 16_384);
            observed.reads.push(body.id);
            if let Some(at) = observed.complete_at {
                *self.now.lock().expect("clock") = at;
            }
            if observed.source_error {
                observed.terminal_bodies.push((body.id, clock.now()));
                return Err(source_failure());
            }
            let count = body.remaining.min(maximum);
            body.remaining -= count;
            Ok(Bytes::from(vec![b'x'; count]))
        }
        fn select(&mut self, handles: &[u32], timeout_ms: u32) -> Result<Option<usize>, EdgeError> {
            let mut observed = self.observations.borrow_mut();
            assert!(timeout_ms > 0);
            observed.waits.push(timeout_ms);
            observed.domains.push(handles.to_vec());
            if observed.invalid_index {
                return Ok(Some(handles.len()));
            }
            let selected = handles.iter().position(|handle| *handle != 0);
            if let Some(index) = selected {
                observed.permission = Some(handles[index]);
            } else {
                let mut now = self.now.lock().expect("clock");
                *now = now
                    .checked_add(Duration::from_millis(u64::from(timeout_ms)))
                    .expect("advance");
            }
            Ok(selected)
        }
    }

    fn run_waker_action() {
        let action = WAKER_ACTION.with(|stored| stored.borrow_mut().take());
        if let Some(callback) = action {
            callback();
        }
    }

    #[expect(
        unsafe_code,
        reason = "Test-only data-free RawWaker exercises reentrant clone callbacks"
    )]
    fn reentrant_clone_waker() -> Waker {
        use std::task::{RawWaker, RawWakerVTable};

        fn clone_waker(data: *const ()) -> RawWaker {
            run_waker_action();
            RawWaker::new(data, &TABLE)
        }
        fn ignore(_data: *const ()) {}
        static TABLE: RawWakerVTable = RawWakerVTable::new(clone_waker, ignore, ignore, ignore);

        // SAFETY: no pointer is dereferenced or owned; clones carry only this static vtable.
        unsafe { Waker::from_raw(RawWaker::new(ptr::null(), &TABLE)) }
    }

    #[test]
    fn head_and_body_waker_replacement_can_cancel_siblings_reentrantly() {
        for body in [false, true] {
            for on_clone in [false, true] {
                let (progress, _, now) = fixture();
                let released = Rc::new(Cell::new(0));
                let budget = budget(&now, 100, BudgetSource::PerCallTimeout);
                let sibling = progress.head(handle(0, 0, false, &released), budget);
                let lease = if body {
                    progress.register(
                        budget,
                        Phase::Body {
                            handle: Some(handle(0, 0, false, &released)),
                            next: None,
                            requested: false,
                        },
                    )
                } else {
                    progress.head(handle(0, 0, false, &released), budget)
                };
                let mut source: OutboundFuture<Bytes> = if body {
                    Box::pin(poll_fn(move |cx| lease.poll_body(cx)))
                } else {
                    Box::pin(async move { lease.receive().await.map(|_| Bytes::new()) })
                };
                let first = Waker::from(Arc::new(ReentrantWake));
                assert!(
                    source
                        .as_mut()
                        .poll(&mut Context::from_waker(&first))
                        .is_pending()
                );
                drop(first);
                WAKER_ACTION.with(|stored| stored.replace(Some(Box::new(move || drop(sibling)))));
                let replacement = if on_clone {
                    reentrant_clone_waker()
                } else {
                    Waker::noop().clone()
                };
                assert!(
                    source
                        .as_mut()
                        .poll(&mut Context::from_waker(&replacement))
                        .is_pending()
                );
                assert_eq!(released.get(), 1, "waker callback released the sibling");
                assert!(WAKER_ACTION.with(|stored| stored.borrow().is_none()));
                drop(source);
                assert_eq!(released.get(), 2);
            }
        }
    }

    #[test]
    fn relinquished_progress_slots_are_reused_without_moving_live_leases() {
        let (progress, observed, now) = fixture();
        let released = Rc::new(Cell::new(0));
        let budget = budget(&now, 100, BudgetSource::PerCallTimeout);
        let first = progress.head(handle(0, 0, false, &released), budget);
        let survivor = progress.head(handle(2, 0, false, &released), budget);
        let survivor_index = survivor.index;
        drop(first);
        for _ in 0_usize..10_000 {
            let transient = progress.head(handle(1, 0, false, &released), budget);
            assert_eq!(
                transient.index, 0,
                "only the relinquished slot may be reused"
            );
            assert_eq!(progress.state.borrow().slots.len(), 2);
            drop(transient);
        }
        assert_eq!(survivor.index, survivor_index);
        assert_eq!(
            block_on(progress.drive(survivor.receive()))
                .expect("driver")
                .expect("head"),
            2
        );
        assert_eq!(observed.borrow().polls, [2]);
        assert_eq!(released.get(), 10_002);
    }

    #[test]
    fn slot_reuse_preserves_retained_outcomes_and_advanced_cursors() {
        for failed in [false, true] {
            let (progress, observed, now) = fixture();
            observed.borrow_mut().source_error = failed;
            let released = Rc::new(Cell::new(0));
            let budget = budget(&now, 100, BudgetSource::PerCallTimeout);
            let vacant = progress.head(handle(0, 0, true, &released), budget);
            let retained = progress.head(handle(2, 0, false, &released), budget);
            assert!(progress.observe_ready().expect("publish retained outcome"));
            let cursor = progress.state.borrow().cursor;
            progress.state.borrow_mut().opaque_cursor = 1;
            drop(vacant);
            for _ in 0_usize..100 {
                drop(progress.head(handle(3, 0, true, &released), budget));
                let state = progress.state.borrow();
                assert_eq!((state.cursor, state.opaque_cursor), (cursor, 1));
                assert_eq!(state.slots.len(), 2);
                let slot = state.slots[retained.index].as_ref().expect("retained slot");
                assert!(
                    matches!(&slot.phase, Phase::HeadReady(result) if result.is_some() != failed)
                );
                assert_eq!(
                    slot.exchange_failure
                        .as_ref()
                        .and_then(OutboundExchangeFailure::observed_at)
                        .is_some(),
                    failed
                );
            }
            let result = block_on(progress.drive(retained.receive())).expect("driver");
            assert_eq!(result.is_err(), failed);
            if !failed {
                assert_eq!(result.expect("head"), 2);
            }
            assert_eq!(released.get(), 102);
        }
    }

    #[test]
    fn reused_body_slot_keeps_rotating_service_and_fresh_readiness() {
        let (progress, observed, now) = fixture();
        let released = Rc::new(Cell::new(0));
        let selected = budget(&now, 100, BudgetSource::PerCallTimeout);
        let vacant = progress.head(handle(0, 0, false, &released), selected);
        let second = progress.body(handle(102, 32_769, false, &released), selected);
        drop(vacant);
        progress.state.borrow_mut().cursor = 1;
        let first = progress.body(handle(101, 32_769, false, &released), selected);
        assert_eq!(progress.state.borrow().cursor, 1);
        let (first, second) =
            block_on(progress.drive(join(collect(first), collect(second)))).expect("driver");
        assert_eq!(first.expect("first"), 32_769);
        assert_eq!(second.expect("second"), 32_769);
        assert_eq!(
            observed.borrow().reads,
            [102, 101, 102, 101, 102, 101, 102, 101]
        );
        assert_eq!(released.get(), 3);
    }

    fn source_failure() -> EdgeError {
        EdgeError::bad_gateway_with_detail(
            "fixture source failed",
            BadGatewayReason::Transport,
            ProviderFailureDetail::Fastly {
                phase: ProviderFailurePhase::ResponseBodyRead,
                cause: FastlyFailureCause::IoError {
                    kind: ErrorKind::UnexpectedEof,
                },
            },
        )
    }

    fn fixture() -> (
        Progress<TestTransport>,
        Rc<RefCell<Observations>>,
        Arc<Mutex<MonotonicInstant>>,
    ) {
        fixture_at(Arc::new(Mutex::new(MonotonicInstant::now())))
    }

    fn fixture_at(
        now: Arc<Mutex<MonotonicInstant>>,
    ) -> (
        Progress<TestTransport>,
        Rc<RefCell<Observations>>,
        Arc<Mutex<MonotonicInstant>>,
    ) {
        let source = Arc::clone(&now);
        let clock = MonotonicClock::new(move || *source.lock().expect("clock"));
        let observations = Rc::new(RefCell::new(Observations::default()));
        let previous = *now.lock().expect("clock");
        let progress = Progress::new(
            TestTransport {
                observations: Rc::clone(&observations),
                now: Arc::clone(&now),
            },
            clock,
            previous,
            None,
        );
        (progress, observations, now)
    }
    fn budget(
        now: &Arc<Mutex<MonotonicInstant>>,
        millis: u64,
        cause: BudgetSource,
    ) -> DispatchBudget {
        let duration = Duration::from_millis(millis);
        let deadline = Deadline::at_instant(
            now.lock()
                .expect("clock")
                .checked_add(duration)
                .expect("deadline"),
        );
        DispatchBudget {
            duration,
            deadline,
            cause,
        }
    }
    fn handle(id: u32, remaining: usize, opaque: bool, released: &Rc<Cell<usize>>) -> Handle {
        Handle {
            id,
            remaining,
            opaque,
            released: Rc::clone(released),
        }
    }

    #[cfg(feature = "test-utils")]
    #[test]
    fn head_readiness_observation_never_adds_sdk_calls_or_fabricates_polls() {
        use edgezero_core::outbound::test_support::{NativeBodyWitness, native_body_recorder};
        use edgezero_core::{OutboundRequest, OutboundTime};

        for selected_other in [false, true] {
            let (progress, observed, now) = fixture();
            let witness = NativeBodyWitness::new();
            let mut request = OutboundRequest::get("http://example.test/").expect("request");
            witness.attach(&mut request).expect("attach");
            let prepared = super::super::testing::dispatch(
                request,
                OutboundTime::new(progress.clock(), |_, _| Box::pin(pending())),
            );
            let (_, context) = prepared.into_parts();
            let released = Rc::new(Cell::new(0));
            let head = progress.head_observed(
                handle(0, 0, false, &released),
                budget(&now, 100, BudgetSource::PerCallTimeout),
                native_body_recorder(&context),
            );
            let other = progress.head(
                handle(1, 0, false, &released),
                budget(&now, 100, BudgetSource::PerCallTimeout),
            );
            let mut active = vec![(head.index, 0)];
            if selected_other {
                active.push((other.index, 1));
            }
            progress
                .state
                .borrow_mut()
                .select_ready(Duration::from_millis(1), &active)
                .expect("select");
            let snapshot = witness.snapshot();
            assert!(!snapshot.invalid);
            assert_eq!(snapshot.operation_polls, 0);
            assert!(snapshot.first_operation_poll.is_none());
            assert_eq!(snapshot.waits, 0);
            assert_eq!(snapshot.pending_operation().is_some(), !selected_other);
            assert_eq!(observed.borrow().waits, [1]);
            assert_eq!(
                observed.borrow().domains,
                if selected_other {
                    vec![vec![0, 1]]
                } else {
                    vec![vec![0]]
                }
            );
            assert_eq!(
                observed.borrow().polls,
                if selected_other { vec![1] } else { vec![] }
            );
            drop(head);
            assert_eq!(witness.snapshot().operation_releases, 1);
            assert_eq!(
                witness.snapshot().pending_operation().is_some(),
                !selected_other
            );
        }
    }

    #[cfg(feature = "test-utils")]
    #[test]
    fn observed_head_owns_one_handle_across_pending_polls_and_releases_before_collection() {
        use edgezero_core::outbound::test_support::{NativeBodyWitness, native_body_recorder};
        use edgezero_core::{OutboundRequest, OutboundTime};

        for id in [0_u32, 1] {
            let (progress, observations, now) = fixture();
            let witness = NativeBodyWitness::new();
            let mut request = OutboundRequest::get("http://example.test/").expect("request");
            witness.attach(&mut request).expect("attach witness");
            let prepared = super::super::testing::dispatch(
                request,
                OutboundTime::new(progress.clock(), |_, _| Box::pin(pending())),
            );
            let (_, context) = prepared.into_parts();
            let released = Rc::new(Cell::new(0));
            let lease = progress.head_observed(
                handle(id, 0, false, &released),
                budget(&now, 100, BudgetSource::PerCallTimeout),
                native_body_recorder(&context),
            );
            assert_eq!(witness.snapshot().operation_acquisitions, 1);
            progress
                .state
                .borrow_mut()
                .poll_head(lease.index)
                .expect("one original transport poll");
            let snapshot = witness.snapshot();
            assert_eq!(snapshot.operation_polls, 1);
            assert_eq!(snapshot.ready_operation_polls, u64::from(id != 0));
            assert_eq!(snapshot.operation_releases, u64::from(id != 0));
            assert_eq!(
                snapshot
                    .first_operation_poll
                    .expect("transport poll")
                    .pending,
                id == 0
            );
            assert_eq!(observations.borrow().polls, vec![id]);
            drop(lease);
            assert_eq!(released.get(), 1);
            assert_eq!(witness.snapshot().operation_acquisitions, 1);
            assert_eq!(witness.snapshot().operation_releases, 1);
            assert_eq!(witness.snapshot().reads, 0);
            assert!(!witness.snapshot().invalid);
        }
    }
    async fn collect(mut source: BodyStream) -> Result<usize, EdgeError> {
        let mut bytes = 0;
        while let Some(chunk) = source.next().await {
            bytes += chunk?.len();
        }
        Ok(bytes)
    }

    #[test]
    fn shared_mux_slots_keep_request_clock_and_original_deadline() {
        for head in [false, true] {
            for expired in [false, true] {
                let (first, observed, first_now) = fixture();
                let second_entered = first_now
                    .lock()
                    .unwrap()
                    .checked_add(Duration::from_secs(3600))
                    .unwrap();
                let second_now = Arc::new(Mutex::new(second_entered));
                let sampled = Arc::clone(&second_now);
                let second = first.with_clock(
                    MonotonicClock::new(move || *sampled.lock().unwrap()),
                    second_entered,
                );
                let selected = budget(&second_now, 50, BudgetSource::RequestDeadline);
                let released = Rc::new(Cell::new(0));
                let first_head = first.head(
                    handle(1, 0, false, &released),
                    budget(&first_now, 50, BudgetSource::PerCallTimeout),
                );
                let operation: OutboundFuture<()> = if head {
                    let lease = second.head(handle(2, 0, false, &released), selected);
                    Box::pin(async move { lease.receive().await.map(|_| ()) })
                } else {
                    let body = second.body(handle(2, 1, false, &released), selected);
                    Box::pin(async move { collect(body).await.map(|_| ()) })
                };
                if expired {
                    *second_now.lock().unwrap() = selected.deadline.instant();
                }
                let (first_result, second_result) =
                    block_on(first.drive(join(first_head.receive(), operation))).unwrap();
                assert_eq!(
                    first_result.unwrap(),
                    1,
                    "another client's domain cannot expire this slot"
                );
                if expired {
                    assert!(matches!(
                        second_result,
                        Err(EdgeError::GatewayTimeout {
                            cause: BudgetSource::RequestDeadline,
                            ..
                        })
                    ));
                    assert!(!observed.borrow().clock_samples.contains(&second_entered));
                } else {
                    second_result.unwrap();
                    assert!(
                        observed.borrow().clock_samples.contains(&second_entered),
                        "provider classification receives this slot's paired clock"
                    );
                }
                assert_eq!(released.get(), 2);
            }
        }
    }

    #[test]
    fn batch_readiness_preserves_frozen_clock_timer_yields() {
        use super::super::scope::schedule_batch;
        use edgezero_core::{OutboundBatchDriverEvent, OutboundScopeOwner, OutboundTime};
        use futures_util::stream::poll_fn as poll_stream;

        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        let started = *now.lock().unwrap();
        let armed = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&armed);
        let time = OutboundTime::new(progress.clock(), move |_, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        });
        let mut timer = time.wait_until(Deadline::at_instant(
            started.checked_add(Duration::from_secs(1)).unwrap(),
        ));
        let polls = Arc::clone(&armed);
        let source = poll_stream(move |cx| {
            if polls.load(Ordering::SeqCst) >= 1000 {
                return Poll::Ready(Some(OutboundBatchDriverEvent::Cutoff));
            }
            assert!(timer.as_mut().poll(cx).is_pending());
            Poll::Pending
        });
        let mut receiver = callback
            .with(|| schedule_batch(&callback.scope(), source, &progress, &time, started, 1));
        let before = armed.load(Ordering::SeqCst);
        assert!(before < 1000, "bootstrap consumed cooperative timer yields");
        let wakes = Arc::new(WakeCount(AtomicUsize::new(0)));
        let waiting = Waker::from(Arc::clone(&wakes));
        assert!(
            receiver
                .as_mut()
                .poll_next(&mut Context::from_waker(&waiting))
                .is_pending()
        );
        assert!(armed.load(Ordering::SeqCst) - before < 1000);
        assert!(
            wakes.0.load(Ordering::SeqCst) > 0,
            "the next turn remains runnable"
        );
        assert!(
            observed.borrow().waits.is_empty(),
            "readiness never blocks in host selection"
        );
    }

    #[test]
    fn batch_readiness_finalizes_the_last_bounded_provider_turn() {
        use super::super::scope::schedule_batch;
        use edgezero_core::{OutboundBatchDriverEvent, OutboundScopeOwner, OutboundTime};

        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        observed.borrow_mut().spurious_heads = usize::MAX;
        let started = *now.lock().unwrap();
        let selected = budget(&now, 100, BudgetSource::PerCallTimeout);
        let released = Rc::new(Cell::new(0));
        let retired = Rc::clone(&released);
        let driver = progress.clone();
        let source = stream! {
            for id in 1_u32..=64 {
                assert_eq!(driver.head(handle(id, 0, false, &retired), selected).receive().await.unwrap(), id);
            }
            yield OutboundBatchDriverEvent::Item {
                index: 0,
                completed_at: driver.clock().now(),
                outcome: Err(EdgeError::bad_request("completed pipeline")),
            };
        };
        let time = OutboundTime::new(progress.clock(), super::wait_current);
        let mut receiver = callback
            .with(|| schedule_batch(&callback.scope(), source, &progress, &time, started, 1));
        observed.borrow_mut().spurious_heads = 0;
        let completed = started + Duration::from_millis(7);
        *now.lock().unwrap() = completed;
        let Poll::Ready(Some(OutboundBatchDriverEvent::Item { completed_at, .. })) = receiver
            .as_mut()
            .poll_next(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("the final source poll must publish the 64th provider result");
        };
        *now.lock().unwrap() = started + Duration::from_millis(150);
        assert_eq!(completed_at, completed);
        assert_eq!(released.get(), 64);
        assert!(
            observed.borrow().waits.is_empty(),
            "{:?}",
            observed.borrow().waits
        );
    }

    #[test]
    fn batch_bootstrap_visits_every_cooperatively_yielding_slot() {
        use super::super::scope::schedule_batch;
        use edgezero_core::{OutboundBatchDriverEvent, OutboundScopeOwner, OutboundTime};
        use futures_util::stream::FuturesUnordered;

        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        let started = *now.lock().unwrap();
        let dispatched = Rc::new(Cell::new(0_usize));
        let exchanges = repeat_with(|| {
            let recorded = Rc::clone(&dispatched);
            let mut entered = false;
            poll_fn(move |cx| {
                if !entered {
                    entered = true;
                    recorded.set(recorded.get() + 1);
                }
                cx.waker().wake_by_ref();
                Poll::<()>::Pending
            })
        })
        .take(257)
        .collect::<FuturesUnordered<_>>();
        let source = exchanges.map(|()| OutboundBatchDriverEvent::Cutoff);
        let time = OutboundTime::new(progress.clock(), super::wait_current);
        let receiver = callback
            .with(|| schedule_batch(&callback.scope(), source, &progress, &time, started, 257));
        assert_eq!(dispatched.get(), 257, "eager launch reaches every slot");
        assert!(
            observed.borrow().waits.is_empty(),
            "{:?}",
            observed.borrow().waits
        );
        drop(receiver);
    }

    #[test]
    fn batch_bootstrap_buffers_ready_events_and_releases_an_undrained_prefix() {
        use super::super::scope::schedule_batch;
        use edgezero_core::{OutboundBatchDriverEvent, OutboundScopeOwner, OutboundTime};

        for terminal in [false, true] {
            let callback = OutboundScopeOwner::callback();
            let (progress, observed, now) = fixture();
            let started = *now.lock().unwrap();
            let released = Rc::new(Cell::new(0));
            let owner = handle(99, 0, false, &released);
            let dispatched = Rc::new(Cell::new(0_usize));
            let recorded = Rc::clone(&dispatched);
            let source = stream! {
                let _owner = owner;
                for index in 0..129 {
                    recorded.set(recorded.get() + 1);
                    yield OutboundBatchDriverEvent::Item {
                        index,
                        completed_at: started,
                        outcome: Err(EdgeError::bad_request("immediate slot failure")),
                    };
                }
                recorded.set(recorded.get() + 1);
                if terminal {
                    yield OutboundBatchDriverEvent::Cutoff;
                } else {
                    pending::<()>().await;
                }
            };
            let time = OutboundTime::new(progress.clock(), super::wait_current);
            let mut receiver = callback
                .with(|| schedule_batch(&callback.scope(), source, &progress, &time, started, 129));
            assert_eq!(dispatched.get(), 130, "setup must not stop at a ready item");
            assert!(
                observed.borrow().waits.is_empty(),
                "{:?}",
                observed.borrow().waits
            );
            assert!(matches!(
                receiver
                    .as_mut()
                    .poll_next(&mut Context::from_waker(Waker::noop())),
                Poll::Ready(Some(OutboundBatchDriverEvent::Item { index: 0, .. }))
            ));
            assert_eq!(released.get(), usize::from(terminal));
            drop(receiver);
            assert_eq!(
                released.get(),
                1,
                "dropping a queued prefix releases its source"
            );
        }
    }

    #[test]
    fn callback_idle_consumer_observes_complete_pipeline_at_terminal_time() {
        use super::super::scope::schedule_batch;
        use edgezero_core::{OutboundBatchDriverEvent, OutboundScopeOwner, OutboundTime};

        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        observed.borrow_mut().spurious_heads = usize::MAX;
        let started = *now.lock().unwrap();
        let released = Rc::new(Cell::new(0));
        let head = progress.head(
            handle(1, 0, false, &released),
            budget(&now, 100, BudgetSource::PerCallTimeout),
        );
        let body = progress.body(
            handle(3, READ_BYTES * 8, false, &released),
            budget(&now, 100, BudgetSource::PerCallTimeout),
        );
        let finished = Rc::new(Cell::new(false));
        let terminal = Rc::clone(&finished);
        let clock = progress.clock();
        let source = stream! {
            head.receive().await.unwrap();
            assert_eq!(collect(body).await.unwrap(), READ_BYTES * 8);
            terminal.set(true);
            yield OutboundBatchDriverEvent::Item { index: 4, completed_at: clock.now(), outcome: Err(EdgeError::bad_gateway("terminal fixture")) };
        };
        let time = OutboundTime::new(progress.clock(), super::wait_current);
        let mut receiver = callback
            .with(|| schedule_batch(&callback.scope(), source, &progress, &time, started, 1));
        assert!(
            observed.borrow().waits.is_empty(),
            "scheduling never waits for the host"
        );
        assert!(
            receiver
                .as_mut()
                .poll_next(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        assert!(
            observed.borrow().waits.is_empty(),
            "readiness checks never wait for the host"
        );
        let response_scope = callback.with(OutboundScopeOwner::response_body);
        observed.borrow_mut().spurious_heads = 0;
        let deadline = budget(&now, 20, BudgetSource::Default).deadline;
        block_on(
            response_scope.run(
                progress.drive(async { super::wait_current(deadline, progress.clock()).await }),
            ),
        )
        .unwrap()
        .unwrap();
        assert!(
            finished.get(),
            "buffered completion runs during an unrelated wait"
        );
        assert_eq!(released.get(), 2);
        let Some(OutboundBatchDriverEvent::Item {
            index: 4,
            completed_at,
            ..
        }) = block_on(receiver.next())
        else {
            panic!("original indexed outcome");
        };
        assert_eq!(
            completed_at, started,
            "collection time must not replace terminal time"
        );
        drop(response_scope);
        drop(callback);
    }

    #[test]
    fn begun_readiness_records_ready_heads_without_a_host_wait() {
        use super::super::scope::begin;
        use edgezero_core::{OutboundScopeOwner, OutboundTime};

        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        observed.borrow_mut().spurious_heads = usize::MAX;
        let released = Rc::new(Cell::new(0));
        let head = progress.head(
            handle(1, 0, false, &released),
            budget(&now, 100, BudgetSource::PerCallTimeout),
        );
        let entered = *now.lock().unwrap();
        let mut pending = begin(
            &callback.scope(),
            Box::pin(async move {
                assert_eq!(head.receive().await?, 1);
                Err(EdgeError::bad_gateway("observed ready head"))
            }),
            &progress,
            &OutboundTime::new(progress.clock(), super::wait_current),
            entered,
        )
        .unwrap();
        observed.borrow_mut().spurious_heads = 0;
        observed.borrow_mut().polls.clear();
        assert!(
            pending.is_ready(),
            "a check must service an already-ready head"
        );
        assert!(pending.is_ready(), "the original outcome remains cached");
        assert_eq!(observed.borrow().polls, [1]);
        assert!(
            observed.borrow().waits.is_empty(),
            "{:?}",
            observed.borrow().waits
        );
        assert_eq!(released.get(), 1);
        assert_eq!(
            block_on(pending.collect()).unwrap_err().message(),
            "observed ready head"
        );
    }

    #[test]
    fn batch_readiness_records_a_complete_buffered_body_in_one_observation() {
        use super::super::{scope::schedule_batch, testing};
        use edgezero_core::{
            OutboundBatch, OutboundBatchCheck, OutboundBatchDriverEvent, OutboundRequest,
            OutboundScopeOwner, OutboundTime,
        };
        for length in [0, 100, READ_BYTES * 2, READ_BYTES * 64] {
            let callback = OutboundScopeOwner::callback();
            let (progress, observed, now) = fixture();
            observed.borrow_mut().spurious_heads = usize::MAX;
            let released = Rc::new(Cell::new(0));
            let entered = *now.lock().unwrap();
            let time = OutboundTime::new(progress.clock(), super::wait_current);
            let future =
                callback.with(|| buffered_readiness_pipeline(&progress, &now, &released, length));
            let sibling = progress.head(
                handle(0, 0, false, &released),
                budget(&now, 100, BudgetSource::PerCallTimeout),
            );
            let clock = progress.clock();
            let source = stream! {
                let response = future.await;
                yield OutboundBatchDriverEvent::Item {index:0,completed_at:clock.now(),outcome:response};
                sibling.receive().await.unwrap();
            };
            let receiver = callback
                .with(|| schedule_batch(&callback.scope(), source, &progress, &time, entered, 1));
            let context = testing::batch_context_for_requests(
                repeat_with(|| {
                    OutboundRequest::get("https://fixture.invalid/")
                        .unwrap()
                        .timeout(Duration::from_millis(100))
                })
                .take(2)
                .collect(),
                time,
                budget(&now, 200, BudgetSource::BatchCutoff).deadline,
            );
            let mut batch = OutboundBatch::from_driver(context, receiver, testing::owner());
            observed.borrow_mut().spurious_heads = 0;
            *now.lock().unwrap() = entered + Duration::from_millis(7);
            let OutboundBatchCheck::Item(item) = batch.check().unwrap() else {
                panic!("one observation must finalize the ready buffered body: {length}");
            };
            assert_eq!(item.index(), 0);
            let (_, result) = item.into_parts();
            assert_eq!(
                result.outcome.unwrap().body().as_bytes().unwrap().len(),
                length
            );
            *now.lock().unwrap() = entered + Duration::from_millis(50);
            assert_eq!(result.elapsed, Duration::from_millis(7));
            assert_eq!(
                observed.borrow().reads.len(),
                length.div_ceil(READ_BYTES) + 1
            );
            for _ in 0_usize..2 {
                assert!(matches!(
                    batch.check().unwrap(),
                    OutboundBatchCheck::Pending
                ));
            }
            assert!(
                observed.borrow().waits.is_empty(),
                "{:?}",
                observed.borrow().waits
            );
            assert_eq!(released.get(), 2);
            drop(batch);
            assert_eq!(released.get(), 3, "pending sibling is released once");
        }
    }

    #[test]
    fn begun_readiness_caches_a_complete_buffered_body_before_late_collection() {
        use super::super::scope::begin;
        use edgezero_core::{OutboundScopeOwner, OutboundTime};
        for length in [0, 100, READ_BYTES * 2, READ_BYTES * 64] {
            let callback = OutboundScopeOwner::callback();
            let (progress, observed, now) = fixture();
            observed.borrow_mut().spurious_heads = usize::MAX;
            let released = Rc::new(Cell::new(0));
            let entered = *now.lock().unwrap();
            let future =
                callback.with(|| buffered_readiness_pipeline(&progress, &now, &released, length));
            let mut pending = begin(
                &callback.scope(),
                future,
                &progress,
                &OutboundTime::new(progress.clock(), super::wait_current),
                entered,
            )
            .unwrap();
            observed.borrow_mut().spurious_heads = 0;
            *now.lock().unwrap() = entered + Duration::from_millis(7);
            assert!(
                pending.is_ready(),
                "one readiness check must finish {length} buffered bytes"
            );
            let reads = observed.borrow().reads.len();
            assert_eq!(reads, length.div_ceil(READ_BYTES) + 1);
            *now.lock().unwrap() = entered + Duration::from_millis(150);
            assert!(
                pending.is_ready(),
                "cached completion cannot become a late timeout"
            );
            assert_eq!(
                block_on(pending.collect())
                    .unwrap()
                    .body()
                    .as_bytes()
                    .unwrap()
                    .len(),
                length
            );
            assert_eq!(observed.borrow().reads.len(), reads);
            assert!(
                observed.borrow().waits.is_empty(),
                "{:?}",
                observed.borrow().waits
            );
            assert_eq!(released.get(), 2);
        }
    }

    #[test]
    fn batch_check_records_the_first_of_four_quarter_mebibyte_bodies() {
        use super::super::{scope::schedule_batch, testing};
        use edgezero_core::{
            OutboundBatch, OutboundBatchCheck, OutboundBatchDriverEvent, OutboundRequest,
            OutboundScopeOwner, OutboundTime,
        };
        use futures_util::stream::FuturesUnordered;
        let length = READ_BYTES * 16;
        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        observed.borrow_mut().spurious_heads = usize::MAX;
        let released = Rc::new(Cell::new(0));
        let entered = *now.lock().unwrap();
        let time = OutboundTime::new(progress.clock(), super::wait_current);
        let mut pipelines = FuturesUnordered::new();
        for index in 0_usize..4 {
            let future =
                callback.with(|| buffered_readiness_pipeline(&progress, &now, &released, length));
            let clock = progress.clock();
            pipelines.push(async move {
                let outcome = future.await;
                OutboundBatchDriverEvent::Item {
                    index,
                    completed_at: clock.now(),
                    outcome,
                }
            });
        }
        let source = stream! { while let Some(item) = pipelines.next().await { yield item; } };
        let receiver = callback
            .with(|| schedule_batch(&callback.scope(), source, &progress, &time, entered, 4));
        let context = testing::batch_context_for_requests(
            repeat_with(|| {
                OutboundRequest::get("https://fixture.invalid/")
                    .unwrap()
                    .timeout(Duration::from_millis(100))
            })
            .take(4)
            .collect(),
            time,
            budget(&now, 200, BudgetSource::BatchCutoff).deadline,
        );
        let mut batch = OutboundBatch::from_driver(context, receiver, testing::owner());
        observed.borrow_mut().spurious_heads = 0;
        *now.lock().unwrap() = entered + Duration::from_millis(7);
        let OutboundBatchCheck::Item(item) = batch.check().unwrap() else {
            panic!("one observation must finalize the first arrived buffered body");
        };
        let (_, result) = item.into_parts();
        assert_eq!(result.elapsed, Duration::from_millis(7));
        assert_eq!(
            result.outcome.unwrap().body().as_bytes().unwrap().len(),
            length
        );
        assert!(
            observed.borrow().waits.is_empty(),
            "{:?}",
            observed.borrow().waits
        );
    }

    fn buffered_readiness_pipeline(
        progress: &Progress<TestTransport>,
        now: &Arc<Mutex<MonotonicInstant>>,
        released: &Rc<Cell<usize>>,
        length: usize,
    ) -> OutboundFuture<edgezero_core::OutboundResponse> {
        use super::super::testing;
        use edgezero_core::http::{HeaderMap, StatusCode};
        use edgezero_core::{
            OutboundHead, OutboundHeaderFidelity, OutboundHeaderInput, OutboundRequest,
            OutboundTime,
        };
        let selected = budget(now, 100, BudgetSource::PerCallTimeout);
        let request = OutboundRequest::get("https://fixture.invalid/")
            .unwrap()
            .timeout(Duration::from_millis(100))
            .max_response_bytes(u64::try_from(length).unwrap());
        let (_, context) = testing::batch_dispatch(
            request,
            OutboundTime::new(progress.clock(), super::wait_current),
            budget(now, 200, BudgetSource::BatchCutoff).deadline,
        )
        .into_parts();
        let head = progress.head(handle(1, 0, false, released), selected);
        let driver = progress.clone();
        let release = Rc::clone(released);
        Box::pin(async move {
            head.receive().await?;
            let body = driver.body(handle(2, length, false, &release), selected);
            OutboundHead::new(
                StatusCode::OK,
                OutboundHeaderInput::new(
                    "fastly",
                    HeaderMap::new(),
                    OutboundHeaderFidelity::AdapterVisibleFields,
                ),
                body,
                context,
                testing::owner(),
            )?
            .finish()
            .await
        })
    }

    #[test]
    fn batch_readiness_records_arrival_before_later_collection() {
        use super::super::scope::schedule_batch;
        use edgezero_core::{OutboundBatchDriverEvent, OutboundScopeOwner, OutboundTime};

        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        observed.borrow_mut().spurious_heads = usize::MAX;
        let released = Rc::new(Cell::new(0));
        let head = progress.head(
            handle(1, 0, false, &released),
            budget(&now, 100, BudgetSource::PerCallTimeout),
        );
        let entered = *now.lock().unwrap();
        let clock = progress.clock();
        let source = stream! {
            assert_eq!(head.receive().await.unwrap(), 1);
            yield OutboundBatchDriverEvent::Item {
                index: 0,
                completed_at: clock.now(),
                outcome: Err(EdgeError::bad_gateway("observed ready head")),
            };
        };
        let mut receiver = callback.with(|| {
            schedule_batch(
                &callback.scope(),
                source,
                &progress,
                &OutboundTime::new(progress.clock(), super::wait_current),
                entered,
                1,
            )
        });
        observed.borrow_mut().spurious_heads = 0;
        *now.lock().unwrap() = entered + Duration::from_millis(7);
        let event = receiver
            .as_mut()
            .poll_next(&mut Context::from_waker(Waker::noop()));
        let Poll::Ready(Some(OutboundBatchDriverEvent::Item { completed_at, .. })) = event else {
            panic!("a nonblocking observation must service the ready outcome");
        };
        *now.lock().unwrap() = entered + Duration::from_millis(50);
        assert_eq!(completed_at, entered + Duration::from_millis(7));
        assert!(
            observed.borrow().waits.is_empty(),
            "{:?}",
            observed.borrow().waits
        );
        assert_eq!(released.get(), 1);
    }

    #[test]
    fn readiness_records_an_error_before_a_sibling_advances_the_clock() {
        use super::super::{scope::schedule_batch, testing};
        use edgezero_core::{
            OutboundBatch, OutboundBatchCheck, OutboundBatchDriverEvent, OutboundRequest,
            OutboundScopeOwner, OutboundTime,
        };
        use futures_util::stream::FuturesUnordered;
        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        let entered = *now.lock().unwrap();
        let released = Rc::new(Cell::new(0));
        observed.borrow_mut().spurious_heads = usize::MAX;
        observed.borrow_mut().source_error = true;
        let mut pipelines = FuturesUnordered::new();
        for index in 0_usize..2 {
            let head = progress.head(
                handle(u32::try_from(index + 1).unwrap(), 0, false, &released),
                budget(&now, 100, BudgetSource::PerCallTimeout),
            );
            let clock = progress.clock();
            pipelines.push(async move {
                let outcome = head.receive().await.and_then(|_| {
                    Err(EdgeError::internal(anyhow::anyhow!(
                        "error fixture cannot succeed"
                    )))
                });
                OutboundBatchDriverEvent::Item {
                    index,
                    completed_at: clock.now(),
                    outcome,
                }
            });
        }
        let source = stream! { while let Some(item) = pipelines.next().await { yield item; } };
        let time = OutboundTime::new(progress.clock(), super::wait_current);
        let context = testing::batch_context_for_requests(
            repeat_with(|| {
                OutboundRequest::get("https://fixture.invalid/")
                    .unwrap()
                    .timeout(Duration::from_millis(100))
            })
            .take(2)
            .collect(),
            time.clone(),
            Deadline::at_instant(entered + Duration::from_secs(1)),
        );
        let scheduled = callback
            .with(|| schedule_batch(&callback.scope(), source, &progress, &time, entered, 1));
        let mut batch = OutboundBatch::from_driver(context, scheduled, testing::owner());
        observed.borrow_mut().spurious_heads = 0;
        observed.borrow_mut().advance_on_head = Some((2, entered + Duration::from_millis(150)));
        *now.lock().unwrap() = entered + Duration::from_millis(5);
        let OutboundBatchCheck::Item(item) = batch.check().unwrap() else {
            panic!("first terminal error must be recorded");
        };
        assert_eq!(item.index(), 0);
        assert_eq!(item.result().elapsed, Duration::from_millis(5));
        assert!(matches!(
            item.result().outcome,
            Err(EdgeError::BadGateway { .. })
        ));
        assert!(
            observed.borrow().waits.is_empty(),
            "{:?}",
            observed.borrow().waits
        );
        drop(batch);
        assert_eq!(released.get(), 2);
    }

    #[test]
    fn independent_driver_preserves_terminal_error_before_foreign_clock_advance() {
        use super::super::{scope::schedule_batch, testing};
        use edgezero_core::{
            OutboundBatch, OutboundBatchDriverEvent, OutboundRequest, OutboundScopeOwner,
            OutboundTime,
        };

        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        let entered = *now.lock().unwrap();
        let released = Rc::new(Cell::new(0));
        let armed = Rc::new(Cell::new(false));
        observed.borrow_mut().spurious_heads = usize::MAX;
        observed.borrow_mut().source_error = true;
        let time = OutboundTime::new(progress.clock(), super::wait_current);
        let mut receivers = Vec::new();
        for id in 1_u32..=2 {
            let millis = if id == 1 { 100 } else { 1000 };
            let failure = OutboundExchangeFailure::default();
            let head = progress.with_exchange_failure(failure.clone()).head(
                handle(id, 0, false, &released),
                budget(&now, millis, BudgetSource::PerCallTimeout),
            );
            let arm = Rc::clone(&armed);
            let enable = Rc::clone(&observed);
            let engine = Rc::clone(&progress.state);
            let clock = progress.clock();
            let source = stream! {
                if id == 2 {
                    poll_fn(move |_| {
                        if arm.get() {
                            enable.borrow_mut().spurious_heads = 0;
                            engine.borrow_mut().cursor = 0;
                            Poll::Ready(())
                        } else {
                            Poll::Pending
                        }
                    }).await;
                }
                let outcome = head.receive().await.and_then(|_| {
                    Err(EdgeError::internal(anyhow::anyhow!("error fixture cannot succeed")))
                });
                yield OutboundBatchDriverEvent::Item {
                    index: 0, completed_at: failure.observed_at().unwrap_or_else(|| clock.now()), outcome,
                };
            };
            let request = OutboundRequest::get("https://fixture.invalid/").unwrap();
            let context = testing::batch_context_for_requests(
                vec![request.timeout(Duration::from_millis(millis))],
                time.clone(),
                Deadline::at_instant(entered + Duration::from_secs(1)),
            );
            let driver = callback
                .with(|| schedule_batch(&callback.scope(), source, &progress, &time, entered, 1));
            receivers.push(OutboundBatch::from_driver(
                context,
                driver,
                testing::owner(),
            ));
        }
        observed.borrow_mut().advance_on_head = Some((2, entered + Duration::from_millis(150)));
        *now.lock().unwrap() = entered + Duration::from_millis(5);
        armed.set(true);
        assert!(
            callback
                .with(
                    || progress.poll_once(&mut Context::from_waker(Waker::noop()), &mut |_| {
                        Poll::Pending::<()>
                    },)
                )
                .is_pending()
        );
        assert_eq!(*now.lock().unwrap(), entered + Duration::from_millis(150));
        assert_eq!(
            observed.borrow().terminal_heads,
            [
                (1, entered + Duration::from_millis(5)),
                (2, entered + Duration::from_millis(150)),
            ],
            "the first error must actually be observed before the foreign clock advance"
        );
        let completed =
            block_on(receivers.remove(0).collect()).expect("late collection keeps original result");
        let [edgezero_core::OutboundCollectedSlot::Resolved(result)] = completed.slots() else {
            panic!("collection must preserve the original terminal slot");
        };
        assert_eq!(result.elapsed, Duration::from_millis(5));
        assert!(matches!(
            result.outcome,
            Err(EdgeError::BadGateway {
                reason: BadGatewayReason::Transport,
                ..
            })
        ));
        drop(receivers);
        assert_eq!(released.get(), 2);
    }

    #[test]
    #[cfg(feature = "fastly")]
    fn plain_send_preserves_body_failure_before_foreign_clock_advance() {
        use edgezero_core::{OutboundRequest, OutboundTime};

        let (progress, observed, now) = fixture();
        let entered = *now.lock().unwrap();
        let released = Rc::new(Cell::new(0));
        observed.borrow_mut().blocked_body = Some(1);
        observed.borrow_mut().spurious_heads = usize::MAX;
        observed.borrow_mut().source_error = true;
        SEND_FIXTURE.with(|saved| {
            saved.replace(Some(SendFixture {
                progress: progress.clone(),
                released: Rc::clone(&released),
            }))
        });
        let fixture_owner = edgezero_core::OutboundExchangeOwner::new(|| {
            SEND_FIXTURE.with(|saved| drop(saved.borrow_mut().take()));
        });
        let time = OutboundTime::new(progress.clock(), super::wait_current);
        let client = super::super::testing::scripted(time, scripted_send_head);
        let mut first = client.send(
            OutboundRequest::get("https://fixture.invalid/first")
                .unwrap()
                .timeout(Duration::from_millis(100)),
        );
        let mut second = client.send(
            OutboundRequest::get("https://fixture.invalid/second")
                .unwrap()
                .timeout(Duration::from_secs(1)),
        );
        let mut cx = Context::from_waker(Waker::noop());
        for future in [&mut first, &mut second] {
            assert!(matches!(
                progress.poll_once(&mut cx, &mut |inner| Poll::Ready(
                    future.as_mut().poll(inner)
                )),
                Poll::Ready(Ok(Poll::Pending))
            ));
        }
        assert!(
            observed.borrow().reads.is_empty(),
            "{:?}",
            observed.borrow().reads
        );
        observed.borrow_mut().blocked_body = None;
        observed.borrow_mut().spurious_heads = 1;
        observed.borrow_mut().advance_on_head = Some((2, entered + Duration::from_millis(150)));
        *now.lock().unwrap() = entered + Duration::from_millis(5);
        progress.state.borrow_mut().cursor = 0;
        for milliseconds in [5, 150] {
            assert!(
                progress
                    .poll_once(&mut cx, &mut |inner| second.as_mut().poll(inner))
                    .is_pending()
            );
            assert_eq!(
                *now.lock().unwrap(),
                entered + Duration::from_millis(milliseconds)
            );
        }
        assert_eq!(*now.lock().unwrap(), entered + Duration::from_millis(150));
        assert_eq!(
            observed.borrow().terminal_bodies,
            [(1, entered + Duration::from_millis(5))]
        );
        assert_eq!(
            observed.borrow().terminal_heads,
            [(2, entered + Duration::from_millis(150))]
        );
        let Poll::Ready(Err(error)) = first.as_mut().poll(&mut cx) else {
            panic!("the retained source error must resolve plain Send");
        };
        assert_body_source_failure(&error);
        assert_eq!(observed.borrow().reads, [1]);
        assert_eq!(observed.borrow().waits, [1]);
        assert_eq!(observed.borrow().domains, [vec![1]]);
        drop((first, second, fixture_owner));
        assert_eq!(released.get(), 2);
    }

    #[cfg(feature = "fastly")]
    fn scripted_send_head(
        request: edgezero_core::OutboundDispatchRequest,
    ) -> OutboundFuture<edgezero_core::OutboundHead> {
        use edgezero_core::http::{HeaderMap, StatusCode};
        use edgezero_core::{OutboundHead, OutboundHeaderFidelity, OutboundHeaderInput};

        let (parts, context) = request.into_parts();
        let (progress, released) = SEND_FIXTURE.with(|saved| {
            let stored = saved.borrow();
            let fixture = stored.as_ref().expect("installed Send fixture");
            (fixture.progress.clone(), Rc::clone(&fixture.released))
        });
        let progress = progress.with_exchange_failure(context.exchange_failure());
        Box::pin(async move {
            let budget = context.budget();
            if parts.uri.path() == "/second" {
                progress
                    .head(handle(2, 0, true, &released), budget)
                    .receive()
                    .await?;
            }
            OutboundHead::new(
                StatusCode::OK,
                OutboundHeaderInput::new(
                    "fastly",
                    HeaderMap::new(),
                    OutboundHeaderFidelity::AdapterVisibleFields,
                ),
                progress.body(handle(1, 1, false, &released), budget),
                context,
                super::super::testing::owner(),
            )
        })
    }

    #[test]
    #[cfg(feature = "fastly")]
    fn independent_driver_preserves_body_failure_before_foreign_clock_advance() {
        use super::super::{fastly_impl::race_deadline, scope::schedule_batch, testing};
        use edgezero_core::{
            OutboundBatch, OutboundBatchDriverEvent, OutboundCollectedSlot, OutboundRequest,
            OutboundScopeOwner, OutboundTime,
        };

        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        let entered = *now.lock().unwrap();
        let released = Rc::new(Cell::new(0));
        let armed = Rc::new(Cell::new(false));
        let finish_polls = Rc::new(Cell::new(0_usize));
        observed.borrow_mut().blocked_body = Some(1);
        observed.borrow_mut().spurious_heads = usize::MAX;
        observed.borrow_mut().source_error = true;
        let time = OutboundTime::new(progress.clock(), super::wait_current);
        let cutoff = Deadline::at_instant(entered + Duration::from_secs(1));
        let mut receivers = Vec::new();
        for id in 1_u32..=2 {
            let millis = if id == 1 { 100 } else { 1000 };
            let failure = OutboundExchangeFailure::default();
            let selected = progress.with_exchange_failure(failure.clone());
            let slot_budget = budget(&now, millis, BudgetSource::PerCallTimeout);
            let request = || {
                OutboundRequest::get("https://fixture.invalid/")
                    .unwrap()
                    .timeout(Duration::from_millis(millis))
            };
            let future: OutboundFuture<edgezero_core::OutboundResponse> = if id == 1 {
                let (_, context) =
                    testing::batch_dispatch(request(), time.clone(), cutoff).into_parts();
                pending_buffered_error(&selected, context, &released, Rc::clone(&finish_polls))
            } else {
                let head = selected.head(handle(id, 0, false, &released), slot_budget);
                armed_foreign_head_error(head, Rc::clone(&armed), &progress)
            };
            let paired = time.clone();
            let clock = progress.clock();
            let source = stream! {
                let outcome = race_deadline(future, slot_budget, &paired, &failure).await;
                yield OutboundBatchDriverEvent::Item {
                    index: 0, completed_at: failure.observed_at().unwrap_or_else(|| clock.now()), outcome,
                };
            };
            let context =
                testing::batch_context_for_requests(vec![request()], time.clone(), cutoff);
            let driver = callback
                .with(|| schedule_batch(&callback.scope(), source, &progress, &time, entered, 1));
            receivers.push(OutboundBatch::from_driver(
                context,
                driver,
                testing::owner(),
            ));
        }
        let prior_polls = finish_polls.get();
        assert!(
            prior_polls > 0,
            "the buffered body read must already be pending"
        );
        observed.borrow_mut().advance_on_head = Some((2, entered + Duration::from_millis(150)));
        *now.lock().unwrap() = entered + Duration::from_millis(5);
        armed.set(true);
        assert!(
            callback
                .with(
                    || progress.poll_once(&mut Context::from_waker(Waker::noop()), &mut |_| {
                        Poll::Pending::<()>
                    },)
                )
                .is_pending()
        );
        assert_eq!(*now.lock().unwrap(), entered + Duration::from_millis(150));
        assert_eq!(
            observed.borrow().terminal_bodies,
            [(1, entered + Duration::from_millis(5))]
        );
        let polls_after_observation = finish_polls.get();
        let completed = block_on(receivers.remove(0).collect()).unwrap();
        let [OutboundCollectedSlot::Resolved(result)] = completed.slots() else {
            panic!("the original body error must resolve its slot");
        };
        assert_body_source_failure(result.outcome.as_ref().unwrap_err());
        assert_eq!(result.elapsed, Duration::from_millis(5));
        assert_eq!(
            finish_polls.get(),
            polls_after_observation,
            "retained error must win before polling decoded body again"
        );
        assert_eq!(observed.borrow().reads, [1]);
        assert!(
            observed.borrow().waits.is_empty(),
            "{:?}",
            observed.borrow().waits
        );
        drop(receivers);
        assert_eq!(released.get(), 2);
    }

    #[cfg(feature = "fastly")]
    fn assert_body_source_failure(error: &EdgeError) {
        assert!(
            matches!(
                error,
                EdgeError::BadGateway {
                    reason: BadGatewayReason::Transport,
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(
            error.provider_failure_detail(),
            source_failure().provider_failure_detail()
        );
    }

    #[cfg(feature = "fastly")]
    fn pending_buffered_error(
        progress: &Progress<TestTransport>,
        context: edgezero_core::OutboundResponseContext,
        released: &Rc<Cell<usize>>,
        polls: Rc<Cell<usize>>,
    ) -> OutboundFuture<edgezero_core::OutboundResponse> {
        use edgezero_core::http::{HeaderMap, StatusCode};
        use edgezero_core::{OutboundHead, OutboundHeaderFidelity, OutboundHeaderInput};

        let budget = context.budget();
        let head = OutboundHead::new(
            StatusCode::OK,
            OutboundHeaderInput::new(
                "fastly",
                HeaderMap::new(),
                OutboundHeaderFidelity::AdapterVisibleFields,
            ),
            progress.body(handle(1, 1, false, released), budget),
            context,
            super::super::testing::owner(),
        )
        .unwrap();
        let mut finish = head.finish();
        Box::pin(poll_fn(move |cx| {
            polls.set(polls.get() + 1);
            finish.as_mut().poll(cx)
        }))
    }

    #[cfg(feature = "fastly")]
    fn armed_foreign_head_error(
        head: super::Lease<TestTransport>,
        arm: Rc<Cell<bool>>,
        progress: &Progress<TestTransport>,
    ) -> OutboundFuture<edgezero_core::OutboundResponse> {
        let enable = Rc::clone(&progress.state.borrow().transport.observations);
        let engine = Rc::clone(&progress.state);
        Box::pin(async move {
            poll_fn(move |_| {
                if arm.get() {
                    enable.borrow_mut().blocked_body = None;
                    enable.borrow_mut().spurious_heads = 0;
                    engine.borrow_mut().cursor = 0;
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
            .await;
            head.receive().await?;
            Err(EdgeError::internal(anyhow::anyhow!(
                "error fixture cannot succeed"
            )))
        })
    }

    #[test]
    fn readiness_preserves_original_slot_deadlines_and_completion_order() {
        use super::super::{scope::schedule_batch, testing};
        use edgezero_core::{
            OutboundBatch, OutboundBatchCheck, OutboundBatchDriverEvent, OutboundBatchTermination,
            OutboundCollectedSlot, OutboundRequest, OutboundScopeOwner, OutboundTime,
        };
        use futures_util::stream::FuturesUnordered;

        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        let entered = *now.lock().unwrap();
        let durations = [120_u64, 110, 140, 130].map(Duration::from_millis);
        let released = Rc::new(Cell::new(0));
        let mut pipelines = FuturesUnordered::new();
        for (index, duration) in durations.into_iter().enumerate() {
            let head = progress.head(
                handle(0, 0, false, &released),
                budget(
                    &now,
                    u64::try_from(duration.as_millis()).unwrap(),
                    BudgetSource::PerCallTimeout,
                ),
            );
            let clock = progress.clock();
            pipelines.push(async move {
                let outcome = head.receive().await.and_then(|_| {
                    Err(EdgeError::internal(anyhow::anyhow!(
                        "pending fixture head cannot succeed"
                    )))
                });
                OutboundBatchDriverEvent::Item {
                    index,
                    completed_at: clock.now(),
                    outcome,
                }
            });
        }
        let source = stream! {
            while let Some(item) = pipelines.next().await { yield item; }
        };
        let time = OutboundTime::new(progress.clock(), super::wait_current);
        let context = testing::batch_context_for_requests(
            durations
                .into_iter()
                .map(|duration| {
                    OutboundRequest::get("https://fixture.invalid/")
                        .unwrap()
                        .timeout(duration)
                })
                .collect(),
            time.clone(),
            Deadline::at_instant(entered + Duration::from_secs(1)),
        );
        let scheduled = callback
            .with(|| schedule_batch(&callback.scope(), source, &progress, &time, entered, 1));
        let mut batch = OutboundBatch::from_driver(context, scheduled, testing::owner());
        for index in [1, 0] {
            *now.lock().unwrap() = entered + durations[index];
            let OutboundBatchCheck::Item(item) = batch.check().unwrap() else {
                panic!("expired slot must be observable without a wait");
            };
            assert_eq!(item.index(), index);
            assert_eq!(item.result().elapsed, durations[index]);
            assert!(matches!(
                item.result().outcome,
                Err(EdgeError::GatewayTimeout {
                    cause: BudgetSource::PerCallTimeout,
                    ..
                })
            ));
        }
        *now.lock().unwrap() = entered + Duration::from_millis(150);
        let result = block_on(batch.collect()).unwrap();
        assert_eq!(result.termination(), OutboundBatchTermination::Completed);
        for slot in &result.slots()[..2] {
            assert!(matches!(slot, OutboundCollectedSlot::AlreadyDelivered));
        }
        for index in [2, 3] {
            let OutboundCollectedSlot::Resolved(slot) = &result.slots()[index] else {
                panic!("expected positional timeout result");
            };
            assert_eq!(slot.elapsed, durations[index]);
            assert!(matches!(
                slot.outcome,
                Err(EdgeError::GatewayTimeout {
                    cause: BudgetSource::PerCallTimeout,
                    ..
                })
            ));
        }
        assert_eq!(released.get(), durations.len());
        assert!(
            observed.borrow().waits.is_empty(),
            "{:?}",
            observed.borrow().waits
        );
    }

    #[test]
    fn begin_runs_without_collection_and_readiness_never_waits() {
        use super::super::scope::begin;
        use edgezero_core::{OutboundScopeOwner, OutboundTime};
        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        let released = Rc::new(Cell::new(0));
        let body = progress.body(
            handle(7, READ_BYTES * 8 + 1, false, &released),
            budget(&now, 100, BudgetSource::PerCallTimeout),
        );
        let entered = *now.lock().unwrap();
        let mut pending = begin(
            &callback.scope(),
            Box::pin(async move {
                assert_eq!(collect(body).await?, READ_BYTES * 8 + 1);
                Err(EdgeError::bad_gateway("complete pipeline failure"))
            }),
            &progress,
            &OutboundTime::new(progress.clock(), super::wait_current),
            entered,
        )
        .unwrap();
        assert!(
            pending.is_ready(),
            "already-ready buffered work finishes without waiting"
        );
        assert!(
            observed.borrow().waits.is_empty(),
            "{:?}",
            observed.borrow().waits
        );
        let deadline = budget(&now, 20, BudgetSource::Default).deadline;
        block_on(
            callback.run(
                progress.drive(async { super::wait_current(deadline, progress.clock()).await }),
            ),
        )
        .unwrap()
        .unwrap();
        assert_eq!(released.get(), 1);
        assert!(pending.is_ready());
        assert!(pending.is_ready(), "readiness does not consume the error");
        assert_eq!(
            block_on(pending.collect()).unwrap_err().message(),
            "complete pipeline failure"
        );
        drop(callback);
    }

    #[test]
    fn collected_begin_stream_outlives_callback_and_pending_cancellation() {
        use super::super::scope::begin;
        use edgezero_core::http::{HeaderMap, Method, StatusCode};
        use edgezero_core::{
            Body, ContentTypeProvenance, OutboundResponse, OutboundScopeOwner, OutboundTime,
        };
        let callback = OutboundScopeOwner::callback();
        let (progress, observed, now) = fixture();
        let released = Rc::new(Cell::new(0));
        let body = progress.body(
            handle(9, 42, false, &released),
            budget(&now, 100, BudgetSource::PerCallTimeout),
        );
        let response = OutboundResponse::new(
            Method::GET,
            StatusCode::OK,
            HeaderMap::new(),
            Body::from_stream(body),
            progress.clock(),
            ContentTypeProvenance::Unknown,
        );
        let entered = *now.lock().unwrap();
        let pending = begin(
            &callback.scope(),
            Box::pin(async move { Ok(response) }),
            &progress,
            &OutboundTime::new(progress.clock(), super::wait_current),
            entered,
        )
        .unwrap();
        let collected = block_on(pending.collect()).unwrap();
        drop(callback);
        assert_eq!(
            released.get(),
            0,
            "stream owns its transport after successful collection"
        );
        assert!(
            observed.borrow().reads.is_empty(),
            "{:?}",
            observed.borrow().reads
        );
        assert_eq!(
            block_on(collected.into_bytes_bounded(42)).unwrap().len(),
            42
        );
        assert_eq!(released.get(), 1);
    }

    #[test]
    fn self_woken_source_yield_skips_host_wait_with_live_deadline() {
        for nested in [false, true] {
            let (progress, observed, now) = fixture();
            let selected = budget(&now, 30_000, BudgetSource::RequestDeadline);
            let start = *now.lock().expect("clock");
            let mut timer =
                progress.with_current(|| super::wait_current(selected.deadline, progress.clock()));
            let mut yielded = false;
            let source = poll_fn(move |cx| {
                if yielded {
                    return Poll::Ready(());
                }
                assert!(timer.as_mut().poll(cx).is_pending());
                yielded = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            });
            let source: Pin<Box<dyn Future<Output = ()>>> = if nested {
                Box::pin(async { progress.drive(source).await.expect("nested progress") })
            } else {
                Box::pin(source)
            };
            let mut operation = Box::pin(progress.drive(source));
            let wake_count = Arc::new(WakeCount(AtomicUsize::new(0)));
            let waker = Waker::from(Arc::clone(&wake_count));
            let mut context = Context::from_waker(&waker);
            assert!(operation.as_mut().poll(&mut context).is_pending());
            assert!(wake_count.0.load(Ordering::SeqCst) > 0);
            assert!(
                observed.borrow().waits.is_empty(),
                "a ready-to-repoll source must not sleep until its deadline"
            );
            assert_eq!(*now.lock().expect("clock"), start);
            assert!(matches!(
                operation.as_mut().poll(&mut context),
                Poll::Ready(Ok(()))
            ));
        }
    }

    #[test]
    fn retained_source_waker_skips_wait_after_a_later_poll() {
        let (progress, observed, now) = fixture();
        let selected = budget(&now, 30_000, BudgetSource::RequestDeadline);
        let start = *now.lock().expect("clock");
        let releases = Rc::new(Cell::new(0));
        let head = progress.head(handle(101, 0, false, &releases), selected);
        let mut timer =
            progress.with_current(|| super::wait_current(selected.deadline, progress.clock()));
        let mut retained: Option<Waker> = None;
        let mut yielded = false;
        let source = poll_fn(move |cx| {
            if yielded {
                return Poll::Ready(());
            }
            assert!(timer.as_mut().poll(cx).is_pending());
            if let Some(waker) = &retained {
                yielded = true;
                waker.wake_by_ref();
            } else {
                retained = Some(cx.waker().clone());
            }
            Poll::Pending
        });
        let mut operation = Box::pin(progress.drive(source));
        let wake_count = Arc::new(WakeCount(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&wake_count));
        let mut context = Context::from_waker(&waker);
        assert!(operation.as_mut().poll(&mut context).is_pending());
        assert_eq!(observed.borrow().waits.len(), 1);
        let notifications = Arc::new(WakeCount(AtomicUsize::new(0)));
        let replacement = Waker::from(Arc::clone(&notifications));
        let mut replaced_context = Context::from_waker(&replacement);
        assert!(operation.as_mut().poll(&mut replaced_context).is_pending());
        assert!(notifications.0.load(Ordering::SeqCst) > 0);
        assert_eq!(
            observed.borrow().waits.len(),
            1,
            "a retained source waker still makes the current operation runnable"
        );
        assert_eq!(*now.lock().expect("clock"), start);
        assert!(matches!(
            operation.as_mut().poll(&mut replaced_context),
            Poll::Ready(Ok(()))
        ));
        drop(head);
        assert_eq!(releases.get(), 1);
    }

    #[test]
    fn self_woken_poll_preserves_later_host_waits_and_expiry_publication() {
        for expires_during_yield in [false, true] {
            let (progress, observed, now) = fixture();
            let selected = budget(&now, 200, BudgetSource::RequestDeadline);
            let mut timer =
                progress.with_current(|| super::wait_current(selected.deadline, progress.clock()));
            let source_now = Arc::clone(&now);
            let mut yielded = false;
            let source = poll_fn(move |cx| {
                if yielded {
                    timer.as_mut().poll(cx)
                } else {
                    assert!(timer.as_mut().poll(cx).is_pending());
                    yielded = true;
                    if expires_during_yield {
                        *source_now.lock().expect("clock") = selected.deadline.instant();
                    }
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
            });
            let mut operation = Box::pin(progress.drive(source));
            let mut context = Context::from_waker(Waker::noop());
            assert!(operation.as_mut().poll(&mut context).is_pending());
            assert!(
                observed.borrow().waits.is_empty(),
                "{:?}",
                observed.borrow().waits
            );
            assert_eq!(
                progress
                    .state
                    .borrow()
                    .timers
                    .values()
                    .next()
                    .unwrap()
                    .outcome
                    .is_some(),
                expires_during_yield,
                "expiry must still be published during a self-woken turn"
            );
            if !expires_during_yield {
                assert!(operation.as_mut().poll(&mut context).is_pending());
                assert_eq!(observed.borrow().waits, [200]);
                assert!(operation.as_mut().poll(&mut context).is_pending());
                assert!(
                    progress
                        .state
                        .borrow()
                        .timers
                        .values()
                        .next()
                        .unwrap()
                        .outcome
                        .is_some()
                );
            }
            assert_eq!(*now.lock().expect("clock"), selected.deadline.instant());
            assert!(matches!(
                operation.as_mut().poll(&mut context),
                Poll::Ready(Ok(Ok(())))
            ));
            assert!(progress.state.borrow().timers.is_empty());
        }
    }

    #[test]
    fn nested_wait_is_bounded_by_all_ancestor_deadlines() {
        let (parent, parent_observed, now) = fixture();
        let (middle, middle_observed, _) = fixture_at(Arc::clone(&now));
        let (child, child_observed, _) = fixture_at(Arc::clone(&now));
        let released = Rc::new(Cell::new(0));
        let selected = budget(&now, 200, BudgetSource::RequestDeadline);
        let parent_head = parent.head(handle(0, 0, false, &released), selected);
        let middle_head = middle.head(
            handle(0, 0, false, &released),
            budget(&now, 1_000, BudgetSource::Default),
        );
        let child_head = child.head(
            handle(0, 0, false, &released),
            budget(&now, 10_000, BudgetSource::Default),
        );
        let mut operation = Box::pin(parent.drive(middle.drive(child.drive(child_head.receive()))));
        assert!(
            operation
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        assert_eq!(child_observed.borrow().waits, [200]);
        assert!(
            middle_observed.borrow().waits.is_empty(),
            "{:?}",
            middle_observed.borrow().waits
        );
        assert!(
            parent_observed.borrow().waits.is_empty(),
            "{:?}",
            parent_observed.borrow().waits
        );
        assert_eq!(*now.lock().expect("clock"), selected.deadline.instant());
        drop(operation);
        assert!(matches!(
            block_on(parent_head.receive()),
            Err(EdgeError::GatewayTimeout {
                cause: BudgetSource::RequestDeadline,
                ..
            })
        ));
        drop(middle_head);
        assert_eq!(released.get(), 3);
    }

    #[test]
    fn custom_pair_upload_boundary_limits_child_without_parent_slots_or_timers() {
        let (parent, parent_observed, now) = fixture();
        let (child, child_observed, _) = fixture_at(Arc::clone(&now));
        let selected = budget(&now, 200, BudgetSource::RequestDeadline);
        parent.state.borrow_mut().boundary = Some(selected.deadline);
        let clock = parent.state.borrow().clock.clone();
        let registered = Arc::new(AtomicWaker::new());
        let time = edgezero_core::OutboundTime::new(clock, move |deadline, timer_clock| {
            let waiter = Arc::clone(&registered);
            Box::pin(poll_fn(move |cx| {
                waiter.register(cx.waker());
                if deadline.is_expired_at(timer_clock.now()) {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                }
            }))
        });
        let mut timer = time.wait_until(selected.deadline);
        let released = Rc::new(Cell::new(0));
        let child_head = child.head(
            handle(0, 0, false, &released),
            budget(&now, 10_000, BudgetSource::Default),
        );
        let mut source = Box::pin(child.drive(child_head.receive()));
        let mut operation = Box::pin(parent.drive(poll_fn(|cx| {
            if let Poll::Ready(result) = timer.as_mut().poll(cx) {
                return Poll::Ready(result);
            }
            assert!(source.as_mut().poll(cx).is_pending());
            Poll::Pending
        })));
        let mut context = Context::from_waker(Waker::noop());
        assert!(operation.as_mut().poll(&mut context).is_pending());
        assert!(parent.state.borrow().slots.is_empty());
        assert!(parent.state.borrow().timers.is_empty());
        assert_eq!(child_observed.borrow().waits, [200]);
        assert!(
            parent_observed.borrow().waits.is_empty(),
            "{:?}",
            parent_observed.borrow().waits
        );
        assert_eq!(*now.lock().expect("clock"), selected.deadline.instant());
        assert!(matches!(
            operation.as_mut().poll(&mut context),
            Poll::Ready(Ok(Ok(())))
        ));
        drop(operation);
        drop(source);
        assert_eq!(released.get(), 1);
    }

    #[test]
    fn child_turn_and_ready_result_repoll_parent_without_another_selection() {
        let (parent, parent_observed, now) = fixture();
        let (child, child_observed, _) = fixture_at(Arc::clone(&now));
        let released = Rc::new(Cell::new(0));
        let selected = budget(&now, 1_000, BudgetSource::Default);
        let parent_head = parent.head(handle(0, 0, false, &released), selected);
        let child_head = child.head(handle(101, 0, false, &released), selected);
        let wake_count = Arc::new(WakeCount(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&wake_count));
        let mut context = Context::from_waker(&waker);
        let mut operation = Box::pin(parent.drive(async {
            assert_eq!(
                child.drive(child_head.receive()).await.unwrap().unwrap(),
                101
            );
            pending::<()>().await;
        }));
        assert!(operation.as_mut().poll(&mut context).is_pending());
        assert_eq!(child_observed.borrow().polls, [101]);
        assert!(
            parent_observed.borrow().waits.is_empty(),
            "{:?}",
            parent_observed.borrow().waits
        );
        wake_count.0.store(0, Ordering::SeqCst);
        assert!(operation.as_mut().poll(&mut context).is_pending());
        assert!(
            wake_count.0.load(Ordering::SeqCst) > 0,
            "a ready child must wake its parent"
        );
        assert!(
            parent_observed.borrow().waits.is_empty(),
            "{:?}",
            parent_observed.borrow().waits
        );
        drop(operation);
        drop(parent_head);
        assert_eq!(released.get(), 2);
        assert!(!parent.driving.get());
        assert!(!child.driving.get());
    }

    #[test]
    fn expired_timer_can_cancel_a_sibling_from_its_waker() {
        let (progress, _, now) = fixture();
        let clock = progress.state.borrow().clock.clone();
        let deadline = budget(&now, 10, BudgetSource::Default).deadline;
        let sibling_deadline = budget(&now, 1_000, BudgetSource::Default).deadline;
        let mut first = progress.with_current(|| super::wait_current(deadline, clock.clone()));
        let sibling = progress.with_current(|| super::wait_current(sibling_deadline, clock));
        CANCEL_TIMER.with(|slot| *slot.borrow_mut() = Some(sibling));
        let cancel_waker = Waker::from(Arc::new(CancelTimer));
        assert!(
            first
                .as_mut()
                .poll(&mut Context::from_waker(&cancel_waker))
                .is_pending()
        );
        let mut operation = Box::pin(progress.drive(pending::<()>()));
        let mut context = Context::from_waker(Waker::noop());
        assert!(operation.as_mut().poll(&mut context).is_pending());
        assert!(operation.as_mut().poll(&mut context).is_pending());
        assert!(CANCEL_TIMER.with(|slot| slot.borrow().is_none()));
        assert_eq!(progress.state.borrow().timers.len(), 1);
        assert!(matches!(
            first.as_mut().poll(&mut context),
            Poll::Ready(Ok(()))
        ));
        drop(first);
        drop(operation);
        assert!(progress.state.borrow().timers.is_empty());
    }

    #[test]
    fn nested_live_wait_ignores_unconsumed_ancestor_timeout_mailboxes() {
        let (parent, parent_observed, now) = fixture();
        let (child, child_observed, _) = fixture_at(Arc::clone(&now));
        let released = Rc::new(Cell::new(0));
        let expired = budget(&now, 10, BudgetSource::PerCallTimeout);
        let retained = parent.head(handle(0, 0, false, &released), expired);
        let clock = parent.state.borrow().clock.clone();
        let mut retained_timer =
            parent.with_current(|| super::wait_current(expired.deadline, clock));
        *now.lock().expect("clock") = expired.deadline.instant();
        let mut publisher = Box::pin(parent.drive(pending::<()>()));
        let mut context = Context::from_waker(Waker::noop());
        assert!(publisher.as_mut().poll(&mut context).is_pending());
        drop(publisher);
        let selected = budget(&now, 50, BudgetSource::RequestDeadline);
        let live = parent.head(handle(0, 0, false, &released), selected);
        let child_head = child.head(
            handle(0, 0, false, &released),
            budget(&now, 10_000, BudgetSource::Default),
        );
        let mut operation = Box::pin(parent.drive(child.drive(child_head.receive())));
        assert!(operation.as_mut().poll(&mut context).is_pending());
        assert_eq!(child_observed.borrow().waits, [50]);
        assert!(
            parent_observed.borrow().waits.is_empty(),
            "{:?}",
            parent_observed.borrow().waits
        );
        drop(operation);
        assert!(matches!(
            block_on(live.receive()),
            Err(EdgeError::GatewayTimeout {
                cause: BudgetSource::RequestDeadline,
                ..
            })
        ));
        assert!(matches!(
            block_on(retained.receive()),
            Err(EdgeError::GatewayTimeout {
                cause: BudgetSource::PerCallTimeout,
                ..
            })
        ));
        assert!(matches!(
            retained_timer.as_mut().poll(&mut context),
            Poll::Ready(Ok(()))
        ));
        drop(retained_timer);
        assert!(parent.state.borrow().timers.is_empty());
        assert_eq!(released.get(), 3);
    }

    #[test]
    fn nested_poll_cost_keeps_original_deadline_and_checks_before_opaque_poll() {
        for elapsed in [199, 200] {
            let (parent, parent_observed, now) = fixture();
            let (child, child_observed, _) = fixture_at(Arc::clone(&now));
            let released = Rc::new(Cell::new(0));
            let selected = budget(&now, 200, BudgetSource::RequestDeadline);
            let after_poll = budget(&now, elapsed, BudgetSource::Default)
                .deadline
                .instant();
            let parent_head = parent.head(handle(0, 0, false, &released), selected);
            let child_head = child.head(
                handle(0, 0, true, &released),
                budget(&now, 10_000, BudgetSource::Default),
            );
            let mut operation = Box::pin(parent.drive(child.drive(async {
                *now.lock().expect("clock") = after_poll;
                child_head.receive().await
            })));
            assert!(
                operation
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            if elapsed == 200 {
                assert!(
                    child_observed.borrow().polls.is_empty(),
                    "expired ancestor must precede opaque host polling"
                );
                assert!(
                    child_observed.borrow().waits.is_empty(),
                    "{:?}",
                    child_observed.borrow().waits
                );
            } else {
                assert_eq!(child_observed.borrow().polls, [0]);
                assert_eq!(child_observed.borrow().waits, [1]);
            }
            assert!(
                parent_observed.borrow().waits.is_empty(),
                "{:?}",
                parent_observed.borrow().waits
            );
            assert_eq!(*now.lock().expect("clock"), selected.deadline.instant());
            drop(operation);
            assert!(matches!(
                block_on(parent_head.receive()),
                Err(EdgeError::GatewayTimeout {
                    cause: BudgetSource::RequestDeadline,
                    ..
                })
            ));
            assert_eq!(released.get(), 2);
        }
    }

    #[test]
    fn single_poll_progress_installs_and_restores_timer_context() {
        let (progress, observed, now) = fixture();
        let deadline = budget(&now, 10, BudgetSource::RequestDeadline).deadline;
        let clock = progress.clock();
        let polls = Cell::new(0_usize);
        let mut timer = None;
        let mut step = |cx: &mut Context<'_>| {
            polls.set(polls.get().saturating_add(1));
            timer
                .get_or_insert_with(|| super::wait_current(deadline, clock.clone()))
                .as_mut()
                .poll(cx)
        };
        let mut cx = Context::from_waker(Waker::noop());
        assert!(progress.poll_once(&mut cx, &mut step).is_pending());
        assert_eq!(polls.get(), 1);
        assert_eq!(observed.borrow().waits, [10]);
        assert!(progress.poll_once(&mut cx, &mut step).is_pending());
        assert_eq!(polls.get(), 2);
        assert!(matches!(
            progress.poll_once(&mut cx, &mut step),
            Poll::Ready(Ok(Ok(())))
        ));
        assert_eq!(polls.get(), 3);
        drop(timer);
        assert!(progress.state.borrow().timers.is_empty());
        let error = block_on(super::wait_current(deadline, clock)).unwrap_err();
        assert!(matches!(error, EdgeError::Internal { .. }));
    }

    #[test]
    fn timer_only_wait_uses_shared_selection_and_unregisters() {
        let (progress, observed, now) = fixture();
        let deadline = budget(&now, 10, BudgetSource::RequestDeadline).deadline;
        let clock = progress.state.borrow().clock.clone();
        block_on(progress.drive(async { super::wait_current(deadline, clock).await }))
            .expect("progress")
            .expect("timer");
        assert_eq!(observed.borrow().waits, [10]);
        assert_eq!(observed.borrow().domains, [Vec::<u32>::new()]);
        assert!(progress.state.borrow().timers.is_empty());
    }

    #[test]
    fn ready_operation_cancels_its_timer_without_host_selection() {
        let (progress, observed, now) = fixture();
        let deadline = budget(&now, 10, BudgetSource::RequestDeadline).deadline;
        let clock = progress.state.borrow().clock.clone();
        block_on(progress.drive(async {
            let mut timer = super::wait_current(deadline, clock);
            assert!(
                timer
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            assert_eq!(progress.state.borrow().timers.len(), 1);
            drop(timer);
        }))
        .expect("ready operation");
        assert!(
            observed.borrow().waits.is_empty(),
            "{:?}",
            observed.borrow().waits
        );
        assert!(progress.state.borrow().timers.is_empty());
    }

    #[test]
    fn nested_timer_is_driven_only_by_the_outer_progress_loop() {
        let (progress, observed, now) = fixture();
        let deadline = budget(&now, 10, BudgetSource::RequestDeadline).deadline;
        let clock = progress.state.borrow().clock.clone();
        block_on(
            progress.drive(progress.drive(async { super::wait_current(deadline, clock).await })),
        )
        .expect("outer")
        .expect("inner")
        .expect("timer");
        assert_eq!(observed.borrow().waits, [10]);
        assert!(progress.state.borrow().timers.is_empty());
        assert!(
            block_on(super::wait_current(
                deadline,
                progress.state.borrow().clock.clone()
            ))
            .is_err(),
            "activation must be restored"
        );
    }

    #[test]
    fn cancelling_driver_releases_pending_timer_registration() {
        let (progress, _observed, now) = fixture();
        let deadline = budget(&now, 10, BudgetSource::RequestDeadline).deadline;
        let clock = progress.state.borrow().clock.clone();
        let mut operation =
            Box::pin(progress.drive(async { super::wait_current(deadline, clock).await }));
        assert!(
            operation
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        assert_eq!(progress.state.borrow().timers.len(), 1);
        drop(operation);
        assert!(progress.state.borrow().timers.is_empty());
    }

    #[test]
    fn fastly_multiplexer_preserves_sibling_progress() {
        for opaque in [false, true] {
            let (progress, observed, now) = fixture();
            let released = Rc::new(Cell::new(0));
            let selected = budget(&now, 50, BudgetSource::RequestDeadline);
            let pending = progress.head(handle(0, 0, opaque, &released), selected);
            let body = progress.body(handle(101, 32_769, false, &released), selected);
            assert_eq!(
                block_on(progress.drive(collect(body)))
                    .expect("driver")
                    .expect("body"),
                32_769
            );
            assert_eq!(observed.borrow().reads, [101, 101, 101, 101]);
            if opaque {
                assert_eq!(observed.borrow().polls, [0, 0, 0, 0]);
                assert!(observed.borrow().waits.iter().all(|wait| *wait == 1));
            } else {
                assert!(
                    observed
                        .borrow()
                        .domains
                        .iter()
                        .all(|domain| domain.contains(&0) && domain.contains(&101))
                );
            }
            assert_eq!(released.get(), 1);
            drop(pending);
            assert_eq!(released.get(), 2);
        }
    }

    #[test]
    fn continuously_ready_bodies_rotate_and_require_fresh_readiness() {
        let (progress, observed, now) = fixture();
        let released = Rc::new(Cell::new(0));
        let selected = budget(&now, 50, BudgetSource::PerCallTimeout);
        let first = progress.body(handle(101, 32_769, false, &released), selected);
        let second = progress.body(handle(102, 32_769, false, &released), selected);
        let (first, second) =
            block_on(progress.drive(join(collect(first), collect(second)))).expect("driver");
        assert_eq!(first.expect("first"), 32_769);
        assert_eq!(second.expect("second"), 32_769);
        assert_eq!(
            observed.borrow().reads,
            [101, 102, 101, 102, 101, 102, 101, 102]
        );
        assert_eq!(released.get(), 2);
    }

    #[test]
    fn earliest_deadlines_expire_at_equality_without_restarting_siblings() {
        let (progress, observed, now) = fixture();
        let released = Rc::new(Cell::new(0));
        let first = progress.head(
            handle(0, 0, false, &released),
            budget(&now, 10, BudgetSource::RequestDeadline),
        );
        let second = progress.head(
            handle(0, 0, false, &released),
            budget(&now, 50, BudgetSource::BatchCutoff),
        );
        let (first, second) =
            block_on(progress.drive(join(first.receive(), second.receive()))).expect("driver");
        assert!(matches!(
            first,
            Err(EdgeError::GatewayTimeout {
                cause: BudgetSource::RequestDeadline,
                ..
            })
        ));
        assert!(matches!(
            second,
            Err(EdgeError::GatewayTimeout {
                cause: BudgetSource::BatchCutoff,
                ..
            })
        ));
        assert_eq!(observed.borrow().waits, [10, 40]);
        assert_eq!(released.get(), 2);
    }

    #[test]
    fn leases_cancel_only_their_slots_and_streams_retain_the_engine() {
        let (progress, observed, now) = fixture();
        let weak = Rc::downgrade(&progress.state);
        let released = Rc::new(Cell::new(0));
        let selected = budget(&now, 50, BudgetSource::PerCallTimeout);
        let abandoned = progress.head(handle(0, 0, false, &released), selected);
        let mut body = progress.body(handle(101, 16_385, false, &released), selected);
        drop(abandoned);
        drop(progress);
        assert!(weak.upgrade().is_some());
        assert_eq!(
            block_on(body.next()).expect("chunk").expect("body").len(),
            16_384
        );
        assert_eq!(observed.borrow().reads, [101]);
        drop(body);
        assert_eq!(released.get(), 2);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn invalid_readiness_index_is_an_internal_driver_error_without_io() {
        let (progress, observed, now) = fixture();
        observed.borrow_mut().invalid_index = true;
        let released = Rc::new(Cell::new(0));
        let source = progress.body(
            handle(101, 10, false, &released),
            budget(&now, 50, BudgetSource::Default),
        );
        let error = block_on(progress.drive(collect(source))).expect_err("invalid selection");
        assert!(matches!(error, EdgeError::Internal { .. }));
        assert!(
            observed.borrow().reads.is_empty(),
            "{:?}",
            observed.borrow().reads
        );
        assert_eq!(released.get(), 1);
    }

    #[test]
    fn batch_selection_failure_preserves_its_diagnostic_and_collected_slots() {
        use super::super::{scope::drive_completions, testing};
        use edgezero_core::{OutboundBatch, OutboundBatchDriverEvent, OutboundCollectedSlot};
        use futures_util::future::LocalBoxFuture;
        use futures_util::stream::FuturesUnordered;
        let (progress, observed, now) = fixture();
        observed.borrow_mut().invalid_index = true;
        let released = Rc::new(Cell::new(0));
        let completed_clock = progress.clock();
        let completed: LocalBoxFuture<'static, _> = Box::pin(async move {
            let event = OutboundBatchDriverEvent::Item {
                index: 0,
                completed_at: completed_clock.now(),
                outcome: Err(EdgeError::bad_gateway("completed slot failure")),
            };
            (event, false)
        });
        let head = progress.head(
            handle(0, 0, false, &released),
            budget(&now, 100, BudgetSource::PerCallTimeout),
        );
        let clock = progress.clock();
        let pending: LocalBoxFuture<'static, _> = Box::pin(async move {
            let outcome = head
                .receive()
                .await
                .and_then(|_| Err(EdgeError::internal(anyhow::anyhow!("unreachable"))));
            let event = OutboundBatchDriverEvent::Item {
                index: 1,
                completed_at: clock.now(),
                outcome,
            };
            (event, false)
        });
        let exchanges = [completed, pending]
            .into_iter()
            .collect::<FuturesUnordered<_>>();
        let batch = OutboundBatch::from_driver(
            testing::batch_context(2),
            drive_completions(progress.clone(), exchanges),
            testing::owner(),
        );
        let failure =
            block_on(batch.collect()).expect_err("selection failure must fail collection");
        assert_eq!(
            failure.error().to_string(),
            "internal error: Fastly readiness returned an invalid handle index"
        );
        assert!(matches!(
            failure.slots().first(),
            Some(OutboundCollectedSlot::Resolved(_))
        ));
        assert!(matches!(
            failure.slots().get(1),
            Some(OutboundCollectedSlot::Unresolved)
        ));
        assert_eq!(observed.borrow().waits.len(), 1);
        assert_eq!(released.get(), 1);
    }

    #[test]
    fn backwards_clock_fails_before_readiness_or_source_io() {
        let (progress, observed, now) = fixture();
        let released = Rc::new(Cell::new(0));
        let source = progress.body(
            handle(101, 10, false, &released),
            budget(&now, 50, BudgetSource::Default),
        );
        let previous = *now.lock().expect("clock");
        *now.lock().expect("clock") = previous
            .checked_sub(Duration::from_millis(1))
            .expect("earlier");
        assert!(matches!(
            block_on(progress.drive(collect(source))),
            Err(EdgeError::Internal { .. })
        ));
        assert!(
            observed.borrow().domains.is_empty(),
            "{:?}",
            observed.borrow().domains
        );
        assert_eq!(released.get(), 1);
    }

    #[test]
    fn original_deadline_outranks_late_io_and_preserves_typed_source_errors() {
        for head in [false, true] {
            for source_error in [false, true] {
                for late in [false, true] {
                    let (progress, observed, now) = fixture();
                    let released = Rc::new(Cell::new(0));
                    let selected = budget(&now, 10, BudgetSource::RequestDeadline);
                    observed.borrow_mut().source_error = source_error;
                    if late {
                        observed.borrow_mut().complete_at = Some(selected.deadline.instant());
                    }
                    let outcome = if head {
                        let lease = progress.head(handle(101, 0, false, &released), selected);
                        block_on(progress.drive(lease.receive()))
                            .expect("driver")
                            .map(|_| ())
                    } else {
                        let source = progress.body(handle(101, 10, false, &released), selected);
                        block_on(progress.drive(collect(source)))
                            .expect("driver")
                            .map(|_| ())
                    };
                    if late {
                        assert!(matches!(
                            outcome,
                            Err(EdgeError::GatewayTimeout {
                                cause: BudgetSource::RequestDeadline,
                                ..
                            })
                        ));
                    } else if source_error {
                        assert!(matches!(
                            outcome,
                            Err(EdgeError::BadGateway {
                                reason: BadGatewayReason::Transport,
                                ..
                            })
                        ));
                    } else {
                        assert!(outcome.is_ok());
                    }
                    if let Err(error) = outcome {
                        assert_eq!(error.provider_failure_detail().is_some(), source_error);
                        if source_error {
                            assert_eq!(
                                error.provider_failure_detail(),
                                source_failure().provider_failure_detail()
                            );
                        }
                    }
                    assert_eq!(released.get(), 1);
                }
            }
        }
    }

    #[test]
    fn spurious_head_readiness_rearms_without_reading_a_body() {
        let (progress, observed, now) = fixture();
        observed.borrow_mut().spurious_heads = 2;
        let released = Rc::new(Cell::new(0));
        let lease = progress.head(
            handle(101, 0, false, &released),
            budget(&now, 50, BudgetSource::Default),
        );
        assert_eq!(
            block_on(progress.drive(lease.receive()))
                .expect("driver")
                .expect("head"),
            101
        );
        assert_eq!(observed.borrow().polls, [101, 101, 101]);
        assert_eq!(observed.borrow().domains, [vec![101], vec![101], vec![101]]);
        assert!(
            observed.borrow().reads.is_empty(),
            "{:?}",
            observed.borrow().reads
        );
        assert_eq!(released.get(), 1);
    }

    #[test]
    fn opaque_heads_rotate_with_one_shared_pulse_not_one_wait_per_slot() {
        let (progress, observed, now) = fixture();
        let released = Rc::new(Cell::new(0));
        let selected = budget(&now, 50, BudgetSource::Default);
        let silent = progress.head(handle(0, 0, true, &released), selected);
        let ready = progress.head(handle(102, 0, true, &released), selected);
        assert_eq!(
            block_on(progress.drive(ready.receive()))
                .expect("driver")
                .expect("head"),
            102
        );
        assert_eq!(observed.borrow().polls, [0, 102]);
        assert_eq!(observed.borrow().waits, [1]);
        drop(silent);
        assert_eq!(released.get(), 2);
    }

    #[test]
    fn dropping_unpolled_streams_and_heads_releases_without_host_io() {
        let (progress, observed, now) = fixture();
        let released = Rc::new(Cell::new(0));
        let selected = budget(&now, 50, BudgetSource::Default);
        drop(progress.head(handle(101, 0, false, &released), selected));
        drop(progress.body(handle(102, 10, false, &released), selected));
        assert_eq!(released.get(), 2);
        assert!(
            observed.borrow().reads.is_empty(),
            "{:?}",
            observed.borrow().reads
        );
        assert!(
            observed.borrow().polls.is_empty(),
            "{:?}",
            observed.borrow().polls
        );
        assert!(
            observed.borrow().waits.is_empty(),
            "{:?}",
            observed.borrow().waits
        );
    }

    #[test]
    fn unconsumed_ready_mailbox_does_not_block_a_sibling() {
        let (progress, observed, now) = fixture();
        let released = Rc::new(Cell::new(0));
        let selected = budget(&now, 50, BudgetSource::Default);
        let retained = progress.head(handle(101, 0, false, &released), selected);
        let second = progress.head(handle(102, 0, false, &released), selected);
        let mut driver = Box::pin(progress.drive(second.receive()));
        let mut context = Context::from_waker(noop_waker_ref());
        let mut result = Poll::Pending;
        for _ in 0_u8..4 {
            result = driver.as_mut().poll(&mut context);
            if result.is_ready() {
                break;
            }
        }
        assert!(matches!(result, Poll::Ready(Ok(Ok(102)))));
        assert_eq!(observed.borrow().polls, [101, 102]);
        assert_eq!(block_on(retained.receive()).expect("retained result"), 101);
        drop(driver);
        assert_eq!(released.get(), 2);
    }

    #[test]
    fn unconsumed_timeout_is_published_once_without_starving_a_sibling() {
        let (progress, observed, now) = fixture();
        let released = Rc::new(Cell::new(0));
        let selected = budget(&now, 5, BudgetSource::RequestDeadline);
        let retained = progress.head(handle(0, 0, false, &released), selected);
        let second = progress.head(
            handle(102, 0, false, &released),
            budget(&now, 50, BudgetSource::Default),
        );
        *now.lock().expect("clock") = selected.deadline.instant();
        let mut driver = Box::pin(progress.drive(second.receive()));
        let mut context = Context::from_waker(noop_waker_ref());
        let mut result = Poll::Pending;
        for _ in 0_u8..4 {
            result = driver.as_mut().poll(&mut context);
            if result.is_ready() {
                break;
            }
        }
        assert!(matches!(result, Poll::Ready(Ok(Ok(102)))));
        assert_eq!(observed.borrow().polls, [102]);
        assert!(matches!(
            block_on(retained.receive()),
            Err(EdgeError::GatewayTimeout {
                cause: BudgetSource::RequestDeadline,
                ..
            })
        ));
        drop(driver);
        assert_eq!(released.get(), 2);
    }
}
