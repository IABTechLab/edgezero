use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    env,
    fmt::Display,
    mem,
    rc::Rc,
    task::Poll,
    time::Duration,
};

use crate::after_response::{AfterResponseHandle, schedule_with};
use crate::app::FrameworkErrorDetail;
use crate::body::{Body, BodyStream, BodyTransfer, BufferedJsonPolicy};
use crate::client_info::ClientInfo;
use crate::config_diagnostics::ValidationReport;
use crate::config_store::ConfigExtractionLimits;
use crate::error::{
    BadGatewayReason, BudgetSource, EdgeError, RequestBodyOverflowOrigin, ResponseLimitReason,
    StoreExtractionReason,
};
use crate::error_detail::ProviderFailureDetail;
use crate::events::EventRegistry;
use crate::extractor::validation_failure;
use crate::geo::GeoOutcome;
use crate::http::header::{CONTENT_LENGTH, TRANSFER_ENCODING};
use crate::http::{
    Extensions, HeaderMap, HeaderValue, Method, Request, RequestParts, Uri, Version,
};
use crate::ingress::{AdmittedIngress, IngressGrant, RequestIngress};
use crate::ja4::CapturedJa4;
use crate::outbound::{ClientIdentityError, ForwardedReadDeadline, HttpClient};
use crate::params::PathParams;
use crate::router::RouteMetadata;
use crate::store_registry::{
    BoundConfigStore, BoundKvStore, BoundSecretStore, ConfigRegistry, ConfigStoreBinding,
    KvRegistry, SecretRegistry, StoreRegistry,
};
use crate::time::{Deadline, MonotonicClock, MonotonicInstant};
use futures_util::{StreamExt as _, stream};
use serde::de::DeserializeOwned;
use validator::ValidationErrors;

/// Default maximum body size for ordinary JSON extractors without an adapter ceiling (8 MiB).
pub const DEFAULT_INBOUND_JSON_BYTES: usize = 8 * 1024 * 1024;
/// Default maximum body size accepted by form extractors (1 MiB).
pub const DEFAULT_INBOUND_FORM_BYTES: usize = 1024 * 1024;

/// Non-consuming snapshot of inbound body ownership.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum BodyKind {
    Cached { len: usize },
    Draining,
    Initial,
    Poisoned,
    Taken,
}

/// Request-owned variable values supplied by an adapter that cannot expose process environment.
#[derive(Clone, Debug, Default)]
pub struct RuntimeVariables(BTreeMap<String, String>);

impl RuntimeVariables {
    #[must_use]
    #[inline]
    pub fn from_vars<I>(vars: I) -> Self
    where
        I: IntoIterator<Item = (String, String)>,
    {
        Self(vars.into_iter().collect())
    }

    #[must_use]
    #[inline]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }
}

enum BodyState {
    Cached(bytes::Bytes),
    Draining,
    Initial(Body),
    Poisoned(StoredError),
    Taken,
}

impl BodyState {
    fn from_transfer(transfer: BodyTransfer) -> Self {
        match transfer {
            BodyTransfer::Cached(bytes) => Self::Cached(bytes),
            BodyTransfer::Initial(body) => Self::Initial(body),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum FallbackDrainOutcome {
    Complete,
    Exceeded,
    TimedOut,
}

#[derive(Clone, Copy)]
enum FixedViolation {
    Exceeded,
    TimedOut,
}

// Raw input accounting is shared by source wrappers, never carried in mutable extensions.
struct InputGuard {
    clock: MonotonicClock,
    complete: Cell<bool>,
    consumed: Cell<usize>,
    deadline: Option<Deadline>,
    declared: Option<u64>,
    failure: RefCell<Option<StoredError>>,
    max: Option<usize>,
    original_body: Cell<bool>,
    violation: Cell<Option<FixedViolation>>,
}

impl InputGuard {
    fn check(&self) -> Result<(), EdgeError> {
        if let Some(error) = &*self.failure.borrow() {
            return Err(error.to_edge_error());
        }
        if self.complete.get() {
            return Ok(());
        }
        if self
            .deadline
            .is_some_and(|deadline| deadline.is_expired_at(self.clock.now()))
        {
            return Err(self.fail_fixed(FixedViolation::TimedOut));
        }
        if self
            .max
            .zip(self.declared)
            .is_some_and(|(max, declared)| u64::try_from(max).is_ok_and(|limit| declared > limit))
        {
            return Err(self.fail_fixed(FixedViolation::Exceeded));
        }
        Ok(())
    }
    fn fail(&self, error: EdgeError) -> EdgeError {
        let mut failure = self.failure.borrow_mut();
        failure.get_or_insert_with(|| StoredError::capture(&error));
        error
    }

    fn fail_fixed(&self, violation: FixedViolation) -> EdgeError {
        self.violation.set(Some(violation));
        self.fail(match violation {
            FixedViolation::Exceeded => {
                EdgeError::payload_too_large(RequestBodyOverflowOrigin::Inbound)
            }
            FixedViolation::TimedOut => {
                EdgeError::request_timeout("inbound body read deadline exceeded")
            }
        })
    }

    fn observe(&self, len: usize) -> Result<(), EdgeError> {
        let Some(max) = self.max else {
            return Ok(());
        };
        let total = self
            .consumed
            .get()
            .checked_add(len)
            .filter(|total| *total <= max)
            .ok_or_else(|| self.fail_fixed(FixedViolation::Exceeded))?;
        self.consumed.set(total);
        Ok(())
    }

    fn outcome(&self) -> Option<FallbackDrainOutcome> {
        self.violation.get().map(|violation| match violation {
            FixedViolation::Exceeded => FallbackDrainOutcome::Exceeded,
            FixedViolation::TimedOut => FallbackDrainOutcome::TimedOut,
        })
    }
}

enum StoredError {
    BadGateway(String, BadGatewayReason, Option<ProviderFailureDetail>),
    BadRequest(String, Option<ProviderFailureDetail>),
    ClientIdentity(String, ClientIdentityError),
    ConfigOutOfDate(String, String),
    ConfigValidation(ValidationReport),
    GatewayTimeout(String, BudgetSource, Option<ProviderFailureDetail>),
    Internal(String, Option<ProviderFailureDetail>),
    MethodNotAllowed(Method, Vec<Method>),
    NotFound(String),
    NotImplemented(String),
    OutboundDestinationRefused,
    PayloadTooLarge(RequestBodyOverflowOrigin),
    RequestHeaderFieldsTooLarge(String),
    RequestTimeout(String),
    ResponseTooLarge(String, ResponseLimitReason),
    ServiceUnavailable(String),
    StoreExtraction(StoreExtractionReason, String, Option<String>),
    UriTooLong(String),
    Validation(String),
}

impl StoredError {
    fn cancelled() -> Self {
        Self::Internal("inbound body drain cancelled".to_owned(), None)
    }

    fn capture(error: &EdgeError) -> Self {
        match error {
            EdgeError::BadGateway {
                message,
                reason,
                provider_detail,
            } => Self::BadGateway(message.clone(), *reason, *provider_detail),
            EdgeError::BadRequest {
                message,
                provider_detail,
            } => Self::BadRequest(message.clone(), *provider_detail),
            EdgeError::ConfigOutOfDate {
                message,
                field_path,
            } => Self::ConfigOutOfDate(message.clone(), field_path.clone()),
            EdgeError::ConfigValidation { report } => Self::ConfigValidation(report.clone()),
            EdgeError::GatewayTimeout {
                message,
                cause,
                provider_detail,
            } => Self::GatewayTimeout(message.clone(), *cause, *provider_detail),
            EdgeError::Internal {
                source,
                provider_detail,
            } => Self::Internal(source.to_string(), *provider_detail),
            EdgeError::MethodNotAllowed { method, allowed } => {
                Self::MethodNotAllowed(method.clone(), allowed.clone())
            }
            EdgeError::NotFound { path } => Self::NotFound(path.clone()),
            EdgeError::NotImplemented { message } => Self::NotImplemented(message.clone()),
            EdgeError::OutboundDestinationRefused => Self::OutboundDestinationRefused,
            EdgeError::PayloadTooLarge { origin } => Self::PayloadTooLarge(*origin),
            EdgeError::RequestHeaderFieldsTooLarge { message } => {
                Self::RequestHeaderFieldsTooLarge(message.clone())
            }
            EdgeError::RequestTimeout { message } => Self::RequestTimeout(message.clone()),
            EdgeError::ResponseTooLarge { message, reason } => {
                Self::ResponseTooLarge(message.clone(), *reason)
            }
            EdgeError::ServiceUnavailable { message } => Self::ServiceUnavailable(message.clone()),
            EdgeError::StoreExtraction {
                reason,
                message,
                field_path,
            } => Self::StoreExtraction(*reason, message.clone(), field_path.clone()),
            EdgeError::ClientIdentity { name, reason } => {
                Self::ClientIdentity(name.clone(), reason.clone())
            }
            EdgeError::UriTooLong { message } => Self::UriTooLong(message.clone()),
            EdgeError::Validation { message } => Self::Validation(message.clone()),
        }
    }

    fn to_edge_error(&self) -> EdgeError {
        match self {
            Self::BadGateway(message, reason, detail) => match detail {
                Some(evidence) => {
                    EdgeError::bad_gateway_with_detail(message.clone(), *reason, *evidence)
                }
                None => EdgeError::bad_gateway_with_reason(message.clone(), *reason),
            },
            Self::BadRequest(message, detail) => match detail {
                Some(evidence) => EdgeError::bad_request_with_detail(message.clone(), *evidence),
                None => EdgeError::bad_request(message.clone()),
            },
            Self::ConfigOutOfDate(message, field_path) => {
                EdgeError::config_out_of_date(message.clone(), field_path.clone())
            }
            Self::ConfigValidation(report) => EdgeError::ConfigValidation {
                report: report.clone(),
            },
            Self::GatewayTimeout(message, cause, detail) => match detail {
                Some(evidence) => {
                    EdgeError::gateway_timeout_with_detail(message.clone(), *cause, *evidence)
                }
                None => EdgeError::gateway_timeout_caused(message.clone(), *cause),
            },
            Self::Internal(rendered, detail) => match detail {
                Some(evidence) => {
                    EdgeError::internal_with_detail(anyhow::anyhow!(rendered.clone()), *evidence)
                }
                None => EdgeError::internal(anyhow::anyhow!(rendered.clone())),
            },
            Self::MethodNotAllowed(method, allowed) => EdgeError::MethodNotAllowed {
                method: method.clone(),
                allowed: allowed.clone(),
            },
            Self::NotFound(path) => EdgeError::not_found(path.clone()),
            Self::NotImplemented(message) => EdgeError::not_implemented(message.clone()),
            Self::OutboundDestinationRefused => EdgeError::OutboundDestinationRefused,
            Self::PayloadTooLarge(origin) => EdgeError::payload_too_large(*origin),
            Self::RequestHeaderFieldsTooLarge(message) => {
                EdgeError::request_header_fields_too_large(message.clone())
            }
            Self::RequestTimeout(message) => EdgeError::request_timeout(message.clone()),
            Self::ResponseTooLarge(message, reason) => {
                EdgeError::response_too_large_with_reason(message.clone(), *reason)
            }
            Self::ServiceUnavailable(message) => EdgeError::service_unavailable(message.clone()),
            Self::StoreExtraction(reason, message, field_path) => {
                EdgeError::store_extraction(*reason, message.clone(), field_path.clone())
            }
            Self::ClientIdentity(name, reason) => EdgeError::ClientIdentity {
                name: name.clone(),
                reason: reason.clone(),
            },
            Self::UriTooLong(message) => EdgeError::uri_too_long(message.clone()),
            Self::Validation(message) => EdgeError::validation(message.clone()),
        }
    }
}

/// Request context exposed to handlers and middleware.
pub struct RequestContext {
    body: RefCell<BodyState>,
    body_policy: Option<BufferedJsonPolicy>,
    client_info: Option<ClientInfo>,
    config_extraction_limits: ConfigExtractionLimits,
    framework_error_detail: FrameworkErrorDetail,
    geo: GeoOutcome,
    ingress_grant: RefCell<Option<IngressGrant>>,
    input_guard: Option<Rc<InputGuard>>,
    monotonic_clock: MonotonicClock,
    parts: RequestParts,
    path_params: PathParams,
    read_deadline: Option<Deadline>,
    request_start: MonotonicInstant,
    route_metadata: Option<RouteMetadata>,
}

struct DrainGuard<'cell> {
    armed: bool,
    body: &'cell RefCell<BodyState>,
}

impl DrainGuard<'_> {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for DrainGuard<'_> {
    fn drop(&mut self) {
        if self.armed
            && let Ok(mut state) = self.body.try_borrow_mut()
        {
            *state = BodyState::Poisoned(StoredError::cancelled());
        }
    }
}

impl RequestContext {
    /// Registers `task` to run after this request's response leaves the adapter.
    ///
    /// The task becomes eligible once the response attempt ends at the adapter's terminal egress
    /// boundary, whatever its outcome. The budget starts at that point. Once it expires, the
    /// adapter cancels the task before its next poll; it cannot interrupt a running poll.
    /// Start outbound requests inside `task`: a send future created beforehand belongs to the
    /// request's scope.
    ///
    /// # Errors
    /// Without an installed handle, returns [`EdgeError::NotImplemented`] for any budget.
    /// An installed handle first returns an internal error for a zero `budget`, a `budget` above
    /// [`MAX_AFTER_RESPONSE_BUDGET`](crate::after_response::MAX_AFTER_RESPONSE_BUDGET), or once the
    /// request registered
    /// [`MAX_AFTER_RESPONSE_TASKS`](crate::after_response::MAX_AFTER_RESPONSE_TASKS) tasks. If those
    /// checks pass, returns the adapter's scheduling error, including
    /// [`EdgeError::NotImplemented`] from an unsupported scheduler. The task is dropped unpolled
    /// on error.
    #[inline]
    pub fn after_response<F>(&self, budget: Duration, task: F) -> Result<(), EdgeError>
    where
        F: Future<Output = ()> + 'static,
    {
        schedule_with(
            self.parts.extensions.get::<AfterResponseHandle>(),
            budget,
            task,
        )
    }

    /// Drains and caches the inbound body under the caller's byte cap. If the adapter
    /// classified the original ingress as JSON, its buffering ceiling can lower `max`.
    ///
    /// # Errors
    /// Returns 413 on overflow or 408 on an admitted read deadline. Drain failures
    /// remain sticky. A tighter caller cap on an intact cache does not poison it.
    #[inline]
    pub async fn body_bytes(&self, max: usize) -> Result<bytes::Bytes, EdgeError> {
        self.buffered_bytes(max, false).await
    }

    #[must_use]
    #[inline]
    pub fn body_kind(&self) -> BodyKind {
        match &*self.body.borrow() {
            BodyState::Cached(bytes) => BodyKind::Cached { len: bytes.len() },
            BodyState::Draining => BodyKind::Draining,
            BodyState::Initial(_) => BodyKind::Initial,
            BodyState::Poisoned(_) => BodyKind::Poisoned,
            BodyState::Taken => BodyKind::Taken,
        }
    }

    async fn buffered_bytes(
        &self,
        requested_max: usize,
        json: bool,
    ) -> Result<bytes::Bytes, EdgeError> {
        let max = self.body_policy.map_or(requested_max, |policy| {
            if json || policy.ingress_is_json() {
                requested_max.min(policy.ceiling().get())
            } else {
                requested_max
            }
        });
        let body = {
            let mut state = self.body.borrow_mut();
            if matches!(&*state, BodyState::Initial(_)) {
                let input_check = self.input_guard.as_deref().map_or_else(
                    || check_read_deadline(self.read_deadline, &self.monotonic_clock),
                    InputGuard::check,
                );
                if let Err(error) = input_check {
                    let stored = StoredError::capture(&error);
                    let returned = stored.to_edge_error();
                    *state = BodyState::Poisoned(stored);
                    return Err(returned);
                }
                let declared = self.input_guard.as_ref().map_or_else(
                    || declared_body_length(&self.parts.headers),
                    |guard| {
                        if guard.original_body.get() {
                            guard.declared
                        } else {
                            None
                        }
                    },
                );
                if declared_length_exceeds(declared, max) {
                    return Err(EdgeError::payload_too_large(
                        RequestBodyOverflowOrigin::Inbound,
                    ));
                }
            }
            match mem::replace(&mut *state, BodyState::Draining) {
                BodyState::Cached(bytes) => {
                    if let Err(error) =
                        prepare_protected_body(self.input_guard.as_deref(), Some(&bytes))
                    {
                        *state = BodyState::Poisoned(StoredError::capture(&error));
                        return Err(error);
                    }
                    let result = check_cached_body(&bytes, max);
                    *state = BodyState::Cached(bytes);
                    return result;
                }
                BodyState::Draining => {
                    *state = BodyState::Draining;
                    return Err(EdgeError::internal(anyhow::anyhow!(
                        "body read already in progress"
                    )));
                }
                BodyState::Initial(body) => body,
                BodyState::Poisoned(error) => {
                    let returned = error.to_edge_error();
                    *state = BodyState::Poisoned(error);
                    return Err(returned);
                }
                BodyState::Taken => {
                    *state = BodyState::Taken;
                    return Err(EdgeError::internal(anyhow::anyhow!(
                        "body already consumed via take_body"
                    )));
                }
            }
        };

        let mut guard = DrainGuard {
            armed: true,
            body: &self.body,
        };
        let result = async {
            prepare_protected_body(self.input_guard.as_deref(), body.buffered_bytes())?;
            let deadline = if self.input_guard.is_some() {
                None
            } else {
                self.read_deadline
            };
            drain_body(body, max, deadline, &self.monotonic_clock).await
        }
        .await;
        match result {
            Ok(bytes) => {
                *self.body.borrow_mut() = BodyState::Cached(bytes.clone());
                guard.disarm();
                Ok(bytes)
            }
            Err(error) => {
                let stored = StoredError::capture(&error);
                let returned = stored.to_edge_error();
                *self.body.borrow_mut() = BodyState::Poisoned(stored);
                guard.disarm();
                Err(returned)
            }
        }
    }

    /// Returns the client network facts a managed adapter captured at ingress.
    ///
    /// `None` means no adapter snapshot was attached, for example on an unmanaged
    /// request. Public headers and extensions never replace or synthesize it.
    #[must_use]
    #[inline]
    pub fn client_info(&self) -> Option<&ClientInfo> {
        self.client_info.as_ref()
    }

    #[must_use]
    #[inline]
    pub fn config_extraction_limits(&self) -> ConfigExtractionLimits {
        self.config_extraction_limits
    }

    /// Resolve the [`BoundConfigStore`] for `id`. Strict lookup: when a
    /// [`ConfigRegistry`] is wired, an unregistered id yields `None`. When
    /// no registry is wired this returns `None` — adapter dispatchers
    /// normalise legacy bare-handle inputs to a single-id registry under
    /// the conventional `"default"` id, so a missing registry is a real
    /// bug rather than a hand-wired single-handle adapter (spec hard-cutoff).
    #[inline]
    pub fn config_store(&self, id: &str) -> Option<BoundConfigStore> {
        self.parts
            .extensions
            .get::<ConfigRegistry>()
            .and_then(|registry| registry.named(id))
            .map(|binding| binding.handle)
    }

    /// Borrow a named binding.
    #[must_use]
    #[inline]
    pub fn config_store_binding(&self, id: &str) -> Option<&ConfigStoreBinding> {
        let registry = self.parts.extensions.get::<ConfigRegistry>()?;
        registry.named_ref(id)
    }

    /// Resolve the default [`BoundConfigStore`] — the wired registry's
    /// declared default id, or `None` when no registry is in extensions.
    /// See [`Self::config_store`] for the hard-cutoff rationale.
    #[inline]
    pub fn config_store_default(&self) -> Option<BoundConfigStore> {
        self.parts
            .extensions
            .get::<ConfigRegistry>()
            .and_then(StoreRegistry::default)
            .map(|binding| binding.handle)
    }

    /// Borrow the default config-store binding (handle + key). See
    /// spec 5.2.1.
    #[must_use]
    #[inline]
    pub fn config_store_default_binding(&self) -> Option<&ConfigStoreBinding> {
        let registry = self.parts.extensions.get::<ConfigRegistry>()?;
        registry.default_ref()
    }

    pub(crate) async fn discard_pre_dispatch_body(self) -> Result<FallbackDrainOutcome, EdgeError> {
        if let Some(outcome) = self.fixed_input_outcome() {
            return Ok(outcome);
        }
        let result = async {
            let unread = self.take_body()?;
            prepare_protected_body(self.input_guard.as_deref(), unread.buffered_bytes())?;
            drain_body_discard(unread).await
        }
        .await;
        if let Some(outcome) = self.fixed_input_outcome() {
            return Ok(outcome);
        }
        result.map(|()| FallbackDrainOutcome::Complete)
    }

    /// Clone this request's application event registry, or return an unsupported registry
    /// when the adapter or application did not install one.
    #[must_use]
    #[inline]
    pub fn events(&self) -> EventRegistry {
        self.extension().unwrap_or_default()
    }

    /// Clone a request extension of type `T`, if present. Used by the
    /// introspection extractors (`ManifestJson` / `RouteTable`) to read the
    /// payload the router injected for their route.
    #[must_use]
    #[inline]
    pub(crate) fn extension<T>(&self) -> Option<T>
    where
        T: Clone + Send + Sync + 'static,
    {
        self.parts.extensions.get::<T>().cloned()
    }

    #[must_use]
    #[inline]
    pub fn extensions(&self) -> &Extensions {
        &self.parts.extensions
    }

    #[inline]
    pub fn extensions_mut(&mut self) -> &mut Extensions {
        &mut self.parts.extensions
    }

    pub(crate) fn finish_pre_dispatch(
        mut self,
        params: PathParams,
        route_metadata: Option<RouteMetadata>,
        ingress: Option<AdmittedIngress>,
    ) -> Self {
        self.path_params = params;
        self.route_metadata = route_metadata;
        if let Some(mut admitted) = ingress {
            self.client_info = admitted.take_client_info();
            let (request_start, read_deadline, grant, limits, clock, geo) = admitted.into_parts();
            self.geo = geo;
            self.config_extraction_limits = limits;
            *self.ingress_grant.get_mut() = Some(grant);
            self.monotonic_clock = clock;
            self.read_deadline = Some(read_deadline);
            self.request_start = request_start;
        }
        self
    }

    pub(crate) fn fixed_input_outcome(&self) -> Option<FallbackDrainOutcome> {
        let guard = self.input_guard.as_ref()?;
        guard.outcome()
    }

    /// Buffers at most `max` bytes and deserializes form-urlencoded data.
    /// The adapter's buffering ceiling can lower `max` if the original ingress was JSON.
    ///
    /// # Errors
    /// Returns 413 on overflow, 400 on malformed input, and preserves body drain errors.
    #[inline]
    pub async fn form_within<T>(&self, max: usize) -> Result<T, EdgeError>
    where
        T: DeserializeOwned,
    {
        let bytes = self.body_bytes(max).await?;
        serde_urlencoded::from_bytes(bytes.as_ref())
            .map_err(|err| self.parse_error("invalid form payload", &err))
    }

    /// Returns this request's immutable geographic outcome. Public extensions do not replace it.
    #[must_use]
    #[inline]
    pub fn geo(&self) -> &GeoOutcome {
        &self.geo
    }

    #[must_use]
    #[inline]
    pub fn headers(&self) -> &HeaderMap {
        &self.parts.headers
    }

    #[inline]
    pub fn headers_mut(&mut self) -> &mut HeaderMap {
        &mut self.parts.headers
    }

    #[must_use]
    #[inline]
    pub fn http_client(&self) -> Option<HttpClient> {
        self.parts.extensions.get::<HttpClient>().cloned()
    }

    /// Reassembles the request while preserving an initial or cached body.
    ///
    /// # Errors
    /// Returns the sticky body error or an internal error if a drain is in progress.
    #[inline]
    pub fn into_request(self) -> Result<Request, EdgeError> {
        if let Some(guard) = &self.input_guard
            && let Some(error) = &*guard.failure.borrow()
        {
            return Err(error.to_edge_error());
        }
        let body = match self.body.into_inner() {
            BodyState::Cached(bytes) => {
                Body::from_transfer(self.body_policy, BodyTransfer::Cached(bytes))
            }
            BodyState::Draining => {
                return Err(EdgeError::internal(anyhow::anyhow!(
                    "body read in progress"
                )));
            }
            BodyState::Initial(body) => {
                Body::from_transfer(self.body_policy, BodyTransfer::Initial(body))
            }
            BodyState::Poisoned(error) => return Err(error.to_edge_error()),
            BodyState::Taken => Body::empty(),
        };
        let mut parts = self.parts;
        if let Some(deadline) = self.read_deadline {
            parts
                .extensions
                .insert(ForwardedReadDeadline::new(deadline));
        }
        Ok(Request::from_parts(parts, body))
    }

    /// The adapter's JA4 capture for this request, read from [`RequestIngress`].
    /// `None` if the request has no ingress metadata or the adapter made no claim.
    #[inline]
    pub fn ja4(&self) -> Option<&CapturedJa4> {
        self.parts
            .extensions
            .get::<RequestIngress>()
            .and_then(RequestIngress::ja4)
    }

    pub(crate) fn json_body_default(&self) -> usize {
        self.body_policy
            .map_or(DEFAULT_INBOUND_JSON_BYTES, |policy| policy.ceiling().get())
    }

    /// Buffers at most `max` bytes and deserializes JSON. An adapter's buffering ceiling
    /// can lower `max`, regardless of the request's Content-Type.
    ///
    /// # Errors
    /// Returns 413 on overflow, 400 on malformed input, and preserves body drain errors.
    /// Managed JSON parse errors use fixed text rather than private serde details.
    #[inline]
    pub async fn json_within<T>(&self, max: usize) -> Result<T, EdgeError>
    where
        T: DeserializeOwned,
    {
        let bytes = self.buffered_bytes(max, true).await?;
        serde_json::from_slice(bytes.as_ref()).map_err(|err| {
            if self.body_policy.is_some() {
                EdgeError::bad_request("invalid JSON payload")
            } else {
                EdgeError::bad_request(format!("invalid JSON payload: {err}"))
            }
        })
    }

    /// Resolve the [`BoundKvStore`] for `id`. Strict lookup: when a
    /// [`KvRegistry`] is wired, an unregistered id yields `None`. When no
    /// registry is wired this returns `None` — adapter dispatchers
    /// normalise legacy bare-handle inputs to a single-id registry under
    /// the conventional `"default"` id (spec hard-cutoff).
    #[inline]
    pub fn kv_store(&self, id: &str) -> Option<BoundKvStore> {
        let registry = self.parts.extensions.get::<KvRegistry>()?;
        registry.named(id)
    }

    /// Resolve the default [`BoundKvStore`] — the wired registry's
    /// declared default id, or `None` when no registry is in extensions.
    /// See [`Self::kv_store`] for the hard-cutoff rationale.
    #[inline]
    pub fn kv_store_default(&self) -> Option<BoundKvStore> {
        let registry = self.parts.extensions.get::<KvRegistry>()?;
        registry.default()
    }

    pub(crate) fn map_pre_dispatch_body<F>(
        &mut self,
        max_output: usize,
        mut map: F,
    ) -> Result<(), EdgeError>
    where
        F: FnMut(bytes::Bytes) -> Result<bytes::Bytes, EdgeError> + 'static,
    {
        let Some(guard) = self.input_guard.as_ref().map(Rc::clone) else {
            return Err(EdgeError::internal(anyhow::anyhow!(
                "protected input guard missing"
            )));
        };
        let body = self.take_body()?;
        match body.into_stream() {
            Ok(source) => {
                guard.original_body.set(false);
                self.parts.headers.remove(CONTENT_LENGTH);
                self.parts.headers.remove(TRANSFER_ENCODING);
                *self.body.borrow_mut() =
                    BodyState::Initial(map_protected_stream(source, guard, max_output, map));
                Ok(())
            }
            Err(buffered_source) => {
                prepare_protected_body(Some(&guard), buffered_source.buffered_bytes())
                    .map_err(|error| self.poison_protected_body(error))?;
                let input = buffered_source.into_bytes().ok_or_else(|| {
                    EdgeError::internal(anyhow::anyhow!("buffered body lost payload"))
                })?;
                match map(input).and_then(|bytes| check_cached_body(&bytes, max_output)) {
                    Ok(bytes) => {
                        self.parts.headers.remove(TRANSFER_ENCODING);
                        self.parts
                            .headers
                            .insert(CONTENT_LENGTH, HeaderValue::from(bytes.len()));
                        *self.body.borrow_mut() = BodyState::Cached(bytes);
                        Ok(())
                    }
                    Err(error) => Err(self.poison_protected_body(error)),
                }
            }
        }
    }

    #[must_use]
    #[inline]
    pub fn method(&self) -> &Method {
        &self.parts.method
    }

    /// Returns the clock paired with this request's admitted ingress lifetime.
    #[must_use]
    #[inline]
    pub fn monotonic_clock(&self) -> MonotonicClock {
        self.monotonic_clock.clone()
    }

    #[inline]
    pub fn new(request: Request, params: PathParams) -> Self {
        let (parts, body) = request.into_parts();
        let (body_policy, transfer) = body.into_transfer();
        Self {
            body: RefCell::new(BodyState::from_transfer(transfer)),
            body_policy,
            geo: GeoOutcome::NoSelection,
            client_info: None,
            config_extraction_limits: ConfigExtractionLimits::default(),
            framework_error_detail: FrameworkErrorDetail::Default,
            ingress_grant: RefCell::new(None),
            input_guard: None,
            monotonic_clock: MonotonicClock::default(),
            parts,
            path_params: params,
            read_deadline: None,
            request_start: MonotonicInstant::now(),
            route_metadata: None,
        }
    }
    pub(crate) fn new_pre_dispatch(request: Request, ingress: Option<&AdmittedIngress>) -> Self {
        let client_info = ingress.and_then(AdmittedIngress::client_info);
        let clock = ingress.map_or_else(MonotonicClock::default, AdmittedIngress::monotonic_clock);
        let deadline = ingress.map(AdmittedIngress::read_deadline);
        let guard = Rc::new(InputGuard {
            clock: clock.clone(),
            complete: Cell::new(false),
            consumed: Cell::new(0),
            deadline,
            declared: declared_body_length(request.headers()),
            failure: RefCell::new(None),
            max: ingress.and_then(AdmittedIngress::fallback_max_body_bytes),
            original_body: Cell::new(true),
            violation: Cell::new(None),
        });
        let (parts, raw_body) = request.into_parts();
        let (body_policy, transfer) = raw_body.into_transfer();
        let body = match transfer {
            BodyTransfer::Initial(body) => BodyState::Initial(guard_input(body, Rc::clone(&guard))),
            BodyTransfer::Cached(bytes) => BodyState::Cached(bytes),
        };
        let request_start = ingress.map_or_else(|| clock.now(), AdmittedIngress::request_start);
        Self {
            body: RefCell::new(body),
            body_policy,
            config_extraction_limits: ConfigExtractionLimits::default(),
            framework_error_detail: FrameworkErrorDetail::Default,
            ingress_grant: RefCell::new(None),
            input_guard: Some(guard),
            monotonic_clock: clock,
            geo: GeoOutcome::NoSelection,
            client_info,
            parts,
            path_params: PathParams::default(),
            read_deadline: deadline,
            request_start,
            route_metadata: None,
        }
    }

    fn parse_error(&self, message: &'static str, error: &impl Display) -> EdgeError {
        match self.framework_error_detail {
            FrameworkErrorDetail::CategoryOnly => EdgeError::bad_request(message),
            FrameworkErrorDetail::Default => EdgeError::bad_request(format!("{message}: {error}")),
        }
    }

    #[must_use]
    #[inline]
    pub fn parts(&self) -> &RequestParts {
        &self.parts
    }

    #[inline]
    pub fn parts_mut(&mut self) -> &mut RequestParts {
        &mut self.parts
    }

    /// # Errors
    /// Returns [`EdgeError::bad_request`] if the path parameters cannot be deserialized into `T`.
    #[inline]
    pub fn path<T>(&self) -> Result<T, EdgeError>
    where
        T: DeserializeOwned,
    {
        self.path_params
            .deserialize()
            .map_err(|err| self.parse_error("invalid path parameters", &err))
    }

    #[inline]
    pub fn path_params(&self) -> &PathParams {
        &self.path_params
    }

    fn poison_protected_body(&self, failure: EdgeError) -> EdgeError {
        let error = if let Some(guard) = &self.input_guard {
            guard.fail(failure)
        } else {
            failure
        };
        let stored = StoredError::capture(&error);
        let returned = stored.to_edge_error();
        *self.body.borrow_mut() = BodyState::Poisoned(stored);
        returned
    }

    /// # Errors
    /// Returns [`EdgeError::bad_request`] if the query string cannot be deserialized into `T`.
    #[inline]
    pub fn query<T>(&self) -> Result<T, EdgeError>
    where
        T: DeserializeOwned,
    {
        let query = self.parts.uri.query().unwrap_or("");
        serde_urlencoded::from_str(query)
            .map_err(|err| self.parse_error("invalid query string", &err))
    }

    /// Absolute deadline governing the admitted inbound body, if this context entered
    /// through the adapter admission seam.
    #[must_use]
    #[inline]
    pub fn read_deadline(&self) -> Option<Deadline> {
        self.read_deadline
    }

    /// Monotonic instant captured at ingress entry or low-level context construction.
    #[must_use]
    #[inline]
    pub fn request_start(&self) -> MonotonicInstant {
        self.request_start
    }

    /// Canonical matched route metadata, absent for low-level contexts.
    #[must_use]
    #[inline]
    pub fn route_metadata(&self) -> Option<&RouteMetadata> {
        self.route_metadata.as_ref()
    }

    /// Resolve the [`BoundSecretStore`] for `id`. Strict lookup: when a
    /// [`SecretRegistry`] is wired, an unregistered id yields `None`.
    /// When no registry is wired this returns `None` — adapter
    /// dispatchers normalise legacy bare-handle inputs to a single-id
    /// registry under the conventional `"default"` id (spec hard-cutoff).
    #[inline]
    pub fn secret_store(&self, id: &str) -> Option<BoundSecretStore> {
        let registry = self.parts.extensions.get::<SecretRegistry>()?;
        registry.named(id)
    }

    /// Resolve the default [`BoundSecretStore`] — the wired registry's
    /// declared default id, or `None` when no registry is in extensions.
    /// See [`Self::secret_store`] for the hard-cutoff rationale.
    #[inline]
    pub fn secret_store_default(&self) -> Option<BoundSecretStore> {
        let registry = self.parts.extensions.get::<SecretRegistry>()?;
        registry.default()
    }

    /// Consumes body ownership without buffering it.
    ///
    /// # Errors
    /// Returns the sticky body error or an internal error if a drain is in progress.
    #[inline]
    pub fn take_body(&self) -> Result<Body, EdgeError> {
        let mut state = self.body.borrow_mut();
        if matches!(&*state, BodyState::Initial(_) | BodyState::Taken)
            && let Some(guard) = &self.input_guard
            && let Some(error) = &*guard.failure.borrow()
        {
            let stored = StoredError::capture(&error.to_edge_error());
            let returned = stored.to_edge_error();
            *state = BodyState::Poisoned(stored);
            return Err(returned);
        }
        match mem::replace(&mut *state, BodyState::Taken) {
            BodyState::Cached(bytes) => Ok(Body::from(bytes)),
            BodyState::Draining => {
                *state = BodyState::Draining;
                Err(EdgeError::internal(anyhow::anyhow!(
                    "body read in progress"
                )))
            }
            BodyState::Initial(body) => Ok(body),
            BodyState::Poisoned(error) => {
                let returned = error.to_edge_error();
                *state = BodyState::Poisoned(error);
                Err(returned)
            }
            BodyState::Taken => {
                *state = BodyState::Taken;
                Ok(Body::empty())
            }
        }
    }

    /// Takes the application-owned ingress grant at most once.
    #[must_use]
    #[inline]
    pub fn take_ingress_grant(&self) -> Option<IngressGrant> {
        self.ingress_grant.borrow_mut().take()
    }

    pub(crate) async fn transform_pre_dispatch_body<F>(
        &mut self,
        max_input: usize,
        max_output: usize,
        transform: F,
    ) -> Result<(), EdgeError>
    where
        F: FnOnce(bytes::Bytes) -> Result<bytes::Bytes, EdgeError>,
    {
        let input = self
            .body_bytes(max_input)
            .await
            .map_err(|error| self.poison_protected_body(error))?;
        let mut cancellation = DrainGuard {
            armed: true,
            body: &self.body,
        };
        let transformed = transform(input).and_then(|bytes| check_cached_body(&bytes, max_output));
        match transformed {
            Ok(bytes) => {
                self.parts.headers.remove(TRANSFER_ENCODING);
                self.parts
                    .headers
                    .insert(CONTENT_LENGTH, HeaderValue::from(bytes.len()));
                *self.body.borrow_mut() = BodyState::Cached(bytes);
                cancellation.disarm();
                Ok(())
            }
            Err(error) => {
                let returned = self.poison_protected_body(error);
                cancellation.disarm();
                Err(returned)
            }
        }
    }

    #[must_use]
    #[inline]
    pub fn uri(&self) -> &Uri {
        &self.parts.uri
    }

    pub(crate) fn validation_error(&self, error: &ValidationErrors) -> EdgeError {
        match self.framework_error_detail {
            FrameworkErrorDetail::CategoryOnly => EdgeError::validation("validation failed"),
            FrameworkErrorDetail::Default => validation_failure(error),
        }
    }

    /// Reads a request-scoped variable, or the process environment when the adapter provides none.
    #[must_use]
    #[inline]
    pub fn variable(&self, name: &str) -> Option<String> {
        if let Some(variables) = self.parts.extensions.get::<RuntimeVariables>() {
            return variables.get(name).map(str::to_owned);
        }
        env::var(name).ok()
    }

    #[must_use]
    #[inline]
    pub fn version(&self) -> Version {
        self.parts.version
    }

    pub(crate) fn with_framework_error_detail(mut self, detail: FrameworkErrorDetail) -> Self {
        self.framework_error_detail = detail;
        self
    }
}

fn prepare_protected_body(
    input_guard: Option<&InputGuard>,
    buffered: Option<&bytes::Bytes>,
) -> Result<(), EdgeError> {
    if let Some(guard) = input_guard {
        guard.check()?;
        // A restored cache hasn't been observed by this guard. Once it has, leave
        // repeated reads and transformed output out of raw input accounting.
        if !guard.complete.get()
            && let Some(bytes) = buffered
        {
            guard.observe(bytes.len())?;
            guard.complete.set(true);
        }
    }
    Ok(())
}

fn guard_input(body: Body, guard: Rc<InputGuard>) -> Body {
    let mut source = match body.into_stream() {
        Ok(source) => Some(source),
        Err(buffered) => return buffered,
    };
    Body::from_stream(stream::poll_fn(move |cx| {
        let Some(current) = source.as_mut() else {
            return Poll::Ready(None);
        };
        if let Err(error) = guard.check() {
            drop(source.take());
            return Poll::Ready(Some(Err(error)));
        }
        let next = current.poll_next_unpin(cx);
        if let Err(error) = guard.check() {
            drop(source.take());
            return Poll::Ready(Some(Err(error)));
        }
        match next {
            Poll::Ready(Some(Ok(bytes))) => match guard.observe(bytes.len()) {
                Ok(()) => Poll::Ready(Some(Ok(bytes))),
                Err(error) => {
                    drop(source.take());
                    Poll::Ready(Some(Err(error)))
                }
            },
            Poll::Ready(Some(Err(error))) => {
                if matches!(error, EdgeError::RequestTimeout { .. }) {
                    guard.violation.set(Some(FixedViolation::TimedOut));
                }
                let recorded = guard.fail(error);
                drop(source.take());
                Poll::Ready(Some(Err(recorded)))
            }
            Poll::Ready(None) => {
                guard.complete.set(true);
                drop(source.take());
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }))
}

fn map_protected_stream<F>(input: BodyStream, guard: Rc<InputGuard>, max: usize, mut map: F) -> Body
where
    F: FnMut(bytes::Bytes) -> Result<bytes::Bytes, EdgeError> + 'static,
{
    let mut source = Some(input);
    let mut emitted = 0_usize;
    Body::from_stream(stream::poll_fn(move |cx| {
        let Some(current) = source.as_mut() else {
            return Poll::Ready(None);
        };
        let next = match current.poll_next_unpin(cx) {
            Poll::Ready(Some(result)) => result.and_then(&mut map).and_then(|bytes| {
                guard.check()?;
                let total = emitted
                    .checked_add(bytes.len())
                    .filter(|total| *total <= max)
                    .ok_or_else(|| {
                        EdgeError::payload_too_large(RequestBodyOverflowOrigin::Inbound)
                    })?;
                emitted = total;
                Ok(bytes)
            }),
            Poll::Ready(None) => {
                drop(source.take());
                return Poll::Ready(None);
            }
            Poll::Pending => return Poll::Pending,
        };
        if let Err(error) = next {
            drop(source.take());
            Poll::Ready(Some(Err(guard.fail(error))))
        } else {
            Poll::Ready(Some(next))
        }
    }))
}

fn check_cached_body(bytes: &bytes::Bytes, max: usize) -> Result<bytes::Bytes, EdgeError> {
    if bytes.len() > max {
        return Err(EdgeError::payload_too_large(
            RequestBodyOverflowOrigin::Inbound,
        ));
    }
    Ok(bytes.clone())
}

fn declared_body_length(headers: &HeaderMap) -> Option<u64> {
    let mut values = headers.get_all("content-length").iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let raw = value.to_str().ok()?;
    let text = raw.trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>().ok()
}

fn declared_length_exceeds(declared: Option<u64>, max: usize) -> bool {
    declared.is_some_and(|length| {
        usize::try_from(length).map_or(true, |native_length| native_length > max)
    })
}

fn check_read_deadline(
    deadline: Option<Deadline>,
    monotonic_clock: &MonotonicClock,
) -> Result<(), EdgeError> {
    if deadline.is_some_and(|candidate| candidate.is_expired_at(monotonic_clock.now())) {
        return Err(EdgeError::request_timeout(
            "inbound body read deadline exceeded",
        ));
    }
    Ok(())
}

pub(crate) async fn drain_body(
    body: Body,
    max: usize,
    deadline: Option<Deadline>,
    monotonic_clock: &MonotonicClock,
) -> Result<bytes::Bytes, EdgeError> {
    check_read_deadline(deadline, monotonic_clock)?;
    match body.into_stream() {
        Err(buffered_body) => {
            let bytes = buffered_body.into_bytes().ok_or_else(|| {
                EdgeError::internal(anyhow::anyhow!("body conversion lost buffered payload"))
            })?;
            check_read_deadline(deadline, monotonic_clock)?;
            check_cached_body(&bytes, max)
        }
        Ok(mut stream) => {
            let mut buffered = Vec::new();
            loop {
                check_read_deadline(deadline, monotonic_clock)?;
                let next = stream.next().await;
                // Deadline wins a simultaneous body/error/EOF observation.
                check_read_deadline(deadline, monotonic_clock)?;
                let Some(result) = next else {
                    return Ok(bytes::Bytes::from(buffered));
                };
                let chunk = result?;
                let next_len = buffered.len().checked_add(chunk.len()).ok_or_else(|| {
                    EdgeError::payload_too_large(RequestBodyOverflowOrigin::Inbound)
                })?;
                if next_len > max {
                    return Err(EdgeError::payload_too_large(
                        RequestBodyOverflowOrigin::Inbound,
                    ));
                }
                buffered.extend_from_slice(&chunk);
            }
        }
    }
}

async fn drain_body_discard(body: Body) -> Result<(), EdgeError> {
    match body.into_stream() {
        Err(_buffered) => Ok(()),
        Ok(mut stream) => {
            while let Some(chunk) = stream.next().await {
                chunk?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    mod managed_policy_tests {
        use super::*;
        use std::num::NonZeroUsize;

        #[test]
        fn managed_form_family_keeps_caller_caps_and_typed_json_overflow() {
            use crate::extractor::{Form, FromRequest as _, ValidatedForm, ValidatedFormWithin};
            use validator::Validate;
            #[derive(Debug, Deserialize, Validate)]
            struct Fields {
                name: String,
            }
            let make = || {
                ctx(
                    "/form",
                    managed(Body::from("name=a"), 5, true),
                    PathParams::default(),
                )
            };
            assert_eq!(
                block_on(make().form_within::<Fields>(100))
                    .expect_err("helper cap")
                    .status(),
                StatusCode::PAYLOAD_TOO_LARGE
            );
            assert_eq!(
                block_on(Form::<Fields>::from_request(&make()))
                    .err()
                    .expect("Form cap")
                    .status(),
                StatusCode::PAYLOAD_TOO_LARGE
            );
            assert_eq!(
                block_on(ValidatedForm::<Fields>::from_request(&make()))
                    .err()
                    .expect("validated Form cap")
                    .status(),
                StatusCode::PAYLOAD_TOO_LARGE
            );
            assert_eq!(
                block_on(ValidatedFormWithin::<Fields, 100>::from_request(&make()))
                    .err()
                    .expect("within cap")
                    .status(),
                StatusCode::PAYLOAD_TOO_LARGE
            );
            let non_json = ctx(
                "/form",
                managed(Body::from("name=a"), 1, false),
                PathParams::default(),
            );
            assert_eq!(
                block_on(Form::<Fields>::from_request(&non_json))
                    .expect("non-JSON generic")
                    .0
                    .name,
                "a"
            );
        }

        #[test]
        fn managed_source_bad_request_is_not_translated_by_message() {
            let source = Body::from_stream(stream::iter([Err(EdgeError::bad_request(
                "request body too large",
            ))]));
            let context = ctx("/source", managed(source, 1, true), PathParams::default());
            assert_eq!(
                block_on(context.body_bytes(100))
                    .expect_err("source error")
                    .status(),
                StatusCode::BAD_REQUEST
            );
        }

        #[test]
        fn managed_json_parse_errors_do_not_reflect_payload_but_unmanaged_errors_keep_detail() {
            for native in [true, false] {
                let payload = serde_json::to_string("PAYLOAD_SENTINEL").expect("payload");
                let body = Body::from(payload);
                let selected = if native {
                    managed(body, 64, true)
                } else {
                    body
                };
                let context = ctx("/json", selected, PathParams::default());
                let error = block_on(context.json_within::<u64>(64)).expect_err("wrong JSON type");
                assert_eq!(error.status(), StatusCode::BAD_REQUEST);
                if native {
                    assert_eq!(error.message(), "invalid JSON payload");
                } else {
                    assert!(error.message().contains("PAYLOAD_SENTINEL"));
                }
            }
        }

        fn managed(body: Body, cap: usize, is_json: bool) -> Body {
            body.with_buffered_json_policy(NonZeroUsize::new(cap).expect("positive cap"), is_json)
        }

        #[test]
        fn managed_partial_cancellation_drops_source_once_and_poisons() {
            struct DropSignal(Rc<Cell<usize>>);
            impl Drop for DropSignal {
                fn drop(&mut self) {
                    self.0.set(self.0.get().saturating_add(1));
                }
            }
            let drops = Rc::new(Cell::new(0_usize));
            let signal = DropSignal(Rc::clone(&drops));
            let polls = Rc::new(Cell::new(0_usize));
            let seen = Rc::clone(&polls);
            let source = Body::from_stream(stream::poll_fn(move |_| {
                let _retained = &signal;
                let step = seen.get();
                seen.set(step.saturating_add(1));
                if step == 0 {
                    Poll::Ready(Some(Ok(Bytes::from_static(b"ab"))))
                } else {
                    Poll::Pending
                }
            }));
            let context = ctx("/body", managed(source, 4, true), PathParams::default());
            let mut reading = Box::pin(context.body_bytes(100));
            let mut task = Context::from_waker(noop_waker_ref());
            assert!(matches!(reading.as_mut().poll(&mut task), Poll::Pending));
            assert_eq!(polls.get(), 2);
            assert_eq!(context.body_kind(), BodyKind::Draining);
            drop(reading);
            assert_eq!(drops.get(), 1);
            assert_eq!(context.body_kind(), BodyKind::Poisoned);
            let error = block_on(context.body_bytes(100)).expect_err("cancel poison");
            assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert!(error.message().contains("inbound body drain cancelled"));
            assert_eq!(
                context
                    .into_request()
                    .expect_err("sticky reconstruction")
                    .status(),
                error.status()
            );
            assert_eq!(polls.get(), 2);
            assert_eq!(drops.get(), 1);
        }

        #[test]
        fn managed_deadline_tie_wins_over_overflow_without_repolling() {
            let start = MonotonicInstant::now();
            let deadline = start.checked_add(Duration::from_secs(1)).expect("deadline");
            let now = Arc::new(Mutex::new(start));
            let poll_clock = Arc::clone(&now);
            let observed_clock = Arc::clone(&now);
            let polls = Rc::new(Cell::new(0_usize));
            let seen = Rc::clone(&polls);
            let source = Body::from_stream(stream::poll_fn(move |_| {
                seen.set(seen.get().saturating_add(1));
                *poll_clock.lock().expect("clock") = deadline;
                Poll::Ready(Some(Ok(Bytes::from_static(b"oversized"))))
            }));
            let mut context = ctx("/body", managed(source, 1, true), PathParams::default());
            context.monotonic_clock =
                MonotonicClock::new(move || *observed_clock.lock().expect("clock"));
            context.read_deadline = Some(Deadline::at_instant(deadline));
            let error = block_on(context.body_bytes(100)).expect_err("deadline wins");
            assert!(matches!(error, EdgeError::RequestTimeout { .. }));
            *now.lock().expect("clock") = start;
            assert_eq!(
                block_on(context.body_bytes(100))
                    .expect_err("sticky deadline")
                    .status(),
                StatusCode::REQUEST_TIMEOUT
            );
            assert_eq!(context.body_kind(), BodyKind::Poisoned);
            assert_eq!(polls.get(), 1);
        }

        #[test]
        fn managed_routed_reconstruction_restores_initial_and_cache_after_head_mutation() {
            use crate::app::App;
            use crate::extractor::{FromRequest as _, Json};
            use crate::ingress::{
                IngressBeginOutcome, IngressFraming, IngressHeadAccounting, IngressHeadParts,
            };
            use crate::router::RouterService;

            #[derive(Clone)]
            struct ExpectedBody {
                bytes: Bytes,
                kind: BodyKind,
            }

            #[crate::action]
            async fn handler(routed: RequestContext) -> Result<(), EdgeError> {
                let expected = routed.extensions().get::<ExpectedBody>().expect("fixture");
                assert_eq!(routed.extensions().get::<u32>(), Some(&99));
                let metadata = RouteMetadata::new(Method::GET, "/body");
                assert_eq!(routed.route_metadata(), Some(&metadata));
                assert_eq!(routed.headers()["content-type"], "text/plain");
                assert_eq!(routed.body_kind(), expected.kind);
                let policy = routed.body_policy.expect("original policy");
                assert!(policy.ingress_is_json());
                assert_eq!(policy.ceiling().get(), expected.bytes.len());

                let Json(value) = Json::<String>::from_request(&routed).await?;
                assert_eq!(value.len(), DEFAULT_INBOUND_JSON_BYTES);
                assert_eq!(
                    routed
                        .body_bytes(expected.bytes.len().saturating_sub(1))
                        .await
                        .expect_err("local cap")
                        .status(),
                    StatusCode::PAYLOAD_TOO_LARGE
                );
                let retry = routed.body_bytes(usize::MAX).await?;
                assert_eq!(retry.as_ptr(), expected.bytes.as_ptr());
                Ok(())
            }

            let app = App::new(
                RouterService::builder()
                    .with_state(99_u32)
                    .get("/body", handler)
                    .build(),
            );
            let bytes = Body::json(&"x".repeat(DEFAULT_INBOUND_JSON_BYTES))
                .expect("JSON above the portable limit")
                .into_bytes()
                .expect("buffered JSON");
            for cached in [false, true] {
                let cap = bytes.len();
                let original = ctx(
                    "/body",
                    managed(Body::from(bytes.clone()), cap, true),
                    PathParams::default(),
                );
                if cached {
                    block_on(original.body_bytes(cap)).expect("cache");
                }
                let kind = original.body_kind();
                let mut request = original.into_request().expect("reconstruct");
                request
                    .headers_mut()
                    .insert("content-type", HeaderValue::from_static("text/plain"));
                request.extensions_mut().clear();
                request.extensions_mut().insert(7_u32);
                request.extensions_mut().insert(ExpectedBody {
                    bytes: bytes.clone(),
                    kind,
                });
                let head = IngressHeadParts::from_request(
                    &request,
                    IngressHeadAccounting::HostManaged,
                    IngressFraming::HostManaged,
                );
                let IngressBeginOutcome::Admitted(prepared) = app
                    .begin_ingress(head, app.monotonic_now())
                    .expect("admission")
                else {
                    panic!("admit");
                };
                let (resolved, ingress, _completion) = prepared.into_parts();
                let response = block_on(app.router().dispatch_resolved(resolved, request, ingress))
                    .expect("route with injected state");
                assert_eq!(response.status(), StatusCode::NO_CONTENT);
            }
        }

        #[test]
        fn managed_initial_reconstruction_preserves_policy_without_polling() {
            let polls = Rc::new(Cell::new(0_usize));
            let observed = Rc::clone(&polls);
            let initial_source = Body::from_stream(stream::poll_fn(move |_| {
                observed.set(observed.get() + 1);
                Poll::Ready(Some(Ok(Bytes::from_static(b"oversized"))))
            }));
            let original = ctx(
                "/body",
                managed(initial_source, 3, true),
                PathParams::default(),
            );
            let mut request = original.into_request().expect("initial reconstruction");
            request
                .headers_mut()
                .insert("content-type", HeaderValue::from_static("text/plain"));
            request.extensions_mut().clear();
            let (parts, body) = request.into_parts();
            let reconstructed = RequestContext::new(
                Request::from_parts(parts, managed(body, 100, false)),
                PathParams::default(),
            );
            assert_eq!(polls.get(), 0);
            let error = block_on(reconstructed.body_bytes(100)).expect_err("original ceiling");
            assert_eq!(error.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(error.kind(), "payload_too_large");
            assert_eq!(polls.get(), 1);
            assert_eq!(
                block_on(reconstructed.body_bytes(1000))
                    .expect_err("sticky")
                    .status(),
                error.status()
            );
            assert_eq!(
                reconstructed.take_body().expect_err("sticky take").status(),
                error.status()
            );
            assert_eq!(
                reconstructed
                    .into_request()
                    .expect_err("sticky reconstruction")
                    .status(),
                error.status()
            );
            assert_eq!(polls.get(), 1);
        }

        #[test]
        fn managed_cached_reconstruction_reuses_allocation_and_stateless_rechecks() {
            let original = ctx(
                "/body",
                managed(Body::from("hello"), 5, true),
                PathParams::default(),
            );
            let bytes = block_on(original.body_bytes(5)).expect("exact cap");
            let mut request = original.into_request().expect("cached reconstruction");
            request.headers_mut().clear();
            request.extensions_mut().clear();
            let (parts, body) = request.into_parts();
            let reconstructed = RequestContext::new(
                Request::from_parts(parts, managed(body, 100, false)),
                PathParams::default(),
            );
            assert_eq!(reconstructed.body_kind(), BodyKind::Cached { len: 5 });
            assert_eq!(
                block_on(reconstructed.body_bytes(4))
                    .expect_err("stricter cap")
                    .status(),
                StatusCode::PAYLOAD_TOO_LARGE
            );
            let retry = block_on(reconstructed.body_bytes(100)).expect("intact cache");
            assert_eq!(bytes.as_ptr(), retry.as_ptr());
            assert_eq!(reconstructed.body_kind(), BodyKind::Cached { len: 5 });
        }

        #[test]
        fn managed_json_helpers_cap_non_json_ingress_but_generic_reads_do_not() {
            let original = ctx(
                "/body",
                managed(Body::from("\"abcdef\""), 4, false),
                PathParams::default(),
            );
            let bytes = block_on(original.body_bytes(20)).expect("non-JSON generic read");
            let error = block_on(original.json_within::<String>(20)).expect_err("JSON policy");
            assert_eq!(error.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(original.body_kind(), BodyKind::Cached { len: 8 });
            let request = original.into_request().expect("cached round trip");
            let reconstructed = RequestContext::new(request, PathParams::default());
            assert_eq!(
                block_on(reconstructed.body_bytes(20))
                    .expect("generic retry")
                    .as_ptr(),
                bytes.as_ptr()
            );
            assert_eq!(
                block_on(reconstructed.json_within::<String>(20))
                    .expect_err("preserved ceiling")
                    .status(),
                StatusCode::PAYLOAD_TOO_LARGE
            );
        }

        #[test]
        fn managed_initial_once_overflow_is_sticky_and_taken_content_is_unmanaged() {
            let initial = ctx(
                "/body",
                managed(Body::from("large"), 2, true),
                PathParams::default(),
            );
            assert_eq!(
                block_on(initial.body_bytes(10))
                    .expect_err("overflow")
                    .status(),
                StatusCode::PAYLOAD_TOO_LARGE
            );
            assert_eq!(initial.body_kind(), BodyKind::Poisoned);
            let taken = ctx(
                "/body",
                managed(Body::from("large"), 2, true),
                PathParams::default(),
            )
            .take_body()
            .expect("take");
            assert!(taken.as_bytes().is_some());
            assert_eq!(
                block_on(taken.into_bytes_bounded(5)).expect("manual cap"),
                "large"
            );
        }
    }

    use super::*;
    use crate::config_store::ready_config_store_bounded_read;
    use crate::http::{HeaderMap, HeaderValue, Method, StatusCode, request_builder};
    use crate::outbound::{
        HttpClient, IndependentOutboundProgress, OutboundBatch, OutboundBatchDriverEvent,
        OutboundDispatchRequest, OutboundExchangeOwner, OutboundFuture, OutboundHead,
        OutboundHeaderFidelity, OutboundHeaderInput, OutboundHttpClient, OutboundPending,
        OutboundPreparedBatch, OutboundProgressRuntime, OutboundRequest, OutboundSendMode,
        OutboundTime,
    };
    use crate::params::PathParams;
    use async_trait::async_trait;
    use bytes::Bytes;
    use futures::executor::block_on;
    use futures::future::pending;
    use futures::stream;
    use futures::task::noop_waker_ref;
    use serde::{Deserialize, Serialize};
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::future::Future as _;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};
    use std::time::Duration;

    struct DummyOutboundClient;

    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    struct PathData {
        id: String,
    }

    impl OutboundHttpClient for DummyOutboundClient {
        fn begin(&self, request: OutboundDispatchRequest) -> Result<OutboundPending, EdgeError> {
            let head = block_on(self.dispatch_head(request))?;
            let outcome = block_on(head.finish());
            Ok(OutboundPending::new(
                Box::pin(async move { outcome }),
                OutboundExchangeOwner::new(|| {}),
            ))
        }

        fn dispatch_head(&self, request: OutboundDispatchRequest) -> OutboundFuture<OutboundHead> {
            let (_, context) = request.into_parts();
            Box::pin(async move {
                OutboundHead::new(
                    StatusCode::OK,
                    OutboundHeaderInput::new(
                        "dummy",
                        HeaderMap::new(),
                        OutboundHeaderFidelity::AdapterVisibleFields,
                    ),
                    Box::pin(stream::empty()),
                    context,
                    OutboundExchangeOwner::new(|| {}),
                )
            })
        }

        fn progress(&self) -> Rc<dyn OutboundProgressRuntime> {
            Rc::new(IndependentOutboundProgress)
        }

        fn start_batch_until(&self, batch: OutboundPreparedBatch) -> OutboundBatch {
            let (context, slots) = batch.into_slots();
            let completed = slots
                .into_iter()
                .map(|(index, request)| {
                    let outcome = block_on(self.dispatch_head(request))
                        .and_then(|head| block_on(head.finish()));
                    OutboundBatchDriverEvent::Item {
                        index,
                        completed_at: context.clock().now(),
                        outcome,
                    }
                })
                .collect::<Vec<_>>();
            OutboundBatch::from_driver(
                context,
                stream::iter(completed),
                OutboundExchangeOwner::new(|| {}),
            )
        }

        fn time(&self) -> OutboundTime {
            OutboundTime::new(MonotonicClock::default(), |_, _| Box::pin(pending()))
        }

        fn validate_supported_options(
            &self,
            _: &OutboundRequest,
            _: OutboundSendMode,
        ) -> Result<(), EdgeError> {
            Ok(())
        }
    }

    fn ctx(path: &str, body: Body, params: PathParams) -> RequestContext {
        let request = request_builder()
            .method(Method::GET)
            .uri(path)
            .body(body)
            .expect("request");
        RequestContext::new(request, params)
    }

    fn counted_body(bytes: Bytes) -> (Body, Rc<Cell<usize>>) {
        let polls = Rc::new(Cell::new(0_usize));
        let observed = Rc::clone(&polls);
        let mut remaining = Some(bytes);
        let body = Body::from_stream(stream::poll_fn(move |_| {
            observed.set(observed.get().saturating_add(1));
            Poll::Ready(remaining.take().map(Ok::<_, EdgeError>))
        }));
        (body, polls)
    }

    #[test]
    fn uncapped_input_guard_skips_accounting_at_counter_overflow() {
        let request = request_builder().body(Body::empty()).expect("request");
        let context = RequestContext::new_pre_dispatch(request, None);
        let guard = context.input_guard.as_ref().expect("protected input guard");
        guard.consumed.set(usize::MAX);

        guard.observe(1).expect("uncapped input must not overflow");

        assert_eq!(guard.consumed.get(), usize::MAX);
        assert!(guard.failure.borrow().is_none());
        assert!(guard.outcome().is_none());
    }

    fn params(map: &[(&str, &str)]) -> PathParams {
        let inner = map
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<HashMap<_, _>>();
        PathParams::new(inner)
    }

    #[test]
    fn variable_reads_request_scoped_values() {
        let mut request = request_builder()
            .method(Method::GET)
            .uri("/variables")
            .body(Body::empty())
            .expect("request");
        request
            .extensions_mut()
            .insert(RuntimeVariables::from_vars([(
                "API_BASE_URL".to_owned(),
                "https://api.example.com".to_owned(),
            )]));
        let ctx = RequestContext::new(request, PathParams::default());

        assert_eq!(
            ctx.variable("API_BASE_URL").as_deref(),
            Some("https://api.example.com")
        );
        assert_eq!(ctx.variable("UNKNOWN_VARIABLE"), None);
    }

    // `RequestContext::config_handle()` was removed. The
    // present/absent behaviour is now covered by
    // `config_store_*` tests against a wired `ConfigRegistry`.

    #[test]
    fn form_deserialises_successfully() {
        #[derive(Deserialize, PartialEq, Debug)]
        struct FormData {
            name: String,
        }
        let body = Body::from("name=demo");
        let ctx = ctx("/submit", body, PathParams::default());
        let parsed: FormData =
            block_on(ctx.form_within(DEFAULT_INBOUND_FORM_BYTES)).expect("form data");
        assert_eq!(
            parsed,
            FormData {
                name: "demo".into()
            }
        );
        let debug = format!("{parsed:?}");
        assert!(debug.contains("demo"));
    }

    #[test]
    fn declared_overflow_does_not_read_or_poison_the_body() {
        let (body, polls) = counted_body(Bytes::from_static(b"0123456789"));
        let mut ctx = ctx("/body", body, PathParams::default());
        ctx.headers_mut()
            .insert("content-length", HeaderValue::from_static("10"));

        let error = block_on(ctx.body_bytes(5)).expect_err("declared overflow");
        assert_eq!(error.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(error.kind(), "payload_too_large");
        assert_eq!(
            error.request_body_overflow_origin(),
            Some(RequestBodyOverflowOrigin::Inbound)
        );
        assert_eq!(polls.get(), 0);
        assert_eq!(ctx.body_kind(), BodyKind::Initial);
        assert_eq!(
            block_on(ctx.body_bytes(10)).expect("larger cap").as_ref(),
            b"0123456789"
        );
        assert_eq!(polls.get(), 2);
    }

    #[test]
    fn padded_declared_length_rejects_without_consuming_the_body() {
        let mut ctx = ctx("/body", Body::from("0123456789"), PathParams::default());
        ctx.headers_mut()
            .insert("content-length", HeaderValue::from_static(" 10 \t"));
        assert_eq!(
            block_on(ctx.body_bytes(5))
                .expect_err("declared overflow")
                .status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(ctx.body_kind(), BodyKind::Initial);
        assert_eq!(block_on(ctx.body_bytes(10)).expect("larger cap").len(), 10);
    }

    #[test]
    fn expired_deadline_wins_over_declared_overflow_without_polling() {
        let (body, polls) = counted_body(Bytes::from_static(b"0123456789"));
        let mut ctx = ctx("/body", body, PathParams::default());
        ctx.headers_mut()
            .insert("content-length", HeaderValue::from_static("10"));
        ctx.read_deadline = Some(Deadline::after(Duration::ZERO));

        for cap in [5, 10] {
            assert_eq!(
                block_on(ctx.body_bytes(cap)).expect_err("expired").status(),
                StatusCode::REQUEST_TIMEOUT
            );
        }
        assert_eq!(polls.get(), 0);
        assert_eq!(ctx.body_kind(), BodyKind::Poisoned);
    }

    #[test]
    fn readers_classify_consumed_overflow_before_payload_parsing() {
        for length in [8_usize, 9] {
            let json =
                serde_json::to_vec(&serde_json::json!("x".repeat(length - 2))).expect("JSON");
            for (reader, bytes) in [
                (0_u8, vec![b'x'; length]),
                (1, json),
                (2, format!("key={}", "x".repeat(length - 4)).into_bytes()),
            ] {
                assert_eq!(bytes.len(), length);
                for cap in [length - 1, length, length + 1] {
                    let (body, polls) = counted_body(Bytes::from(bytes.clone()));
                    let ctx = ctx("/body", body, PathParams::default());
                    let read = |selected_reader, max| match selected_reader {
                        0 => block_on(ctx.body_bytes(max)).map(|_| ()),
                        1 => block_on(ctx.json_within::<serde_json::Value>(max)).map(|_| ()),
                        _ => block_on(ctx.form_within::<BTreeMap<String, String>>(max)).map(|_| ()),
                    };
                    let result = read(reader, cap);
                    if cap < length {
                        let first = result.expect_err("overflow");
                        assert_eq!(polls.get(), 1);
                        for retry_reader in 0_u8..3 {
                            for retry_cap in [0, length - 1, length, length + 1, usize::MAX] {
                                let replay =
                                    read(retry_reader, retry_cap).expect_err("sticky overflow");
                                assert_eq!(replay.status(), StatusCode::PAYLOAD_TOO_LARGE);
                                assert_eq!(replay.kind(), first.kind());
                                assert_eq!(replay.message(), first.message());
                                assert_eq!(
                                    replay.request_body_overflow_origin(),
                                    Some(RequestBodyOverflowOrigin::Inbound)
                                );
                                assert_eq!(polls.get(), 1);
                            }
                        }
                        assert_eq!(ctx.body_kind(), BodyKind::Poisoned);
                    } else {
                        result.expect("within cap");
                        assert_eq!(polls.get(), 2);
                        assert_eq!(
                            block_on(ctx.body_bytes(length - 1))
                                .expect_err("cached cap")
                                .status(),
                            StatusCode::PAYLOAD_TOO_LARGE
                        );
                        assert_eq!(
                            block_on(ctx.body_bytes(length))
                                .expect("reusable cache")
                                .len(),
                            length
                        );
                        assert_eq!(polls.get(), 2);
                    }
                }
            }
        }
    }

    #[test]
    fn body_bytes_drains_once_and_rechecks_each_callers_cap() {
        let polls = Rc::new(Cell::new(0_u8));
        let observed_polls = Rc::clone(&polls);
        let body = Body::from_stream(stream::poll_fn(move |_cx| {
            let current = observed_polls.get();
            observed_polls.set(current.saturating_add(1));
            match current {
                0 => Poll::Ready(Some(Ok(Bytes::from_static(b"ok")))),
                _ => Poll::Ready(None),
            }
        }));
        let ctx = ctx("/body", body, PathParams::default());

        assert_eq!(
            block_on(ctx.body_bytes(2)).expect("exact cap"),
            Bytes::from_static(b"ok")
        );
        let stricter = block_on(ctx.body_bytes(1)).expect_err("stricter cached cap");
        assert_eq!(stricter.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            block_on(ctx.body_bytes(2)).expect("cached body remains usable"),
            Bytes::from_static(b"ok")
        );
        assert_eq!(polls.get(), 2, "the source is drained exactly once");
    }

    #[test]
    fn initial_drain_overflow_is_sticky_and_never_retries_source() {
        let polls = Rc::new(Cell::new(0_u8));
        let observed_polls = Rc::clone(&polls);
        let body = Body::from_stream(stream::poll_fn(move |_cx| {
            observed_polls.set(observed_polls.get().saturating_add(1));
            Poll::Ready(Some(Ok(Bytes::from_static(b"too large"))))
        }));
        let ctx = ctx("/body", body, PathParams::default());

        let first = block_on(ctx.body_bytes(3)).expect_err("overflow");
        let second = block_on(ctx.body_bytes(usize::MAX)).expect_err("sticky overflow");
        assert_eq!(first.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(second.status(), first.status());
        assert_eq!(second.message(), first.message());
        assert_eq!(ctx.body_kind(), BodyKind::Poisoned);
        assert_eq!(polls.get(), 1, "a poisoned source must not be polled again");
        assert_eq!(
            ctx.take_body().expect_err("poison survives take").status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }

    #[test]
    fn source_error_replays_typed_fields_without_repolling() {
        let body = Body::from_stream(stream::iter([Err(EdgeError::bad_gateway_with_reason(
            "upstream body failed",
            BadGatewayReason::Transport,
        ))]));
        let ctx = ctx("/body", body, PathParams::default());

        for _ in 0_u8..2_u8 {
            let error = block_on(ctx.body_bytes(32)).expect_err("sticky source error");
            assert!(matches!(
                error,
                EdgeError::BadGateway {
                    reason: BadGatewayReason::Transport,
                    ..
                }
            ));
            assert_eq!(error.message(), "upstream body failed");
        }
    }

    #[test]
    fn provider_diagnostics_survive_sticky_body_replay() {
        use crate::error_detail::{
            FastlyFailureCause, ProviderFailureDetail, ProviderFailurePhase,
        };

        let detail = ProviderFailureDetail::Fastly {
            phase: ProviderFailurePhase::ResponseBodyRead,
            cause: FastlyFailureCause::ConnectionRefused,
        };
        for source in [
            EdgeError::bad_request_with_detail("fixed request rejection", detail),
            EdgeError::bad_gateway_with_detail(
                "fixed transport category",
                BadGatewayReason::Transport,
                detail,
            ),
            EdgeError::gateway_timeout_with_detail(
                "fixed timeout category",
                BudgetSource::PerCallTimeout,
                detail,
            ),
            EdgeError::internal_with_detail(anyhow::anyhow!("fixed internal category"), detail),
        ] {
            let expected_display = source.to_string();
            let expected_message = source.message();
            let expected_kind = source.kind();
            let expected_status = source.status();
            let polls = Rc::new(Cell::new(0_u8));
            let observed = Rc::clone(&polls);
            let mut pending_error = Some(source);
            let body = Body::from_stream(stream::poll_fn(move |_task| {
                observed.set(observed.get().saturating_add(1));
                Poll::Ready(pending_error.take().map(Err))
            }));
            let context = ctx("/body", body, PathParams::default());
            for _ in 0_u8..2 {
                let replayed =
                    block_on(context.body_bytes(32)).expect_err("sticky provider failure");
                assert_eq!(replayed.provider_failure_detail(), Some(&detail));
                assert_eq!(replayed.kind(), expected_kind);
                assert_eq!(replayed.status(), expected_status);
                if let EdgeError::BadGateway { reason, .. } = &replayed {
                    assert_eq!(*reason, BadGatewayReason::Transport);
                }
                if let EdgeError::GatewayTimeout { cause, .. } = &replayed {
                    assert_eq!(*cause, BudgetSource::PerCallTimeout);
                }
                assert_eq!(replayed.to_string(), expected_display);
                assert_eq!(replayed.message(), expected_message);
            }
            assert_eq!(
                context
                    .take_body()
                    .expect_err("poisoned body")
                    .provider_failure_detail(),
                Some(&detail)
            );
            assert_eq!(
                context
                    .into_request()
                    .expect_err("poisoned request body")
                    .provider_failure_detail(),
                Some(&detail)
            );
            assert_eq!(polls.get(), 1);
        }
    }

    #[test]
    fn cancelled_drain_poison_is_sticky() {
        let body = Body::from_stream(stream::poll_fn(|_cx| Poll::Pending));
        let ctx = ctx("/body", body, PathParams::default());
        let mut first = Box::pin(ctx.body_bytes(32));
        let mut task = Context::from_waker(noop_waker_ref());
        assert!(matches!(first.as_mut().poll(&mut task), Poll::Pending));
        assert_eq!(ctx.body_kind(), BodyKind::Draining);

        drop(first);
        assert_eq!(ctx.body_kind(), BodyKind::Poisoned);
        let error = block_on(ctx.body_bytes(32)).expect_err("cancel poison");
        assert_eq!(
            error.message(),
            "internal error: inbound body drain cancelled"
        );
    }

    #[test]
    fn reentrant_read_errors_without_disrupting_first_drain() {
        let step = Rc::new(Cell::new(0_u8));
        let observed_step = Rc::clone(&step);
        let body = Body::from_stream(stream::poll_fn(move |_cx| match observed_step.get() {
            0 => {
                observed_step.set(1);
                Poll::Pending
            }
            1 => {
                observed_step.set(2);
                Poll::Ready(Some(Ok(Bytes::from_static(b"ok"))))
            }
            _ => Poll::Ready(None),
        }));
        let ctx = ctx("/body", body, PathParams::default());
        let mut first = Box::pin(ctx.body_bytes(2));
        let mut task = Context::from_waker(noop_waker_ref());
        assert!(matches!(first.as_mut().poll(&mut task), Poll::Pending));

        let reentrant = block_on(ctx.body_bytes(2)).expect_err("reentrant read");
        assert_eq!(
            reentrant.message(),
            "internal error: body read already in progress"
        );
        let Poll::Ready(first_result) = first.as_mut().poll(&mut task) else {
            panic!("scripted drain should complete");
        };
        assert_eq!(first_result.expect("first read"), Bytes::from_static(b"ok"));
        drop(first);
        assert_eq!(ctx.body_kind(), BodyKind::Cached { len: 2 });
    }

    #[test]
    fn expired_read_deadline_wins_and_poison_is_request_timeout() {
        let mut ctx = ctx("/body", Body::from("available"), PathParams::default());
        ctx.read_deadline = Some(Deadline::after(Duration::ZERO));

        let first = block_on(ctx.body_bytes(32)).expect_err("expired");
        let second = block_on(ctx.body_bytes(32)).expect_err("sticky expired");
        assert_eq!(first.status(), StatusCode::REQUEST_TIMEOUT);
        assert_eq!(second.status(), StatusCode::REQUEST_TIMEOUT);
        assert!(matches!(second, EdgeError::RequestTimeout { .. }));
    }

    #[test]
    fn injected_clock_controls_read_deadline_and_sticky_poison() {
        let start = MonotonicInstant::now();
        let now = Arc::new(Mutex::new(start));
        let observed_now = Arc::clone(&now);
        let mut ctx = ctx("/body", Body::from("available"), PathParams::default());
        ctx.monotonic_clock =
            MonotonicClock::new(move || *observed_now.lock().expect("clock lock"));
        let deadline = start.checked_add(Duration::from_secs(1)).expect("deadline");
        ctx.read_deadline = Some(Deadline::at_instant(deadline));
        *now.lock().expect("clock lock") = deadline;

        let first = block_on(ctx.body_bytes(32)).expect_err("expired");
        let second = block_on(ctx.body_bytes(32)).expect_err("sticky expired");
        assert_eq!(first.status(), StatusCode::REQUEST_TIMEOUT);
        assert_eq!(second.status(), StatusCode::REQUEST_TIMEOUT);
        assert_eq!(ctx.body_kind(), BodyKind::Poisoned);
    }

    #[test]
    fn take_body_and_into_request_cover_initial_cached_and_taken() {
        let initial_stream = Body::from_stream(stream::iter([Ok(Bytes::from_static(b"stream"))]));
        let initial = ctx("/initial", initial_stream, PathParams::default());
        assert!(initial.take_body().expect("initial body").is_stream());
        assert!(
            initial
                .take_body()
                .expect("taken becomes empty")
                .into_bytes()
                .is_some_and(|body_bytes| body_bytes.is_empty())
        );
        assert_eq!(initial.body_kind(), BodyKind::Taken);

        let cached = ctx("/cached", Body::from("cached"), PathParams::default());
        assert_eq!(
            block_on(cached.body_bytes(6)).expect("cache"),
            Bytes::from_static(b"cached")
        );
        assert_eq!(
            cached.take_body().expect("cached body").into_bytes(),
            Some(Bytes::from_static(b"cached"))
        );

        let reassembled = ctx("/request", Body::from("body"), PathParams::default());
        assert_eq!(
            block_on(reassembled.body_bytes(4)).expect("cache"),
            Bytes::from_static(b"body")
        );
        let request = reassembled.into_request().expect("reassembled request");
        assert_eq!(request.uri().path(), "/request");
        assert_eq!(
            request.into_body().into_bytes(),
            Some(Bytes::from_static(b"body"))
        );
    }

    #[test]
    fn poisoned_into_request_returns_the_stored_error() {
        let ctx = ctx("/request", Body::from("oversized"), PathParams::default());
        let first = block_on(ctx.body_bytes(1)).expect_err("overflow");
        let later = ctx.into_request().expect_err("poisoned request");
        assert_eq!(later.status(), first.status());
        assert_eq!(later.message(), first.message());
    }

    #[test]
    fn form_streaming_body_is_bounded_and_supported() {
        let stream = stream::iter(vec![Ok::<Bytes, anyhow::Error>(Bytes::from("name=demo"))]);
        let body = Body::from_external_stream(stream);
        let ctx = ctx("/submit", body, PathParams::default());
        let parsed: serde_json::Value =
            block_on(ctx.form_within(DEFAULT_INBOUND_FORM_BYTES)).expect("form data");
        assert_eq!(
            parsed.get("name").and_then(|value| value.as_str()),
            Some("demo")
        );
    }

    #[test]
    fn form_value_deserialises_successfully() {
        let body = Body::from("name=demo");
        let ctx = ctx("/submit", body, PathParams::default());
        let parsed: serde_json::Value =
            block_on(ctx.form_within(DEFAULT_INBOUND_FORM_BYTES)).expect("form data");
        assert_eq!(
            parsed.get("name").and_then(|value| value.as_str()),
            Some("demo")
        );
    }

    #[test]
    fn invalid_form_returns_bad_request() {
        #[expect(dead_code, reason = "field exercised only via Deserialize")]
        #[derive(Debug, Deserialize)]
        struct FormData {
            age: u8,
        }
        let body = Body::from("age=not-a-number");
        let ctx = ctx("/submit", body, PathParams::default());
        let err = block_on(ctx.form_within::<FormData>(DEFAULT_INBOUND_FORM_BYTES))
            .expect_err("expected error");
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        assert!(err.message().contains("invalid form payload"));
    }

    #[test]
    fn invalid_json_returns_bad_request() {
        for cap in [8, DEFAULT_INBOUND_JSON_BYTES] {
            let body = Body::from(&b"not json"[..]);
            let ctx = ctx("/echo", body, PathParams::default());
            let err =
                block_on(ctx.json_within::<serde_json::Value>(cap)).expect_err("expected error");
            assert_eq!(err.status(), StatusCode::BAD_REQUEST);
            assert!(err.message().contains("invalid JSON payload"));
        }
    }

    #[test]
    fn invalid_path_returns_bad_request() {
        #[expect(dead_code, reason = "field exercised only via Deserialize")]
        #[derive(Debug, Deserialize)]
        struct NumericPath {
            id: u32,
        }
        let debug = format!("{:?}", NumericPath { id: 0 });
        assert!(debug.contains('0'));
        let ctx = ctx("/items/foo", Body::empty(), params(&[("id", "foo")]));
        let err = ctx.path::<NumericPath>().expect_err("expected error");
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        assert!(err.message().contains("invalid path parameters"));
    }

    #[test]
    fn invalid_query_returns_bad_request() {
        #[expect(dead_code, reason = "field exercised only via Deserialize")]
        #[derive(Debug, Deserialize)]
        struct Query {
            page: u8,
        }
        let debug = format!("{:?}", Query { page: 0 });
        assert!(debug.contains('0'));
        let ctx = ctx("/items?page=foo", Body::empty(), PathParams::default());
        let err = ctx.query::<Query>().expect_err("expected error");
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        assert!(err.message().contains("invalid query string"));
    }

    #[test]
    fn json_deserialises_from_body() {
        #[derive(Debug, Deserialize, Serialize, PartialEq)]
        struct Payload {
            name: String,
        }
        let body = Body::json(&Payload {
            name: "demo".into(),
        })
        .expect("json body");
        let ctx = ctx("/echo", body, PathParams::default());
        let parsed: Payload =
            block_on(ctx.json_within(DEFAULT_INBOUND_JSON_BYTES)).expect("json payload");
        assert_eq!(
            parsed,
            Payload {
                name: "demo".into()
            }
        );
    }

    #[test]
    fn http_client_is_retrieved_when_present() {
        let mut request = request_builder()
            .method(Method::GET)
            .uri("/outbound")
            .body(Body::empty())
            .expect("request");
        request
            .extensions_mut()
            .insert(HttpClient::with_client(DummyOutboundClient));

        let ctx = RequestContext::new(request, PathParams::default());
        assert!(ctx.http_client().is_some());
    }

    // `RequestContext::kv_handle()` was removed. The
    // present/absent behaviour is now covered by `kv_store_*`
    // tests against a wired `KvRegistry`.

    #[test]
    fn path_deserialises_successfully() {
        let ctx = ctx("/items/42", Body::empty(), params(&[("id", "42")]));
        let parsed: PathData = ctx.path().expect("path parameters");
        assert_eq!(parsed, PathData { id: "42".into() });
        let serialized = serde_json::to_string(&parsed).expect("serialize");
        assert!(serialized.contains("42"));
    }

    #[test]
    fn query_defaults_to_empty_when_missing() {
        #[derive(Debug, Deserialize, PartialEq)]
        struct Query {
            page: Option<u8>,
        }
        let ctx = ctx("/items", Body::empty(), PathParams::default());
        let parsed: Query = ctx.query().expect("query");
        assert_eq!(parsed.page, None);
    }

    #[test]
    fn query_deserialises_successfully() {
        #[derive(Debug, Deserialize, PartialEq)]
        struct Query {
            page: u8,
        }
        let ctx = ctx("/items?page=5", Body::empty(), PathParams::default());
        let parsed: Query = ctx.query().expect("query");
        assert_eq!(parsed, Query { page: 5 });
    }

    #[test]
    fn request_context_accessors_return_expected_values() {
        let mut ctx = ctx(
            "/items/123",
            Body::from("payload"),
            params(&[("id", "123")]),
        );
        assert_eq!(ctx.uri().path(), "/items/123");
        ctx.headers_mut()
            .insert("x-test", HeaderValue::from_static("value"));
        assert_eq!(
            ctx.headers()
                .get("x-test")
                .and_then(|value| value.to_str().ok()),
            Some("value")
        );
        assert_eq!(ctx.path_params().get("id"), Some("123"));
        assert_eq!(
            block_on(ctx.body_bytes(7)).expect("buffered"),
            Bytes::from_static(b"payload")
        );
        assert!(ctx.route_metadata().is_none());
        assert!(ctx.read_deadline().is_none());
        assert!(ctx.take_ingress_grant().is_none());

        let request = ctx.into_request().expect("request");
        assert_eq!(request.uri().path(), "/items/123");
    }

    // `RequestContext::secret_handle()` was removed. The
    // present/absent behaviour is now covered by `secret_store_*`
    // tests against a wired `SecretRegistry`.

    #[test]
    fn kv_store_resolves_named_handle_from_registry() {
        use crate::key_value_store::{KvHandle, NoopKvStore};
        use crate::store_registry::{KvRegistry, StoreRegistry};
        use std::collections::BTreeMap;
        use std::sync::Arc;

        let sessions = KvHandle::new(Arc::new(NoopKvStore));
        let cache = KvHandle::new(Arc::new(NoopKvStore));
        let by_id: BTreeMap<String, KvHandle> = [
            ("sessions".to_owned(), sessions),
            ("cache".to_owned(), cache),
        ]
        .into_iter()
        .collect();
        let registry: KvRegistry = StoreRegistry::new(by_id, "sessions".to_owned());

        let mut request = request_builder()
            .method(Method::GET)
            .uri("/kv")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);

        let ctx = RequestContext::new(request, PathParams::default());
        assert!(ctx.kv_store("sessions").is_some());
        assert!(ctx.kv_store("cache").is_some());
        assert!(
            ctx.kv_store("unknown").is_none(),
            "registry lookups are strict: unknown ids must yield None"
        );
        assert!(ctx.kv_store_default().is_some());
    }

    #[test]
    fn kv_store_returns_none_when_only_legacy_handle_wired() {
        // Hard-cutoff: a bare `KvHandle` in extensions
        // is ignored by the registry-aware accessor. Adapter
        // dispatchers no longer insert bare handles — they
        // always synthesise a `KvRegistry` from any wired handle
        // first — so this code path only fires when a test or
        // callsite bypasses the dispatcher and inserts a bare
        // handle directly into extensions. The accessor must
        // surface that as a missing registry (None) rather than
        // silently upgrading.
        use crate::key_value_store::{KvHandle, NoopKvStore};
        use std::sync::Arc;

        let mut request = request_builder()
            .method(Method::GET)
            .uri("/kv")
            .body(Body::empty())
            .expect("request");
        request
            .extensions_mut()
            .insert(KvHandle::new(Arc::new(NoopKvStore)));

        let ctx = RequestContext::new(request, PathParams::default());
        assert!(
            ctx.kv_store("anything").is_none(),
            "registry-aware accessor must not auto-upgrade a bare handle"
        );
        assert!(
            ctx.kv_store_default().is_none(),
            "registry-aware default accessor must not auto-upgrade a bare handle"
        );
    }

    #[test]
    fn config_store_resolves_named_handle_from_registry() {
        use crate::config_store::{ConfigStore, ConfigStoreError, ConfigStoreHandle};
        use crate::store_registry::{ConfigRegistry, ConfigStoreBinding, StoreRegistry};
        use std::collections::BTreeMap;
        use std::sync::Arc;

        struct FixedStore(&'static str);
        #[async_trait(?Send)]
        impl ConfigStore for FixedStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                Ok(Some(self.0.into()))
            }

            ready_config_store_bounded_read!();
        }

        let primary_handle = ConfigStoreHandle::new(Arc::new(FixedStore("primary")));
        let analytics_handle = ConfigStoreHandle::new(Arc::new(FixedStore("analytics")));
        let by_id: BTreeMap<String, ConfigStoreBinding> = [
            (
                "primary".to_owned(),
                ConfigStoreBinding {
                    handle: primary_handle,
                    default_key: "primary".to_owned(),
                },
            ),
            (
                "analytics".to_owned(),
                ConfigStoreBinding {
                    handle: analytics_handle,
                    default_key: "analytics".to_owned(),
                },
            ),
        ]
        .into_iter()
        .collect();
        let registry: ConfigRegistry = StoreRegistry::new(by_id, "primary".to_owned());

        let mut request = request_builder()
            .method(Method::GET)
            .uri("/config")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);

        let ctx = RequestContext::new(request, PathParams::default());
        let resolved = ctx.config_store("analytics").expect("analytics handle");
        assert_eq!(
            block_on(resolved.get("key")).expect("config value"),
            Some(crate::ConfigValue::from("analytics"))
        );
        assert!(ctx.config_store("unknown").is_none());
        let default = ctx.config_store_default().expect("default handle");
        assert_eq!(
            block_on(default.get("key")).expect("default config value"),
            Some(crate::ConfigValue::from("primary"))
        );
    }

    #[test]
    fn secret_store_resolves_named_handle_from_registry() {
        use crate::secret_store::{NoopSecretStore, SecretHandle};
        use crate::store_registry::{BoundSecretStore, SecretRegistry, StoreRegistry};
        use std::collections::BTreeMap;
        use std::sync::Arc;

        let handle = SecretHandle::new(Arc::new(NoopSecretStore));
        let by_id: BTreeMap<String, BoundSecretStore> = [(
            "default".to_owned(),
            // The registry binds the logical id to the platform store name —
            // in production that's `EDGEZERO__STORES__SECRETS__DEFAULT__NAME`
            // resolved against the env (falling back to the logical id).
            BoundSecretStore::new(handle, "platform-secret-store".to_owned()),
        )]
        .into_iter()
        .collect();
        let registry: SecretRegistry = StoreRegistry::new(by_id, "default".to_owned());

        let mut request = request_builder()
            .method(Method::GET)
            .uri("/secrets")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);

        let ctx = RequestContext::new(request, PathParams::default());
        let bound = ctx.secret_store("default").expect("default bound store");
        assert_eq!(bound.store_name(), "platform-secret-store");
        assert!(ctx.secret_store("unknown").is_none());
        assert!(ctx.secret_store_default().is_some());
    }

    #[test]
    fn secret_store_default_returns_none_when_only_legacy_handle_wired() {
        // Hard-cutoff: same semantics as
        // `kv_store_returns_none_when_only_legacy_handle_wired` —
        // a bare `SecretHandle` in extensions (a state that
        // only arises if a test bypasses the dispatcher) must
        // not auto-upgrade into a synthetic registry.
        use crate::secret_store::{NoopSecretStore, SecretHandle};
        use std::sync::Arc;

        let mut request = request_builder()
            .method(Method::GET)
            .uri("/secrets")
            .body(Body::empty())
            .expect("request");
        request
            .extensions_mut()
            .insert(SecretHandle::new(Arc::new(NoopSecretStore)));

        let ctx = RequestContext::new(request, PathParams::default());
        assert!(
            ctx.secret_store_default().is_none(),
            "registry-aware default accessor must not auto-upgrade a bare handle"
        );
    }

    // -- RequestContext::config_store_default_binding / config_store_binding (B8) --

    #[test]
    fn config_store_default_binding_returns_binding_when_registry_present() {
        use crate::config_store::{ConfigStore, ConfigStoreError, ConfigStoreHandle};
        use crate::store_registry::{ConfigRegistry, ConfigStoreBinding, StoreRegistry};
        use std::sync::Arc;

        struct AnyStore;
        #[async_trait(?Send)]
        impl ConfigStore for AnyStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                Ok(None)
            }

            ready_config_store_bounded_read!();
        }

        let binding = ConfigStoreBinding {
            handle: ConfigStoreHandle::new(Arc::new(AnyStore)),
            default_key: "resolved_key".to_owned(),
        };
        let registry: ConfigRegistry = StoreRegistry::single_id("app_config".to_owned(), binding);

        let mut request = request_builder()
            .method(Method::GET)
            .uri("/config")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);

        let ctx = RequestContext::new(request, PathParams::default());
        let def = ctx.config_store_default_binding().expect("default binding");
        assert_eq!(def.default_key, "resolved_key");
    }

    #[test]
    fn config_store_default_binding_returns_none_when_no_registry() {
        let request = request_builder()
            .method(Method::GET)
            .uri("/config")
            .body(Body::empty())
            .expect("request");
        let ctx = RequestContext::new(request, PathParams::default());
        assert!(
            ctx.config_store_default_binding().is_none(),
            "no registry -- default binding must be None"
        );
    }

    #[test]
    fn config_store_binding_returns_named_binding_and_none_for_unknown() {
        use crate::config_store::{ConfigStore, ConfigStoreError, ConfigStoreHandle};
        use crate::store_registry::{ConfigRegistry, ConfigStoreBinding, StoreRegistry};
        use std::collections::BTreeMap;
        use std::sync::Arc;

        struct AnyStore;
        #[async_trait(?Send)]
        impl ConfigStore for AnyStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                Ok(None)
            }

            ready_config_store_bounded_read!();
        }

        let registry: ConfigRegistry = StoreRegistry::new(
            [
                (
                    "primary".to_owned(),
                    ConfigStoreBinding {
                        handle: ConfigStoreHandle::new(Arc::new(AnyStore)),
                        default_key: "pk".to_owned(),
                    },
                ),
                (
                    "secondary".to_owned(),
                    ConfigStoreBinding {
                        handle: ConfigStoreHandle::new(Arc::new(AnyStore)),
                        default_key: "sk".to_owned(),
                    },
                ),
            ]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
            "primary".to_owned(),
        );

        let mut request = request_builder()
            .method(Method::GET)
            .uri("/config")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);

        let ctx = RequestContext::new(request, PathParams::default());

        let sec = ctx
            .config_store_binding("secondary")
            .expect("secondary binding");
        assert_eq!(sec.default_key, "sk");

        assert!(
            ctx.config_store_binding("undeclared").is_none(),
            "unknown id must yield None"
        );
    }

    #[test]
    fn ja4_reads_adapter_ingress_claim() {
        use crate::ingress::{CapturedTarget, HeaderFidelity, TargetUnavailable};
        use crate::ja4::{CapturedJa4, Ja4Unavailable};
        let mut context = ctx("/", Body::empty(), PathParams::default());
        assert!(context.ja4().is_none());
        let unavailable = CapturedJa4::Unavailable(Ja4Unavailable::NotExposed);
        context.parts.extensions.insert(
            RequestIngress::new(
                CapturedTarget::Unavailable(TargetUnavailable::NotExposed),
                None,
                HeaderFidelity::default(),
            )
            .with_ja4(unavailable.clone()),
        );
        assert_eq!(context.ja4(), Some(&unavailable));
    }
}
