use std::cell::{Cell, RefCell};
use std::fmt;
use std::pin::Pin;
use std::rc::Rc;
use std::str;
use std::task::{Context, Poll};

use async_stream::stream;
use bytes::Bytes;
use futures_util::future::poll_fn;
use futures_util::stream::{empty, once};
use futures_util::{Stream, StreamExt as _};

use super::{
    ContentTypeProvenance, OutboundExchangeFailure, OutboundExchangeOwner, OutboundFuture,
    OutboundHead, OutboundHeaderFidelity, OutboundHeaderInput, OutboundLocationEvidence,
    OutboundProxyMarker, OutboundResponse, OutboundResponseContext, OutboundScope,
    OutboundScopeKind, OutboundScopeOwner, OutboundSendMode, OutboundTime, ResponseBodyDisposition,
    ResponseBodyPolicy, ResponseHeadNormalization, ResponseHeaderLimiter, ResponseMode,
    apply_response_body_policy, collect_response_stream_inner, insert_proxy_header,
    normalize_response_headers,
};
use crate::body::{Body, BodyPayload, BodyStream};
use crate::error::{BudgetSource, EdgeError};
use crate::error_detail::ProviderFailureDetail;
use crate::http::header::LOCATION;
use crate::http::{HeaderMap, HeaderValue, Method, StatusCode};
use crate::time::{Deadline, DispatchBudget, MonotonicClock, MonotonicInstant};

const BODY_CHECKPOINT_QUOTA: u8 = 64;

#[derive(Clone)]
pub(super) struct BodyCheckpoint(Rc<CheckpointState>);

struct CheckpointState {
    detail: Cell<Option<ProviderFailureDetail>>,
    factory: Box<dyn Fn() -> OutboundFuture<()>>,
    scope: RefCell<OutboundScope>,
}

impl BodyCheckpoint {
    fn bind_scope(&self, scope: &OutboundScope) {
        let previous = self.0.scope.replace(scope.clone());
        drop(previous);
    }

    fn detail(&self) -> Option<ProviderFailureDetail> {
        self.0.detail.get()
    }

    async fn wait(&self) -> Result<(), EdgeError> {
        let scope = self.0.scope.borrow().clone();
        scope.check()?;
        let pending = (self.0.factory)();
        scope.check()?;
        let outcome = pending.await;
        scope.check()?;
        outcome
    }
}

struct OwnedPayload {
    body_progress: bool,
    cause: BudgetSource,
    checkpoint: Option<BodyCheckpoint>,
    deadline: Deadline,
    entered_at: MonotonicInstant,
    exchange_failure: Option<OutboundExchangeFailure>,
    owner: Option<OutboundExchangeOwner>,
    previous: MonotonicInstant,
    scope: OutboundScope,
    source: Option<BodyStream>,
    time: Option<OutboundTime>,
    timer: Option<OutboundFuture<()>>,
}

impl OutboundResponseContext {
    #[must_use]
    #[inline]
    pub fn budget(&self) -> DispatchBudget {
        self.budget
    }

    #[must_use]
    #[inline]
    pub fn clock(&self) -> &MonotonicClock {
        self.time.clock()
    }

    #[must_use]
    #[inline]
    pub fn entered_at(&self) -> MonotonicInstant {
        self.entered_at
    }

    /// Shares the first provider-observed failure with every finalizer for this exchange.
    ///
    /// Initialized only when requested by a provider; adapters that do not retain observations
    /// allocate no receipt. An early failure wins over a later collection-time expiry, but a
    /// failure observed at/past the effective deadline remains a typed timeout.
    #[must_use]
    #[inline]
    pub fn exchange_failure(&self) -> OutboundExchangeFailure {
        self.exchange_failure
            .get_or_init(OutboundExchangeFailure::default)
            .clone()
    }

    /// Shares the captured field budget with adapter-visible informational or trailer sections.
    /// Cloning this handle preserves prior charges and cannot change its configured limits.
    #[must_use]
    #[inline]
    pub fn header_limiter(&self) -> ResponseHeaderLimiter {
        self.header_limiter.clone()
    }

    #[must_use]
    #[inline]
    pub fn mode(&self) -> OutboundSendMode {
        self.mode
    }

    #[must_use]
    #[inline]
    pub fn original_chain_deadline(&self) -> Option<Deadline> {
        self.original_chain_deadline
    }

    #[must_use]
    #[inline]
    pub fn request_method(&self) -> &Method {
        &self.request_method
    }

    #[must_use]
    #[inline]
    pub fn response_body_policy(&self) -> &ResponseBodyPolicy {
        &self.body_policy
    }

    #[must_use]
    #[inline]
    pub fn scope(&self) -> &OutboundScope {
        &self.scope
    }

    #[must_use]
    #[inline]
    pub fn time(&self) -> &OutboundTime {
        &self.time
    }
}

impl OutboundHeaderInput {
    #[must_use]
    #[inline]
    pub fn new(
        adapter: &'static str,
        headers: HeaderMap,
        fidelity: OutboundHeaderFidelity,
    ) -> Self {
        Self {
            adapter,
            fidelity,
            headers,
        }
    }

    /// Charges original fields, captures their evidence, normalizes, then charges the marker.
    ///
    /// Pass a limiter that has not yet charged this field section. Body disposition must be
    /// retained: normalizing a 205 a second time would lose
    /// whether its original declared length requires immediate body suppression.
    /// Unknown provider field boundaries never certify Content-Type provenance.
    ///
    /// # Errors
    /// Returns typed header-limit, protocol-framing or invalid adapter-identity errors.
    ///
    /// ```
    /// use edgezero_core::http::{HeaderMap, HeaderValue, Method, StatusCode};
    /// use edgezero_core::{OutboundHeaderFidelity, OutboundHeaderInput,
    ///     OutboundProxyMarker, ResponseHeaderLimiter};
    /// let mut headers = HeaderMap::new();
    /// headers.insert("content-type", HeaderValue::from_static("application/json"));
    /// let (headers, facts, _) = OutboundHeaderInput::new(
    ///     "custom", headers, OutboundHeaderFidelity::AdapterVisibleFields,
    /// ).normalize(
    ///     ResponseHeaderLimiter::new(Some(1024), Some(8)),
    ///     &Method::GET, StatusCode::OK, OutboundProxyMarker::Off,
    /// )?;
    /// assert_eq!(headers["content-type"], "application/json");
    /// assert_eq!(facts.content_type_provenance,
    ///     edgezero_core::ContentTypeProvenance::SingleTextUnchanged);
    /// # Ok::<(), edgezero_core::EdgeError>(())
    /// ```
    ///
    /// ```compile_fail
    /// use edgezero_core::normalize_response_headers;
    /// ```
    /// ```compile_fail
    /// use edgezero_core::outbound::insert_proxy_header;
    /// ```
    #[inline]
    pub fn normalize(
        self,
        mut limiter: ResponseHeaderLimiter,
        method: &Method,
        status: StatusCode,
        marker: OutboundProxyMarker,
    ) -> Result<
        (
            HeaderMap,
            ResponseHeadNormalization,
            OutboundLocationEvidence,
        ),
        EdgeError,
    > {
        let Self {
            adapter,
            mut headers,
            fidelity,
        } = self;
        limiter.observe(&headers)?;
        let mut location = original_location_evidence(&headers, fidelity);
        let mut normalized = normalize_response_headers(method, status, &mut headers)?;
        location.retained_singleton = location.observed_count == 1
            && !location.has_non_text
            && headers.contains_key(LOCATION);
        if fidelity == OutboundHeaderFidelity::ProviderFieldBoundariesUnknown {
            normalized.content_type_provenance = ContentTypeProvenance::Unknown;
        }
        let adapter_value = HeaderValue::from_maybe_shared(Bytes::from_static(adapter.as_bytes()))
            .map_err(|_error| {
                EdgeError::internal(anyhow::anyhow!("invalid outbound adapter identity"))
            })?;
        insert_proxy_header(&mut headers, &mut limiter, marker, adapter_value)?;
        Ok((headers, normalized, location))
    }
}

impl OutboundLocationEvidence {
    #[must_use]
    #[inline]
    pub fn fidelity(&self) -> OutboundHeaderFidelity {
        self.fidelity
    }

    #[must_use]
    #[inline]
    pub fn has_non_text(&self) -> bool {
        self.has_non_text
    }

    #[must_use]
    #[inline]
    pub fn is_missing_or_empty(&self) -> bool {
        self.missing_or_empty
    }

    #[must_use]
    #[inline]
    pub fn observed_count(&self) -> usize {
        self.observed_count
    }

    #[must_use]
    #[inline]
    pub fn retained_singleton(&self) -> bool {
        self.retained_singleton
    }
}

impl OutboundHead {
    /// Releases this exchange without reading or validating its payload.
    #[inline]
    pub fn discard(self) {
        drop(self);
    }

    /// Applies final-response policies once, within the captured absolute budget.
    ///
    /// # Errors
    /// Returns original source/timer failures, typed policy limits or the selected timeout.
    #[inline]
    #[must_use]
    pub fn finish(self) -> OutboundFuture<OutboundResponse> {
        let previous = self.context.entered_at;
        self.finish_from(previous)
    }

    pub(super) fn finish_from(
        self,
        observed_at: MonotonicInstant,
    ) -> OutboundFuture<OutboundResponse> {
        let scope = self.context.scope.clone();
        let time = self.context.time.clone();
        let entered_at = self.context.entered_at;
        super::scope::bind_future(
            scope,
            time,
            entered_at,
            Box::pin(async move {
                let Self {
                    checkpoint,
                    owner,
                    context,
                    encoded,
                    mut headers,
                    normalization,
                    status,
                    ..
                } = self;
                let clock = context.clock().clone();
                let mut previous = observed_at;
                check_context_live(&context, &mut previous)?;
                let mode = context.body_policy.response_mode;
                let body = match normalization.body_disposition {
                    ResponseBodyDisposition::FramingBodyless
                    | ResponseBodyDisposition::ResetContent {
                        declared_body: true,
                    } => {
                        previous =
                            OwnedPayload::bodyless(encoded, owner, &context, previous, checkpoint)
                                .await?;
                        Body::empty()
                    }
                    ResponseBodyDisposition::ResetContent {
                        declared_body: false,
                    } => {
                        let mut source =
                            OwnedPayload::new(encoded, owner, &context, previous, checkpoint);
                        if let Some(item) = source.next().await {
                            item?;
                        }
                        source.finish_terminal(None).await?;
                        previous = source.previous;
                        drop(source);
                        Body::empty()
                    }
                    ResponseBodyDisposition::Payload => {
                        let mut source = OwnedPayload::from_policy(
                            encoded,
                            owner,
                            &context,
                            previous,
                            checkpoint,
                            &mut headers,
                        )
                        .await?;
                        match mode {
                            ResponseMode::Buffered { max_bytes } => {
                                let collected =
                                    collect_response_stream_inner(&mut source, max_bytes, None)
                                        .await;
                                let bytes = match collected {
                                    Ok(bytes) => bytes,
                                    Err(error) => {
                                        source.finish_terminal(Some(error)).await?;
                                        return Err(EdgeError::internal(anyhow::anyhow!(
                                            "outbound collector lost its terminal error"
                                        )));
                                    }
                                };
                                previous = source.previous;
                                drop(source);
                                Body::from(bytes)
                            }
                            ResponseMode::Streamed => {
                                let (body_scope, body_owner) = source.bind_body_scope(&context)?;
                                Body::from_parts(
                                    BodyPayload::Stream(source.boxed_local()),
                                    body_owner,
                                )
                                .bind_outbound_scope(&body_scope)?
                            }
                        }
                    }
                };
                check_context_live(&context, &mut previous)?;
                Ok(OutboundResponse::new(
                    context.request_method,
                    status,
                    headers,
                    body,
                    clock,
                    normalization.content_type_provenance,
                ))
            }),
        )
    }

    #[must_use]
    #[inline]
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    #[must_use]
    #[inline]
    pub fn location_evidence(&self) -> &OutboundLocationEvidence {
        &self.location_evidence
    }

    /// Captures original metadata and applies header caps before exposing a lazy body.
    ///
    /// # Errors
    /// Returns typed header-limit, protocol-framing or invalid adapter-identity errors.
    #[inline]
    pub fn new(
        status: StatusCode,
        input: OutboundHeaderInput,
        encoded: BodyStream,
        mut context: OutboundResponseContext,
        owner: OutboundExchangeOwner,
    ) -> Result<Self, EdgeError> {
        let (headers, normalization, location_evidence) = input.normalize(
            context.header_limiter(),
            &context.request_method,
            status,
            context.proxy_marker,
        )?;
        context.body_policy.status = status;
        Ok(Self {
            checkpoint: None,
            context,
            encoded,
            headers,
            location_evidence,
            normalization,
            owner,
            status,
        })
    }

    #[must_use]
    #[inline]
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// Adds a provider host-event yield to the shared payload finalizer.
    ///
    /// The factory is lazy: it runs before item 65 and before each terminal result,
    /// including finalizer-owned cap failures. It must yield to a real host event,
    /// not just self-wake or schedule a microtask. Core retains the original paired
    /// deadline, timer and clock high-water mark while awaiting the checkpoint.
    /// Discarded heads do not run it; streamed heads transfer it with their body.
    #[inline]
    pub fn with_body_checkpoint<F>(mut self, checkpoint: F) -> Self
    where
        F: Fn() -> OutboundFuture<()> + 'static,
    {
        self.checkpoint = Some(BodyCheckpoint(Rc::new(CheckpointState {
            detail: Cell::new(None),
            factory: Box::new(checkpoint),
            scope: RefCell::new(self.context.scope.clone()),
        })));
        self
    }
}

impl fmt::Debug for OutboundHead {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboundHead")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl OwnedPayload {
    fn bind_body_scope(
        &mut self,
        context: &OutboundResponseContext,
    ) -> Result<(OutboundScope, Option<OutboundScopeOwner>), EdgeError> {
        if context.scope.kind() == Some(OutboundScopeKind::ResponseBody) {
            context.scope.check()?;
            self.scope = context.scope.clone();
            if let Some(checkpoint) = &self.checkpoint {
                checkpoint.bind_scope(&self.scope);
            }
            self.body_progress = true;
            return Ok((context.scope.clone(), None));
        }
        let owner = OutboundScopeOwner::response_body();
        owner.accept_body_handoff()?;
        let scope = owner.with(|| OutboundScope::capture(context.scope.progress()));
        self.scope = scope.clone();
        if let Some(checkpoint) = &self.checkpoint {
            checkpoint.bind_scope(&self.scope);
        }
        self.body_progress = true;
        Ok((scope, Some(owner)))
    }

    async fn bodyless(
        encoded: BodyStream,
        owner: OutboundExchangeOwner,
        context: &OutboundResponseContext,
        previous: MonotonicInstant,
        checkpoint: Option<BodyCheckpoint>,
    ) -> Result<MonotonicInstant, EdgeError> {
        drop(encoded);
        if checkpoint.is_none() {
            drop(owner);
            return Ok(previous);
        }
        let mut terminal = Self::new(empty().boxed_local(), owner, context, previous, checkpoint);
        terminal.next().await.transpose()?;
        Ok(terminal.previous)
    }

    async fn finish_terminal(&mut self, error: Option<EdgeError>) -> Result<(), EdgeError> {
        let Some(checkpoint) = &self.checkpoint else {
            return error.map_or(Ok(()), Err);
        };
        let terminal = error.map_or_else(
            || empty().boxed_local(),
            |failure| once(async move { Err(failure) }).boxed_local(),
        );
        let source = checkpointed_stream(terminal, None, checkpoint.clone());
        drop((self.source.replace(source), self.owner.take()));
        self.next().await.transpose()?;
        Ok(())
    }

    async fn from_policy(
        encoded: BodyStream,
        owner: OutboundExchangeOwner,
        context: &OutboundResponseContext,
        previous: MonotonicInstant,
        checkpoint: Option<BodyCheckpoint>,
        headers: &mut HeaderMap,
    ) -> Result<Self, EdgeError> {
        match apply_response_body_policy(
            cooperative_encoded_stream(encoded),
            headers,
            context.body_policy,
        ) {
            Ok(shaped) => Ok(Self::new(shaped, owner, context, previous, checkpoint)),
            Err(error) if checkpoint.is_some() => {
                let mut terminal = Self::new(
                    once(async move { Err(error) }).boxed_local(),
                    owner,
                    context,
                    previous,
                    checkpoint,
                );
                terminal.next().await.transpose()?;
                Err(EdgeError::internal(anyhow::anyhow!(
                    "outbound policy failure lost its terminal error"
                )))
            }
            Err(error) => {
                drop(owner);
                let mut observed = previous;
                check_context_live(context, &mut observed)?;
                Err(error)
            }
        }
    }

    fn new(
        source: BodyStream,
        owner: OutboundExchangeOwner,
        context: &OutboundResponseContext,
        previous: MonotonicInstant,
        checkpoint: Option<BodyCheckpoint>,
    ) -> Self {
        let (deadline, cause) = effective_deadline(context);
        let (shaped_source, sole_owner) = if let Some(gate) = &checkpoint {
            (checkpointed_stream(source, Some(owner), gate.clone()), None)
        } else {
            (source, Some(owner))
        };
        Self {
            body_progress: false,
            checkpoint,
            entered_at: context.entered_at,
            exchange_failure: context.exchange_failure.get().cloned(),
            owner: sole_owner,
            source: Some(shaped_source),
            timer: None,
            time: Some(context.time.clone()),
            cause,
            deadline,
            previous,
            scope: context.scope.clone(),
        }
    }

    fn poll_active(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, EdgeError>>> {
        let Some(time) = &self.time else {
            return Poll::Ready(None);
        };
        self.scope.check()?;
        checked_sample(time.clock(), &mut self.previous)?;
        self.scope.check()?;
        if let Some(error) = retained_failure(
            self.exchange_failure.as_ref(),
            self.previous,
            self.deadline,
            self.cause,
        ) {
            return Poll::Ready(Some(Err(error)));
        }
        let timer = self
            .timer
            .get_or_insert_with(|| time.wait_until(self.deadline));
        self.scope.check()?;
        if let Poll::Ready(result) = timer.as_mut().poll(cx) {
            result?;
            self.scope.check()?;
            return Poll::Ready(Some(Err(with_timeout_detail(
                timeout_error(self.cause),
                self.checkpoint.as_ref().and_then(BodyCheckpoint::detail),
            ))));
        }
        self.scope.check()?;
        let Some(source) = &mut self.source else {
            return Poll::Ready(None);
        };
        let next = source.as_mut().poll_next(cx);
        self.scope.check()?;
        checked_sample(time.clock(), &mut self.previous)?;
        self.scope.check()?;
        if let Some(error) = retained_failure(
            self.exchange_failure.as_ref(),
            self.previous,
            self.deadline,
            self.cause,
        ) {
            return Poll::Ready(Some(Err(error)));
        }
        if matches!(&next, Poll::Ready(Some(Err(_))))
            && self
                .exchange_failure
                .as_ref()
                .and_then(OutboundExchangeFailure::observed_at)
                .is_some_and(|at| !self.deadline.is_expired_at(at))
        {
            return next;
        }
        live_at(self.previous, self.deadline, self.cause).map_err(|mut selected| {
            if let EdgeError::GatewayTimeout {
                provider_detail, ..
            } = &mut selected
            {
                *provider_detail = self
                    .checkpoint
                    .as_ref()
                    .and_then(BodyCheckpoint::detail)
                    .or_else(|| match &next {
                        Poll::Ready(Some(Err(error))) => error.provider_failure_detail().copied(),
                        Poll::Ready(None | Some(Ok(_))) | Poll::Pending => None,
                    });
            }
            selected
        })?;
        self.scope.check()?;
        next
    }

    fn release(&mut self) {
        if self.time.is_some() {
            let scope = self.scope.clone();
            scope.with_cleanup(|| self.release_transport());
        }
    }

    fn release_transport(&mut self) {
        let resources = (
            self.owner.take(),
            self.source.take(),
            self.timer.take(),
            self.time.take(),
            self.checkpoint.take(),
            self.exchange_failure.take(),
        );
        drop(resources);
    }
}

#[expect(clippy::missing_trait_methods, reason = "Drop::pin_drop is unstable")]
impl Drop for OwnedPayload {
    fn drop(&mut self) {
        self.release();
    }
}

impl Stream for OwnedPayload {
    type Item = Result<Bytes, EdgeError>;

    #[inline]
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let result = if self.body_progress
            && let Some(time) = self.time.clone()
        {
            let scope = self.scope.clone();
            let entered_at = self.entered_at;
            let mut read = poll_fn(|context| self.poll_active(context));
            scope
                .poll(&time, entered_at, cx, Pin::new(&mut read))
                .map(|outcome| match outcome {
                    Ok(item) => item,
                    Err(error) => Some(Err(error)),
                })
        } else {
            self.poll_active(cx)
        };
        if matches!(result, Poll::Ready(None | Some(Err(_)))) {
            self.release();
        }
        result
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        if self.source.is_none() {
            (0, Some(0))
        } else {
            (0, None)
        }
    }
}

pub(super) fn checked_live(
    clock: &MonotonicClock,
    previous: &mut MonotonicInstant,
    deadline: Deadline,
    cause: BudgetSource,
) -> Result<(), EdgeError> {
    let now = checked_sample(clock, previous)?;
    live_at(now, deadline, cause)
}

fn check_context_live(
    context: &OutboundResponseContext,
    previous: &mut MonotonicInstant,
) -> Result<(), EdgeError> {
    let (deadline, cause) = effective_deadline(context);
    context.scope.check()?;
    let now = checked_sample(context.clock(), previous)?;
    context.scope.check()?;
    if let Some(error) = retained_failure(context.exchange_failure.get(), now, deadline, cause) {
        return Err(error);
    }
    live_at(now, deadline, cause)
}

fn live_at(
    now: MonotonicInstant,
    deadline: Deadline,
    cause: BudgetSource,
) -> Result<(), EdgeError> {
    if deadline.is_expired_at(now) {
        Err(timeout_error(cause))
    } else {
        Ok(())
    }
}

fn retained_failure(
    receipt: Option<&OutboundExchangeFailure>,
    now: MonotonicInstant,
    deadline: Deadline,
    cause: BudgetSource,
) -> Option<EdgeError> {
    let failure = receipt?;
    let observed_at = failure.observed_at()?;
    if observed_at > now {
        return Some(EdgeError::internal(anyhow::anyhow!(
            "outbound failure observation exceeds current clock"
        )));
    }
    let error = failure.take()?;
    Some(if deadline.is_expired_at(observed_at) {
        with_timeout_detail(
            timeout_error(cause),
            error.provider_failure_detail().copied(),
        )
    } else {
        error
    })
}

pub(super) fn checked_sample(
    clock: &MonotonicClock,
    previous: &mut MonotonicInstant,
) -> Result<MonotonicInstant, EdgeError> {
    let now = clock.now();
    if now < *previous {
        return Err(EdgeError::internal(anyhow::anyhow!(
            "monotonic clock moved backwards during outbound response"
        )));
    }
    *previous = now;
    Ok(now)
}

fn checkpointed_stream(
    source: BodyStream,
    owner: Option<OutboundExchangeOwner>,
    checkpoint: BodyCheckpoint,
) -> BodyStream {
    stream! {
        let mut active = Some((source, owner));
        let mut ready_items = 0_u8;
        loop {
            let received = active.as_mut().ok_or_else(|| EdgeError::internal(anyhow::anyhow!("outbound checkpoint source already released")))?.0.next().await;
            match received {
                Some(Ok(bytes)) => {
                    yield Ok(bytes);
                    ready_items = ready_items.saturating_add(1);
                    if ready_items == BODY_CHECKPOINT_QUOTA {
                        let result = checkpoint.wait().await;
                        ready_items = 0;
                        if let Err(error) = result {
                            drop(active.take());
                            yield Err(error);
                            return;
                        }
                    }
                }
                terminal => {
                    checkpoint.0.detail.set(terminal.as_ref().and_then(|item| item.as_ref().err()).and_then(|error| error.provider_failure_detail().copied()));
                    drop(active.take());
                    checkpoint.wait().await?;
                    if let Some(item) = terminal { yield item; }
                    return;
                }
            }
        }
    }.boxed_local()
}

fn cooperative_encoded_stream(mut source: BodyStream) -> BodyStream {
    stream! {
        while let Some(item) = source.next().await {
            yield item;
            // A decoder may consume ready chunks without producing output. Return control
            // to the outer deadline race between reads, including empty/no-output input.
            let mut yielded = false;
            poll_fn(|cx| {
                if yielded { Poll::Ready(()) } else {
                    yielded = true;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
            }).await;
        }
    }
    .boxed_local()
}

fn effective_deadline(context: &OutboundResponseContext) -> (Deadline, BudgetSource) {
    if let Some(chain) = context.original_chain_deadline
        && chain.instant() < context.budget.deadline.instant()
    {
        return (chain, BudgetSource::RequestDeadline);
    }
    (context.budget.deadline, context.budget.cause)
}

fn original_location_evidence(
    headers: &HeaderMap,
    fidelity: OutboundHeaderFidelity,
) -> OutboundLocationEvidence {
    let mut values = headers.get_all(LOCATION).iter();
    let first = values.next();
    let observed_count = headers.get_all(LOCATION).iter().count();
    OutboundLocationEvidence {
        observed_count,
        has_non_text: headers
            .get_all(LOCATION)
            .iter()
            .any(|value| str::from_utf8(value.as_bytes()).is_err()),
        retained_singleton: false,
        missing_or_empty: observed_count == 0
            || (observed_count == 1 && first.is_some_and(|value| value.as_bytes().is_empty())),
        fidelity,
    }
}

fn timeout_error(cause: BudgetSource) -> EdgeError {
    EdgeError::gateway_timeout_caused("outbound response deadline expired", cause)
}

fn with_timeout_detail(mut error: EdgeError, detail: Option<ProviderFailureDetail>) -> EdgeError {
    if let EdgeError::GatewayTimeout {
        provider_detail, ..
    } = &mut error
    {
        *provider_detail = detail;
    }
    error
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, OnceCell, RefCell};
    use std::future::Future as _;
    use std::io::{ErrorKind, Write as _};
    use std::pin::Pin;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    use async_stream::stream;
    use bytes::Bytes;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use futures::executor::block_on;
    use futures::future::pending;
    use futures_util::future::poll_fn;
    use futures_util::task::{ArcWake, waker_ref};
    use futures_util::{StreamExt as _, stream};

    use crate::compression::{ContentEncoding, PassthroughReason, classify_content_encoding};
    use crate::http::{HeaderMap, HeaderValue, Method, StatusCode};
    use crate::{
        BodyStream, BudgetSource, ContentTypeProvenance, DispatchBudget, EdgeError, MonotonicClock,
        MonotonicInstant, OutboundExchangeOwner, OutboundHead, OutboundHeaderFidelity,
        OutboundHeaderInput, OutboundProxyMarker, OutboundResponseContext, OutboundScopeOwner,
        OutboundSendMode, OutboundTime, ResponseBodyDisposition, ResponseBodyPolicy,
        ResponseDecoding, ResponseHeaderLimiter, ResponseLimitReason, ResponseMode,
    };

    thread_local! {
        static REENTRANT_OWNER: RefCell<Option<Rc<OutboundScopeOwner>>> = const { RefCell::new(None) };
    }

    #[derive(Clone, Copy, Eq, PartialEq)]
    enum CancelAt {
        FinalizerClock,
        ReadClock,
        TimerCreationClock,
        TimerFactory,
        TimerPoll,
    }

    #[derive(Clone)]
    struct FakeTime(Arc<Mutex<FakeState>>);

    struct FakeState {
        now: crate::MonotonicInstant,
        registrations: usize,
        releases: usize,
        waker: Option<Waker>,
    }

    struct TimerLease(Arc<Mutex<FakeState>>);

    struct SourceLease(Rc<Cell<usize>>);

    #[derive(Default)]
    struct WakeCount(AtomicUsize);

    #[derive(Debug, thiserror::Error)]
    #[error("fixture identity")]
    struct IdentityError(Arc<()>);

    impl FakeTime {
        fn advance(&self, duration: Duration) {
            let wake = {
                let mut state = self.0.lock().expect("time");
                state.now = state.now.checked_add(duration).expect("advance");
                state.waker.take()
            };
            if let Some(waker) = wake {
                waker.wake();
            }
        }

        fn clock(&self) -> MonotonicClock {
            let state = Arc::clone(&self.0);
            MonotonicClock::new(move || state.lock().expect("clock").now)
        }

        fn new() -> Self {
            Self(Arc::new(Mutex::new(FakeState {
                now: crate::MonotonicInstant::now()
                    .checked_add(Duration::from_hours(1))
                    .expect("future fake domain"),
                registrations: 0,
                releases: 0,
                waker: None,
            })))
        }

        fn pair(&self) -> OutboundTime {
            let shared = Arc::clone(&self.0);
            OutboundTime::new(self.clock(), move |deadline, clock| {
                let timer_state = Arc::clone(&shared);
                let paired_now = clock.now();
                let lease = {
                    let mut state = shared.lock().expect("registration");
                    assert_eq!(paired_now, state.now);
                    state.registrations = state.registrations.saturating_add(1);
                    TimerLease(Arc::clone(&shared))
                };
                Box::pin(async move {
                    let _lease = lease;
                    poll_fn(move |cx| {
                        let mut state = timer_state.lock().expect("timer");
                        if deadline.is_expired_at(state.now) {
                            Poll::Ready(Ok(()))
                        } else {
                            state.waker = Some(cx.waker().clone());
                            Poll::Pending
                        }
                    })
                    .await
                })
            })
        }

        fn response_context(&self) -> OutboundResponseContext {
            let mut captured = context(ResponseMode::Buffered { max_bytes: 16 });
            captured.time = self.pair();
            captured.entered_at = self.clock().now();
            captured.budget = DispatchBudget {
                cause: BudgetSource::PerCallTimeout,
                deadline: self.clock().deadline_after(Duration::from_millis(20)),
                duration: Duration::from_millis(20),
            };
            captured
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "Drop::pin_drop is unstable and conflicts with drop"
    )]
    impl Drop for TimerLease {
        fn drop(&mut self) {
            let mut state = self.0.lock().expect("unregister");
            state.releases = state.releases.saturating_add(1);
            state.waker = None;
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "Drop::pin_drop is unstable and conflicts with drop"
    )]
    impl Drop for SourceLease {
        fn drop(&mut self) {
            self.0.set(self.0.get().saturating_add(1));
        }
    }

    impl ArcWake for WakeCount {
        fn wake(self: Arc<Self>) {
            Self::wake_by_ref(&self);
        }

        fn wake_by_ref(arc_self: &Arc<Self>) {
            arc_self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn context(mode: ResponseMode) -> OutboundResponseContext {
        let clock = MonotonicClock::default();
        OutboundResponseContext {
            exchange_failure: OnceCell::new(),
            entered_at: clock.now(),
            budget: DispatchBudget {
                cause: BudgetSource::PerCallTimeout,
                deadline: clock.deadline_after(Duration::from_secs(60)),
                duration: Duration::from_secs(60),
            },
            time: OutboundTime::new(clock, |_, _| Box::pin(pending())),
            mode: OutboundSendMode::Send,
            #[cfg(feature = "test-utils")]
            native_body_recorder: None,
            request_method: Method::GET,
            body_policy: ResponseBodyPolicy {
                max_brotli_window_bits: 24,
                max_chunk_bytes: None,
                max_decoded_response_bytes: Some(16),
                max_decoder_bytes: crate::DEFAULT_MAX_DECODER_BYTES,
                max_encoded_response_bytes: Some(32),
                response_decoding: ResponseDecoding::Decode,
                response_mode: mode,
                status: StatusCode::OK,
            },
            header_limiter: ResponseHeaderLimiter::new(None, None),
            proxy_marker: OutboundProxyMarker::On,
            original_chain_deadline: None,
            scope: crate::OutboundScope::capture(Rc::new(crate::IndependentOutboundProgress)),
        }
    }

    fn owner(releases: &Rc<Cell<usize>>) -> OutboundExchangeOwner {
        let counted = Rc::clone(releases);
        OutboundExchangeOwner::new(move || counted.set(counted.get().saturating_add(1)))
    }

    fn input(headers: HeaderMap) -> OutboundHeaderInput {
        OutboundHeaderInput::new(
            "test",
            headers,
            OutboundHeaderFidelity::AdapterVisibleFields,
        )
    }

    async fn assert_finalizer_scope_guard(case: &str, cancel_at: CancelAt) {
        for status in [StatusCode::OK, StatusCode::RESET_CONTENT] {
            let callback = Rc::new(OutboundScopeOwner::callback());
            REENTRANT_OWNER.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&callback)));
            let mut captured = callback.with(|| context(ResponseMode::Buffered { max_bytes: 16 }));
            let start = captured.entered_at;
            let sample_to_cancel = match cancel_at {
                CancelAt::FinalizerClock => 1_usize,
                CancelAt::ReadClock => 2,
                CancelAt::TimerCreationClock => 3,
                CancelAt::TimerFactory | CancelAt::TimerPoll => 0,
            };
            let samples = Arc::new(AtomicUsize::new(0));
            let clock = MonotonicClock::new(move || {
                let sample = samples.fetch_add(1, Ordering::SeqCst).saturating_add(1);
                if sample == sample_to_cancel {
                    cancel_test_scope();
                }
                start
            });
            captured.time = OutboundTime::new(clock, move |_, _| {
                if cancel_at == CancelAt::TimerFactory {
                    cancel_test_scope();
                }
                Box::pin(poll_fn(move |_| {
                    if cancel_at == CancelAt::TimerPoll {
                        cancel_test_scope();
                    }
                    Poll::Pending
                }))
            });
            let polls = Rc::new(Cell::new(0_usize));
            let observed_polls = Rc::clone(&polls);
            let source_drops = Rc::new(Cell::new(0));
            let source_lease = SourceLease(Rc::clone(&source_drops));
            let source = stream::poll_fn(move |_| {
                let _lease = &source_lease;
                observed_polls.set(observed_polls.get().saturating_add(1));
                Poll::Pending
            })
            .boxed_local();
            let releases = Rc::new(Cell::new(0));
            let head = OutboundHead::new(
                status,
                input(HeaderMap::new()),
                source,
                captured,
                owner(&releases),
            )
            .expect("head");
            let result = callback.with(|| head.finish()).await;
            REENTRANT_OWNER.with(|slot| drop(slot.borrow_mut().take()));
            assert!(
                matches!(result, Err(EdgeError::Internal { .. })),
                "{case}/{status}: error"
            );
            assert_eq!(polls.get(), 0, "{case}/{status}: no poll after close");
            assert_eq!(
                source_drops.get(),
                1,
                "{case}/{status}: source dropped once"
            );
            assert_eq!(releases.get(), 1, "{case}/{status}: exchange released once");
        }
    }

    fn cancel_test_scope() {
        let callback = REENTRANT_OWNER
            .with(|slot| slot.borrow().clone())
            .expect("test owner");
        callback.close();
    }

    #[tokio::test]
    async fn closing_scope_before_response_read_never_polls_the_source() {
        for (case, trigger) in [
            ("initial finalizer clock", CancelAt::FinalizerClock),
            ("read clock", CancelAt::ReadClock),
            ("timer creation clock", CancelAt::TimerCreationClock),
            ("timer factory", CancelAt::TimerFactory),
            ("timer poll", CancelAt::TimerPoll),
        ] {
            assert_finalizer_scope_guard(case, trigger).await;
        }
    }

    #[tokio::test]
    async fn finalizer_cleanup_cannot_reset_observed_read_clock_history() {
        for status in [StatusCode::OK, StatusCode::RESET_CONTENT] {
            let fake = FakeTime::new();
            let mut captured = fake.response_context();
            captured.body_policy.response_mode = ResponseMode::Buffered { max_bytes: 16 };
            let restore = captured
                .entered_at
                .checked_add(Duration::from_millis(5))
                .expect("restored clock");
            let advancing = fake.clone();
            let source = stream::poll_fn(move |_| {
                advancing.advance(Duration::from_millis(10));
                Poll::Ready(None)
            })
            .boxed_local();
            let releases = Rc::new(Cell::new(0_usize));
            let counted = Rc::clone(&releases);
            let clock_state = Arc::clone(&fake.0);
            let transport_owner = OutboundExchangeOwner::new(move || {
                counted.set(counted.get().saturating_add(1));
                clock_state.lock().expect("cleanup clock").now = restore;
            });
            let head = OutboundHead::new(
                status,
                input(HeaderMap::new()),
                source,
                captured,
                transport_owner,
            )
            .expect("head");
            let result = head.finish().await;
            assert!(
                matches!(result, Err(EdgeError::Internal { .. })),
                "final checks must retain read-time history across transport cleanup"
            );
            assert_eq!(releases.get(), 1);
        }
    }

    #[test]
    fn shared_header_policy_preserves_original_evidence_before_filtering() {
        for fidelity in [
            OutboundHeaderFidelity::AdapterVisibleFields,
            OutboundHeaderFidelity::ProviderFieldBoundariesUnknown,
        ] {
            let mut headers = HeaderMap::new();
            headers.append("content-type", HeaderValue::from_static("application/json"));
            headers.append(
                "content-type",
                HeaderValue::from_bytes(&[0xff]).expect("opaque"),
            );
            headers.append("location", HeaderValue::from_static("/next"));
            headers.append(
                "location",
                HeaderValue::from_bytes(&[0xff]).expect("opaque"),
            );
            let (retained, normalized, location) =
                OutboundHeaderInput::new("test", headers, fidelity)
                    .normalize(
                        ResponseHeaderLimiter::new(None, Some(4)),
                        &Method::GET,
                        StatusCode::FOUND,
                        OutboundProxyMarker::Off,
                    )
                    .expect("all four original fields fit");
            assert_eq!(retained.get_all("content-type").iter().count(), 1);
            assert_eq!(retained.get_all("location").iter().count(), 1);
            assert_eq!(location.observed_count(), 2);
            assert!(location.has_non_text());
            assert!(!location.retained_singleton());
            assert!(!location.is_missing_or_empty());
            assert_eq!(location.fidelity(), fidelity);
            assert_eq!(
                normalized.content_type_provenance,
                if fidelity == OutboundHeaderFidelity::AdapterVisibleFields {
                    ContentTypeProvenance::Ineligible(
                        crate::ContentTypeIneligibility::MultipleValues,
                    )
                } else {
                    ContentTypeProvenance::Unknown
                }
            );
        }
    }

    #[test]
    fn shared_header_policy_charges_filtered_fields_and_marker_once() {
        for marker in [
            OutboundProxyMarker::Off,
            OutboundProxyMarker::On,
            OutboundProxyMarker::Inherit,
        ] {
            let mut headers = HeaderMap::new();
            headers.append(
                "x-filtered",
                HeaderValue::from_bytes(&[0xff]).expect("opaque"),
            );
            let marker_enabled = marker != OutboundProxyMarker::Off;
            let count = if marker_enabled { 2 } else { 1 };
            let bytes = if marker_enabled { 31 } else { 11 };
            for (max_bytes, max_count, expected) in [
                (bytes, count, None),
                (bytes - 1, count, Some(ResponseLimitReason::HeaderBytes)),
                (bytes, count - 1, Some(ResponseLimitReason::HeaderCount)),
            ] {
                let result = input(headers.clone()).normalize(
                    ResponseHeaderLimiter::new(Some(max_bytes), Some(max_count)),
                    &Method::GET,
                    StatusCode::OK,
                    marker,
                );
                if let Some(reason) = expected {
                    assert!(
                        matches!(result, Err(EdgeError::ResponseTooLarge { reason: actual, .. }) if actual == reason)
                    );
                } else {
                    let (normalized, _, _) = result.expect("exact byte/count cap");
                    assert!(!normalized.contains_key("x-filtered"));
                    assert_eq!(normalized.contains_key("x-edgezero-proxy"), marker_enabled);
                }
            }
        }
    }

    #[test]
    fn shared_header_policy_retains_reset_and_marker_off_semantics() {
        let mut headers = HeaderMap::new();
        headers.append("content-length", HeaderValue::from_static("9"));
        headers.append("x-edgezero-proxy", HeaderValue::from_static("upstream"));
        let (retained, normalized, _) = input(headers)
            .normalize(
                ResponseHeaderLimiter::new(None, Some(2)),
                &Method::GET,
                StatusCode::RESET_CONTENT,
                OutboundProxyMarker::Off,
            )
            .expect("marker-off does not charge or replace the upstream field");
        assert_eq!(retained["x-edgezero-proxy"], "upstream");
        assert_eq!(retained["content-length"], "0");
        assert_eq!(
            normalized.body_disposition,
            ResponseBodyDisposition::ResetContent {
                declared_body: true
            }
        );
    }

    #[test]
    fn head_disposition_precedes_payload_processing() {
        for case in 0_u8..4 {
            let polls = Rc::new(Cell::new(0_usize));
            let counted = Rc::clone(&polls);
            let body: BodyStream = stream::poll_fn(move |_| {
                counted.set(counted.get().saturating_add(1));
                match case {
                    0 => Poll::Pending,
                    1 => Poll::Ready(Some(Err(EdgeError::bad_gateway("source")))),
                    2 => Poll::Ready(None),
                    _ => Poll::Ready(Some(Ok(Bytes::from_static(b"oversized")))),
                }
            })
            .boxed_local();
            let mut headers = HeaderMap::new();
            headers.insert("location", HeaderValue::from_static("/next"));
            headers.insert("content-length", HeaderValue::from_static("10485760"));
            headers.insert("content-encoding", HeaderValue::from_static("br"));
            let releases = Rc::new(Cell::new(0));
            let head = OutboundHead::new(
                StatusCode::FOUND,
                input(headers),
                body,
                context(ResponseMode::Buffered { max_bytes: 16 }),
                owner(&releases),
            )
            .expect("header construction never applies payload caps or decoding");
            assert_eq!(head.status(), StatusCode::FOUND);
            assert_eq!(head.headers()["content-length"], "10485760");
            assert_eq!(polls.get(), 0);
            head.discard();
            assert_eq!(
                polls.get(),
                0,
                "discard must never poll an intermediate body"
            );
            assert_eq!(releases.get(), 1);
        }
    }

    #[test]
    fn head_rejects_te_cl_before_payload_caps_and_source_poll() {
        for decoding in [ResponseDecoding::Decode, ResponseDecoding::Original] {
            for mode in [
                ResponseMode::Buffered { max_bytes: 0 },
                ResponseMode::Streamed,
            ] {
                for header_cap in [None, Some(0)] {
                    let mut captured = context(mode);
                    captured.body_policy.response_decoding = decoding;
                    captured.body_policy.max_encoded_response_bytes = Some(0);
                    captured.body_policy.max_decoded_response_bytes = Some(0);
                    captured.header_limiter = ResponseHeaderLimiter::new(None, header_cap);
                    let mut headers = HeaderMap::new();
                    headers.insert("content-length", HeaderValue::from_static("100"));
                    headers.insert("transfer-encoding", HeaderValue::from_static("chunked"));
                    let source_drops = Rc::new(Cell::new(0));
                    let lease = SourceLease(Rc::clone(&source_drops));
                    let body = stream::poll_fn(move |_| {
                        let _lease = &lease;
                        panic!("framing rejection precedes payload polling");
                    })
                    .boxed_local();
                    let releases = Rc::new(Cell::new(0));
                    let error = OutboundHead::new(
                        StatusCode::OK,
                        input(headers),
                        body,
                        captured,
                        owner(&releases),
                    )
                    .expect_err("ambiguous payload head");
                    if header_cap.is_some() {
                        assert!(matches!(
                            error,
                            EdgeError::ResponseTooLarge {
                                reason: ResponseLimitReason::HeaderCount,
                                ..
                            }
                        ));
                    } else {
                        assert!(matches!(
                            error,
                            EdgeError::BadGateway {
                                reason: crate::BadGatewayReason::Protocol,
                                ..
                            }
                        ));
                    }
                    assert_eq!(source_drops.get(), 1);
                    assert_eq!(releases.get(), 1);
                }
            }
        }
    }

    #[tokio::test]
    async fn checkpoint_never_starts_after_owner_cleanup_closes_scope() {
        let callback = Rc::new(OutboundScopeOwner::callback());
        let mut captured = context(ResponseMode::Buffered { max_bytes: 16 });
        captured.scope = callback.scope();
        let close = Rc::clone(&callback);
        let checkpoints = Rc::new(Cell::new(0_usize));
        let observed = Rc::clone(&checkpoints);
        let head = OutboundHead::new(
            StatusCode::OK,
            input(HeaderMap::new()),
            stream::once(async { Err(EdgeError::bad_gateway("source failed")) }).boxed_local(),
            captured,
            OutboundExchangeOwner::new(move || close.close()),
        )
        .unwrap()
        .with_body_checkpoint(move || {
            observed.set(observed.get().saturating_add(1));
            Box::pin(pending())
        });
        let error = head.finish().await.unwrap_err();
        assert!(matches!(error, EdgeError::Internal { .. }));
        assert_eq!(
            checkpoints.get(),
            0,
            "closed ownership forbids new host work"
        );
    }

    #[tokio::test]
    async fn checkpoint_completion_cannot_read_again_after_closing_scope() {
        let callback = Rc::new(OutboundScopeOwner::callback());
        let mut captured = context(ResponseMode::Buffered {
            max_bytes: 1024 * 1024,
        });
        captured.scope = callback.scope();
        captured.body_policy.max_decoded_response_bytes = None;
        captured.body_policy.max_encoded_response_bytes = None;
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(&vec![b'x'; 63 * 8192 + 1]).unwrap();
        let mut encoded = Some(Bytes::from(gzip.finish().unwrap()));
        let polls = Rc::new(Cell::new(0_usize));
        let counted = Rc::clone(&polls);
        let source = stream::poll_fn(move |_| {
            counted.set(counted.get().saturating_add(1));
            encoded
                .take()
                .map_or(Poll::Pending, |bytes| Poll::Ready(Some(Ok(bytes))))
        })
        .boxed_local();
        let mut headers = HeaderMap::new();
        headers.insert("content-encoding", HeaderValue::from_static("gzip"));
        let releases = Rc::new(Cell::new(0));
        let close = Rc::clone(&callback);
        let head = OutboundHead::new(
            StatusCode::OK,
            input(headers),
            source,
            captured,
            owner(&releases),
        )
        .unwrap()
        .with_body_checkpoint(move || {
            let closing = Rc::clone(&close);
            Box::pin(async move {
                closing.close();
                Ok(())
            })
        });
        assert!(matches!(
            head.finish().await,
            Err(EdgeError::Internal { .. })
        ));
        assert_eq!(
            polls.get(),
            1,
            "checkpoint completion cannot start another native read"
        );
        assert_eq!(releases.get(), 1);
    }

    #[test]
    fn decoded_checkpoint_blocks_item_sixty_five_and_cancellation_releases_source() {
        for compressed in [false, true] {
            let mut captured = context(ResponseMode::Streamed);
            captured.body_policy.max_decoded_response_bytes = None;
            captured.body_policy.max_encoded_response_bytes = None;
            let mut headers = HeaderMap::new();
            let source_drops = Rc::new(Cell::new(0));
            let lease = SourceLease(Rc::clone(&source_drops));
            let body = if compressed {
                let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
                gzip.write_all(&vec![b'x'; 2 * 1024 * 1024]).unwrap();
                let bytes = Bytes::from(gzip.finish().unwrap());
                headers.insert("content-encoding", HeaderValue::from_static("gzip"));
                stream! { let _lease = lease; yield Ok(bytes); pending::<()>().await; }
                    .boxed_local()
            } else {
                stream! { let _lease = lease; loop { yield Ok(Bytes::new()); } }.boxed_local()
            };
            let checkpoints = Rc::new(Cell::new(0_usize));
            let observed = Rc::clone(&checkpoints);
            let releases = Rc::new(Cell::new(0));
            let head = OutboundHead::new(
                StatusCode::OK,
                input(headers),
                body,
                captured,
                owner(&releases),
            )
            .unwrap()
            .with_body_checkpoint(move || {
                observed.set(observed.get().saturating_add(1));
                Box::pin(pending())
            });
            let response = block_on(head.finish()).unwrap();
            assert_eq!(checkpoints.get(), 0, "head handoff is lazy");
            let mut source = response.into_body().into_stream().unwrap();
            for _ in 0_usize..64 {
                block_on(source.next()).unwrap().unwrap();
            }
            let mut next = source.next();
            assert!(
                Pin::new(&mut next)
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            assert_eq!(
                checkpoints.get(),
                1,
                "decoded and empty items share the quota"
            );
            drop(next);
            drop(source);
            assert_eq!(source_drops.get(), 1);
            assert_eq!(releases.get(), 1);
        }
    }

    #[tokio::test]
    async fn collector_checkpoint_retains_the_existing_timer_and_clock_high_water() {
        let start = MonotonicInstant::now();
        let now = Arc::new(Mutex::new(start));
        let sampled = Arc::clone(&now);
        let mut captured = context(ResponseMode::Buffered { max_bytes: 1 });
        captured.entered_at = start;
        captured.time = OutboundTime::new(
            MonotonicClock::new(move || *sampled.lock().unwrap()),
            |_, _| Box::pin(pending()),
        );
        let source_clock = Arc::clone(&now);
        let body = stream::once(async move {
            *source_clock.lock().unwrap() = start + Duration::from_millis(2);
            Ok(Bytes::from_static(b"body"))
        })
        .boxed_local();
        let releases = Rc::new(Cell::new(0));
        let freed = Rc::clone(&releases);
        let head = OutboundHead::new(
            StatusCode::OK,
            input(HeaderMap::new()),
            body,
            captured,
            owner(&releases),
        )
        .unwrap()
        .with_body_checkpoint(move || {
            assert_eq!(freed.get(), 1, "cap cleanup precedes host work");
            *now.lock().unwrap() = start + Duration::from_millis(1);
            Box::pin(async { Ok(()) })
        });
        let error = head.finish().await.unwrap_err();
        assert!(matches!(error, EdgeError::Internal { .. }), "{error:?}");
        assert_eq!(releases.get(), 1);
    }

    fn checkpoint_waiter(
        ready: &Arc<AtomicBool>,
        fault: &Arc<()>,
        return_fault: bool,
    ) -> crate::OutboundFuture<()> {
        let enabled = Arc::clone(ready);
        let identity = Arc::clone(fault);
        Box::pin(poll_fn(move |_| {
            if enabled.load(Ordering::SeqCst) {
                Poll::Ready(if return_fault {
                    Err(EdgeError::internal(IdentityError(Arc::clone(&identity))))
                } else {
                    Ok(())
                })
            } else {
                Poll::Pending
            }
        }))
    }

    #[test]
    fn terminal_checkpoint_timeout_keeps_pending_source_detail_and_timer_faults() {
        use crate::{CloudflareFailureCause, ProviderFailureDetail, ProviderFailurePhase};

        for path in 0_u8..4 {
            let start = MonotonicInstant::now();
            let now = Arc::new(Mutex::new(start));
            let sampled = Arc::clone(&now);
            let ready = Arc::new(AtomicBool::new(false));
            let waiter_ready = Arc::clone(&ready);
            let original = Arc::new(());
            let fault = Arc::clone(&original);
            let detail = ProviderFailureDetail::Cloudflare {
                phase: ProviderFailurePhase::ResponseBodyRead,
                cause: CloudflareFailureCause::TypeError,
            };
            let mut captured = context(ResponseMode::Streamed);
            captured.entered_at = start;
            captured.budget.deadline =
                crate::Deadline::at_instant(start + Duration::from_millis(10));
            captured.time = OutboundTime::new(
                MonotonicClock::new(move || *sampled.lock().unwrap()),
                move |_, _| checkpoint_waiter(&waiter_ready, &fault, path == 2),
            );
            let releases = Rc::new(Cell::new(0));
            let on_event = Arc::clone(&now);
            let head = OutboundHead::new(
                StatusCode::OK,
                input(HeaderMap::new()),
                stream::once(async move {
                    Err(EdgeError::bad_gateway_with_detail(
                        "source failed",
                        crate::BadGatewayReason::Transport,
                        detail,
                    ))
                })
                .boxed_local(),
                captured,
                owner(&releases),
            )
            .unwrap()
            .with_body_checkpoint(move || {
                if matches!(path, 0 | 3) {
                    *on_event.lock().unwrap() = start + Duration::from_millis(10);
                }
                if path == 3 {
                    Box::pin(async {
                        Err(EdgeError::internal(anyhow::anyhow!("checkpoint failed")))
                    })
                } else {
                    Box::pin(pending())
                }
            });
            let mut body = block_on(head.finish())
                .unwrap()
                .into_body()
                .into_stream()
                .unwrap();
            let mut next = body.next();
            let mut cx = Context::from_waker(Waker::noop());
            let first = Pin::new(&mut next).poll(&mut cx);
            let result = if matches!(path, 0 | 3) {
                first
            } else {
                assert!(first.is_pending());
                assert_eq!(
                    releases.get(),
                    1,
                    "source releases while terminal checkpoint waits"
                );
                *now.lock().unwrap() = start + Duration::from_millis(10);
                ready.store(true, Ordering::SeqCst);
                Pin::new(&mut next).poll(&mut cx)
            };
            let Poll::Ready(Some(Err(error))) = result else {
                panic!("terminal decision must be ready");
            };
            if path == 2 {
                let identity = error
                    .inner()
                    .unwrap()
                    .downcast_ref::<IdentityError>()
                    .unwrap();
                assert!(Arc::ptr_eq(&identity.0, &original));
            } else {
                assert!(matches!(
                    error,
                    EdgeError::GatewayTimeout {
                        cause: BudgetSource::PerCallTimeout,
                        ..
                    }
                ));
                assert_eq!(error.provider_failure_detail(), Some(&detail));
            }
            assert_eq!(releases.get(), 1);
        }
    }

    #[tokio::test]
    async fn terminal_checkpoint_runs_once_and_preserves_early_error_identity() {
        for source_error in [false, true] {
            let releases = Rc::new(Cell::new(0));
            let checkpoint_calls = Rc::new(Cell::new(0_usize));
            let observed = Rc::clone(&checkpoint_calls);
            let freed = Rc::clone(&releases);
            let original = Arc::new(());
            let retained = Arc::clone(&original);
            let body = if source_error {
                stream::once(async move { Err(EdgeError::internal(IdentityError(retained))) })
                    .boxed_local()
            } else {
                stream::empty().boxed_local()
            };
            let head = OutboundHead::new(
                StatusCode::OK,
                input(HeaderMap::new()),
                body,
                context(ResponseMode::Buffered { max_bytes: 16 }),
                owner(&releases),
            )
            .unwrap()
            .with_body_checkpoint(move || {
                assert_eq!(freed.get(), 1);
                observed.set(observed.get().saturating_add(1));
                Box::pin(async { Ok(()) })
            });
            let result = head.finish().await;
            if source_error {
                let error = result.unwrap_err();
                let identity = error
                    .inner()
                    .unwrap()
                    .downcast_ref::<IdentityError>()
                    .unwrap();
                assert!(Arc::ptr_eq(&identity.0, &original));
            } else {
                assert!(result.unwrap().body().as_bytes().unwrap().is_empty());
            }
            assert_eq!(checkpoint_calls.get(), 1);
        }
    }

    #[tokio::test]
    async fn final_head_applies_declared_payload_limits_without_polling() {
        let polls = Rc::new(Cell::new(0_usize));
        let counted = Rc::clone(&polls);
        let body = stream::poll_fn(move |_| {
            counted.set(counted.get().saturating_add(1));
            Poll::Pending
        })
        .boxed_local();
        let mut headers = HeaderMap::new();
        headers.insert("content-length", HeaderValue::from_static("33"));
        let releases = Rc::new(Cell::new(0));
        let head = OutboundHead::new(
            StatusCode::FOUND,
            input(headers),
            body,
            context(ResponseMode::Buffered { max_bytes: 16 }),
            owner(&releases),
        )
        .expect("head");
        let error = head.finish().await.expect_err("final payload cap");
        assert!(matches!(
            error,
            EdgeError::ResponseTooLarge {
                reason: ResponseLimitReason::EncodedBody,
                ..
            }
        ));
        assert_eq!(polls.get(), 0);
        assert_eq!(releases.get(), 1);
    }

    #[test]
    fn location_evidence_survives_header_filtering() {
        let mut headers = HeaderMap::new();
        headers.append("location", HeaderValue::from_static("/next"));
        headers.append(
            "location",
            HeaderValue::from_bytes(&[0xff]).expect("opaque"),
        );
        let releases = Rc::new(Cell::new(0));
        let head = OutboundHead::new(
            StatusCode::FOUND,
            input(headers),
            stream::pending().boxed_local(),
            context(ResponseMode::Streamed),
            owner(&releases),
        )
        .expect("invalid location is not rejected ahead of redirect stop rules");
        assert_eq!(head.headers().get_all("location").iter().count(), 1);
        let evidence = head.location_evidence();
        assert_eq!(evidence.observed_count(), 2);
        assert!(evidence.has_non_text());
        assert!(!evidence.retained_singleton());
        assert!(!evidence.is_missing_or_empty());
        assert_eq!(
            evidence.fidelity(),
            OutboundHeaderFidelity::AdapterVisibleFields
        );
        head.discard();
        assert_eq!(releases.get(), 1);
    }

    #[tokio::test]
    async fn head_finalization_releases_buffered_owner_and_transfers_streamed_owner() {
        for mode in [
            ResponseMode::Buffered { max_bytes: 16 },
            ResponseMode::Streamed,
        ] {
            let releases = Rc::new(Cell::new(0));
            let head = OutboundHead::new(
                StatusCode::OK,
                input(HeaderMap::new()),
                stream::iter([Ok(Bytes::from_static(b"body"))]).boxed_local(),
                context(mode),
                owner(&releases),
            )
            .expect("head");
            let response = head.finish().await.expect("final response");
            assert_eq!(
                response.content_type_provenance(),
                ContentTypeProvenance::Ineligible(crate::ContentTypeIneligibility::Missing)
            );
            assert_eq!(
                releases.get(),
                usize::from(matches!(mode, ResponseMode::Buffered { .. }))
            );
            assert_eq!(
                response.into_bytes_bounded(16).await.expect("body"),
                b"body".as_slice()
            );
            assert_eq!(releases.get(), 1);
        }
    }

    #[test]
    fn empty_response_chunks_yield_without_starving_the_deadline() {
        let polls = Rc::new(Cell::new(0_usize));
        let counted = Rc::clone(&polls);
        let body = stream::poll_fn(move |_| {
            counted.set(counted.get().saturating_add(1));
            assert!(
                counted.get() < 8,
                "ready empty chunks must not monopolize one poll"
            );
            Poll::Ready(Some(Ok(Bytes::new())))
        })
        .boxed_local();
        let releases = Rc::new(Cell::new(0));
        let head = OutboundHead::new(
            StatusCode::OK,
            input(HeaderMap::new()),
            body,
            context(ResponseMode::Buffered { max_bytes: 16 }),
            owner(&releases),
        )
        .expect("head");
        let mut finishing = head.finish();
        assert!(
            finishing
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        assert_eq!(polls.get(), 1);
        drop(finishing);
        assert_eq!(releases.get(), 1);
    }

    #[test]
    fn pending_final_body_wakes_in_paired_time_and_releases_every_resource() {
        let time = FakeTime::new();
        let releases = Rc::new(Cell::new(0));
        let source_drops = Rc::new(Cell::new(0));
        let lease = SourceLease(Rc::clone(&source_drops));
        let body = stream::poll_fn(move |_| {
            let _retained = &lease;
            Poll::Pending
        })
        .boxed_local();
        let head = OutboundHead::new(
            StatusCode::OK,
            input(HeaderMap::new()),
            body,
            time.response_context(),
            owner(&releases),
        )
        .expect("head");
        let wake = Arc::new(WakeCount::default());
        let waker = waker_ref(&wake);
        let mut cx = Context::from_waker(&waker);
        let mut finishing = head.finish();
        assert!(finishing.as_mut().poll(&mut cx).is_pending());
        assert_eq!(time.0.lock().expect("time").registrations, 1);
        time.advance(Duration::from_millis(20));
        assert_eq!(wake.0.load(Ordering::Relaxed), 1);
        let Poll::Ready(Err(error)) = finishing.as_mut().poll(&mut cx) else {
            panic!("woken deadline");
        };
        assert!(matches!(
            error,
            EdgeError::GatewayTimeout {
                cause: BudgetSource::PerCallTimeout,
                ..
            }
        ));
        assert_eq!(releases.get(), 1);
        assert_eq!(source_drops.get(), 1);
        assert_eq!(time.0.lock().expect("time").releases, 1);
        drop(finishing);
        assert_eq!(releases.get(), 1);
    }

    #[tokio::test]
    async fn finalizer_timer_setup_error_precedes_body_poll_and_preserves_identity() {
        let identity = Arc::new(());
        let timer_identity = Arc::clone(&identity);
        let mut captured = context(ResponseMode::Buffered { max_bytes: 16 });
        captured.time = OutboundTime::new(captured.clock().clone(), move |_, _| {
            let error = EdgeError::internal(IdentityError(Arc::clone(&timer_identity)));
            Box::pin(async move { Err(error) })
        });
        let polls = Rc::new(Cell::new(0_usize));
        let counted = Rc::clone(&polls);
        let body = stream::poll_fn(move |_| {
            counted.set(counted.get().saturating_add(1));
            Poll::Pending
        })
        .boxed_local();
        let releases = Rc::new(Cell::new(0));
        let head = OutboundHead::new(
            StatusCode::OK,
            input(HeaderMap::new()),
            body,
            captured,
            owner(&releases),
        )
        .expect("head");
        let error = head.finish().await.expect_err("timer setup");
        let EdgeError::Internal { source, .. } = error else {
            panic!("original internal");
        };
        assert!(Arc::ptr_eq(
            &source.downcast_ref::<IdentityError>().expect("identity").0,
            &identity
        ));
        assert_eq!(polls.get(), 0);
        assert_eq!(releases.get(), 1);
    }

    #[test]
    fn head_drop_and_unpolled_finalization_release_without_body_polling() {
        for finish in [false, true] {
            let releases = Rc::new(Cell::new(0));
            let source_drops = Rc::new(Cell::new(0));
            let lease = SourceLease(Rc::clone(&source_drops));
            let body = stream::poll_fn(move |_| {
                let _retained = &lease;
                panic!("no body polling");
            })
            .boxed_local();
            let head = OutboundHead::new(
                StatusCode::OK,
                input(HeaderMap::new()),
                body,
                context(ResponseMode::Streamed),
                owner(&releases),
            )
            .expect("head");
            if finish {
                drop(head.finish());
            } else {
                drop(head);
            }
            assert_eq!(releases.get(), 1);
            assert_eq!(source_drops.get(), 1);
        }
    }

    #[test]
    fn finalizer_cancels_pending_read_and_timer_on_drop() {
        let time = FakeTime::new();
        let releases = Rc::new(Cell::new(0));
        let head = OutboundHead::new(
            StatusCode::OK,
            input(HeaderMap::new()),
            stream::pending().boxed_local(),
            time.response_context(),
            owner(&releases),
        )
        .expect("head");
        let mut finishing = head.finish();
        assert!(
            finishing
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        drop(finishing);
        assert_eq!(releases.get(), 1);
        let state = time.0.lock().expect("time");
        assert_eq!(state.registrations, 1);
        assert_eq!(state.releases, 1);
        assert!(state.waker.is_none());
    }

    #[tokio::test]
    async fn ready_body_at_deadline_never_becomes_late_success() {
        let time = FakeTime::new();
        let advanced = time.clone();
        let body = stream::poll_fn(move |_| {
            advanced.advance(Duration::from_millis(20));
            Poll::Ready(Some(Ok(Bytes::from_static(b"late"))))
        })
        .boxed_local();
        let releases = Rc::new(Cell::new(0));
        let head = OutboundHead::new(
            StatusCode::OK,
            input(HeaderMap::new()),
            body,
            time.response_context(),
            owner(&releases),
        )
        .expect("head");
        assert!(matches!(
            head.finish().await,
            Err(EdgeError::GatewayTimeout {
                cause: BudgetSource::PerCallTimeout,
                ..
            })
        ));
        assert_eq!(releases.get(), 1);
    }

    #[test]
    fn original_chain_deadline_remains_binding_through_final_body() {
        let time = FakeTime::new();
        let mut captured = time.response_context();
        captured.original_chain_deadline =
            Some(time.clock().deadline_after(Duration::from_millis(5)));
        let releases = Rc::new(Cell::new(0));
        let head = OutboundHead::new(
            StatusCode::OK,
            input(HeaderMap::new()),
            stream::pending().boxed_local(),
            captured,
            owner(&releases),
        )
        .expect("head");
        let mut finishing = head.finish();
        let mut cx = Context::from_waker(Waker::noop());
        assert!(finishing.as_mut().poll(&mut cx).is_pending());
        time.advance(Duration::from_millis(5));
        let Poll::Ready(Err(EdgeError::GatewayTimeout {
            cause: BudgetSource::RequestDeadline,
            ..
        })) = finishing.as_mut().poll(&mut cx)
        else {
            panic!("original chain deadline");
        };
        assert_eq!(releases.get(), 1);
    }

    #[tokio::test]
    async fn bodyless_and_declared_reset_bodies_bypass_payload_processing() {
        for decoding in [ResponseDecoding::Decode, ResponseDecoding::Original] {
            for mode in [
                ResponseMode::Buffered { max_bytes: 0 },
                ResponseMode::Streamed,
            ] {
                for (method, status) in [
                    (Method::HEAD, StatusCode::OK),
                    (Method::GET, StatusCode::NO_CONTENT),
                    (Method::GET, StatusCode::NOT_MODIFIED),
                    (Method::GET, StatusCode::RESET_CONTENT),
                ] {
                    let mut captured = context(mode);
                    captured.request_method = method;
                    captured.body_policy.response_decoding = decoding;
                    captured.body_policy.max_encoded_response_bytes = Some(0);
                    captured.body_policy.max_decoded_response_bytes = Some(0);
                    captured.body_policy.max_decoder_bytes = 0;
                    let mut headers = HeaderMap::new();
                    headers.insert("content-length", HeaderValue::from_static("1073741824"));
                    headers.insert("transfer-encoding", HeaderValue::from_static("chunked"));
                    headers.insert("content-encoding", HeaderValue::from_static("br"));
                    let source_drops = Rc::new(Cell::new(0));
                    let lease = SourceLease(Rc::clone(&source_drops));
                    let body = stream::poll_fn(move |_| {
                        let _lease = &lease;
                        panic!("suppression never reads payload");
                    })
                    .boxed_local();
                    let releases = Rc::new(Cell::new(0));
                    let head =
                        OutboundHead::new(status, input(headers), body, captured, owner(&releases))
                            .expect("head");
                    assert_eq!(
                        head.normalization.body_disposition,
                        if status == StatusCode::RESET_CONTENT {
                            ResponseBodyDisposition::ResetContent {
                                declared_body: true,
                            }
                        } else {
                            ResponseBodyDisposition::FramingBodyless
                        }
                    );
                    let response = head
                        .finish()
                        .await
                        .expect("suppressed before all payload caps");
                    assert_eq!(releases.get(), 1, "owner released before collection");
                    assert_eq!(source_drops.get(), 1, "source released before collection");
                    match status {
                        StatusCode::NO_CONTENT => {
                            assert!(!response.headers().contains_key("content-length"));
                        }
                        StatusCode::RESET_CONTENT => {
                            assert_eq!(response.headers()["content-length"], "0");
                        }
                        _ => assert_eq!(response.headers()["content-length"], "1073741824"),
                    }
                    assert_eq!(response.headers()["content-encoding"], "br");
                    assert!(
                        response
                            .into_bytes_bounded(0)
                            .await
                            .expect("empty")
                            .is_empty()
                    );
                    assert_eq!(releases.get(), 1);
                }
            }
        }
    }

    #[tokio::test]
    async fn head_undeclared_reset_body_settles_once_without_payload_caps() {
        for decoding in [ResponseDecoding::Decode, ResponseDecoding::Original] {
            for mode in [
                ResponseMode::Buffered { max_bytes: 0 },
                ResponseMode::Streamed,
            ] {
                for length in [None, Some("0")] {
                    let mut captured = context(mode);
                    captured.body_policy.response_decoding = decoding;
                    captured.body_policy.max_encoded_response_bytes = Some(0);
                    captured.body_policy.max_decoded_response_bytes = Some(0);
                    captured.body_policy.max_decoder_bytes = 0;
                    let mut headers = HeaderMap::new();
                    if let Some(value) = length {
                        headers.insert("content-length", HeaderValue::from_static(value));
                    }
                    headers.insert("transfer-encoding", HeaderValue::from_static("chunked"));
                    headers.insert("content-encoding", HeaderValue::from_static("br"));
                    let polls = Rc::new(Cell::new(0_usize));
                    let counted = Rc::clone(&polls);
                    let source_drops = Rc::new(Cell::new(0));
                    let lease = SourceLease(Rc::clone(&source_drops));
                    let source = stream::poll_fn(move |_| {
                        let _lease = &lease;
                        counted.set(counted.get().saturating_add(1));
                        assert_eq!(counted.get(), 1, "reset settles only one source item");
                        Poll::Ready(Some(Ok(Bytes::from_static(b"discarded, not decoded"))))
                    })
                    .boxed_local();
                    let releases = Rc::new(Cell::new(0));
                    let head = OutboundHead::new(
                        StatusCode::RESET_CONTENT,
                        input(headers),
                        source,
                        captured,
                        owner(&releases),
                    )
                    .expect("reset head");
                    assert_eq!(head.headers()["content-length"], "0");
                    assert_eq!(
                        head.normalization.body_disposition,
                        ResponseBodyDisposition::ResetContent {
                            declared_body: false
                        }
                    );
                    assert_eq!(polls.get(), 0);
                    let response = head.finish().await.expect("single ready-item settlement");
                    assert_eq!(releases.get(), 1, "owner released before collection");
                    assert_eq!(source_drops.get(), 1, "source released before collection");
                    assert_eq!(response.headers()["content-length"], "0");
                    assert_eq!(response.headers()["content-encoding"], "br");
                    assert!(
                        response
                            .into_bytes_bounded(0)
                            .await
                            .expect("empty reset")
                            .is_empty()
                    );
                    assert_eq!(polls.get(), 1);
                    assert_eq!(releases.get(), 1);
                }
            }
        }
    }

    #[tokio::test]
    async fn location_evidence_distinguishes_absence_empty_removed_and_unknown() {
        for (values, nominated, count, empty, retained) in [
            (vec![], false, 0, true, false),
            (vec![""], false, 1, true, true),
            (vec!["/next"], false, 1, false, true),
            (vec!["/next"], true, 1, false, false),
            (vec!["", ""], false, 2, false, false),
            (vec!["/a, /b"], false, 1, false, true),
        ] {
            for fidelity in [
                OutboundHeaderFidelity::AdapterVisibleFields,
                OutboundHeaderFidelity::ProviderFieldBoundariesUnknown,
            ] {
                let mut headers = HeaderMap::new();
                for value in &values {
                    headers.append("location", HeaderValue::from_str(value).expect("location"));
                }
                headers.append("content-type", HeaderValue::from_static("application/json"));
                if nominated {
                    headers.append("connection", HeaderValue::from_static("location"));
                }
                let releases = Rc::new(Cell::new(0));
                let head = OutboundHead::new(
                    StatusCode::FOUND,
                    OutboundHeaderInput::new("test", headers, fidelity),
                    stream::empty().boxed_local(),
                    context(ResponseMode::Streamed),
                    owner(&releases),
                )
                .expect("head");
                let evidence = head.location_evidence();
                assert_eq!(evidence.observed_count(), count);
                assert_eq!(evidence.is_missing_or_empty(), empty);
                assert_eq!(evidence.retained_singleton(), retained);
                assert_eq!(evidence.fidelity(), fidelity);
                let response = head.finish().await.expect("final");
                assert_eq!(
                    response.content_type_provenance(),
                    if fidelity == OutboundHeaderFidelity::AdapterVisibleFields {
                        ContentTypeProvenance::SingleTextUnchanged
                    } else {
                        ContentTypeProvenance::Unknown
                    }
                );
                drop(response);
                assert_eq!(releases.get(), 1);
            }
        }
    }

    #[test]
    fn head_caps_charge_original_fields_and_synthetic_marker_before_payload() {
        for (cap, marker, values, expected) in [
            (1, OutboundProxyMarker::On, 1_u8, true),
            (1, OutboundProxyMarker::Off, 1, false),
            (1, OutboundProxyMarker::Off, 2, true),
        ] {
            let mut captured = context(ResponseMode::Streamed);
            captured.header_limiter = ResponseHeaderLimiter::new(None, Some(cap));
            captured.proxy_marker = marker;
            let mut headers = HeaderMap::new();
            for _ in 0..values {
                headers.append(
                    "x-filtered",
                    HeaderValue::from_bytes(&[0xff]).expect("opaque"),
                );
            }
            let releases = Rc::new(Cell::new(0));
            let result = OutboundHead::new(
                StatusCode::OK,
                input(headers),
                stream::poll_fn(|_| panic!("no body reads")).boxed_local(),
                captured,
                owner(&releases),
            );
            if expected {
                assert!(matches!(
                    result,
                    Err(EdgeError::ResponseTooLarge {
                        reason: ResponseLimitReason::HeaderCount,
                        ..
                    })
                ));
            } else {
                result.expect("within cap").discard();
            }
            assert_eq!(releases.get(), 1);
        }
    }

    #[tokio::test]
    async fn trailer_fields_share_head_filter_and_marker_budget() {
        for mode in [
            ResponseMode::Buffered { max_bytes: 8 },
            ResponseMode::Streamed,
        ] {
            for (max_bytes, max_count, expected) in [
                (Some(47), Some(4), None),
                (Some(46), Some(4), Some(ResponseLimitReason::HeaderBytes)),
                (Some(47), Some(3), Some(ResponseLimitReason::HeaderCount)),
                (Some(46), Some(3), Some(ResponseLimitReason::HeaderCount)),
            ] {
                // The opaque head field is charged even though normalization removes it.
                let mut headers = HeaderMap::new();
                headers.append(
                    "x-filtered",
                    HeaderValue::from_bytes(&[0xff]).expect("opaque"),
                );
                let mut captured = context(mode);
                captured.proxy_marker = OutboundProxyMarker::On;
                captured.header_limiter = ResponseHeaderLimiter::new(max_bytes, max_count);
                let mut limiter = captured.header_limiter();
                let encoded = async_stream::stream! {
                    yield Ok(Bytes::from_static(b"x"));
                    for _ in 0_u8..2_u8 {
                        if let Err(error) = limiter.observe_raw_field(b"x-end", b"one") {
                            yield Err(error);
                            return;
                        }
                    }
                }
                .boxed_local();
                let releases = Rc::new(Cell::new(0));
                let head = OutboundHead::new(
                    StatusCode::OK,
                    input(headers),
                    encoded,
                    captured,
                    owner(&releases),
                )
                .expect("head fits");
                let outcome = (async {
                    let response = head.finish().await?;
                    assert!(!response.headers().contains_key("x-filtered"));
                    assert_eq!(response.headers()["x-edgezero-proxy"], "test");
                    response.into_body().into_bytes_bounded(8).await
                })
                .await;
                match expected {
                    None => assert_eq!(outcome.expect("exact cumulative cap"), b"x".as_slice()),
                    Some(reason) => assert!(matches!(outcome,
                        Err(EdgeError::ResponseTooLarge { reason: actual, .. }) if actual == reason)),
                }
                assert_eq!(releases.get(), 1);
            }
        }
    }

    #[tokio::test]
    async fn streamed_source_failure_releases_on_terminal_poll_without_rebuilding_error() {
        let identity = Arc::new(());
        let source_identity = Arc::clone(&identity);
        let releases = Rc::new(Cell::new(0));
        let head = OutboundHead::new(
            StatusCode::OK,
            input(HeaderMap::new()),
            stream::iter([Err(EdgeError::internal(IdentityError(source_identity)))]).boxed_local(),
            context(ResponseMode::Streamed),
            owner(&releases),
        )
        .expect("head");
        let response = head.finish().await.expect("stream is lazy");
        assert_eq!(releases.get(), 0);
        let mut body = response.into_body().into_stream().expect("streamed body");
        let error = body
            .next()
            .await
            .expect("terminal item")
            .expect_err("source");
        let EdgeError::Internal { source, .. } = error else {
            panic!("original error");
        };
        assert!(Arc::ptr_eq(
            &source.downcast_ref::<IdentityError>().expect("identity").0,
            &identity
        ));
        assert_eq!(
            releases.get(),
            1,
            "retaining the terminal stream retains no SDK owner"
        );
        assert!(body.next().await.is_none());
        drop(body);
        assert_eq!(releases.get(), 1);
    }

    #[tokio::test]
    async fn final_head_preserves_independent_observed_payload_caps() {
        for (reason, encoded_cap, decoded_cap, final_cap) in [
            (ResponseLimitReason::EncodedBody, 8, 16, 16),
            (ResponseLimitReason::DecodedBody, 32, 8, 16),
            (ResponseLimitReason::BufferedBody, 32, 16, 8),
        ] {
            let mut captured = context(ResponseMode::Buffered {
                max_bytes: final_cap,
            });
            captured.body_policy.max_encoded_response_bytes = Some(encoded_cap);
            captured.body_policy.max_decoded_response_bytes = Some(decoded_cap);
            let releases = Rc::new(Cell::new(0));
            let head = OutboundHead::new(
                StatusCode::OK,
                input(HeaderMap::new()),
                stream::iter([Ok(Bytes::from_static(b"123456789"))]).boxed_local(),
                captured,
                owner(&releases),
            )
            .expect("head");
            assert!(
                matches!(head.finish().await, Err(EdgeError::ResponseTooLarge { reason: actual, .. }) if actual == reason)
            );
            assert_eq!(releases.get(), 1);
        }
    }

    #[tokio::test]
    async fn head_preserves_normalization_and_unknown_location_facts() {
        for (value, non_text) in [
            (HeaderValue::from_bytes(&[0xff]).expect("opaque"), true),
            (
                HeaderValue::from_bytes("caf\u{e9}".as_bytes()).expect("UTF-8"),
                false,
            ),
        ] {
            let mut headers = HeaderMap::new();
            headers.append("location", value);
            headers.append("content-type", HeaderValue::from_static("application/json"));
            headers.append("content-length", HeaderValue::from_static("malformed"));
            headers.append("content-encoding", HeaderValue::from_static("gzip"));
            headers.append(
                "connection",
                HeaderValue::from_static("content-type, content-length, content-encoding"),
            );
            let releases = Rc::new(Cell::new(0));
            let head = OutboundHead::new(
                StatusCode::FOUND,
                input(headers),
                stream::empty().boxed_local(),
                context(ResponseMode::Streamed),
                owner(&releases),
            )
            .expect("nominations precede framing");
            assert_eq!(head.location_evidence().observed_count(), 1);
            assert_eq!(head.location_evidence().has_non_text(), non_text);
            assert!(!head.location_evidence().is_missing_or_empty());
            assert_eq!(head.location_evidence().retained_singleton(), !non_text);
            assert!(!head.headers().contains_key("content-length"));
            assert!(!head.headers().contains_key("content-encoding"));
            let response = head.finish().await.expect("final");
            assert_eq!(
                response.content_type_provenance(),
                ContentTypeProvenance::Ineligible(crate::ContentTypeIneligibility::Removed)
            );
            drop(response);
            assert_eq!(releases.get(), 1);
        }
    }

    #[test]
    fn response_context_readback_preserves_captured_policies_and_clock() {
        let time = FakeTime::new();
        let captured = time.response_context();
        assert_eq!(captured.clock().now(), time.clock().now());
        assert_eq!(captured.time().clock().now(), time.clock().now());
        assert_eq!(captured.entered_at(), time.clock().now());
        assert_eq!(captured.budget().cause, BudgetSource::PerCallTimeout);
        assert_eq!(captured.budget().duration, Duration::from_millis(20));
        assert_eq!(captured.mode(), OutboundSendMode::Send);
        assert_eq!(captured.request_method(), Method::GET);
        assert!(captured.original_chain_deadline().is_none());
        assert_eq!(
            captured.response_body_policy().max_decoded_response_bytes,
            Some(16)
        );
    }

    #[test]
    fn exchange_receipt_is_lazy_shared_first_wins_and_redacted() {
        let captured = context(ResponseMode::Buffered { max_bytes: 16 });
        assert!(captured.exchange_failure.get().is_none());
        let receipt = captured.exchange_failure();
        let same = captured.exchange_failure();
        let other = context(ResponseMode::Buffered { max_bytes: 16 }).exchange_failure();
        let observed = captured.entered_at;
        receipt.record(observed, EdgeError::bad_gateway("secret-query-token"));
        same.record(
            observed,
            EdgeError::internal(anyhow::anyhow!("replacement")),
        );
        assert!(!format!("{captured:?} {receipt:?}").contains("secret-query-token"));
        assert_eq!(same.observed_at(), Some(observed));
        assert!(matches!(same.take(), Some(EdgeError::BadGateway { .. })));
        assert!(receipt.take().is_none());
        receipt.record(
            observed,
            EdgeError::bad_gateway("cannot replace consumed error"),
        );
        assert!(same.take().is_none());
        assert_eq!(same.observed_at(), Some(observed));
        assert!(other.observed_at().is_none());
        assert!(!format!("{captured:?} {receipt:?}").contains("secret-query-token"));
    }

    #[tokio::test]
    async fn retained_failure_observation_controls_deadline_not_collection_time() {
        for milliseconds in [4, 5, 6] {
            let fake = FakeTime::new();
            let mut captured = fake.response_context();
            let start = captured.entered_at;
            captured.original_chain_deadline = Some(crate::Deadline::at_instant(
                start + Duration::from_millis(5),
            ));
            let receipt = captured.exchange_failure();
            let failure = EdgeError::bad_gateway_with_detail(
                "source failure",
                crate::BadGatewayReason::Transport,
                crate::ProviderFailureDetail::Fastly {
                    phase: crate::ProviderFailurePhase::ResponseBodyRead,
                    cause: crate::FastlyFailureCause::IoError {
                        kind: ErrorKind::UnexpectedEof,
                    },
                },
            );
            let detail = failure.provider_failure_detail().copied();
            receipt.record(start + Duration::from_millis(milliseconds), failure);
            fake.advance(Duration::from_millis(25));
            let releases = Rc::new(Cell::new(0));
            let head = OutboundHead::new(
                StatusCode::OK,
                input(HeaderMap::new()),
                stream::poll_fn(|_| panic!("receipt must win before source polling")).boxed_local(),
                captured,
                owner(&releases),
            )
            .unwrap();
            let error = head.finish().await.unwrap_err();
            if milliseconds < 5 {
                assert!(matches!(
                    error,
                    EdgeError::BadGateway {
                        reason: crate::BadGatewayReason::Transport,
                        ..
                    }
                ));
            } else {
                assert!(matches!(
                    error,
                    EdgeError::GatewayTimeout {
                        cause: BudgetSource::RequestDeadline,
                        ..
                    }
                ));
            }
            assert_eq!(error.provider_failure_detail().copied(), detail);
            assert_eq!(releases.get(), 1);
            assert_eq!(fake.0.lock().unwrap().registrations, 0);
        }
    }

    #[tokio::test]
    async fn retained_failure_rejects_future_observation_before_policy_error() {
        let fake = FakeTime::new();
        let captured = fake.response_context();
        let receipt = captured.exchange_failure();
        receipt.record(
            captured.entered_at + Duration::from_millis(5),
            EdgeError::bad_gateway("source failure"),
        );
        let releases = Rc::new(Cell::new(0));
        let head = OutboundHead::new(
            StatusCode::OK,
            input(HeaderMap::new()),
            stream::empty().boxed_local(),
            captured,
            owner(&releases),
        )
        .unwrap();
        assert!(matches!(
            head.finish().await,
            Err(EdgeError::Internal { .. })
        ));
        assert_eq!(releases.get(), 1);
    }

    #[tokio::test]
    async fn retained_failure_recorded_during_source_poll_preserves_identity() {
        for coding in [
            None,
            Some("identity"),
            Some("gzip"),
            Some("br"),
            Some("deflate"),
        ] {
            let fake = FakeTime::new();
            let captured = fake.response_context();
            let start = captured.entered_at;
            let receipt = captured.exchange_failure();
            let identity = Arc::new(());
            let expected = Arc::clone(&identity);
            let identity_source = Arc::clone(&identity);
            let clock = Arc::clone(&fake.0);
            let body = stream::poll_fn(move |_| {
                receipt.record(
                    start + Duration::from_millis(5),
                    EdgeError::internal(IdentityError(Arc::clone(&identity_source))),
                );
                clock.lock().unwrap().now = start + Duration::from_millis(25);
                if coding.is_some() {
                    Poll::Ready(Some(Err(receipt.take().unwrap())))
                } else {
                    Poll::Pending
                }
            })
            .boxed_local();
            let mut headers = HeaderMap::new();
            if let Some(encoding) = coding {
                headers.insert("content-encoding", HeaderValue::from_static(encoding));
            }
            let releases = Rc::new(Cell::new(0));
            let head = OutboundHead::new(
                StatusCode::OK,
                input(headers),
                body,
                captured,
                owner(&releases),
            )
            .unwrap();
            let EdgeError::Internal { source, .. } = head.finish().await.unwrap_err() else {
                panic!("retained source identity must survive late poll completion");
            };
            assert!(Arc::ptr_eq(
                &source.downcast_ref::<IdentityError>().unwrap().0,
                &expected
            ));
            assert_eq!(releases.get(), 1);
            let state = fake.0.lock().unwrap();
            assert_eq!(state.registrations, 1);
            assert_eq!(state.releases, 1);
        }
    }

    #[tokio::test]
    async fn retained_failure_recorded_during_eager_policy_cleanup_wins() {
        let fake = FakeTime::new();
        let captured = fake.response_context();
        let receipt = captured.exchange_failure();
        let start = captured.entered_at;
        let identity = Arc::new(());
        let expected = Arc::clone(&identity);
        let record = OutboundExchangeOwner::new(move || {
            receipt.record(start, EdgeError::internal(IdentityError(identity)));
        });
        let body = stream::poll_fn(move |_| {
            let _record = &record;
            panic!("declared cap must not poll the source");
        })
        .boxed_local();
        let mut headers = HeaderMap::new();
        headers.insert("content-length", HeaderValue::from_static("17"));
        let releases = Rc::new(Cell::new(0));
        let head = OutboundHead::new(
            StatusCode::OK,
            input(headers),
            body,
            captured,
            owner(&releases),
        )
        .unwrap();
        let EdgeError::Internal { source, .. } = head.finish().await.unwrap_err() else {
            panic!("the original failure must survive policy cleanup");
        };
        assert!(Arc::ptr_eq(
            &source.downcast_ref::<IdentityError>().unwrap().0,
            &expected
        ));
        assert_eq!(releases.get(), 1);
    }

    #[tokio::test]
    async fn retained_failure_never_bypasses_closed_scope_or_clock_regression() {
        for close_scope in [false, true] {
            let callback = OutboundScopeOwner::callback();
            let fake = FakeTime::new();
            let captured = callback.with(|| fake.response_context());
            captured.exchange_failure().record(
                captured.entered_at,
                EdgeError::bad_gateway("retained failure"),
            );
            let releases = Rc::new(Cell::new(0));
            let head = OutboundHead::new(
                StatusCode::OK,
                input(HeaderMap::new()),
                stream::poll_fn(|_| panic!("invalid scope/clock must not poll source"))
                    .boxed_local(),
                captured,
                owner(&releases),
            )
            .unwrap();
            let mut finish = head.finish();
            if close_scope {
                drop(callback);
            } else {
                let mut state = fake.0.lock().unwrap();
                state.now = state.now.checked_sub(Duration::from_millis(1)).unwrap();
            }
            assert!(matches!(
                (&mut finish).await,
                Err(EdgeError::Internal { .. })
            ));
            assert_eq!(releases.get(), 1);
            assert_eq!(fake.0.lock().unwrap().registrations, 0);
        }
    }

    #[tokio::test]
    async fn retained_failure_recorded_by_owner_on_eager_rejection_wins() {
        let fake = FakeTime::new();
        let captured = fake.response_context();
        let receipt = captured.exchange_failure();
        let start = captured.entered_at;
        let identity = Arc::new(());
        let expected = Arc::clone(&identity);
        let releases = Rc::new(Cell::new(0_usize));
        let counted = Rc::clone(&releases);
        let cleanup = OutboundExchangeOwner::new(move || {
            counted.set(counted.get() + 1);
            receipt.record(start, EdgeError::internal(IdentityError(identity)));
        });
        let mut headers = HeaderMap::new();
        headers.insert("content-length", HeaderValue::from_static("17"));
        let head = OutboundHead::new(
            StatusCode::OK,
            input(headers),
            stream::empty().boxed_local(),
            captured,
            cleanup,
        )
        .unwrap();
        let EdgeError::Internal { source, .. } = head.finish().await.unwrap_err() else {
            panic!("owner-recorded failure must survive policy rejection");
        };
        assert!(Arc::ptr_eq(
            &source.downcast_ref::<IdentityError>().unwrap().0,
            &expected
        ));
        assert_eq!(releases.get(), 1);
    }

    #[test]
    fn compressed_empty_reads_yield_before_the_decoder_can_starve_time() {
        for coding in ["br", "gzip", "deflate"] {
            let polls = Rc::new(Cell::new(0_usize));
            let counted = Rc::clone(&polls);
            let body = stream::poll_fn(move |_| {
                counted.set(counted.get().saturating_add(1));
                assert!(
                    counted.get() < 8,
                    "decoder must yield across ready empty input"
                );
                Poll::Ready(Some(Ok(Bytes::new())))
            })
            .boxed_local();
            let mut headers = HeaderMap::new();
            headers.insert(
                "content-encoding",
                HeaderValue::from_str(coding).expect("coding"),
            );
            let time = FakeTime::new();
            let releases = Rc::new(Cell::new(0));
            let head = OutboundHead::new(
                StatusCode::OK,
                input(headers),
                body,
                time.response_context(),
                owner(&releases),
            )
            .expect("head");
            let mut finishing = head.finish();
            let mut cx = Context::from_waker(Waker::noop());
            assert!(finishing.as_mut().poll(&mut cx).is_pending());
            assert_eq!(polls.get(), 1);
            time.advance(Duration::from_millis(20));
            assert!(matches!(
                finishing.as_mut().poll(&mut cx),
                Poll::Ready(Err(EdgeError::GatewayTimeout {
                    cause: BudgetSource::PerCallTimeout,
                    ..
                }))
            ));
            assert_eq!(releases.get(), 1);
        }
    }

    #[tokio::test]
    async fn equal_chain_deadline_keeps_the_selected_budget_cause() {
        let time = FakeTime::new();
        let mut captured = time.response_context();
        captured.original_chain_deadline = Some(captured.budget.deadline);
        let releases = Rc::new(Cell::new(0));
        let head = OutboundHead::new(
            StatusCode::OK,
            input(HeaderMap::new()),
            stream::empty().boxed_local(),
            captured,
            owner(&releases),
        )
        .expect("head");
        time.advance(Duration::from_millis(20));
        assert!(matches!(
            head.finish().await,
            Err(EdgeError::GatewayTimeout {
                cause: BudgetSource::PerCallTimeout,
                ..
            })
        ));
        assert_eq!(releases.get(), 1);
    }

    #[tokio::test]
    async fn original_coding_preserves_normalization_precedence() {
        for decoding in [ResponseDecoding::Decode, ResponseDecoding::Original] {
            for mode in [
                ResponseMode::Buffered { max_bytes: 32 },
                ResponseMode::Streamed,
            ] {
                for status in [StatusCode::OK, StatusCode::PARTIAL_CONTENT] {
                    for nominated in [false, true] {
                        for cap in [1, 2] {
                            let mut captured = context(mode);
                            captured.body_policy.response_decoding = decoding;
                            captured.body_policy.max_decoded_response_bytes = Some(cap);
                            let mut headers = HeaderMap::new();
                            if nominated {
                                headers.insert(
                                    "connection",
                                    HeaderValue::from_static(
                                        "content-encoding, content-length, etag",
                                    ),
                                );
                                headers
                                    .insert("content-encoding", HeaderValue::from_static("gzip"));
                                headers.insert(
                                    "content-length",
                                    HeaderValue::from_static("malformed"),
                                );
                                headers.insert("etag", HeaderValue::from_static("\"removed\""));
                            }
                            headers.insert(
                                "last-modified",
                                HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT"),
                            );
                            let releases = Rc::new(Cell::new(0));
                            let head = OutboundHead::new(
                                status,
                                input(headers),
                                stream::iter([Ok(Bytes::from_static(b"ab"))]).boxed_local(),
                                captured,
                                owner(&releases),
                            )
                            .expect("normalization precedes malformed nominated framing");
                            assert_eq!(
                                classify_content_encoding(head.headers()),
                                ContentEncoding::Identity
                            );
                            for name in ["connection", "content-encoding", "content-length", "etag"]
                            {
                                assert!(!head.headers().contains_key(name), "{name}");
                            }
                            let result = (async {
                                let response = head.finish().await?;
                                for name in
                                    ["connection", "content-encoding", "content-length", "etag"]
                                {
                                    assert!(
                                        !response.headers().contains_key(name),
                                        "{name} stays absent"
                                    );
                                }
                                assert_eq!(
                                    response.headers()["last-modified"],
                                    "Wed, 21 Oct 2015 07:28:00 GMT"
                                );
                                response.into_bytes_bounded(32).await
                            })
                            .await;
                            if cap == 1 {
                                assert!(matches!(
                                    result,
                                    Err(EdgeError::ResponseTooLarge {
                                        reason: ResponseLimitReason::DecodedBody,
                                        ..
                                    })
                                ));
                            } else {
                                assert_eq!(result.expect("exact decoded cap"), b"ab".as_slice());
                            }
                            assert_eq!(releases.get(), 1);
                        }
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn head_opaque_fields_keep_passthrough_without_restoring_etag() {
        for decoding in [ResponseDecoding::Decode, ResponseDecoding::Original] {
            for mode in [
                ResponseMode::Buffered { max_bytes: 32 },
                ResponseMode::Streamed,
            ] {
                for status in [StatusCode::OK, StatusCode::PARTIAL_CONTENT] {
                    for opaque_coding in [false, true] {
                        let mut captured = context(mode);
                        captured.body_policy.response_decoding = decoding;
                        captured.body_policy.max_decoded_response_bytes =
                            Some(if opaque_coding { 1 } else { 2 });
                        let mut headers = HeaderMap::new();
                        headers.insert(
                            "etag",
                            HeaderValue::from_bytes(&[0xff]).expect("opaque ETag"),
                        );
                        headers.insert("content-length", HeaderValue::from_static("2"));
                        if opaque_coding {
                            headers.insert(
                                "content-encoding",
                                HeaderValue::from_bytes(&[0xff]).expect("opaque coding"),
                            );
                        }
                        let releases = Rc::new(Cell::new(0));
                        let head = OutboundHead::new(
                            status,
                            input(headers),
                            stream::iter([Ok(Bytes::from_static(b"ab"))]).boxed_local(),
                            captured,
                            owner(&releases),
                        )
                        .expect("opaque representation fields");
                        assert!(!head.headers().contains_key("etag"));
                        assert_eq!(
                            classify_content_encoding(head.headers()),
                            if opaque_coding {
                                ContentEncoding::Passthrough(PassthroughReason::Malformed)
                            } else {
                                ContentEncoding::Identity
                            }
                        );
                        let response = head.finish().await.expect("final head");
                        assert!(!response.headers().contains_key("etag"));
                        assert_eq!(response.headers()["content-length"], "2");
                        if opaque_coding {
                            assert_eq!(response.headers()["content-encoding"].as_bytes(), &[0xff]);
                        } else {
                            assert!(!response.headers().contains_key("content-encoding"));
                        }
                        assert_eq!(
                            response.into_bytes_bounded(32).await.expect("body"),
                            b"ab".as_slice()
                        );
                        assert_eq!(releases.get(), 1);
                    }
                }
            }
        }
    }

    #[test]
    fn head_surviving_malformed_length_fails_before_payload() {
        for decoding in [ResponseDecoding::Decode, ResponseDecoding::Original] {
            for mode in [
                ResponseMode::Buffered { max_bytes: 32 },
                ResponseMode::Streamed,
            ] {
                for status in [StatusCode::OK, StatusCode::PARTIAL_CONTENT] {
                    let mut captured = context(mode);
                    captured.body_policy.response_decoding = decoding;
                    let mut headers = HeaderMap::new();
                    headers.insert("content-length", HeaderValue::from_static("malformed"));
                    let releases = Rc::new(Cell::new(0));
                    let result = OutboundHead::new(
                        status,
                        input(headers),
                        stream::poll_fn(|_| panic!("framing errors never read payload"))
                            .boxed_local(),
                        captured,
                        owner(&releases),
                    );
                    assert!(matches!(
                        result,
                        Err(EdgeError::BadGateway {
                            reason: crate::BadGatewayReason::Protocol,
                            ..
                        })
                    ));
                    assert_eq!(releases.get(), 1);
                }
            }
        }
    }

    #[tokio::test]
    async fn head_finalization_retains_coding_choices_and_partial_response_rules() {
        let mut compressor = GzEncoder::new(Vec::new(), Compression::fast());
        compressor.write_all(b"body").expect("encode");
        let encoded = Bytes::from(compressor.finish().expect("gzip"));
        for decoding in [ResponseDecoding::Decode, ResponseDecoding::Original] {
            for status in [StatusCode::OK, StatusCode::PARTIAL_CONTENT] {
                for mode in [
                    ResponseMode::Buffered { max_bytes: 32 },
                    ResponseMode::Streamed,
                ] {
                    let mut captured = context(mode);
                    captured.body_policy.response_decoding = decoding;
                    let mut headers = HeaderMap::new();
                    headers.insert("content-encoding", HeaderValue::from_static("gzip"));
                    headers.insert(
                        "content-length",
                        HeaderValue::from_str(&encoded.len().to_string()).expect("length"),
                    );
                    let representation_fields = [
                        ("etag", "\"strong\""),
                        ("last-modified", "Wed, 21 Oct 2015 07:28:00 GMT"),
                        ("vary", "Accept-Encoding"),
                        ("content-range", "bytes 0-3/8"),
                        ("accept-ranges", "bytes"),
                        ("cache-control", "public, max-age=60"),
                        ("content-digest", "sha-256=:c2hhMjU2:"),
                    ];
                    for (name, value) in representation_fields {
                        headers.insert(name, HeaderValue::from_static(value));
                    }
                    let releases = Rc::new(Cell::new(0));
                    let head = OutboundHead::new(
                        status,
                        input(headers),
                        stream::iter([Ok(encoded.clone())]).boxed_local(),
                        captured,
                        owner(&releases),
                    )
                    .expect("head");
                    let response = head.finish().await.expect("finalized");
                    let original = decoding == ResponseDecoding::Original
                        || status == StatusCode::PARTIAL_CONTENT;
                    assert_eq!(
                        response.headers().contains_key("content-encoding"),
                        original
                    );
                    assert_eq!(response.headers().contains_key("content-length"), original);
                    if original {
                        assert_eq!(response.headers()["content-encoding"], "gzip");
                        assert_eq!(
                            response.headers()["content-length"],
                            encoded.len().to_string()
                        );
                        for (name, value) in representation_fields {
                            assert_eq!(response.headers()[name], value, "{name}");
                        }
                    }
                    let body = response.into_bytes_bounded(32).await.expect("body");
                    assert_eq!(
                        body.as_ref(),
                        if original { encoded.as_ref() } else { b"body" }
                    );
                    assert_eq!(releases.get(), 1);
                }
            }
        }
    }

    #[test]
    fn head_header_errors_release_before_any_payload_poll() {
        for malformed_connection in [false, true] {
            let mut captured = context(ResponseMode::Streamed);
            let mut headers = HeaderMap::new();
            if malformed_connection {
                headers.insert("connection", HeaderValue::from_static("bad name"));
            } else {
                headers.insert("x", HeaderValue::from_static("y"));
                captured.header_limiter = ResponseHeaderLimiter::new(Some(1), None);
            }
            let releases = Rc::new(Cell::new(0));
            let result = OutboundHead::new(
                StatusCode::FOUND,
                input(headers),
                stream::poll_fn(|_| panic!("header failures never read payloads")).boxed_local(),
                captured,
                owner(&releases),
            );
            if malformed_connection {
                assert!(matches!(
                    result,
                    Err(EdgeError::BadGateway {
                        reason: crate::BadGatewayReason::Protocol,
                        ..
                    })
                ));
            } else {
                assert!(matches!(
                    result,
                    Err(EdgeError::ResponseTooLarge {
                        reason: ResponseLimitReason::HeaderBytes,
                        ..
                    })
                ));
            }
            assert_eq!(releases.get(), 1);
        }
    }
}
