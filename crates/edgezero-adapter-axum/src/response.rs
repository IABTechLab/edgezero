use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::error::Error as StdError;
use std::fmt;
use std::mem;
use std::pin::Pin;
use std::ptr;
use std::rc::{Rc, Weak};
use std::task::{Context, Poll};

use axum::http::Response;
use bytes::Bytes;
use edgezero_core::body::{Body, BodyPayload, BodyStream};
use edgezero_core::error::EdgeError;
use edgezero_core::http::{Method, Response as CoreResponse, StatusCode};
use edgezero_core::response_egress::{
    RESPONSE_EGRESS_FALLBACK_SAFETY_BUDGET, ResponseEgressAttempt, ResponseEgressEnvelope,
    ResponseEgressFallbackDisposition, ResponseEgressOutcome,
};
use edgezero_core::response_egress_framing::{
    PreparedResponseEgress, ResponseEgressBodyLengthError, ResponseEgressFramingMode,
};
use edgezero_core::time::{Deadline, MonotonicClock};
use futures_util::StreamExt as _;
use http_body::{Body as HttpBody, Frame, SizeHint};
use tokio::sync::Notify;
use tokio::task::yield_now;
use tokio::time::Instant as TokioInstant;
use tokio::time::timeout_at;

use crate::after_response::AfterResponseRelease;
use crate::diagnostics::SelectedStatus;

const INTERNAL_FALLBACK_BODY: &[u8] = b"internal server error";
const TIMEOUT_FALLBACK_BODY: &[u8] = b"response write deadline exceeded";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EgressKind {
    Application,
    Fallback,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AxumBodyError(ResponseEgressOutcome);

impl fmt::Display for AxumBodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            ResponseEgressOutcome::DeadlineExceeded => "response write deadline exceeded",
            ResponseEgressOutcome::SourceError => "response body source failed",
            ResponseEgressOutcome::ClientDisconnected
            | ResponseEgressOutcome::Completed
            | ResponseEgressOutcome::ConversionError
            | ResponseEgressOutcome::HostHandoff
            | ResponseEgressOutcome::RequestCancelled
            | ResponseEgressOutcome::TransportError
            | ResponseEgressOutcome::Unspecified
            | _ => "response transport failed",
        })
    }
}

#[expect(
    clippy::missing_trait_methods,
    reason = "the category-only body error has no nested diagnostic source"
)]
impl StdError for AxumBodyError {}

impl AxumBodyError {
    pub(crate) const fn is_deadline(self) -> bool {
        matches!(self.0, ResponseEgressOutcome::DeadlineExceeded)
    }
}

#[derive(Default)]
struct EgressConnectionInner {
    changed: Notify,
    /// Deadline of a handed-off response whose bytes Hyper has queued but not yet flushed.
    flush_deadline: Cell<Option<TokioInstant>>,
    responses: RefCell<VecDeque<Rc<ConnectionResponseState>>>,
}

struct ConnectionResponseState {
    active: Cell<bool>,
    connection: Weak<EgressConnectionInner>,
    host_deadline: TokioInstant,
    requested_terminal: Cell<Option<ResponseEgressOutcome>>,
}

impl ConnectionResponseState {
    /// Unregisters a response Hyper has taken in full, keeping its deadline on the connection
    /// until the transport flushes, since Hyper drops the body before writing its queued bytes.
    fn hand_off(&self) {
        if self.active.get()
            && let Some(connection) = self.connection.upgrade()
        {
            let pending = connection.flush_deadline.get();
            connection
                .flush_deadline
                .set(Some(pending.map_or(self.host_deadline, |deadline| {
                    deadline.min(self.host_deadline)
                })));
        }
        self.unregister();
    }

    fn request_terminal(&self, outcome: ResponseEgressOutcome) {
        if self.active.get() && self.requested_terminal.get().is_none() {
            self.requested_terminal.set(Some(outcome));
        }
    }

    fn unregister(&self) {
        if !self.active.replace(false) {
            return;
        }
        let Some(connection) = self.connection.upgrade() else {
            return;
        };
        connection
            .responses
            .borrow_mut()
            .retain(|candidate| !ptr::eq(Rc::as_ptr(candidate), self));
        connection.changed.notify_one();
    }
}

/// Per-HTTP/1-connection response registry used by the connection supervisor.
///
/// The registry stores only deadline events. The non-clone response attempt remains owned by the
/// body coordinator and observes the event when Hyper next polls or drops that body. A handed-off
/// response keeps bounding the connection until [`Self::flushed`].
#[derive(Clone, Default)]
pub(crate) struct EgressConnection {
    inner: Rc<EgressConnectionInner>,
}

#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "registry operations are grouped by registration, deadline, transport, and notification lifecycle"
)]
impl EgressConnection {
    fn register(
        &self,
        deadline: Deadline,
        clock: &MonotonicClock,
    ) -> Option<Rc<ConnectionResponseState>> {
        let anchor = TokioInstant::now();
        let remaining = deadline.remaining_at(clock.now())?;
        let host_deadline = anchor.checked_add(remaining)?;
        let state = Rc::new(ConnectionResponseState {
            active: Cell::new(true),
            connection: Rc::downgrade(&self.inner),
            host_deadline,
            requested_terminal: Cell::new(None),
        });
        self.inner
            .responses
            .borrow_mut()
            .push_back(Rc::clone(&state));
        self.inner.changed.notify_one();
        Some(state)
    }

    pub(crate) fn next_deadline(&self) -> Option<TokioInstant> {
        self.inner
            .responses
            .borrow()
            .iter()
            .filter(|state| state.active.get())
            .map(|state| state.host_deadline)
            .chain(self.inner.flush_deadline.get())
            .min()
    }

    /// Releases a handed-off response's deadline once the transport has flushed its bytes.
    pub(crate) fn flushed(&self) {
        if self.inner.flush_deadline.take().is_some() {
            self.inner.changed.notify_one();
        }
    }

    /// Marks the first ordered response at the earliest elapsed deadline as the winner and every
    /// other unsettled response as HTTP/1 connection collateral. An elapsed flush deadline of a
    /// handed-off response also closes the connection.
    pub(crate) fn signal_elapsed_deadline(&self, observed_at: TokioInstant) -> bool {
        let responses = self.inner.responses.borrow();
        let Some(winner) = responses
            .iter()
            .filter(|state| state.active.get() && state.host_deadline <= observed_at)
            .min_by_key(|state| state.host_deadline)
            .cloned()
        else {
            return self
                .inner
                .flush_deadline
                .get()
                .is_some_and(|deadline| deadline <= observed_at);
        };
        for state in responses.iter().filter(|state| state.active.get()) {
            if Rc::ptr_eq(state, &winner) {
                state.request_terminal(ResponseEgressOutcome::DeadlineExceeded);
            } else {
                state.request_terminal(ResponseEgressOutcome::TransportError);
            }
        }
        true
    }

    pub(crate) fn signal_transport_error(&self) {
        for state in self
            .inner
            .responses
            .borrow()
            .iter()
            .filter(|state| state.active.get())
        {
            state.request_terminal(ResponseEgressOutcome::TransportError);
        }
    }

    pub(crate) async fn changed(&self) {
        self.inner.changed.notified().await;
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.inner.responses.borrow().is_empty()
    }
}

enum ResponseSource {
    Done,
    Once(Option<Bytes>),
    Stream(BodyStream),
}

struct ActiveEgress {
    attempt: ResponseEgressAttempt,
    clock: MonotonicClock,
    deadline: Deadline,
    kind: EgressKind,
    state: Rc<ConnectionResponseState>,
}

/// Private Hyper body that owns one response-egress attempt through source completion or drop.
pub(crate) struct AxumEgressBody {
    active: Option<ActiveEgress>,
    /// Dropped with the body, after the attempt terminates in `Drop`, to start after-response tasks.
    after_response: Option<AfterResponseRelease>,
    remaining_hint: Option<u64>,
    source: ResponseSource,
    staged_final: Option<Bytes>,
}

#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "constructors precede coordinator transitions and query helpers"
)]
impl AxumEgressBody {
    #[cfg(test)]
    pub(crate) fn application(
        body: Body,
        deadline: Deadline,
        clock: MonotonicClock,
        attempt: ResponseEgressAttempt,
        connection: &EgressConnection,
    ) -> Result<Self, Box<ResponseEgressAttempt>> {
        Self::owned(
            body,
            None,
            true,
            deadline,
            clock,
            attempt,
            EgressKind::Application,
            connection,
        )
    }

    /// Holds `release` until Hyper drops this body, which starts the request's after-response tasks.
    pub(crate) fn release_after_response_on_drop(&mut self, release: AfterResponseRelease) {
        self.after_response = Some(release);
    }

    fn detached(bytes: Bytes) -> Self {
        Self {
            active: None,
            after_response: None,
            remaining_hint: u64::try_from(bytes.len()).ok(),
            source: if bytes.is_empty() {
                ResponseSource::Done
            } else {
                ResponseSource::Once(Some(bytes))
            },
            staged_final: None,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the private constructor keeps the complete response-lifetime contract explicit"
    )]
    fn owned(
        body: Body,
        declared_length: Option<u64>,
        transmits_body: bool,
        deadline: Deadline,
        clock: MonotonicClock,
        mut attempt: ResponseEgressAttempt,
        kind: EgressKind,
        connection: &EgressConnection,
    ) -> Result<Self, Box<ResponseEgressAttempt>> {
        let Some(state) = connection.register(deadline, &clock) else {
            return Err(Box::new(attempt));
        };
        if !attempt.begin_writing() {
            state.unregister();
            return Err(Box::new(attempt));
        }
        let (payload, _scope) = body.into_parts();
        let (source, inferred_length) = if transmits_body {
            match payload {
                BodyPayload::Once(bytes) if bytes.is_empty() => (ResponseSource::Done, Some(0)),
                BodyPayload::Once(bytes) => {
                    let length = u64::try_from(bytes.len()).ok();
                    (ResponseSource::Once(Some(bytes)), length)
                }
                BodyPayload::Stream(stream) => (ResponseSource::Stream(stream), None),
            }
        } else {
            drop(payload);
            (ResponseSource::Done, Some(0))
        };
        Ok(Self {
            active: Some(ActiveEgress {
                attempt,
                clock,
                deadline,
                kind,
                state,
            }),
            after_response: None,
            remaining_hint: declared_length.or(inferred_length),
            source,
            staged_final: None,
        })
    }

    fn account(&mut self, length: usize) -> Result<(), AxumBodyError> {
        let Ok(accepted_length) = u64::try_from(length) else {
            self.fail(ResponseEgressOutcome::TransportError);
            return Err(AxumBodyError(ResponseEgressOutcome::TransportError));
        };
        if self.active.as_mut().is_some_and(|active| {
            !active
                .attempt
                .account_bytes(accepted_length, active.clock.now())
        }) {
            self.fail(ResponseEgressOutcome::TransportError);
            return Err(AxumBodyError(ResponseEgressOutcome::TransportError));
        }
        if let Some(remaining) = self.remaining_hint.as_mut() {
            *remaining = remaining.saturating_sub(accepted_length);
        }
        Ok(())
    }

    fn fail(&mut self, outcome: ResponseEgressOutcome) {
        self.source = ResponseSource::Done;
        self.staged_final = None;
        self.remaining_hint = Some(0);
        let Some(mut active) = self.active.take() else {
            return;
        };
        let observed_at = if outcome == ResponseEgressOutcome::DeadlineExceeded {
            active.clock.now().max(active.deadline.instant())
        } else {
            active.clock.now()
        };
        match active.kind {
            EgressKind::Application => {
                active.attempt.terminate(outcome, observed_at);
            }
            EgressKind::Fallback => {
                active
                    .attempt
                    .finish_fallback(ResponseEgressFallbackDisposition::Aborted, observed_at);
            }
        }
        active.state.unregister();
    }

    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, EdgeError>>> {
        if self.staged_final.is_some() {
            return self.poll_final_eof(cx);
        }
        let next = match &mut self.source {
            ResponseSource::Done => Poll::Ready(None),
            ResponseSource::Once(bytes) => {
                let final_bytes = bytes.take();
                self.source = ResponseSource::Done;
                Poll::Ready(final_bytes.map(Ok))
            }
            ResponseSource::Stream(stream) => stream.as_mut().poll_next(cx),
        };
        if matches!(self.source, ResponseSource::Stream(_))
            && let Some(remaining) = self.remaining_hint
            && let Poll::Ready(Some(Ok(bytes))) = &next
            && u64::try_from(bytes.len()) == Ok(remaining)
        {
            self.staged_final = Some(bytes.clone());
            return self.poll_final_eof(cx);
        }
        next
    }

    // Hyper stops polling once Content-Length is satisfied, so validate EOF before handing it
    // the final frame. At most that one source-controlled frame is retained during lookahead.
    fn poll_final_eof(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, EdgeError>>> {
        let ResponseSource::Stream(stream) = &mut self.source else {
            return Poll::Ready(Some(Err(EdgeError::internal(anyhow::anyhow!(
                "response EOF lookahead lost its source"
            )))));
        };
        match stream.as_mut().poll_next(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => {
                self.source = ResponseSource::Done;
                Poll::Ready(self.staged_final.take().map(Ok))
            }
            Poll::Ready(Some(Ok(bytes))) if bytes.is_empty() => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            Poll::Ready(Some(Ok(_bytes))) => Poll::Ready(Some(Err(EdgeError::internal(
                ResponseEgressBodyLengthError::Exceeded,
            )))),
            Poll::Ready(Some(Err(error))) => Poll::Ready(Some(Err(error))),
        }
    }

    fn finish(&mut self) {
        let Some(mut active) = self.active.take() else {
            return;
        };
        let observed_at = active.clock.now();
        match active.kind {
            EgressKind::Application => {
                active
                    .attempt
                    .terminate(ResponseEgressOutcome::HostHandoff, observed_at);
            }
            EgressKind::Fallback => {
                active
                    .attempt
                    .finish_fallback(ResponseEgressFallbackDisposition::Completed, observed_at);
            }
        }
        active.state.hand_off();
    }

    fn requested_failure(&self) -> Option<ResponseEgressOutcome> {
        let active = self.active.as_ref()?;
        active.state.requested_terminal.get()
    }

    fn deadline_expired(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.deadline.is_expired_at(active.clock.now()))
    }
}

#[expect(
    clippy::missing_trait_methods,
    reason = "`Drop::pin_drop` is unstable (`pin_ergonomics`) and conflicts with `drop`"
)]
impl Drop for AxumEgressBody {
    fn drop(&mut self) {
        if self.active.is_none() {
            return;
        }
        if let Some(outcome) = self.requested_failure() {
            self.fail(outcome);
            return;
        }
        if matches!(
            self.source,
            ResponseSource::Done | ResponseSource::Once(None)
        ) {
            self.finish();
            return;
        }
        self.fail(ResponseEgressOutcome::TransportError);
    }
}

impl HttpBody for AxumEgressBody {
    type Data = Bytes;
    type Error = AxumBodyError;

    fn is_end_stream(&self) -> bool {
        matches!(
            self.source,
            ResponseSource::Done | ResponseSource::Once(None)
        ) && self.staged_final.is_none()
    }

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        if this.active.is_none() && matches!(this.source, ResponseSource::Done) {
            return Poll::Ready(None);
        }
        if let Some(outcome) = this.requested_failure() {
            this.fail(outcome);
            return Poll::Ready(Some(Err(AxumBodyError(outcome))));
        }
        if this.deadline_expired() {
            this.fail(ResponseEgressOutcome::DeadlineExceeded);
            return Poll::Ready(Some(Err(AxumBodyError(
                ResponseEgressOutcome::DeadlineExceeded,
            ))));
        }

        let next = this.poll_chunk(cx);
        if let (Some(active), Poll::Ready(Some(Err(error)))) = (&mut this.active, &next) {
            active.attempt.record_source_error(error);
        }
        if !matches!(next, Poll::Pending) {
            if let Some(outcome) = this.requested_failure() {
                this.fail(outcome);
                return Poll::Ready(Some(Err(AxumBodyError(outcome))));
            }
            if this.deadline_expired() {
                this.source = ResponseSource::Done;
                this.fail(ResponseEgressOutcome::DeadlineExceeded);
                return Poll::Ready(Some(Err(AxumBodyError(
                    ResponseEgressOutcome::DeadlineExceeded,
                ))));
            }
        }
        match next {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(Ok(bytes))) if bytes.is_empty() => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            Poll::Ready(Some(Ok(bytes))) => {
                if let Err(error) = this.account(bytes.len()) {
                    return Poll::Ready(Some(Err(error)));
                }
                Poll::Ready(Some(Ok(Frame::data(bytes))))
            }
            Poll::Ready(Some(Err(_error))) => {
                // The attempt already retained the typed source failure for its completion.
                this.source = ResponseSource::Done;
                this.fail(ResponseEgressOutcome::SourceError);
                Poll::Ready(Some(Err(AxumBodyError(ResponseEgressOutcome::SourceError))))
            }
            Poll::Ready(None) => {
                this.source = ResponseSource::Done;
                this.finish();
                Poll::Ready(None)
            }
        }
    }

    fn size_hint(&self) -> SizeHint {
        let mut hint = SizeHint::new();
        if let Some(remaining) = self.remaining_hint {
            hint.set_exact(remaining);
        }
        hint
    }
}

// Only this preparation step can suspend before selecting a response. If it is
// dropped, settle the begun attempt without claiming a status or starting a fallback.
struct PendingValidation<'attempt> {
    attempt: &'attempt mut ResponseEgressAttempt,
    clock: &'attempt MonotonicClock,
    finished: bool,
}

#[expect(clippy::missing_trait_methods, reason = "`Drop::pin_drop` is unstable")]
impl Drop for PendingValidation<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.attempt
                .terminate(ResponseEgressOutcome::RequestCancelled, self.clock.now());
        }
    }
}

/// Converts one owned core envelope into the private body used by `EdgeZero`'s Hyper server.
pub(crate) async fn prepare_egress_response(
    egress: ResponseEgressEnvelope,
    connection: &EgressConnection,
    selected: Option<&SelectedStatus>,
) -> Response<AxumEgressBody> {
    let request_method = egress.request_method().clone();
    match egress.begin(ResponseEgressFramingMode::ExplicitBufferedLength) {
        Ok((prepared, policy, mut attempt, clock)) => {
            if policy.write_deadline.is_expired_at(clock.now()) {
                return prepare_fallback(
                    &request_method,
                    ResponseEgressOutcome::DeadlineExceeded,
                    attempt,
                    &clock,
                    connection,
                    selected,
                );
            }
            let validation = {
                let mut pending = PendingValidation {
                    attempt: &mut attempt,
                    clock: &clock,
                    finished: false,
                };
                let result = validate_empty_stream(
                    prepared,
                    &request_method,
                    policy.write_deadline,
                    &clock,
                    pending.attempt,
                )
                .await;
                pending.finished = true;
                result
            };
            let validated = match validation {
                Ok(validated) => validated,
                Err(cause) => {
                    return prepare_fallback(
                        &request_method,
                        cause,
                        attempt,
                        &clock,
                        connection,
                        selected,
                    );
                }
            };
            match start_prepared(
                validated,
                policy.write_deadline,
                attempt,
                clock.clone(),
                EgressKind::Application,
                connection,
                selected,
            ) {
                Ok(response) => response,
                Err(returned_attempt) => {
                    let cause = if policy.write_deadline.is_expired_at(clock.now()) {
                        ResponseEgressOutcome::DeadlineExceeded
                    } else {
                        ResponseEgressOutcome::ConversionError
                    };
                    prepare_fallback(
                        &request_method,
                        cause,
                        *returned_attempt,
                        &clock,
                        connection,
                        selected,
                    )
                }
            }
        }
        Err(failure) => {
            let (attempt, clock, cause) = failure.into_parts();
            prepare_fallback(
                &request_method,
                cause,
                attempt,
                &clock,
                connection,
                selected,
            )
        }
    }
}

async fn validate_empty_stream(
    prepared: PreparedResponseEgress,
    request_method: &Method,
    deadline: Deadline,
    clock: &MonotonicClock,
    attempt: &mut ResponseEgressAttempt,
) -> Result<PreparedResponseEgress, ResponseEgressOutcome> {
    if !prepared.transmits_body() || prepared.declared_length() != Some(0) {
        return Ok(prepared);
    }
    let mut response = prepared.into_response();
    let (payload, _scope) = mem::take(response.body_mut()).into_parts();
    if let BodyPayload::Stream(mut source) = payload {
        let anchor = TokioInstant::now();
        let remaining = deadline
            .remaining_at(clock.now())
            .ok_or(ResponseEgressOutcome::DeadlineExceeded)?;
        let host_deadline = anchor
            .checked_add(remaining)
            .ok_or(ResponseEgressOutcome::ConversionError)?;
        let validation = async {
            loop {
                if deadline.is_expired_at(clock.now()) {
                    return Err(ResponseEgressOutcome::DeadlineExceeded);
                }
                let next = source.next().await;
                if let Some(Err(error)) = &next {
                    attempt.record_source_error(error);
                }
                if deadline.is_expired_at(clock.now()) {
                    return Err(ResponseEgressOutcome::DeadlineExceeded);
                }
                match next {
                    None => return Ok(()),
                    Some(Ok(bytes)) if bytes.is_empty() => yield_now().await,
                    Some(Ok(_bytes)) => return Err(ResponseEgressOutcome::ConversionError),
                    Some(Err(_error)) => return Err(ResponseEgressOutcome::ConversionError),
                }
            }
        };
        timeout_at(host_deadline, validation)
            .await
            .map_err(|_elapsed| ResponseEgressOutcome::DeadlineExceeded)??;
    }
    attempt
        .prepare_response(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            request_method,
            response,
        )
        .map_err(|_error| ResponseEgressOutcome::ConversionError)
}

fn start_prepared(
    prepared: PreparedResponseEgress,
    deadline: Deadline,
    attempt: ResponseEgressAttempt,
    clock: MonotonicClock,
    kind: EgressKind,
    connection: &EgressConnection,
    selected: Option<&SelectedStatus>,
) -> Result<Response<AxumEgressBody>, Box<ResponseEgressAttempt>> {
    let declared_length = prepared.declared_length();
    let transmits_body = prepared.transmits_body();
    let (parts, core_body) = prepared.into_response().into_parts();
    if let Some(slot) = selected {
        slot.select(parts.status);
    }
    match AxumEgressBody::owned(
        core_body,
        declared_length,
        transmits_body,
        deadline,
        clock,
        attempt,
        kind,
        connection,
    ) {
        Ok(egress_body) => Ok(Response::from_parts(parts, egress_body)),
        Err(returned_attempt) => Err(returned_attempt),
    }
}

fn prepare_fallback(
    request_method: &Method,
    cause: ResponseEgressOutcome,
    mut attempt: ResponseEgressAttempt,
    clock: &MonotonicClock,
    connection: &EgressConnection,
    selected: Option<&SelectedStatus>,
) -> Response<AxumEgressBody> {
    let headers = attempt.synthesized_response_headers();
    if !attempt.begin_fallback(cause) {
        if let Some(slot) = selected {
            slot.select(StatusCode::INTERNAL_SERVER_ERROR);
        }
        attempt.terminate(ResponseEgressOutcome::ConversionError, clock.now());
        return detached_fallback(
            request_method,
            ResponseEgressOutcome::ConversionError,
            &headers,
        );
    }
    if let Some(slot) = selected {
        slot.select(fallback_parts(cause).0);
    }
    let started_at = clock.now();
    let Some(fallback_deadline) = started_at.checked_add(RESPONSE_EGRESS_FALLBACK_SAFETY_BUDGET)
    else {
        attempt.finish_fallback(ResponseEgressFallbackDisposition::Aborted, clock.now());
        return detached_fallback(request_method, cause, &headers);
    };
    let fallback = fallback_response(cause);
    let Ok(prepared) = attempt.prepare_response(
        ResponseEgressFramingMode::ExplicitBufferedLength,
        request_method,
        fallback,
    ) else {
        attempt.finish_fallback(ResponseEgressFallbackDisposition::Aborted, clock.now());
        return detached_fallback(request_method, cause, &headers);
    };
    match start_prepared(
        prepared,
        Deadline::at_instant(fallback_deadline),
        attempt,
        clock.clone(),
        EgressKind::Fallback,
        connection,
        selected,
    ) {
        Ok(response) => response,
        Err(mut returned_attempt) => {
            returned_attempt
                .finish_fallback(ResponseEgressFallbackDisposition::Aborted, clock.now());
            detached_fallback(request_method, cause, &headers)
        }
    }
}

fn fallback_response(cause: ResponseEgressOutcome) -> CoreResponse {
    let (status, body) = fallback_parts(cause);
    let mut response = CoreResponse::new(Body::from(body));
    *response.status_mut() = status;
    response
}

fn detached_fallback(
    request_method: &Method,
    cause: ResponseEgressOutcome,
    headers: &edgezero_core::SynthesizedResponseHeaders,
) -> Response<AxumEgressBody> {
    let (status, body) = fallback_parts(cause);
    let payload = if *request_method == Method::HEAD {
        Bytes::new()
    } else {
        Bytes::from_static(body)
    };
    let mut response = Response::new(AxumEgressBody::detached(payload));
    *response.status_mut() = status;
    headers.apply(response.headers_mut());
    response
}

const fn fallback_parts(cause: ResponseEgressOutcome) -> (StatusCode, &'static [u8]) {
    if matches!(cause, ResponseEgressOutcome::DeadlineExceeded) {
        (StatusCode::GATEWAY_TIMEOUT, TIMEOUT_FALLBACK_BODY)
    } else {
        (StatusCode::INTERNAL_SERVER_ERROR, INTERNAL_FALLBACK_BODY)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Wake, Waker};
    use std::time::Duration;

    use bytes::Bytes;
    use edgezero_core::action;
    use edgezero_core::app::App;
    use edgezero_core::body::Body;
    use edgezero_core::error::{BadGatewayReason, EdgeError};
    use edgezero_core::error_detail::{
        AxumFailureCause, AxumFailureKind, ProviderFailureDetail, ProviderFailurePhase,
    };
    use edgezero_core::extractor::State;
    use edgezero_core::http::{
        HeaderMap, Method, Response as CoreResponse, StatusCode, Version, request_builder,
        response_builder,
    };
    use edgezero_core::ingress::{IngressDispatchOutcome, IngressFraming, IngressHeadAccounting};
    use edgezero_core::response_egress::{
        RESPONSE_EGRESS_FALLBACK_SAFETY_BUDGET, ResponseEgressAttempt, ResponseEgressBodyKind,
        ResponseEgressCompletion, ResponseEgressFallbackDisposition, ResponseEgressHead,
        ResponseEgressObserver, ResponseEgressObserverHandle, ResponseEgressOutcome,
        ResponseEgressPolicy, ResponseEgressReport,
    };
    use edgezero_core::response_egress_framing::{
        ResponseEgressFramingMode, prepare_response_egress,
    };
    use edgezero_core::router::{RouteMetadata, RouterService};
    use edgezero_core::time::{Deadline, MonotonicClock, MonotonicInstant};
    use futures_util::future::poll_fn as poll_future;
    use futures_util::stream::{pending, poll_fn as poll_stream};
    use futures_util::{FutureExt as _, StreamExt as _, stream};
    use http_body::Body as _;

    use super::{
        AxumEgressBody, EgressConnection, EgressKind, INTERNAL_FALLBACK_BODY, SelectedStatus,
        TIMEOUT_FALLBACK_BODY, prepare_fallback, start_prepared,
    };
    use crate::diagnostics::{
        NativeDiagnosticsHandle, NativeDiagnosticsSnapshot, NativeRequestObserver,
        NativeRequestOutcome, NativeRequestRecord, NativeSession,
    };

    #[derive(Default)]
    struct NativeFallbackProbe {
        completion_calls: Arc<AtomicUsize>,
        diagnostics: NativeDiagnosticsHandle,
        native: RecordingNativeObserver,
        observer: RecordingObserver,
    }

    #[derive(Clone, Default)]
    struct RecordingNativeObserver(Arc<Mutex<Vec<NativeRequestRecord>>>);

    #[derive(Clone, Default)]
    struct RecordingObserver(Arc<Mutex<Vec<ResponseEgressReport>>>);

    #[derive(Default)]
    struct WakeCounter(AtomicUsize);

    impl Wake for WakeCounter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[derive(Clone)]
    struct SourceCase {
        declared: u64,
        expired: Arc<AtomicBool>,
        late: bool,
    }

    #[action]
    async fn failing_response(State(case): State<SourceCase>) -> Result<CoreResponse, EdgeError> {
        let source = stream::once(async move {
            case.expired.store(case.late, Ordering::SeqCst);
            Err(EdgeError::bad_gateway_with_detail(
                "provider-secret-token",
                BadGatewayReason::Transport,
                ProviderFailureDetail::Axum {
                    phase: ProviderFailurePhase::ResponseBodyRead,
                    cause: AxumFailureCause {
                        kind: AxumFailureKind::Decode,
                        is_connect: false,
                        is_timeout: false,
                        io_kind: None,
                    },
                },
            ))
        });
        let prefix = stream::iter((case.declared != 0).then(|| Ok(Bytes::from_static(b"x"))));
        response_builder()
            .header("content-length", case.declared)
            .body(Body::from_stream(prefix.chain(source)))
            .map_err(EdgeError::internal)
    }

    #[action]
    async fn approved_config_failure() -> Result<CoreResponse, EdgeError> {
        use edgezero_core::config_diagnostics::contract_fixture::extraction_error;
        Err(extraction_error().await.expect("extraction failure"))
    }

    #[action]
    async fn rendered_failure() -> Result<CoreResponse, EdgeError> {
        Err(EdgeError::bad_gateway_with_detail(
            "provider-secret-token",
            BadGatewayReason::Transport,
            ProviderFailureDetail::Axum {
                phase: ProviderFailurePhase::Send,
                cause: AxumFailureCause {
                    kind: AxumFailureKind::Request,
                    is_connect: false,
                    is_timeout: false,
                    io_kind: None,
                },
            },
        ))
    }

    impl NativeFallbackProbe {
        fn attempt(
            &self,
            now: MonotonicInstant,
            clock: MonotonicClock,
        ) -> (ResponseEgressAttempt, SelectedStatus) {
            let session = NativeSession::new(
                self.diagnostics
                    .clone()
                    .with_request_observer(self.native.clone()),
                false,
            )
            .expect("native session");
            let guard = session
                .request(&Method::GET, now, clock.clone(), None)
                .expect("native request");
            let (native_completion, selected) = guard.completion();
            selected.select(StatusCode::OK);
            let calls = Arc::clone(&self.completion_calls);
            let app_completion = ResponseEgressCompletion::new(move |_report| {
                calls.fetch_add(1, Ordering::SeqCst);
            });
            let headers = HeaderMap::new();
            let head = ResponseEgressHead::new(
                StatusCode::OK,
                Version::HTTP_11,
                &headers,
                None,
                now,
                None,
            );
            (
                ResponseEgressAttempt::new(
                    &head,
                    now,
                    app_completion.join(native_completion),
                    ResponseEgressObserverHandle::new(self.observer.clone()),
                    clock,
                ),
                selected,
            )
        }

        fn record(&self) -> NativeRequestRecord {
            assert_eq!(self.completion_calls.load(Ordering::SeqCst), 1);
            assert_eq!(self.observer.0.lock().expect("app reports").len(), 1);
            assert_eq!(
                self.diagnostics.snapshot(),
                NativeDiagnosticsSnapshot::default()
            );
            let records = self.native.0.lock().expect("native records");
            assert_eq!(records.len(), 1);
            records.first().expect("one native record").clone()
        }
    }

    impl NativeRequestObserver for RecordingNativeObserver {
        fn observe(&self, record: &NativeRequestRecord) {
            self.0.lock().expect("native records").push(record.clone());
        }
    }

    impl ResponseEgressObserver for RecordingObserver {
        fn complete(&self, report: &ResponseEgressReport) {
            self.0.lock().expect("reports lock").push(report.clone());
        }
    }

    fn scripted_clock(script: Vec<MonotonicInstant>) -> MonotonicClock {
        let observations = Arc::new(Mutex::new(VecDeque::from(script)));
        MonotonicClock::new(move || {
            observations
                .lock()
                .expect("clock observations")
                .pop_front()
                .expect("clock observation")
        })
    }

    fn attempt(observer: &RecordingObserver, now: MonotonicInstant) -> ResponseEgressAttempt {
        let headers = HeaderMap::new();
        let route = RouteMetadata::new(Method::GET, "/test");
        let head = ResponseEgressHead::new(
            StatusCode::OK,
            Version::HTTP_11,
            &headers,
            None,
            now,
            Some(&route),
        );
        ResponseEgressAttempt::new(
            &head,
            now,
            ResponseEgressCompletion::empty(),
            ResponseEgressObserverHandle::new(observer.clone()),
            MonotonicClock::default(),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn egress_deadline_does_not_add_clock_sampling_delay() {
        use tokio::time::{Instant, advance};

        let started = Instant::now();
        let deadline = Deadline::at_instant((started + Duration::from_millis(100)).into_std());
        let clock = MonotonicClock::new(|| {
            let sampled = Instant::now();
            assert!(advance(Duration::from_millis(60)).now_or_never().is_none());
            sampled.into_std()
        });
        let connection = EgressConnection::default();
        let state = connection.register(deadline, &clock).expect("registered");
        assert_eq!(
            connection.next_deadline(),
            Some(started + Duration::from_millis(100))
        );
        advance(Duration::from_millis(40)).await;
        assert!(connection.signal_elapsed_deadline(Instant::now()));
        assert_eq!(
            state.requested_terminal.get(),
            Some(ResponseEgressOutcome::DeadlineExceeded)
        );
        state.unregister();
        state.unregister();
        assert!(connection.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn empty_stream_deadline_does_not_add_clock_sampling_delay() {
        use tokio::time::{Instant, advance};

        let started = Instant::now();
        let deadline = Deadline::at_instant((started + Duration::from_millis(100)).into_std());
        let delayed = AtomicBool::new(false);
        let clock = MonotonicClock::new(move || {
            let sampled = Instant::now();
            if !delayed.swap(true, Ordering::SeqCst) {
                assert!(advance(Duration::from_millis(60)).now_or_never().is_none());
            }
            sampled.into_std()
        });
        let observer = RecordingObserver::default();
        let mut attempt = attempt(&observer, started.into_std());
        let prepared = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            response_builder()
                .header("content-length", "0")
                .body(Body::from_stream(pending()))
                .expect("response"),
        )
        .expect("prepared");
        let method = Method::GET;
        let mut validation = Box::pin(super::validate_empty_stream(
            prepared,
            &method,
            deadline,
            &clock,
            &mut attempt,
        ));
        assert!(validation.as_mut().now_or_never().is_none());
        advance(Duration::from_millis(40)).await;
        assert!(matches!(
            validation.as_mut().now_or_never(),
            Some(Err(ResponseEgressOutcome::DeadlineExceeded))
        ));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn owned_headers_and_overflow_retry_precedence() {
        use edgezero_core::RequestBodyOverflowOrigin;
        use edgezero_core::response_egress_framing::test_support::{
            ordinary_413_fixture, synthesized_error_fixture,
        };
        for (error, retry) in [
            (
                Some(EdgeError::payload_too_large(
                    RequestBodyOverflowOrigin::Inbound,
                )),
                None,
            ),
            (
                Some(EdgeError::payload_too_large(
                    RequestBodyOverflowOrigin::OutboundUpload,
                )),
                None,
            ),
            (
                Some(EdgeError::config_out_of_date("private", "field")),
                Some("60"),
            ),
            (
                Some(EdgeError::method_not_allowed(
                    &Method::POST,
                    &[Method::GET, Method::HEAD],
                )),
                Some("240"),
            ),
            (None, Some("120")),
        ] {
            let ordinary = error.is_none();
            let expected_status = error
                .as_ref()
                .map_or(StatusCode::PAYLOAD_TOO_LARGE, EdgeError::status);
            let method_not_allowed = error
                .as_ref()
                .is_some_and(|value| value.status() == StatusCode::METHOD_NOT_ALLOWED);
            let envelope = match error {
                Some(value) => synthesized_error_fixture(value).expect("fixture"),
                None => ordinary_413_fixture().await.expect("ordinary response"),
            };
            let connection = EgressConnection::default();
            let response = super::prepare_egress_response(envelope, &connection, None).await;
            assert_eq!(response.status(), expected_status);
            let headers = response.headers();
            assert_eq!(
                headers
                    .get("x-synthesized-fixture")
                    .map(|value| value.to_str().expect("text")),
                (!ordinary).then_some("configured")
            );
            assert_eq!(
                headers.get_all("allow").iter().count(),
                usize::from(!ordinary)
            );
            assert_eq!(
                headers
                    .get("allow")
                    .map(|value| value.to_str().expect("text")),
                (!ordinary).then_some(if method_not_allowed {
                    "GET, HEAD"
                } else {
                    "PUT"
                })
            );
            assert_eq!(headers.get_all("cache-control").iter().count(), 1);
            assert_eq!(headers["cache-control"], "private, no-store");
            assert_eq!(
                headers.get_all("retry-after").iter().count(),
                usize::from(retry.is_some())
            );
            assert_eq!(
                response
                    .headers()
                    .get("retry-after")
                    .map(|value| value.to_str().expect("text")),
                retry
            );
            let mut body = Box::pin(response.into_body());
            while let Some(frame) = poll_future(|cx| body.as_mut().poll_frame(cx)).await {
                frame.expect("body frame");
            }
            drop(body);
            assert!(connection.is_empty());
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn framing_observer_preserves_each_typed_reason() {
        use edgezero_core::response_egress_framing::test_support::{
            FRAMING_RULES, framing_fixture, has_full_synthesized_fixture_headers,
        };
        for reason in FRAMING_RULES {
            for detached in [false, true] {
                let fixture = framing_fixture(reason, detached).await.expect("fixture");
                let connection = EgressConnection::default();
                let response =
                    super::prepare_egress_response(fixture.envelope, &connection, None).await;
                assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
                assert_eq!(response.headers()["x-synthesized-fixture"], "configured");
                assert!(has_full_synthesized_fixture_headers(response.headers()));
                let mut pinned = Box::pin(response.into_body());
                let mut bytes = Vec::new();
                while let Some(frame) = poll_future(|cx| pinned.as_mut().poll_frame(cx)).await {
                    bytes.extend_from_slice(
                        frame.expect("fallback frame").data_ref().expect("data"),
                    );
                }
                drop(pinned);
                assert_eq!(bytes, INTERNAL_FALLBACK_BODY);
                let completed = fixture.completed.lock().expect("completion");
                assert_eq!(completed.len(), 1);
                assert_eq!(completed[0].framing_failures.application(), Some(reason));
                assert_eq!(completed[0].framing_failures.fallback(), None);
                assert_eq!(completed[0].outcome, ResponseEgressOutcome::ConversionError);
                let observed = fixture.observed.lock().expect("observer");
                if detached {
                    assert!(observed.is_empty());
                } else {
                    assert_eq!(*observed, *completed);
                }
                assert!(connection.is_empty());
            }
        }
    }

    #[cfg(all(not(target_arch = "wasm32"), panic = "unwind"))]
    #[tokio::test(flavor = "current_thread")]
    async fn policy_panic_keeps_framing_reasons_empty() {
        use edgezero_core::ResponseEgressFallbackDisposition;
        use edgezero_core::response_egress_framing::test_support::policy_panic_fixture;

        for method in [Method::GET, Method::HEAD] {
            let head = method == Method::HEAD;
            let fixture = policy_panic_fixture(method);
            let connection = EgressConnection::default();
            let response =
                super::prepare_egress_response(fixture.envelope, &connection, None).await;
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            let mut body = Box::pin(response.into_body());
            let mut bytes = Vec::new();
            while let Some(frame) = poll_future(|cx| body.as_mut().poll_frame(cx)).await {
                bytes.extend_from_slice(frame.expect("fallback frame").data_ref().expect("data"));
            }
            drop(body);
            assert_eq!(
                bytes,
                if head {
                    b"".as_slice()
                } else {
                    INTERNAL_FALLBACK_BODY
                }
            );
            assert!(connection.is_empty());
            let completed = fixture.completed.lock().expect("completed").clone();
            assert_eq!(completed.len(), 1);
            assert_eq!(*fixture.observed.lock().expect("observed"), completed);
            let report = &completed[0];
            assert_eq!(report.outcome, ResponseEgressOutcome::ConversionError);
            assert_eq!(report.body_kind, ResponseEgressBodyKind::Fallback);
            assert_eq!(
                report.fallback_disposition,
                Some(ResponseEgressFallbackDisposition::Completed)
            );
            assert_eq!(report.bytes_written, if head { 0 } else { 21 });
            assert_eq!(report.framing_failures.application(), None);
            assert_eq!(report.framing_failures.fallback(), None);
            assert!(report.source_failure.is_none());
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn provider_diagnostics_reach_response_observer_before_deadline_arbitration() {
        let detail = ProviderFailureDetail::Axum {
            phase: ProviderFailurePhase::ResponseBodyRead,
            cause: AxumFailureCause {
                kind: AxumFailureKind::Decode,
                is_connect: false,
                is_timeout: false,
                io_kind: None,
            },
        };
        for with_detail in [false, true] {
            for late in [false, true] {
                let now = MonotonicInstant::now();
                let deadline = now.checked_add(Duration::from_secs(10)).expect("deadline");
                let expired = Arc::new(AtomicBool::new(false));
                let clock_expired = Arc::clone(&expired);
                let clock = MonotonicClock::new(move || {
                    if clock_expired.load(Ordering::SeqCst) {
                        deadline
                    } else {
                        now
                    }
                });
                let error = if with_detail {
                    EdgeError::bad_gateway_with_detail(
                        "provider-secret-token",
                        BadGatewayReason::Transport,
                        detail,
                    )
                } else {
                    EdgeError::bad_gateway_with_reason(
                        "provider-secret-token",
                        BadGatewayReason::Transport,
                    )
                };
                let source = stream::once(async move {
                    expired.store(late, Ordering::SeqCst);
                    Err(error)
                });
                let observer = RecordingObserver::default();
                let connection = EgressConnection::default();
                let Ok(body) = AxumEgressBody::application(
                    Body::from_stream(source),
                    Deadline::at_instant(deadline),
                    clock,
                    attempt(&observer, now),
                    &connection,
                ) else {
                    panic!("body registration")
                };
                let mut pinned = Box::pin(body);
                poll_future(|cx| pinned.as_mut().poll_frame(cx))
                    .await
                    .expect("failure frame")
                    .expect_err("source failure");
                drop(pinned);
                let reports = observer.0.lock().expect("reports");
                assert_eq!(reports.len(), 1);
                assert_eq!(
                    reports[0].outcome,
                    if late {
                        ResponseEgressOutcome::DeadlineExceeded
                    } else {
                        ResponseEgressOutcome::SourceError
                    }
                );
                let failure = reports[0]
                    .source_failure
                    .as_ref()
                    .expect("source observation");
                assert_eq!(reports[0].framing_failures.application(), None);
                assert_eq!(reports[0].framing_failures.fallback(), None);
                assert_eq!(failure.category(), "bad_gateway_transport");
                assert_eq!(
                    failure.provider_failure_detail(),
                    with_detail.then_some(&detail)
                );
                assert!(!format!("{failure:?}").contains("secret"));
                assert!(connection.is_empty());
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn provider_diagnostics_survive_zero_length_fallback_and_final_eof_lookahead() {
        for declared in [0, 1] {
            for late in [false, true] {
                let now = MonotonicInstant::now();
                let deadline = now.checked_add(Duration::from_secs(10)).expect("deadline");
                let expired = Arc::new(AtomicBool::new(false));
                let clock_expired = Arc::clone(&expired);
                let mut app = App::new(
                    RouterService::builder()
                        .with_state(SourceCase {
                            declared,
                            expired,
                            late,
                        })
                        .get("/", failing_response)
                        .build(),
                );
                app.set_monotonic_clock(MonotonicClock::new(move || {
                    if clock_expired.load(Ordering::SeqCst) {
                        deadline
                    } else {
                        now
                    }
                }));
                app.set_response_egress_policy(move |_, _| ResponseEgressPolicy {
                    write_deadline: Deadline::at_instant(deadline),
                });
                let observer = RecordingObserver::default();
                app.set_response_egress_observer(observer.clone());
                let request = request_builder()
                    .uri("/")
                    .body(Body::empty())
                    .expect("request");
                let outcome = app
                    .dispatch_ingress(
                        request,
                        now,
                        IngressHeadAccounting::HostManaged,
                        IngressFraming::HostManaged,
                    )
                    .await
                    .expect("dispatch");
                let IngressDispatchOutcome::Response(envelope) = outcome else {
                    panic!("response envelope")
                };
                let connection = EgressConnection::default();
                let response = super::prepare_egress_response(*envelope, &connection, None).await;
                let mut pinned = Box::pin(response.into_body());
                while let Some(frame) = poll_future(|cx| pinned.as_mut().poll_frame(cx)).await {
                    if frame.is_err() {
                        break;
                    }
                }
                drop(pinned);
                let reports = observer.0.lock().expect("reports");
                assert_eq!(reports.len(), 1);
                assert_eq!(
                    reports[0].outcome,
                    if late {
                        ResponseEgressOutcome::DeadlineExceeded
                    } else if declared == 0 {
                        ResponseEgressOutcome::ConversionError
                    } else {
                        ResponseEgressOutcome::SourceError
                    }
                );
                assert_eq!(
                    reports[0].body_kind,
                    if declared == 0 {
                        ResponseEgressBodyKind::Fallback
                    } else {
                        ResponseEgressBodyKind::Application
                    }
                );
                let failure = reports[0].source_failure.as_ref().expect("observed source");
                assert_eq!(failure.body_kind(), ResponseEgressBodyKind::Application);
                assert_eq!(failure.category(), "bad_gateway_transport");
                assert!(matches!(
                    failure.provider_failure_detail(),
                    Some(ProviderFailureDetail::Axum {
                        phase: ProviderFailurePhase::ResponseBodyRead,
                        cause: AxumFailureCause {
                            kind: AxumFailureKind::Decode,
                            is_connect: false,
                            is_timeout: false,
                            io_kind: None
                        },
                    })
                ));
                assert!(connection.is_empty());
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn approved_config_diagnostics_stay_private_after_conversion() {
        use edgezero_core::config_diagnostics::contract_fixture::{self, CANARY, EXPLANATION};
        let error = contract_fixture::extraction_error()
            .await
            .expect("extraction failure");
        assert_eq!(error.validation_diagnostics().len(), 1);
        assert!(error.operator_message().contains(EXPLANATION));
        let app = App::new(
            RouterService::builder()
                .get("/", approved_config_failure)
                .build(),
        );
        let request = request_builder()
            .uri("/")
            .body(Body::empty())
            .expect("request");
        let outcome = app
            .dispatch_ingress(
                request,
                MonotonicInstant::now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .expect("dispatch");
        let IngressDispatchOutcome::Response(envelope) = outcome else {
            panic!("response envelope")
        };
        let connection = EgressConnection::default();
        let response = super::prepare_egress_response(*envelope, &connection, None).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()["retry-after"], "60");
        let mut pinned = Box::pin(response.into_body());
        let mut bytes = Vec::new();
        while let Some(frame) = poll_future(|cx| pinned.as_mut().poll_frame(cx)).await {
            bytes.extend_from_slice(frame.expect("rendered frame").data_ref().expect("data"));
            assert!(bytes.len() <= 4096);
        }
        drop(pinned);
        let body = String::from_utf8_lossy(&bytes);
        assert!(body.contains("config_out_of_date"));
        for hidden in [CANARY, EXPLANATION, "implementation_unavailable"] {
            assert!(!body.contains(hidden));
        }
        assert!(connection.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn rendered_application_error_is_not_a_body_source_failure() {
        let observer = RecordingObserver::default();
        let mut app = App::new(RouterService::builder().get("/", rendered_failure).build());
        app.set_response_egress_observer(observer.clone());
        let request = request_builder()
            .uri("/")
            .body(Body::empty())
            .expect("request");
        let outcome = app
            .dispatch_ingress(
                request,
                MonotonicInstant::now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .expect("dispatch");
        let IngressDispatchOutcome::Response(envelope) = outcome else {
            panic!("response envelope")
        };
        let connection = EgressConnection::default();
        let response = super::prepare_egress_response(*envelope, &connection, None).await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let mut pinned = Box::pin(response.into_body());
        let mut bytes = Vec::new();
        while let Some(frame) = poll_future(|cx| pinned.as_mut().poll_frame(cx)).await {
            bytes.extend_from_slice(frame.expect("rendered frame").data_ref().expect("data"));
            assert!(bytes.len() <= 1024);
        }
        drop(pinned);
        assert!(!String::from_utf8_lossy(&bytes).contains("secret"));
        let reports = observer.0.lock().expect("reports");
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].outcome, ResponseEgressOutcome::HostHandoff);
        assert!(reports[0].source_failure.is_none());
        assert!(connection.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn body_is_lazy_and_accounts_each_frame_before_clean_handoff() {
        let observer = RecordingObserver::default();
        let polls = Arc::new(AtomicUsize::new(0));
        let source_polls = Arc::clone(&polls);
        let source = poll_stream(move |_cx| {
            let poll_index = source_polls.fetch_add(1, Ordering::SeqCst);
            Poll::Ready(match poll_index {
                0 => Some(Ok(Bytes::from_static(b"abc"))),
                1 => Some(Ok(Bytes::from_static(b"de"))),
                _ => None,
            })
        });
        let now = MonotonicInstant::now();
        let clock = MonotonicClock::new(move || now);
        let deadline =
            Deadline::at_instant(now.checked_add(Duration::from_secs(1)).expect("deadline"));
        let connection = EgressConnection::default();
        let body_result = AxumEgressBody::application(
            Body::from_stream(source),
            deadline,
            clock,
            attempt(&observer, now),
            &connection,
        );
        let Ok(registered_body) = body_result else {
            panic!("register body");
        };
        let mut pinned_body = Box::pin(registered_body);

        assert_eq!(polls.load(Ordering::SeqCst), 0);
        let first = poll_future(|cx| pinned_body.as_mut().poll_frame(cx))
            .await
            .expect("first frame")
            .expect("first frame result")
            .into_data()
            .expect("first data");
        assert_eq!(first, Bytes::from_static(b"abc"));
        assert!(observer.0.lock().expect("reports lock").is_empty());

        let second = poll_future(|cx| pinned_body.as_mut().poll_frame(cx))
            .await
            .expect("second frame")
            .expect("second frame result")
            .into_data()
            .expect("second data");
        assert_eq!(second, Bytes::from_static(b"de"));
        assert!(
            poll_future(|cx| pinned_body.as_mut().poll_frame(cx))
                .await
                .is_none()
        );

        let reports = observer.0.lock().expect("reports lock");
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].bytes_written, 5);
        assert_eq!(reports[0].outcome, ResponseEgressOutcome::HostHandoff);
        assert!(reports[0].source_failure.is_none());
        assert!(connection.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn empty_stream_chunks_yield_without_data_and_preserve_eof_accounting() {
        for declared_length in [None, Some(3)] {
            let observer = RecordingObserver::default();
            let polls = Arc::new(AtomicUsize::new(0));
            let source_polls = Arc::clone(&polls);
            let source = poll_stream(move |_cx| {
                let index = source_polls.fetch_add(1, Ordering::SeqCst);
                Poll::Ready(match index {
                    0 | 1 => Some(Ok(Bytes::new())),
                    2 => Some(Ok(Bytes::from_static(b"abc"))),
                    _ => None,
                })
            });
            let now = MonotonicInstant::now();
            let connection = EgressConnection::default();
            let Ok(registered_body) = AxumEgressBody::owned(
                Body::from_stream(source),
                declared_length,
                true,
                Deadline::at_instant(now + Duration::from_secs(1)),
                MonotonicClock::new(move || now),
                attempt(&observer, now),
                EgressKind::Application,
                &connection,
            ) else {
                panic!("register body");
            };
            let mut body = Box::pin(registered_body);
            let notifications = Arc::new(WakeCounter::default());
            let task_waker = Waker::from(Arc::clone(&notifications));
            let mut cx = Context::from_waker(&task_waker);

            for expected in 1..=2 {
                assert!(
                    body.as_mut().poll_frame(&mut cx).is_pending(),
                    "an empty chunk must yield without emitting DATA"
                );
                assert_eq!(polls.load(Ordering::SeqCst), expected);
                assert_eq!(notifications.0.load(Ordering::SeqCst), expected);
                assert!(!body.is_end_stream());
                assert_eq!(body.size_hint().exact(), declared_length);
                assert!(observer.0.lock().expect("reports").is_empty());
            }
            let Poll::Ready(Some(Ok(frame))) = body.as_mut().poll_frame(&mut cx) else {
                panic!("nonempty data frame");
            };
            assert_eq!(frame.into_data().expect("data"), b"abc".as_slice());
            assert!(matches!(
                body.as_mut().poll_frame(&mut cx),
                Poll::Ready(None)
            ));
            drop(body);

            assert_eq!(polls.load(Ordering::SeqCst), 4);
            assert_eq!(notifications.0.load(Ordering::SeqCst), 2);
            let reports = observer.0.lock().expect("reports");
            assert_eq!(reports.len(), 1);
            assert_eq!(reports[0].bytes_written, 3);
            assert_eq!(reports[0].outcome, ResponseEgressOutcome::HostHandoff);
            assert!(connection.is_empty());
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn empty_ready_stream_is_cooperative_until_host_deadline() {
        let observer = RecordingObserver::default();
        let polls = Arc::new(AtomicUsize::new(0));
        let allowed_polls = Arc::new(AtomicUsize::new(0));
        let source_polls = Arc::clone(&polls);
        let allowed = Arc::clone(&allowed_polls);
        let source = poll_stream(move |_cx| {
            let index = source_polls.fetch_add(1, Ordering::SeqCst);
            assert!(
                index < allowed.load(Ordering::SeqCst),
                "empty chunks must not be drained in a single body poll"
            );
            Poll::Ready(Some(Ok(Bytes::new())))
        });
        let now = MonotonicInstant::now();
        let connection = EgressConnection::default();
        let Ok(registered_body) = AxumEgressBody::application(
            Body::from_stream(source),
            Deadline::at_instant(now + Duration::from_secs(1)),
            MonotonicClock::new(move || now),
            attempt(&observer, now),
            &connection,
        ) else {
            panic!("register body");
        };
        let mut body = Box::pin(registered_body);
        let notifications = Arc::new(WakeCounter::default());
        let task_waker = Waker::from(Arc::clone(&notifications));
        let mut cx = Context::from_waker(&task_waker);

        for expected in 1..=32 {
            allowed_polls.store(expected, Ordering::SeqCst);
            assert!(body.as_mut().poll_frame(&mut cx).is_pending());
            assert_eq!(polls.load(Ordering::SeqCst), expected);
            assert_eq!(notifications.0.load(Ordering::SeqCst), expected);
        }
        assert!(observer.0.lock().expect("reports").is_empty());
        assert!(connection.signal_elapsed_deadline(connection.next_deadline().expect("deadline")));
        let Poll::Ready(Some(Err(error))) = body.as_mut().poll_frame(&mut cx) else {
            panic!("host deadline must terminate the empty stream");
        };
        assert!(error.is_deadline());
        drop(body);
        assert_eq!(polls.load(Ordering::SeqCst), 32);
        assert_eq!(notifications.0.load(Ordering::SeqCst), 32);
        let reports = observer.0.lock().expect("reports");
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].bytes_written, 0);
        assert_eq!(reports[0].outcome, ResponseEgressOutcome::DeadlineExceeded);
        assert!(connection.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn empty_ready_chunk_checks_post_poll_deadline_before_yielding() {
        let observer = RecordingObserver::default();
        let now = MonotonicInstant::now();
        let deadline = now + Duration::from_secs(1);
        let connection = EgressConnection::default();
        let Ok(registered_body) = AxumEgressBody::application(
            Body::from_stream(stream::once(async { Ok(Bytes::new()) })),
            Deadline::at_instant(deadline),
            scripted_clock(vec![now, now, deadline, deadline]),
            attempt(&observer, now),
            &connection,
        ) else {
            panic!("register body");
        };
        let mut body = Box::pin(registered_body);
        let notifications = Arc::new(WakeCounter::default());
        let task_waker = Waker::from(Arc::clone(&notifications));
        let mut cx = Context::from_waker(&task_waker);

        let Poll::Ready(Some(Err(error))) = body.as_mut().poll_frame(&mut cx) else {
            panic!("deadline must win over empty ready data");
        };
        assert!(error.is_deadline());
        assert_eq!(notifications.0.load(Ordering::SeqCst), 0);
        drop(body);
        let reports = observer.0.lock().expect("reports");
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].bytes_written, 0);
        assert_eq!(reports[0].outcome, ResponseEgressOutcome::DeadlineExceeded);
        assert!(connection.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn dropping_unfinished_body_reports_transport_error_once() {
        let observer = RecordingObserver::default();
        let now = MonotonicInstant::now();
        let clock = MonotonicClock::new(move || now);
        let deadline =
            Deadline::at_instant(now.checked_add(Duration::from_secs(1)).expect("deadline"));
        let connection = EgressConnection::default();
        let body_result = AxumEgressBody::application(
            Body::from_stream(pending()),
            deadline,
            clock,
            attempt(&observer, now),
            &connection,
        );
        let Ok(registered_body) = body_result else {
            panic!("register body");
        };

        drop(registered_body);

        let reports = observer.0.lock().expect("reports lock");
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].bytes_written, 0);
        assert_eq!(reports[0].outcome, ResponseEgressOutcome::TransportError);
        assert!(connection.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn dropping_handed_off_frame_after_connection_abort_reports_transport_error() {
        let observer = RecordingObserver::default();
        let now = MonotonicInstant::now();
        let clock = MonotonicClock::new(move || now);
        let deadline =
            Deadline::at_instant(now.checked_add(Duration::from_secs(1)).expect("deadline"));
        let connection = EgressConnection::default();
        let body_result = AxumEgressBody::application(
            Body::from(Bytes::from_static(b"sent to Hyper")),
            deadline,
            clock,
            attempt(&observer, now),
            &connection,
        );
        let Ok(body) = body_result else {
            panic!("register body");
        };
        let mut pinned_body = Box::pin(body);

        let frame = poll_future(|cx| pinned_body.as_mut().poll_frame(cx))
            .await
            .expect("one frame")
            .expect("data frame");
        assert_eq!(
            frame.into_data().expect("data"),
            Bytes::from_static(b"sent to Hyper")
        );
        assert!(observer.0.lock().expect("reports lock").is_empty());

        connection.signal_transport_error();
        drop(pinned_body);

        let reports = observer.0.lock().expect("reports lock");
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].outcome, ResponseEgressOutcome::TransportError);
        assert!(connection.is_empty());
    }

    #[test]
    fn native_duplicate_live_fallback_selects_detached_500_before_terminal_record() {
        let probe = NativeFallbackProbe::default();
        let now = MonotonicInstant::now();
        let clock = MonotonicClock::new(move || now);
        let (mut attempt, selected) = probe.attempt(now, clock.clone());
        assert!(attempt.begin_fallback(ResponseEgressOutcome::DeadlineExceeded));
        selected.select(StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(probe.diagnostics.snapshot().active_requests, 1);
        let connection = EgressConnection::default();
        let response = prepare_fallback(
            &Method::GET,
            ResponseEgressOutcome::ConversionError,
            attempt,
            &clock,
            &connection,
            Some(&selected),
        );
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let record = probe.record();
        assert_eq!(record.status, Some(StatusCode::INTERNAL_SERVER_ERROR));
        assert_eq!(
            record.outcome,
            NativeRequestOutcome::Egress(ResponseEgressOutcome::DeadlineExceeded)
        );
        assert_eq!(record.body_kind, Some(ResponseEgressBodyKind::Fallback));
        assert_eq!(
            record.fallback_disposition,
            Some(ResponseEgressFallbackDisposition::Aborted)
        );
        assert_eq!(record.bytes_written, Some(0));
        drop(response);
        assert_eq!(probe.record().request_id, record.request_id);
        assert!(connection.is_empty());
    }

    #[test]
    fn native_already_terminal_fallback_cannot_rewrite_the_prior_200_record() {
        let probe = NativeFallbackProbe::default();
        let now = MonotonicInstant::now();
        let clock = MonotonicClock::new(move || now);
        let (mut attempt, selected) = probe.attempt(now, clock.clone());
        assert!(attempt.begin_writing());
        assert!(attempt.complete(now));
        let original = probe.record();
        assert_eq!(original.status, Some(StatusCode::OK));
        let connection = EgressConnection::default();
        let response = prepare_fallback(
            &Method::GET,
            ResponseEgressOutcome::DeadlineExceeded,
            attempt,
            &clock,
            &connection,
            Some(&selected),
        );
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        drop(response);
        let retained = probe.record();
        assert_eq!(retained.request_id, original.request_id);
        assert_eq!(retained.status, original.status);
        assert_eq!(retained.duration, original.duration);
        assert_eq!(
            retained.outcome,
            NativeRequestOutcome::Egress(ResponseEgressOutcome::Completed)
        );
        assert_eq!(
            retained.body_kind,
            Some(ResponseEgressBodyKind::Application)
        );
        assert_eq!(retained.fallback_disposition, None);
        assert_eq!(retained.bytes_written, Some(0));
        assert!(connection.is_empty());
    }

    #[test]
    fn native_failed_fallback_registration_retains_500_or_504_before_aborted_record() {
        for (cause, status) in [
            (
                ResponseEgressOutcome::ConversionError,
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                ResponseEgressOutcome::DeadlineExceeded,
                StatusCode::GATEWAY_TIMEOUT,
            ),
        ] {
            let probe = NativeFallbackProbe::default();
            let now = MonotonicInstant::now();
            let expired = now
                .checked_add(RESPONSE_EGRESS_FALLBACK_SAFETY_BUDGET)
                .expect("fallback deadline");
            // Preparation samples now, registration sees expiry, then settlement keeps that instant.
            let clock = scripted_clock(vec![now, expired, expired]);
            let (attempt, selected) = probe.attempt(now, clock.clone());
            assert_eq!(probe.diagnostics.snapshot().active_requests, 1);
            let connection = EgressConnection::default();
            let response = prepare_fallback(
                &Method::GET,
                cause,
                attempt,
                &clock,
                &connection,
                Some(&selected),
            );
            assert_eq!(response.status(), status);
            let record = probe.record();
            assert_eq!(record.status, Some(status));
            assert_eq!(record.outcome, NativeRequestOutcome::Egress(cause));
            assert_eq!(
                record.duration,
                Some(RESPONSE_EGRESS_FALLBACK_SAFETY_BUDGET)
            );
            assert_eq!(record.body_kind, Some(ResponseEgressBodyKind::Fallback));
            assert_eq!(
                record.fallback_disposition,
                Some(ResponseEgressFallbackDisposition::Aborted)
            );
            assert_eq!(record.bytes_written, Some(0));
            drop(response);
            assert_eq!(probe.record().request_id, record.request_id);
            assert!(connection.is_empty());
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn response_egress_post_ready_deadline_precedence() {
        let observer = RecordingObserver::default();
        let now = MonotonicInstant::now();
        let deadline = now.checked_add(Duration::from_secs(1)).expect("deadline");
        let clock = scripted_clock(vec![now, now, deadline, deadline]);
        let connection = EgressConnection::default();
        let body_result = AxumEgressBody::application(
            Body::from_stream(poll_stream(|_context| {
                Poll::Ready(Some(Ok(Bytes::from_static(b"late"))))
            })),
            Deadline::at_instant(deadline),
            clock,
            attempt(&observer, now),
            &connection,
        );
        let Ok(body) = body_result else {
            panic!("register body");
        };
        let mut pinned_body = Box::pin(body);

        let error = poll_future(|context| pinned_body.as_mut().poll_frame(context))
            .await
            .expect("terminal frame")
            .expect_err("deadline must win over ready source data");

        assert!(error.is_deadline());
        let reports = observer.0.lock().expect("reports lock");
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].bytes_written, 0);
        assert_eq!(reports[0].outcome, ResponseEgressOutcome::DeadlineExceeded);
        assert!(connection.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn emergency_fallback_retains_synthesized_headers_and_single_completion() {
        use edgezero_core::ResponseEgressFramingError;
        use edgezero_core::response_egress_framing::test_support::framing_fixture;
        for method in [Method::GET, Method::HEAD] {
            let fixture = framing_fixture(ResponseEgressFramingError::UnsupportedTrailers, false)
                .await
                .expect("fixture");
            let Err(failure) = fixture
                .envelope
                .begin(ResponseEgressFramingMode::ExplicitBufferedLength)
            else {
                panic!("framing failure");
            };
            let (attempt, _, cause) = failure.into_parts();
            let started = MonotonicInstant::now();
            let ticks = Arc::new(AtomicUsize::new(0));
            let clock = MonotonicClock::new(move || {
                let tick = u64::try_from(ticks.fetch_add(1, Ordering::SeqCst)).expect("tick");
                started + Duration::from_secs(2 * tick)
            });
            let connection = EgressConnection::default();
            let response = prepare_fallback(&method, cause, attempt, &clock, &connection, None);
            assert_eq!(response.headers()["x-synthesized-fixture"], "configured");
            let mut body = Box::pin(response.into_body());
            let mut bytes = Vec::new();
            while let Some(frame) = poll_future(|cx| body.as_mut().poll_frame(cx)).await {
                bytes.extend_from_slice(frame.expect("frame").data_ref().expect("data"));
            }
            assert_eq!(
                bytes.as_slice(),
                if method == Method::HEAD {
                    b""
                } else {
                    INTERNAL_FALLBACK_BODY
                }
            );
            drop(body);
            assert_eq!(fixture.completed.lock().expect("completion").len(), 1);
            assert!(connection.is_empty());
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn expired_fallback_registration_preserves_get_payload_and_head_suppression() {
        for (method, cause, payload) in [
            (
                Method::GET,
                ResponseEgressOutcome::DeadlineExceeded,
                TIMEOUT_FALLBACK_BODY,
            ),
            (
                Method::HEAD,
                ResponseEgressOutcome::DeadlineExceeded,
                TIMEOUT_FALLBACK_BODY,
            ),
            (
                Method::GET,
                ResponseEgressOutcome::ConversionError,
                INTERNAL_FALLBACK_BODY,
            ),
            (
                Method::HEAD,
                ResponseEgressOutcome::ConversionError,
                INTERNAL_FALLBACK_BODY,
            ),
        ] {
            let observer = RecordingObserver::default();
            let started_at = MonotonicInstant::now();
            let clock_polls = Arc::new(AtomicUsize::new(0));
            let clock = MonotonicClock::new(move || {
                let tick =
                    u64::try_from(clock_polls.fetch_add(1, Ordering::SeqCst)).expect("clock tick");
                started_at
                    .checked_add(Duration::from_secs(tick * 2))
                    .expect("clock sample")
            });
            let connection = EgressConnection::default();
            let response = prepare_fallback(
                &method,
                cause,
                attempt(&observer, started_at),
                &clock,
                &connection,
                None,
            );
            let status = if cause == ResponseEgressOutcome::DeadlineExceeded {
                StatusCode::GATEWAY_TIMEOUT
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            assert_eq!(response.status(), status);
            let mut body = Box::pin(response.into_body());
            if method == Method::HEAD {
                assert!(body.is_end_stream());
                assert!(
                    poll_future(|context| body.as_mut().poll_frame(context))
                        .await
                        .is_none()
                );
            } else {
                assert!(!body.is_end_stream(), "detached payload is not exhausted");
                let frame = poll_future(|context| body.as_mut().poll_frame(context))
                    .await
                    .expect("fallback frame")
                    .expect("fallback result");
                assert_eq!(frame.into_data().expect("payload"), payload);
                assert!(
                    body.is_end_stream(),
                    "final detached frame exhausts the source"
                );
                assert!(
                    poll_future(|context| body.as_mut().poll_frame(context))
                        .await
                        .is_none()
                );
            }
            assert!(connection.is_empty());
            let reports = observer.0.lock().expect("reports lock");
            assert_eq!(reports.len(), 1);
            assert_eq!(reports[0].outcome, cause);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn declared_stream_is_incremental_and_releases_staged_data_on_failure() {
        struct DropProbe(Arc<AtomicUsize>);
        #[expect(
            clippy::missing_trait_methods,
            reason = "`Drop::pin_drop` is unstable (`pin_ergonomics`) and conflicts with `drop`"
        )]
        impl Drop for DropProbe {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let observer = RecordingObserver::default();
        let polls = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let source_polls = Arc::clone(&polls);
        let drop_probe = DropProbe(Arc::clone(&drops));
        let source = poll_stream(move |_context| {
            let _keep_source_alive = &drop_probe;
            match source_polls.fetch_add(1, Ordering::SeqCst) {
                0 => Poll::Ready(Some(Ok(Bytes::from_static(b"ab")))),
                1 => Poll::Ready(Some(Ok(Bytes::from_static(b"c")))),
                _ => Poll::Pending,
            }
        });
        let response = response_builder()
            .header("content-length", "3")
            .body(Body::from_stream(source))
            .expect("response");
        let prepared = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            response,
        )
        .expect("prepared response");
        let started_at = MonotonicInstant::now();
        let clock = MonotonicClock::new(move || started_at);
        let connection = EgressConnection::default();
        let Ok(registered_response) = start_prepared(
            prepared,
            clock.deadline_after(Duration::from_secs(1)),
            attempt(&observer, started_at),
            clock,
            EgressKind::Application,
            &connection,
            None,
        ) else {
            panic!("registered response");
        };
        let mut body = Box::pin(registered_response.into_body());

        let first = poll_future(|context| body.as_mut().poll_frame(context))
            .await
            .expect("first frame")
            .expect("valid frame");
        assert_eq!(first.into_data().expect("data"), "ab");
        assert_eq!(polls.load(Ordering::SeqCst), 1, "no eager whole-body read");
        assert!(
            poll_future(|context| body.as_mut().poll_frame(context))
                .now_or_never()
                .is_none()
        );
        assert_eq!(polls.load(Ordering::SeqCst), 3);
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        connection.signal_transport_error();
        let error = poll_future(|context| body.as_mut().poll_frame(context))
            .await
            .expect("failure frame")
            .expect_err("transport signal wins");
        assert_eq!(error.0, ResponseEgressOutcome::TransportError);
        assert!(body.is_end_stream());
        assert_eq!(
            drops.load(Ordering::SeqCst),
            1,
            "failed source drops before body drop"
        );
        assert!(
            poll_future(|context| body.as_mut().poll_frame(context))
                .await
                .is_none()
        );
        drop(body);
        let reports = observer.0.lock().expect("reports lock");
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].bytes_written, 2);
        assert_eq!(reports[0].outcome, ResponseEgressOutcome::TransportError);
        assert!(connection.is_empty());
    }
}
