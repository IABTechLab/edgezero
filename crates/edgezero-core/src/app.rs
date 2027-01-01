use std::panic::catch_unwind;
use std::sync::Arc;

use crate::body::Body;
use crate::client_info::ClientInfo;
use crate::config_store::ConfigExtractionLimits;
use crate::error::{
    EdgeError, RequestBodyOverflowResponse, mark_body_overflow_response,
    suppress_overflow_retry_after,
};
use crate::geo::GeoOutcome;
use crate::http::header::CONTENT_TYPE;
use crate::http::{Extensions, HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use crate::ingress::{
    AdmissionDecision, IngressAdmissionOutcome, IngressAdmissionPolicy, IngressBeginOutcome,
    IngressDispatchOutcome, IngressFraming, IngressHead, IngressHeadAccounting, IngressHeadLimits,
    IngressHeadParts, PreparedIngress, apply_admission_policy, default_admission_policy,
};
use crate::key_value_store::KvError;
use crate::logging::BOOT_LOG_TARGET;
use crate::manifest::{BakedManifest, ResolvedLoggingConfig};
use crate::outbound::{ClientIdentityPolicy, HttpClient};
use crate::platform::PlatformMetadata;
use crate::record_store::{RecordKeyLayout, RecordLayout, RecordStoreRequirements};
use crate::response_egress::{
    DEFAULT_RESPONSE_WRITE_BUDGET, DetachedResponseEgressDecision,
    DetachedResponseEgressDecisionFactory, DetachedResponseEgressHead, ResponseEgressCompletion,
    ResponseEgressDeadline, ResponseEgressEnvelope, ResponseEgressFailureClassification,
    ResponseEgressHead, ResponseEgressObserver, ResponseEgressObserverHandle, ResponseEgressPolicy,
    ResponseEgressPolicyCallback, ResponseEgressRequestMetadata, default_response_egress_policy,
};
use crate::response_headers::{
    RequiredErrorResponseHeaders, SynthesizedResponseHeaders, SynthesizedResponseHeadersError,
};
use crate::router::{RouteErrorKind, RouteMetadata, RouterService};
use crate::time::{MonotonicClock, MonotonicInstant};

/// Canonical adapter name for the Axum adapter.
pub const AXUM_ADAPTER: &str = "axum";
/// Canonical adapter name for the Cloudflare adapter.
pub const CLOUDFLARE_ADAPTER: &str = "cloudflare";
const DEFAULT_APP_NAME: &str = "EdgeZero App";
/// Canonical adapter name for the Fastly adapter.
pub const FASTLY_ADAPTER: &str = "fastly";
/// Canonical adapter name for the Spin adapter.
pub const SPIN_ADAPTER: &str = "spin";
type AdmittedErrorResponseFinalizer =
    Arc<dyn Fn(&GeoOutcome, &mut Response) + Send + Sync + 'static>;

enum ErrorResponseRenderer {
    Custom(Arc<dyn Fn(EdgeError) -> Response + Send + Sync + 'static>),
    Default,
}

/// Controls framework-generated routing and extraction error detail on a managed adapter path.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameworkErrorDetail {
    /// Use fixed text for path, query and form parse errors, ordinary extractor validation
    /// errors, and default routing responses.
    CategoryOnly,
    /// Retain the usual framework diagnostics.
    Default,
}

/// Lightweight container around a `RouterService` that can be extended via hook implementations.
pub struct App {
    admitted_error_response_finalizer: Option<AdmittedErrorResponseFinalizer>,
    client_identity_policy: Arc<ClientIdentityPolicy>,
    config_extraction_limits: ConfigExtractionLimits,
    detached_response_egress_decision_factory: DetachedResponseEgressDecisionFactory,
    error_response_renderer: ErrorResponseRenderer,
    ingress_head_limits: IngressHeadLimits,
    ingress_policy: IngressAdmissionPolicy,
    monotonic_clock: MonotonicClock,
    name: String,
    platform: PlatformMetadata,
    record_store_requirements: RecordStoreRequirements,
    record_store_requirements_sealed: bool,
    response_egress_observer: ResponseEgressObserverHandle,
    response_egress_policy: ResponseEgressPolicyCallback,
    router: RouterService,
    synthesized_response_headers: SynthesizedResponseHeaders,
}

impl App {
    /// Runs the configured body-blind admission policy exactly once.
    ///
    /// # Errors
    /// Returns an internal policy error if the resulting absolute deadline cannot be
    /// normalized safely or if fallback draining is selected for a matched route.
    #[inline]
    pub fn admit_ingress(&self, head: &IngressHead) -> Result<IngressAdmissionOutcome, EdgeError> {
        match apply_admission_policy(&self.ingress_policy, head, self.monotonic_clock())? {
            IngressAdmissionOutcome::Admitted {
                completion,
                ingress,
            } => Ok(IngressAdmissionOutcome::Admitted {
                completion,
                ingress: ingress
                    .with_config_extraction_limits(self.config_extraction_limits)
                    .with_head_limits(self.ingress_head_limits),
            }),
            IngressAdmissionOutcome::Refused {
                completion,
                response,
            } => Ok(IngressAdmissionOutcome::Refused {
                completion,
                response,
            }),
            IngressAdmissionOutcome::Aborted => Ok(IngressAdmissionOutcome::Aborted),
        }
    }

    /// Converts a failure that occurred after successful admission into app-owned egress.
    ///
    /// Consuming `prepared` releases its single-use grant exactly once while retaining the
    /// admitted request metadata in the resulting response-egress attempt.
    ///
    #[must_use]
    #[inline]
    pub fn admitted_error_egress(
        &self,
        prepared: PreparedIngress,
        error: EdgeError,
    ) -> ResponseEgressEnvelope {
        let request_method = prepared.request_method().clone();
        let request_start = prepared.request_start();
        let route = prepared.route_metadata().cloned();
        let (_resolved, _admitted, completion) = prepared.into_parts();
        let failure = ResponseEgressFailureClassification::error(error.kind());
        self.response_egress_envelope(
            self.render_error_response(error),
            request_method,
            request_start,
            route,
            completion,
        )
        .synthesized()
        .with_failure(Some(failure))
    }

    /// Prepares canonical assembly-error egress without constructing or retaining an application.
    ///
    /// Logs the original error once on the boot target and uses the default redacted renderer.
    /// No configured application callbacks or headers apply. The finite default write budget
    /// starts at `request_start`; both that instant and the supplied clock must share a domain.
    #[must_use]
    #[inline]
    pub fn assembly_error_egress(
        error: EdgeError,
        request_method: Method,
        request_start: MonotonicInstant,
        clock: MonotonicClock,
    ) -> ResponseEgressEnvelope {
        log::error!(target: BOOT_LOG_TARGET, "application assembly failed: {error:?}");
        let deadline = DetachedResponseEgressHead::new(
            &request_method,
            request_start,
            error.status(),
            error.kind(),
        )
        .write_deadline_after(DEFAULT_RESPONSE_WRITE_BUDGET);
        let mut response = render_default_error_response(error);
        response
            .extensions_mut()
            .insert(ResponseEgressDeadline::at(deadline));
        ResponseEgressEnvelope::detached(
            response,
            request_start,
            request_method,
            ResponseEgressCompletion::empty(),
            clock,
        )
    }

    fn attach_router_client_policy(&mut self) {
        // Leave bare clients reusable by another app when there are no identities to inherit.
        if self.client_identity_policy.is_empty() {
            return;
        }
        // Router state replaces the request's client after dispatch attaches the policy.
        if let Some(client) = self
            .router
            .state::<HttpClient>()
            .filter(|client| client.client_identity_policy().is_none())
            .cloned()
        {
            let policy = Arc::clone(&self.client_identity_policy);
            self.router
                .insert_state(client.with_client_identity_policy(policy));
        }
    }

    /// Resolves and admits a normalized request head before an adapter transfers native body
    /// ownership into a core [`Request`].
    ///
    /// # Errors
    /// Returns an internal policy error if the admission deadline cannot be normalized safely
    /// or if fallback draining is selected for a matched route.
    #[inline]
    pub fn begin_ingress(
        &self,
        head_parts: IngressHeadParts,
        request_start: MonotonicInstant,
    ) -> Result<IngressBeginOutcome, EdgeError> {
        let request_method = head_parts.method().clone();
        let resolved = self
            .router
            .resolve(head_parts.method(), head_parts.target().path());
        let head = head_parts.into_head(request_start, resolved.resolution().clone());

        match self.admit_ingress(&head)? {
            IngressAdmissionOutcome::Admitted {
                completion,
                ingress,
            } => Ok(IngressBeginOutcome::Admitted(PreparedIngress::new(
                resolved, ingress, completion,
            ))),
            IngressAdmissionOutcome::Refused {
                completion,
                response,
            } => Ok(IngressBeginOutcome::Refused(self.detached_response_egress(
                response,
                request_method,
                request_start,
                completion,
            ))),
            IngressAdmissionOutcome::Aborted => Ok(IngressBeginOutcome::Aborted),
        }
    }

    /// Construct an application from hooks after installing target metadata.
    ///
    /// Route failure skips configuration. Both this and [`App::from_router`] configure only
    /// after installing the selected platform, whose complete metadata must be preserved.
    ///
    /// # Errors
    /// Returns the typed route/configuration error, or an internal error when configuration replaces
    /// the selected platform metadata, without exposing a partially configured app.
    #[inline]
    pub fn build<A>(platform: PlatformMetadata) -> Result<Self, EdgeError>
    where
        A: Hooks,
    {
        Self::from_router::<A>(A::routes()?, platform)
    }

    /// Declared client identities and the outbound allowlist, built once from the
    /// baked manifest. Dispatch attaches it to each request's `HttpClient`.
    #[must_use]
    #[inline]
    pub fn client_identity_policy(&self) -> &Arc<ClientIdentityPolicy> {
        &self.client_identity_policy
    }

    #[must_use]
    #[inline]
    pub fn config_extraction_limits(&self) -> ConfigExtractionLimits {
        self.config_extraction_limits
    }

    /// Default name used when none is provided.
    #[must_use]
    #[inline]
    pub fn default_name() -> &'static str {
        DEFAULT_APP_NAME
    }

    /// Chooses detached egress or a non-response abort for a pre-admission failure.
    ///
    /// A sent response uses the adapter response converter without invoking the application's
    /// response-egress policy or observer. An abort constructs no response.
    ///
    #[must_use]
    #[inline]
    pub fn detached_ingress_error_egress(
        &self,
        error: EdgeError,
        request_method: Method,
        request_start: MonotonicInstant,
    ) -> IngressDispatchOutcome {
        let failure = ResponseEgressFailureClassification::error(error.kind());
        let head = DetachedResponseEgressHead::new(
            &request_method,
            request_start,
            error.status(),
            error.kind(),
        );
        match (self.detached_response_egress_decision_factory)(&head) {
            DetachedResponseEgressDecision::Abort => IngressDispatchOutcome::Aborted,
            DetachedResponseEgressDecision::Send {
                completion,
                deadline,
            } => {
                let mut response = self.render_error_response(error);
                response
                    .extensions_mut()
                    .insert(ResponseEgressDeadline::at(deadline));
                IngressDispatchOutcome::Response(Box::new(
                    self.detached_response_egress(
                        response,
                        request_method,
                        request_start,
                        completion,
                    )
                    .synthesized()
                    .with_failure(Some(failure)),
                ))
            }
        }
    }

    fn detached_response_egress(
        &self,
        response: Response,
        request_method: Method,
        request_start: MonotonicInstant,
        completion: ResponseEgressCompletion,
    ) -> ResponseEgressEnvelope {
        ResponseEgressEnvelope::detached(
            response,
            request_start,
            request_method,
            completion,
            self.monotonic_clock(),
        )
        .with_synthesized_response_headers(self.synthesized_response_headers.clone())
    }

    /// Dispatches a request whose native body was wrapped after admission.
    ///
    #[inline]
    pub async fn dispatch_admitted(
        &self,
        prepared: PreparedIngress,
        request: Request,
    ) -> ResponseEgressEnvelope {
        self.dispatch_admitted_with_framework_error_detail(
            prepared,
            request,
            FrameworkErrorDetail::Default,
        )
        .await
    }

    /// Dispatches with adapter-owned Geo and client facts, independent of public request extensions.
    ///
    /// Pre-dispatch hooks, middleware and handlers read the snapshot through
    /// [`RequestContext::client_info`](crate::context::RequestContext::client_info).
    #[doc(hidden)]
    #[inline]
    pub async fn dispatch_admitted_with_client_info(
        &self,
        prepared: PreparedIngress,
        request: Request,
        detail: FrameworkErrorDetail,
        geo: GeoOutcome,
        client_info: ClientInfo,
    ) -> ResponseEgressEnvelope {
        self.dispatch_admitted_with_request_facts(prepared, request, detail, geo, Some(client_info))
            .await
    }

    /// Dispatches with the requested framework error detail, preserving custom renderers.
    #[doc(hidden)]
    #[inline]
    pub async fn dispatch_admitted_with_framework_error_detail(
        &self,
        prepared: PreparedIngress,
        request: Request,
        detail: FrameworkErrorDetail,
    ) -> ResponseEgressEnvelope {
        self.dispatch_admitted_with_geo(prepared, request, detail, GeoOutcome::NoSelection)
            .await
    }

    /// Dispatches with an adapter-owned outcome, independent of public request extensions.
    #[doc(hidden)]
    #[inline]
    pub async fn dispatch_admitted_with_geo(
        &self,
        prepared: PreparedIngress,
        request: Request,
        detail: FrameworkErrorDetail,
        geo: GeoOutcome,
    ) -> ResponseEgressEnvelope {
        self.dispatch_admitted_with_request_facts(prepared, request, detail, geo, None)
            .await
    }

    async fn dispatch_admitted_with_request_facts(
        &self,
        prepared: PreparedIngress,
        mut request: Request,
        detail: FrameworkErrorDetail,
        geo: GeoOutcome,
        client_info: Option<ClientInfo>,
    ) -> ResponseEgressEnvelope {
        if let Some(client) = request.extensions_mut().get_mut::<HttpClient>() {
            client.attach_client_identity_policy(&self.client_identity_policy);
        }
        let request_method = request.method().clone();
        let request_start = prepared.request_start();
        let route = prepared.route_metadata().cloned();
        let (resolved, admitted, completion) = prepared.into_parts();
        let error_geo = geo.clone();
        let (result, route_error, mut failure) = self
            .router
            .dispatch_resolved_outcome(
                resolved,
                request,
                admitted.with_geo(geo).with_client_info(client_info),
                detail,
            )
            .await
            .into_parts();
        let synthesized = result.is_err() && route.is_none();
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                failure = Some(if route_error.is_some() {
                    ResponseEgressFailureClassification::routing(error.kind())
                } else {
                    ResponseEgressFailureClassification::error(error.kind())
                });
                let fixed = if detail == FrameworkErrorDetail::CategoryOnly {
                    match route_error {
                        Some(RouteErrorKind::NotFound) => Some("route not found"),
                        Some(RouteErrorKind::MethodNotAllowed) => Some("method not allowed"),
                        None => None,
                    }
                } else {
                    None
                };
                let mut response = self.render_error_response_with_message(error, fixed);
                if let Some(finalizer) = &self.admitted_error_response_finalizer {
                    // Keep framework metadata outside the callback, which can replace the response.
                    let status = response.status();
                    let required_headers = response
                        .extensions_mut()
                        .remove::<RequiredErrorResponseHeaders>();
                    let overflow_marker = response
                        .extensions_mut()
                        .remove::<RequestBodyOverflowResponse>();
                    finalizer(&error_geo, &mut response);
                    *response.status_mut() = status;
                    if let Some(headers) = required_headers {
                        headers.clone().apply(response.headers_mut());
                        response.extensions_mut().insert(headers);
                    } else {
                        response
                            .extensions_mut()
                            .remove::<RequiredErrorResponseHeaders>();
                    }
                    if let Some(overflow) = overflow_marker {
                        response.extensions_mut().insert(overflow);
                    } else {
                        response
                            .extensions_mut()
                            .remove::<RequestBodyOverflowResponse>();
                    }
                    suppress_overflow_retry_after(&mut response);
                }
                response
            }
        };
        let envelope = self
            .response_egress_envelope(response, request_method, request_start, route, completion)
            .with_failure(failure);
        if synthesized {
            envelope.synthesized()
        } else {
            envelope
        }
    }

    /// Resolves, admits, and dispatches one normalized inbound request into owned egress.
    ///
    /// Adapters must call this before polling the request body. A response outcome owns its
    /// envelope through the transmission boundary; an aborted outcome produces no HTTP response.
    /// The route selected for admission is consumed during dispatch, so handlers cannot observe a
    /// different route identity.
    ///
    /// # Errors
    /// Returns an error only when admission cannot begin. Handler, routing, body-read, and
    /// post-admission conversion errors are converted with the app's error-response renderer.
    #[inline]
    pub async fn dispatch_ingress(
        &self,
        request: Request,
        request_start: MonotonicInstant,
        head_accounting: IngressHeadAccounting,
        framing: IngressFraming,
    ) -> Result<IngressDispatchOutcome, EdgeError> {
        let head_parts = IngressHeadParts::from_request(&request, head_accounting, framing);
        if let Err(error) = head_parts.validate_normalized(self.ingress_head_limits) {
            return Ok(self.detached_ingress_error_egress(
                error,
                request.method().clone(),
                request_start,
            ));
        }
        match self.begin_ingress(head_parts, request_start)? {
            IngressBeginOutcome::Admitted(prepared) => Ok(IngressDispatchOutcome::Response(
                Box::new(self.dispatch_admitted(prepared, request).await),
            )),
            IngressBeginOutcome::Refused(response) => {
                Ok(IngressDispatchOutcome::Response(Box::new(response)))
            }
            IngressBeginOutcome::Aborted => Ok(IngressDispatchOutcome::Aborted),
        }
    }

    /// Assembles an application from routes and state built by the caller.
    ///
    /// Applies the same name, configuration and platform check as [`App::build`], exactly once,
    /// without invoking `A::routes`. Finish asynchronous/provider-specific state loading first.
    /// Only a completely configured application is returned or eligible for retention.
    ///
    /// # Errors
    /// Returns the original configuration error, or an internal error if successful configuration
    /// replaces the selected platform metadata.
    #[inline]
    pub fn from_router<A>(
        router: RouterService,
        platform: PlatformMetadata,
    ) -> Result<Self, EdgeError>
    where
        A: Hooks,
    {
        let mut app = Self::with_name_and_platform(router, A::name(), platform);
        app.client_identity_policy = Arc::new(ClientIdentityPolicy::from_baked(A::manifest()));
        A::configure(&mut app)?;
        if app.platform() != platform {
            return Err(EdgeError::internal(anyhow::anyhow!(
                "application configuration changed adapter-selected platform metadata"
            )));
        }
        app.attach_router_client_policy();
        app.record_store_requirements_sealed = true;
        Ok(app)
    }

    #[must_use]
    #[inline]
    pub fn ingress_head_limits(&self) -> IngressHeadLimits {
        self.ingress_head_limits
    }

    /// Registers typed handler state during startup, before ingress admission or serving.
    ///
    /// Same-type insertion replaces previous state for this App only. Shared routers
    /// fork on write, preserving routes and peer Apps. Previously resolved or admitted
    /// dispatch tokens are invalid for this App after insertion. This is not live reload.
    ///
    /// If the manifest declares client identities, a router-state [`HttpClient`] without an
    /// explicit policy receives this App's [`ClientIdentityPolicy`].
    #[inline]
    pub fn insert_state<T>(&mut self, value: T)
    where
        T: Clone + Send + Sync + 'static,
    {
        self.router.insert_state(value);
        self.attach_router_client_policy();
    }

    /// Consume the app and return the contained router service.
    #[must_use]
    #[inline]
    pub fn into_router(self) -> RouterService {
        self.router
    }

    /// Returns the application clock used to stamp and enforce admitted ingress lifetimes.
    #[must_use]
    #[inline]
    pub fn monotonic_clock(&self) -> MonotonicClock {
        self.monotonic_clock.clone()
    }

    /// Captures one instant from the application clock.
    #[must_use]
    #[inline]
    pub fn monotonic_now(&self) -> MonotonicInstant {
        self.monotonic_clock.now()
    }

    /// Name assigned to the application.
    #[must_use]
    #[inline]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Create a new application wrapper from the supplied router service.
    #[must_use]
    #[inline]
    pub fn new(router: RouterService) -> Self {
        Self::with_name(router, DEFAULT_APP_NAME)
    }

    /// Target properties installed before application configuration.
    #[must_use]
    #[inline]
    pub const fn platform(&self) -> PlatformMetadata {
        self.platform
    }

    /// Captures application-authenticated facts before a managed host strips forwarding fields.
    ///
    /// The host must structurally validate the original head first and may remove adapter-owned
    /// credentials and assertions before calling this method. The router's
    /// [`crate::router::RouterBuilder::received_head_preparer`] can retain facts but cannot mutate
    /// headers, poll a body, choose a route or return a response at this stage.
    #[inline]
    pub fn prepare_received_head(&self, headers: &HeaderMap, extensions: &mut Extensions) {
        self.router.prepare_received_head(headers, extensions);
    }

    /// Borrow immutable requirements for store preparation and ready-handle validation.
    #[must_use]
    #[inline]
    pub fn record_store_requirements(&self) -> &RecordStoreRequirements {
        &self.record_store_requirements
    }

    fn render_error_response(&self, error: EdgeError) -> Response {
        self.render_error_response_with_message(error, None)
    }

    fn render_error_response_with_message(
        &self,
        error: EdgeError,
        fixed: Option<&'static str>,
    ) -> Response {
        let status = error.status();
        let overflow_origin = error.request_body_overflow_origin();
        let required_headers = match error.required_response_headers() {
            Ok(headers) => headers,
            Err(header_error) => return render_default_error_response(header_error),
        };
        let mut response = match &self.error_response_renderer {
            ErrorResponseRenderer::Default => {
                render_default_error_response_with_message(error, fixed)
            }
            ErrorResponseRenderer::Custom(renderer) => renderer(error),
        };
        *response.status_mut() = status;
        response.headers_mut().extend(required_headers.clone());
        response
            .extensions_mut()
            .insert(RequiredErrorResponseHeaders::new(required_headers));
        response
            .extensions_mut()
            .remove::<RequestBodyOverflowResponse>();
        if let Some(origin) = overflow_origin {
            mark_body_overflow_response(&mut response, origin);
        }
        suppress_overflow_retry_after(&mut response);
        response
    }

    /// Declare a record layout once during configuration, before provider preparation.
    /// Declarations cannot be replaced or added after hook-based construction finishes.
    /// Low-level constructors leave configuration open until the caller prepares stores.
    ///
    /// # Errors
    /// Rejects duplicate/empty logical IDs, invalid layouts or post-configuration changes.
    #[inline]
    pub fn require_record_store<Id, KeyLayout>(
        &mut self,
        id: Id,
        layout: KeyLayout,
    ) -> Result<(), KvError>
    where
        Id: Into<String>,
        KeyLayout: RecordKeyLayout + 'static,
    {
        if self.record_store_requirements_sealed {
            return Err(KvError::Validation(
                "record store declarations are already sealed".to_owned(),
            ));
        }
        let logical_id = id.into();
        if logical_id.is_empty() || self.record_store_requirements.contains_key(&logical_id) {
            return Err(KvError::Validation(
                "record store ID is empty or already declared".to_owned(),
            ));
        }
        let declaration = RecordLayout::new(layout)?;
        self.record_store_requirements
            .insert(logical_id, declaration);
        Ok(())
    }

    fn response_egress_envelope(
        &self,
        response: Response,
        request_method: Method,
        request_start: MonotonicInstant,
        route: Option<RouteMetadata>,
        completion: ResponseEgressCompletion,
    ) -> ResponseEgressEnvelope {
        ResponseEgressEnvelope::new(
            response,
            ResponseEgressRequestMetadata::new(request_method, request_start, route),
            completion,
            self.response_egress_policy(),
            self.response_egress_observer(),
            self.monotonic_clock(),
        )
        .with_synthesized_response_headers(self.synthesized_response_headers.clone())
    }

    /// Returns an owned handle to the configured terminal response-egress observer.
    #[must_use]
    #[inline]
    pub fn response_egress_observer(&self) -> ResponseEgressObserverHandle {
        self.response_egress_observer.clone()
    }

    /// Returns an owned handle to the configured synchronous response-egress policy callback.
    #[must_use]
    #[inline]
    pub fn response_egress_policy(&self) -> ResponseEgressPolicyCallback {
        Arc::clone(&self.response_egress_policy)
    }

    /// Access the underlying router service.
    #[must_use]
    #[inline]
    pub fn router(&self) -> &RouterService {
        &self.router
    }

    /// Installs a synchronous finalizer for rendered admitted dispatch errors only.
    ///
    /// The callback runs exactly once after the configured error renderer, with the same
    /// immutable geographic outcome supplied to the admitted request context. It does not
    /// resolve geography again. Use middleware to finalize successful dispatch responses,
    /// including application-returned error statuses. Errors an adapter raises after admission
    /// but before routing (opening the request body, record-store requirement validation, and
    /// Axum outbound transport initialization) bypass this hook even when Geo was already
    /// resolved, as do detached and pre-admission errors.
    ///
    /// `EdgeZero` preserves failure classification and reapplies the rendered status and
    /// mandatory protocol headers after the callback. With no finalizer, behavior is unchanged.
    #[inline]
    pub fn set_admitted_error_response_finalizer<Finalizer>(&mut self, finalizer: Finalizer)
    where
        Finalizer: Fn(&GeoOutcome, &mut Response) + Send + Sync + 'static,
    {
        self.admitted_error_response_finalizer = Some(Arc::new(finalizer));
    }

    /// Installs validated typed-config extraction limits.
    ///
    /// # Errors
    /// Returns an internal startup-policy error when limits are zero, inconsistent, or unbounded.
    #[inline]
    pub fn set_config_extraction_limits(
        &mut self,
        limits: ConfigExtractionLimits,
    ) -> Result<(), EdgeError> {
        self.config_extraction_limits = limits.validate()?;
        Ok(())
    }

    /// Installs the synchronous decision factory for detached normalized-ingress errors.
    #[inline]
    pub fn set_detached_response_egress_decision_factory<Factory>(&mut self, factory: Factory)
    where
        Factory: for<'head> Fn(&DetachedResponseEgressHead<'head>) -> DetachedResponseEgressDecision
            + Send
            + Sync
            + 'static,
    {
        self.detached_response_egress_decision_factory = Arc::new(factory);
    }

    /// Installs the synchronous renderer for app-owned framework and handler errors.
    ///
    /// The renderer is called exactly once for admitted dispatch errors and detached normalized
    /// ingress errors. Applications that require a bounded wire format should return a fixed-size
    /// response here. `EdgeZero` reapplies the error status and mandatory protocol headers after the
    /// callback. Application-built admission refusals bypass this hook. Adapter-built egress
    /// fallbacks also bypass it: fallback construction never executes application code.
    #[inline]
    pub fn set_error_response_renderer<Renderer>(&mut self, renderer: Renderer)
    where
        Renderer: Fn(EdgeError) -> Response + Send + Sync + 'static,
    {
        self.error_response_renderer = ErrorResponseRenderer::Custom(Arc::new(renderer));
    }

    /// Installs the synchronous body-blind ingress admission callback.
    #[inline]
    pub fn set_ingress_admission_policy<Policy>(&mut self, policy: Policy)
    where
        Policy: Fn(&IngressHead) -> AdmissionDecision + Send + Sync + 'static,
    {
        self.ingress_policy = Arc::new(policy);
    }

    /// Installs already-validated finite request-head limits.
    #[inline]
    pub fn set_ingress_head_limits(&mut self, limits: IngressHeadLimits) {
        self.ingress_head_limits = limits;
    }

    /// Installs the monotonic clock used by subsequent ingress attempts.
    #[inline]
    pub fn set_monotonic_clock(&mut self, clock: MonotonicClock) {
        self.monotonic_clock = clock;
    }

    /// Update the application name.
    #[inline]
    pub fn set_name<S>(&mut self, name: S)
    where
        S: Into<String>,
    {
        self.name = name.into();
    }

    /// Installs the terminal response-egress observer used by adapter conversion attempts.
    #[inline]
    pub fn set_response_egress_observer<Observer>(&mut self, observer: Observer)
    where
        Observer: ResponseEgressObserver,
    {
        self.response_egress_observer = ResponseEgressObserverHandle::new(observer);
    }

    /// Installs the synchronous body-blind response-egress policy callback.
    #[inline]
    pub fn set_response_egress_policy<Policy>(&mut self, policy: Policy)
    where
        Policy: for<'head> Fn(&ResponseEgressHead<'head>, MonotonicInstant) -> ResponseEgressPolicy
            + Send
            + Sync
            + 'static,
    {
        self.response_egress_policy = Arc::new(policy);
    }

    /// Installs routes and router state assembled during exclusive application startup.
    ///
    /// This replaces router-owned state, middleware and received-head preparation.
    /// Application metadata, clocks and admission/egress policies remain unchanged.
    /// Dispatch tokens from a different router are rejected. This is not live reload;
    /// finish initialization before sharing the App with a listener.
    ///
    /// If the manifest declares client identities, a router-state [`HttpClient`] without an
    /// explicit policy receives this App's [`ClientIdentityPolicy`].
    #[inline]
    pub fn set_router(&mut self, router: RouterService) {
        self.router = router;
        self.attach_router_client_policy();
    }

    /// Validates and installs fields for framework-generated errors and adapter fallbacks.
    ///
    /// Routed responses, admission refusals and assembly failures are not decorated.
    ///
    /// # Errors
    /// Returns a typed construction error without replacing the previous valid set.
    #[inline]
    pub fn set_synthesized_response_headers(
        &mut self,
        headers: HeaderMap,
    ) -> Result<(), SynthesizedResponseHeadersError> {
        self.synthesized_response_headers = SynthesizedResponseHeaders::new(headers)?;
        Ok(())
    }

    /// Borrows the registered state of exactly this type from the router's shared registry.
    ///
    /// Configuration, entrypoints and [`crate::extractor::State`] use this same source.
    /// Register shared values as `Arc<T>` and retrieve that exact type; no state is rebuilt here.
    #[must_use]
    #[inline]
    pub fn state<T>(&self) -> Option<&T>
    where
        T: Send + Sync + 'static,
    {
        self.router.state::<T>()
    }

    /// Construct a low-level application without invoking hooks.
    /// Use [`App::from_router`] to apply application configuration to a supplied router.
    #[inline]
    pub fn with_name<S>(router: RouterService, name: S) -> Self
    where
        S: Into<String>,
    {
        Self::with_name_and_platform(router, name, PlatformMetadata::default())
    }

    /// Construct a low-level application with name/metadata but without invoking hooks.
    /// Use [`App::from_router`] for fully configured manual application assembly.
    #[must_use]
    #[inline]
    pub fn with_name_and_platform<S>(
        router: RouterService,
        name: S,
        platform: PlatformMetadata,
    ) -> Self
    where
        S: Into<String>,
    {
        Self {
            admitted_error_response_finalizer: None,
            client_identity_policy: Arc::new(ClientIdentityPolicy::default()),
            config_extraction_limits: ConfigExtractionLimits::default(),
            detached_response_egress_decision_factory: Arc::new(|head| {
                DetachedResponseEgressDecision::Send {
                    completion: ResponseEgressCompletion::empty(),
                    deadline: head.write_deadline_after(DEFAULT_RESPONSE_WRITE_BUDGET),
                }
            }),
            error_response_renderer: ErrorResponseRenderer::Default,
            ingress_head_limits: IngressHeadLimits::default(),
            ingress_policy: default_admission_policy(),
            monotonic_clock: MonotonicClock::default(),
            name: name.into(),
            platform,
            record_store_requirements: RecordStoreRequirements::new(),
            record_store_requirements_sealed: false,
            response_egress_observer: ResponseEgressObserverHandle::default(),
            response_egress_policy: Arc::new(default_response_egress_policy),
            router,
            synthesized_response_headers: SynthesizedResponseHeaders::default(),
        }
    }
}

/// Compile-time metadata for one logical store kind, baked by the `app!` macro.
///
/// Carries only the portable facts declared in `[stores.<kind>]`: the logical
/// store ids and the resolved default. A deployment adapter binds platform
/// resources to these logical aliases.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StoreMetadata {
    /// Resolved default logical store id.
    pub default: &'static str,
    /// All declared logical store ids (non-empty).
    pub ids: &'static [&'static str],
}

/// Portable store config baked into the `App` by the `app!` macro.
///
/// A `Hooks` implementation built without the macro leaves every field `None`,
/// so a downstream binary compiles and runs with no `edgezero.toml` present.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StoresMetadata {
    /// `[stores.config]` declaration, if present.
    pub config: Option<StoreMetadata>,
    /// `[stores.kv]` declaration, if present.
    pub kv: Option<StoreMetadata>,
    /// `[stores.secrets]` declaration, if present.
    pub secrets: Option<StoreMetadata>,
}

/// Trait implemented by application hook adapters.
pub trait Hooks {
    /// Allow implementations to mutate the freshly constructed application before use.
    /// The default implementation performs no changes.
    /// Successful configuration must preserve the adapter-selected [`PlatformMetadata`].
    /// [`App::build`] rejects changed metadata rather than silently restoring it.
    ///
    /// # Errors
    /// Returns a typed startup-policy error when configuration cannot be completed.
    #[inline]
    fn configure(_app: &mut App) -> Result<(), EdgeError> {
        Ok(())
    }

    /// Logging settings for one adapter, baked from the application manifest.
    ///
    /// Macro-generated applications override this with the matching
    /// `[adapters.<name>.logging]` or `[logging.<name>]` configuration. A
    /// handwritten implementation receives the portable defaults unless it
    /// delegates to [`crate::logging_config!`]:
    ///
    /// ```ignore
    /// fn logging_for(adapter: &str) -> edgezero_core::manifest::ResolvedLoggingConfig {
    ///     edgezero_core::logging_config!("edgezero.toml", adapter)
    /// }
    /// ```
    ///
    /// The helper supplies compile-time metadata only; logger initialization,
    /// ownership, filters and runtime overrides are unchanged.
    #[must_use]
    #[inline]
    fn logging_for(_adapter: &str) -> ResolvedLoggingConfig {
        ResolvedLoggingConfig::default()
    }

    /// Parsed and finalized manifest contract baked by `app!`.
    ///
    /// The default is deliberately uncached: every macro-generated application
    /// supplies its own per-implementation cache.
    #[must_use]
    #[inline]
    fn manifest() -> BakedManifest {
        BakedManifest::Absent
    }

    /// Raw manifest JSON baked at compile time by `app!`.
    #[must_use]
    #[inline]
    fn manifest_json() -> Option<&'static str> {
        None
    }

    /// Display name for the application. Defaults to `"EdgeZero App"`.
    #[must_use]
    #[inline]
    fn name() -> &'static str {
        App::default_name()
    }

    /// When `true`, an adapter's entrypoint skips its own logger initialization
    /// and must not reconfigure the application's backend or facade maximum.
    /// Default `false`.
    ///
    /// The application must install its `log` backend before the adapter
    /// entrypoint and apply configured levels to both backend filters and the
    /// facade maximum. [`crate::logging::resolve_logging_level`] resolves the
    /// runtime level without mutating logging state. Startup diagnostics use
    /// [`crate::logging::BOOT_LOG_TARGET`]; preserving those warnings requires
    /// a separate backend target filter and a facade maximum that admits them.
    /// Setting only `log::set_max_level` cannot restore backend-filtered records.
    #[must_use]
    #[inline]
    fn owns_logging() -> bool {
        false
    }

    /// Build routes and their application-owned state.
    ///
    /// # Errors
    /// Returns the original state/route assembly error. [`App::build`] skips configuration and
    /// returns no application on failure; callers must not retain an error-response router.
    fn routes() -> Result<RouterService, EdgeError>;

    /// Portable store metadata for the application.
    ///
    /// Macro-generated apps derive this from `[stores.*]` in `edgezero.toml`.
    /// The default is empty, so an `App` built without the `app!` macro — and a
    /// downstream binary built without an `edgezero.toml` — still compiles.
    #[must_use]
    #[inline]
    fn stores() -> StoresMetadata {
        StoresMetadata::default()
    }
}

fn render_default_error_response(error: EdgeError) -> Response {
    render_default_error_response_with_message(error, None)
}

fn render_default_error_response_with_message(
    error: EdgeError,
    fixed: Option<&'static str>,
) -> Response {
    match error.into_response_with_message(fixed) {
        Ok(response) => response,
        Err(_render_error) => {
            let _logged =
                catch_unwind(|| log::error!("failed to render typed ingress error response"));
            // Keep the last-resort response independent of JSON serialization.
            let mut response = Response::new(Body::from(
                r#"{"error":{"kind":"internal","message":"internal server error","status":500}}"#,
            ));
            *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            response
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            response
        }
    }
}

#[cfg(test)]
mod tests {
    mod extraction_detail {
        use super::*;
        use crate::extractor::{
            Form, Json, Path, Query, ValidatedForm, ValidatedFormWithin, ValidatedJson,
            ValidatedJsonWithin, ValidatedPath, ValidatedQuery,
        };
        use serde::Deserialize;
        use serde_json::json;
        use std::num::NonZeroUsize;
        use validator::Validate;

        macro_rules! extraction_action {
            ($name:ident, $input:ty) => {
                #[crate::action]
                async fn $name(_: $input) -> &'static str {
                    "ok"
                }
            };
        }

        const SENTINEL: &str = "private-sentinel";

        #[derive(Deserialize)]
        enum Choice {
            Allowed,
        }

        #[derive(Deserialize)]
        struct ParseInput {
            #[serde(rename = "value")]
            _value: Choice,
        }

        #[derive(Deserialize, Validate)]
        struct ValidateInput {
            #[validate(length(max = 3_u64))]
            value: String,
        }

        extraction_action!(parse_path, Path<ParseInput>);
        extraction_action!(parse_query, Query<ParseInput>);
        extraction_action!(parse_form, Form<ParseInput>);
        extraction_action!(parse_json, Json<ParseInput>);
        extraction_action!(validate_path, ValidatedPath<ValidateInput>);
        extraction_action!(validate_query, ValidatedQuery<ValidateInput>);
        extraction_action!(validate_form, ValidatedForm<ValidateInput>);
        extraction_action!(validate_form_within, ValidatedFormWithin<ValidateInput, 32>);
        extraction_action!(validate_json, ValidatedJson<ValidateInput>);
        extraction_action!(validate_json_within, ValidatedJsonWithin<ValidateInput, 32>);

        #[crate::action]
        async fn application_validation_error() -> Result<&'static str, EdgeError> {
            Err(EdgeError::validation(SENTINEL))
        }

        fn extraction_app() -> App {
            App::new(
                RouterService::builder()
                    .post("/parse-path/{value}", parse_path)
                    .post("/parse-query", parse_query)
                    .post("/parse-form", parse_form)
                    .post("/parse-json", parse_json)
                    .post("/validate-path/{value}", validate_path)
                    .post("/validate-query", validate_query)
                    .post("/validate-form", validate_form)
                    .post("/validate-form-within", validate_form_within)
                    .post("/validate-json", validate_json)
                    .post("/validate-json-within", validate_json_within)
                    .post("/application-error", application_validation_error)
                    .build(),
            )
        }

        async fn dispatch(
            app: &App,
            detail: FrameworkErrorDetail,
            path: &str,
            body: Body,
        ) -> Response {
            let request = request_builder()
                .method(Method::POST)
                .uri(path)
                .header("content-type", "application/json")
                .body(body)
                .expect("request");
            let envelope = managed_dispatch_request(app, request, detail).await;
            complete_dispatch(IngressDispatchOutcome::Response(Box::new(envelope)))
        }

        #[tokio::test]
        async fn managed_extractor_errors_discard_input_before_rendering() {
            let app = extraction_app();
            let mut custom = extraction_app();
            let seen = Arc::new(Mutex::new(None));
            let renderer_seen = Arc::clone(&seen);
            custom.set_error_response_renderer(move |error| {
                *renderer_seen.lock().expect("seen") = Some(error.message());
                let mut response = Response::new(Body::from("application-owned"));
                response
                    .headers_mut()
                    .insert("x-renderer", HeaderValue::from_static("custom"));
                response
            });

            let form = format!("value={SENTINEL}");
            let json = json!({"value": SENTINEL}).to_string();
            let parse_failures = [
                (
                    "/parse-path/private-sentinel",
                    "",
                    "invalid path parameters",
                ),
                (
                    "/parse-query?value=private-sentinel",
                    "",
                    "invalid query string",
                ),
                ("/parse-form", form.as_str(), "invalid form payload"),
            ]
            .map(|(path, body, fixed)| (path, body, StatusCode::BAD_REQUEST, fixed));
            let validation_failures = [
                ("/validate-path/private-sentinel", ""),
                ("/validate-query?value=private-sentinel", ""),
                ("/validate-form", form.as_str()),
                ("/validate-form-within", form.as_str()),
                ("/validate-json", json.as_str()),
                ("/validate-json-within", json.as_str()),
            ]
            .map(|(path, body)| {
                (
                    path,
                    body,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "validation failed",
                )
            });
            for detail in [
                FrameworkErrorDetail::CategoryOnly,
                FrameworkErrorDetail::Default,
            ] {
                for (path, body, status, fixed) in parse_failures
                    .into_iter()
                    .chain(validation_failures)
                    .chain([(
                        "/application-error",
                        "",
                        StatusCode::UNPROCESSABLE_ENTITY,
                        SENTINEL,
                    )])
                {
                    let response =
                        dispatch(&custom, detail, path, Body::from(body.to_owned())).await;
                    assert_eq!(response.status(), status, "{path}");
                    assert_eq!(response.headers()["x-renderer"], "custom");
                    assert_eq!(
                        response.body().as_bytes().expect("body"),
                        b"application-owned"
                    );
                    let renderer_input = seen.lock().expect("seen").take().expect("rendered error");

                    let default_response =
                        dispatch(&app, detail, path, Body::from(body.to_owned())).await;
                    assert_eq!(default_response.status(), status, "{path}");
                    for message in [renderer_input, error_message(&default_response)] {
                        if detail == FrameworkErrorDetail::CategoryOnly
                            || path == "/application-error"
                        {
                            assert_eq!(message, fixed, "{path}");
                        } else if status == StatusCode::UNPROCESSABLE_ENTITY {
                            assert_eq!(message, "value: failed `length` validation", "{path}");
                        } else {
                            assert!(message.contains(SENTINEL), "{path}: {message}");
                        }
                    }
                }
            }
        }

        fn error_message(response: &Response) -> String {
            let payload: serde_json::Value =
                serde_json::from_slice(response.body().as_bytes().expect("body")).expect("json");
            payload["error"]["message"]
                .as_str()
                .expect("message")
                .to_owned()
        }

        #[tokio::test]
        async fn managed_detail_keeps_body_caps_and_json_parse_policy() {
            let app = extraction_app();
            let json = json!({"value": SENTINEL}).to_string();
            for detail in [
                FrameworkErrorDetail::Default,
                FrameworkErrorDetail::CategoryOnly,
            ] {
                for buffered in [false, true] {
                    let raw_body = Body::from(json.clone());
                    let body = if buffered {
                        raw_body.with_buffered_json_policy(
                            NonZeroUsize::new(32).expect("nonzero"),
                            true,
                        )
                    } else {
                        raw_body
                    };
                    let response = dispatch(&app, detail, "/parse-json", body).await;
                    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
                    let message = error_message(&response);
                    if buffered {
                        assert_eq!(message, "invalid JSON payload");
                    } else {
                        assert!(message.contains(SENTINEL), "{message}");
                    }
                }

                for (path, body) in [
                    ("/validate-form-within", Body::from("x".repeat(33))),
                    ("/validate-json-within", Body::from("x".repeat(33))),
                    (
                        "/parse-json",
                        Body::from(json.clone()).with_buffered_json_policy(
                            NonZeroUsize::new(8).expect("nonzero"),
                            true,
                        ),
                    ),
                ] {
                    let response = dispatch(&app, detail, path, body).await;
                    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE, "{path}");
                }
            }
        }
    }

    use crate::response::IntoResponse as _;
    use crate::response_egress_framing::ResponseEgressFramingMode;
    use crate::response_egress_framing::prepare_response_egress;
    use std::num::NonZeroU32;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll};
    use std::time::Duration;
    use std::{future::Future as _, str};

    use super::*;
    use crate::body::Body;
    use crate::config_store::ConfigExtractionLimits;
    use crate::context::RequestContext;
    use crate::error::{EdgeError, StoreExtractionReason};
    use crate::geo::{GeoInput, GeoProvider, GeoResolution};
    use crate::http::{
        HeaderMap, HeaderValue, Method, StatusCode, Version, request_builder, response_builder,
    };
    use crate::ingress::{
        BufferedIngressResponse, IngressBeginOutcome, IngressDispatchOutcome, IngressFraming,
        IngressGrant, IngressHeadAccounting, IngressHeadParts,
    };
    use crate::manifest::{BakedManifest, LogLevel};
    use crate::middleware::{Middleware, Next};
    use crate::platform::{
        HostIngressMemoryAccounting, InboundRequestPopulationBound, MemoryCeiling,
        MemoryCeilingScope, PlatformFact, PlatformMetadata, PlatformResourceSource,
        PlatformUnknownReason,
    };
    use crate::response_egress::{
        DEFAULT_RESPONSE_WRITE_BUDGET, DetachedResponseEgressDecision, ResponseEgressAttempt,
        ResponseEgressHead, ResponseEgressObserver, ResponseEgressOutcome, ResponseEgressPolicy,
        ResponseEgressReport,
    };
    use crate::router::{RouteMetadata, RouteResolution};
    use crate::time::{DEADLINE_FAR_FUTURE, Deadline, MonotonicClock, MonotonicInstant};
    use async_trait::async_trait;
    use bytes::Bytes;
    use futures::StreamExt as _;
    use futures::stream::{iter, poll_fn};
    use futures::task::noop_waker_ref;
    use tower_service::Service as _;

    struct DefaultHooks;

    struct FailingHooks;

    struct MemoryAwareHooks;

    struct ReplacingHooks;

    struct ReplacingFailingHooks;

    struct MemoryPreservingReplacingHooks;

    struct TestHooks;

    struct CountingMiddleware(Arc<AtomicUsize>);

    struct GrantDropProbe(Arc<AtomicUsize>);

    struct CountingGeoProvider(GeoResolution, Arc<AtomicUsize>);

    impl GeoProvider for CountingGeoProvider {
        fn resolve(&self, _input: &GeoInput) -> GeoResolution {
            self.1.fetch_add(1, Ordering::SeqCst);
            self.0.clone()
        }
    }

    #[derive(Clone)]
    struct AppEgressObserver(Arc<Mutex<Vec<ResponseEgressReport>>>);

    impl ResponseEgressObserver for AppEgressObserver {
        fn complete(&self, report: &ResponseEgressReport) {
            self.0.lock().expect("reports lock").push(report.clone());
        }
    }

    #[async_trait(?Send)]
    impl Middleware for CountingMiddleware {
        async fn handle(&self, ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            next.run(ctx).await
        }
    }

    impl Drop for GrantDropProbe {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "test stub — only `routes` is overridden; every other Hooks method intentionally uses its trait default"
    )]
    impl Hooks for DefaultHooks {
        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }

        fn stores() -> StoresMetadata {
            StoresMetadata::default()
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "test stub exercises only fallible application configuration"
    )]
    impl Hooks for FailingHooks {
        fn configure(_app: &mut App) -> Result<(), EdgeError> {
            Err(EdgeError::service_unavailable("configuration unavailable"))
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "test stub exercises platform metadata visibility during configuration"
    )]
    impl Hooks for MemoryAwareHooks {
        fn configure(app: &mut App) -> Result<(), EdgeError> {
            let expected = PlatformFact::known(
                MemoryCeiling::new(128_000_000, MemoryCeilingScope::PerInstance, None),
                PlatformResourceSource::PlatformLimit {
                    provider: "test-platform",
                },
            );
            if app.platform().memory_ceiling() == expected {
                Ok(())
            } else {
                Err(EdgeError::service_unavailable(
                    "platform metadata unavailable during configuration",
                ))
            }
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "test stub exercises replacement of adapter-selected metadata"
    )]
    impl Hooks for ReplacingHooks {
        fn configure(app: &mut App) -> Result<(), EdgeError> {
            *app = App::new(Self::routes()?);
            Ok(())
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "test stub exercises error precedence after replacing the application"
    )]
    impl Hooks for ReplacingFailingHooks {
        fn configure(app: &mut App) -> Result<(), EdgeError> {
            *app = App::new(Self::routes()?);
            Err(EdgeError::service_unavailable(
                "replacement configuration failed",
            ))
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "test stub changes a platform fact other than the memory ceiling"
    )]
    impl Hooks for MemoryPreservingReplacingHooks {
        fn configure(app: &mut App) -> Result<(), EdgeError> {
            let platform = app.platform();
            let changed = PlatformMetadata::new(
                platform.memory_ceiling(),
                PlatformFact::unknown(PlatformUnknownReason::OperatorConfigured),
                platform.host_ingress_memory_accounting(),
            );
            *app = App::build::<DefaultHooks>(changed)?;
            Ok(())
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "test stub — `build_app` intentionally uses the trait default; other methods are overridden for test coverage"
    )]
    impl Hooks for TestHooks {
        fn configure(app: &mut App) -> Result<(), EdgeError> {
            app.set_name("configured");
            Ok(())
        }

        fn name() -> &'static str {
            "hooks-name"
        }

        fn routes() -> Result<RouterService, EdgeError> {
            async fn handler(_ctx: RequestContext) -> Result<String, EdgeError> {
                Ok("ok".to_owned())
            }

            Ok(RouterService::builder().get("/test", handler).build())
        }

        fn stores() -> StoresMetadata {
            StoresMetadata {
                config: Some(StoreMetadata {
                    default: "app_config",
                    ids: &["app_config"],
                }),
                kv: Some(StoreMetadata {
                    default: "sessions",
                    ids: &["sessions", "cache"],
                }),
                secrets: None,
            }
        }
    }

    fn assert_buffered_terminal_response(
        response: &Response,
        status: StatusCode,
        marker: &str,
        body: &[u8],
    ) {
        assert_eq!(response.status(), status);
        assert_eq!(
            response
                .headers()
                .get("x-fallback-terminal")
                .expect("terminal marker"),
            marker
        );
        assert_eq!(response.body().as_bytes().expect("buffered body"), body);
    }

    fn assert_no_fallback_dispatch(handler_calls: &AtomicUsize, middleware_calls: &AtomicUsize) {
        assert_eq!(handler_calls.load(Ordering::SeqCst), 0);
        assert_eq!(middleware_calls.load(Ordering::SeqCst), 0);
    }

    fn buffered_terminal(
        status: StatusCode,
        marker: &'static str,
        body: &'static [u8],
    ) -> BufferedIngressResponse {
        let mut headers = HeaderMap::new();
        headers.insert("x-fallback-terminal", HeaderValue::from_static(marker));
        BufferedIngressResponse::new(status, headers, Bytes::from_static(body))
    }

    fn configure_fallback_policy(
        app: &mut App,
        drops: &Arc<AtomicUsize>,
        max_body_bytes: usize,
        read_deadline: Deadline,
        on_exceeded: BufferedIngressResponse,
        on_timeout: BufferedIngressResponse,
    ) {
        let grant_drops = Arc::clone(drops);
        app.set_ingress_admission_policy(move |_| AdmissionDecision::ReadBodyBeforeFallback {
            completion: ResponseEgressCompletion::empty(),
            grant: IngressGrant::new(GrantDropProbe(Arc::clone(&grant_drops))),
            max_body_bytes,
            read_deadline,
            on_exceeded: on_exceeded.clone(),
            on_timeout: on_timeout.clone(),
        });
    }

    async fn dispatch_fallback(app: &App, body: Body) -> Response {
        let request = request_builder()
            .method(Method::POST)
            .uri("/known")
            .body(body)
            .expect("request");
        let outcome = app
            .dispatch_ingress(
                request,
                MonotonicInstant::now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .expect("response");
        complete_dispatch(outcome)
    }

    fn complete_envelope(envelope: ResponseEgressEnvelope) -> Response {
        let Ok((prepared, _, mut attempt, clock)) =
            envelope.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
        else {
            panic!("response egress begin");
        };
        assert!(attempt.begin_writing());
        assert!(attempt.complete(clock.now()));
        prepared.into_response()
    }

    fn complete_dispatch(outcome: IngressDispatchOutcome) -> Response {
        let IngressDispatchOutcome::Response(envelope) = outcome else {
            panic!("expected response");
        };
        complete_envelope(*envelope)
    }

    async fn dispatch_request(app: &App, method: Method, target: &str, body: Body) -> Response {
        complete_dispatch(
            app.dispatch_ingress(
                request_builder()
                    .method(method)
                    .uri(target)
                    .body(body)
                    .expect("request"),
                app.monotonic_now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .expect("dispatch"),
        )
    }

    fn counted_completion(calls: &Arc<AtomicUsize>) -> ResponseEgressCompletion {
        let observed_calls = Arc::clone(calls);
        ResponseEgressCompletion::new(move |_report| {
            observed_calls.fetch_add(1, Ordering::SeqCst);
        })
    }

    fn empty_router() -> RouterService {
        RouterService::builder().build()
    }

    fn guarded_fallback_app() -> (App, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let handler_calls = Arc::new(AtomicUsize::new(0));
        let handler_counter = Arc::clone(&handler_calls);
        let middleware_calls = Arc::new(AtomicUsize::new(0));
        let router = RouterService::builder()
            .get("/known", move |_ctx: RequestContext| {
                let call_counter = Arc::clone(&handler_counter);
                async move {
                    call_counter.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, EdgeError>("unexpected")
                }
            })
            .middleware(CountingMiddleware(Arc::clone(&middleware_calls)))
            .build();
        (App::new(router), handler_calls, middleware_calls)
    }

    #[tokio::test]
    async fn assembly_error_egress_preserves_status_redaction_and_clock() {
        let request_start = MonotonicInstant::now();
        let started_at = request_start
            .checked_add(Duration::from_secs(1))
            .expect("egress start");
        let completed_at = started_at
            .checked_add(Duration::from_millis(5))
            .expect("egress end");
        for (error, expected_status, expected_kind, expected_message) in [
            (
                EdgeError::service_unavailable("configuration unavailable"),
                StatusCode::SERVICE_UNAVAILABLE,
                "service_unavailable",
                "configuration unavailable",
            ),
            (
                EdgeError::internal(anyhow::anyhow!("private-token=secret")),
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal server error",
            ),
        ] {
            let now = Arc::new(Mutex::new(started_at));
            let clock_now = Arc::clone(&now);
            let clock = MonotonicClock::new(move || *clock_now.lock().expect("clock lock"));
            let envelope = App::assembly_error_egress(error, Method::GET, request_start, clock);
            let Ok((prepared, policy, mut attempt, egress_clock)) =
                envelope.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
            else {
                panic!("assembly error must enter canonical egress");
            };
            let response = prepared.into_response();
            assert_eq!(response.status(), expected_status);
            assert_eq!(response.headers()["content-type"], "application/json");
            assert_eq!(
                policy.write_deadline.instant(),
                request_start
                    .checked_add(DEFAULT_RESPONSE_WRITE_BUDGET)
                    .unwrap()
            );
            let bytes = response.into_body().into_bytes_bounded(2048).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                body,
                serde_json::json!({"error": {
                    "kind": expected_kind, "message": expected_message,
                    "status": expected_status.as_u16(),
                }})
            );
            assert!(attempt.begin_writing());
            *now.lock().expect("clock lock") = completed_at;
            assert!(attempt.complete(egress_clock.now()));
            let report = attempt.into_terminal_report();
            assert_eq!(report.request_start, request_start);
            assert_eq!(report.elapsed, Duration::from_millis(5));
            assert_eq!(report.outcome, ResponseEgressOutcome::Completed);
            assert!(report.route.is_none());
        }
    }

    #[tokio::test]
    async fn assembly_error_egress_suppresses_head_body_without_an_app() {
        let clock = MonotonicClock::default();
        let envelope = App::assembly_error_egress(
            EdgeError::service_unavailable("configuration unavailable"),
            Method::HEAD,
            clock.now(),
            clock,
        );
        let Ok((prepared, _, mut attempt, egress_clock)) =
            envelope.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
        else {
            panic!("assembly error must enter canonical egress");
        };
        let response = prepared.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            response
                .into_body()
                .into_bytes_bounded(0)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(attempt.begin_writing());
        assert!(attempt.complete(egress_clock.now()));
    }

    #[test]
    fn app_can_be_retained_in_a_shared_owner() {
        fn assert_send_sync<T>()
        where
            T: Send + Sync,
        {
        }
        assert_send_sync::<App>();
    }

    #[tokio::test]
    async fn build_app_invokes_hooks_for_routes_and_configuration() {
        let app = App::build::<TestHooks>(PlatformMetadata::default()).expect("configured app");
        assert_eq!(app.name(), "configured");
        let stores = TestHooks::stores();
        let config = stores.config.expect("config store metadata");
        assert_eq!(config.default, "app_config");
        assert_eq!(config.ids, &["app_config"]);
        let kv = stores.kv.expect("kv store metadata");
        assert_eq!(kv.default, "sessions");
        assert_eq!(kv.ids, &["sessions", "cache"]);
        assert!(stores.secrets.is_none());

        let request = request_builder()
            .method(Method::GET)
            .uri("/test")
            .body(Body::empty())
            .expect("request");

        let response = app.router().clone().call(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_bytes().expect("buffered"), b"ok");
    }

    #[test]
    fn route_assembly_failure_skips_configuration_and_preserves_typed_error() {
        struct RouteFailure;
        static CONFIGURE_CALLS: AtomicUsize = AtomicUsize::new(0);
        #[expect(
            clippy::missing_trait_methods,
            reason = "tests route failure before configure"
        )]
        impl Hooks for RouteFailure {
            fn configure(_app: &mut App) -> Result<(), EdgeError> {
                CONFIGURE_CALLS.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }

            fn routes() -> Result<RouterService, EdgeError> {
                Err(EdgeError::service_unavailable("route state unavailable"))
            }
        }
        let Err(error) = App::build::<RouteFailure>(PlatformMetadata::default()) else {
            panic!("failed route assembly must not produce an app");
        };
        assert!(matches!(&error, EdgeError::ServiceUnavailable { message }
            if message == "route state unavailable"));
        assert_eq!(CONFIGURE_CALLS.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn assembly_errors_preserve_the_original_internal_source() {
        use std::sync::OnceLock;
        static IDENTITY: OnceLock<Arc<SourceIdentity>> = OnceLock::new();
        #[derive(Debug, thiserror::Error)]
        #[error("private assembly source")]
        struct SourceIdentity;
        struct RouteFailure;
        struct ConfigureFailure;

        fn original_error() -> EdgeError {
            EdgeError::internal(Arc::clone(IDENTITY.get().unwrap()))
        }

        #[expect(
            clippy::missing_trait_methods,
            reason = "tests original route error source"
        )]
        impl Hooks for RouteFailure {
            fn routes() -> Result<RouterService, EdgeError> {
                Err(original_error())
            }
        }
        #[expect(
            clippy::missing_trait_methods,
            reason = "tests original configure error source"
        )]
        impl Hooks for ConfigureFailure {
            fn configure(_app: &mut App) -> Result<(), EdgeError> {
                Err(original_error())
            }
            fn routes() -> Result<RouterService, EdgeError> {
                Ok(RouterService::builder().build())
            }
        }

        let identity = Arc::new(SourceIdentity);
        IDENTITY.set(Arc::clone(&identity)).unwrap();
        let platform = PlatformMetadata::default();
        for result in [
            App::build::<RouteFailure>(platform),
            App::build::<ConfigureFailure>(platform),
            App::from_router::<ConfigureFailure>(RouterService::builder().build(), platform),
        ] {
            let Err(error) = result else {
                panic!("assembly must return the original failure");
            };
            let original = error
                .inner()
                .unwrap()
                .downcast_ref::<Arc<SourceIdentity>>()
                .unwrap();
            assert!(Arc::ptr_eq(&identity, original));
        }
    }

    #[tokio::test]
    async fn assembled_state_is_shared_with_configuration_and_canonical_dispatch() {
        use crate::extractor::State;
        struct StateHooks;
        #[expect(
            clippy::missing_trait_methods,
            reason = "tests manual-router assembly and state"
        )]
        impl Hooks for StateHooks {
            fn configure(app: &mut App) -> Result<(), EdgeError> {
                let count = app
                    .state::<Arc<AtomicUsize>>()
                    .ok_or_else(|| EdgeError::service_unavailable("missing registered state"))?;
                count.fetch_add(1, Ordering::SeqCst);
                let target_bytes = *app
                    .state::<u64>()
                    .ok_or_else(|| EdgeError::service_unavailable("missing request limit"))?;
                app.set_ingress_head_limits(
                    IngressHeadLimits::default().with_max_request_target_bytes(target_bytes)?,
                );
                app.set_name("configured from state");
                Ok(())
            }

            fn routes() -> Result<RouterService, EdgeError> {
                Err(EdgeError::service_unavailable("manual router required"))
            }
        }
        #[crate::action]
        async fn state_handler(State(count): State<Arc<AtomicUsize>>) -> Result<String, EdgeError> {
            Ok(count.fetch_add(1, Ordering::SeqCst).to_string())
        }
        let original = Arc::new(AtomicUsize::new(99));
        let registered = Arc::new(AtomicUsize::new(0));
        let router = RouterService::builder()
            .with_state(Arc::clone(&original))
            .with_state(Arc::clone(&registered))
            .with_state(64_u64)
            .get("/state", state_handler)
            .build();
        let router_clone = router.clone();
        let app = App::from_router::<StateHooks>(router, PlatformMetadata::default()).unwrap();
        assert_eq!(app.name(), "configured from state");
        assert_eq!(app.ingress_head_limits().max_request_target_bytes(), 64);
        assert!(Arc::ptr_eq(
            app.state::<Arc<AtomicUsize>>().unwrap(),
            &registered
        ));
        assert!(Arc::ptr_eq(
            router_clone.state::<Arc<AtomicUsize>>().unwrap(),
            &registered
        ));
        assert!(app.state::<String>().is_none());
        assert_eq!(registered.load(Ordering::SeqCst), 1);
        let request = request_builder().uri("/state").body(Body::empty()).unwrap();
        let Ok(IngressDispatchOutcome::Response(envelope)) = app
            .dispatch_ingress(
                request,
                app.monotonic_now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
        else {
            panic!("state route must produce a response");
        };
        let Ok((prepared, _, mut attempt, clock)) =
            envelope.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
        else {
            panic!("state response must be valid");
        };
        let response = prepared.into_response();
        assert_eq!(response.body().as_bytes().unwrap(), b"1");
        assert!(attempt.begin_writing());
        assert!(attempt.complete(clock.now()));
        assert_eq!(registered.load(Ordering::SeqCst), 2);
        assert_eq!(original.load(Ordering::SeqCst), 99);
    }

    #[test]
    fn manual_router_assembly_matches_hook_name_and_configuration() {
        struct NamedHooks;
        static CONFIGURE_CALLS: AtomicUsize = AtomicUsize::new(0);
        #[expect(clippy::missing_trait_methods, reason = "tests both assembly paths")]
        impl Hooks for NamedHooks {
            fn configure(_app: &mut App) -> Result<(), EdgeError> {
                CONFIGURE_CALLS.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }

            fn name() -> &'static str {
                "assembled app"
            }

            fn routes() -> Result<RouterService, EdgeError> {
                Ok(RouterService::builder().build())
            }
        }
        let platform = PlatformMetadata::new(
            PlatformFact::unknown(PlatformUnknownReason::OperatorConfigured),
            PlatformFact::unknown(PlatformUnknownReason::OperatorConfigured),
            PlatformFact::unknown(PlatformUnknownReason::OperatorConfigured),
        );
        let from_hooks = App::build::<NamedHooks>(platform).unwrap();
        assert_eq!(CONFIGURE_CALLS.load(Ordering::SeqCst), 1);
        let from_router =
            App::from_router::<NamedHooks>(NamedHooks::routes().unwrap(), platform).unwrap();
        assert_eq!(CONFIGURE_CALLS.load(Ordering::SeqCst), 2);
        for app in [from_hooks, from_router] {
            assert_eq!(app.name(), "assembled app");
            assert_eq!(app.platform(), platform);
        }
    }

    #[test]
    fn manual_router_assembly_keeps_platform_checks_and_configuration_error_precedence() {
        let platform = PlatformMetadata::new(
            PlatformFact::unknown(PlatformUnknownReason::OperatorConfigured),
            PlatformFact::unknown(PlatformUnknownReason::ProviderUnpublished),
            PlatformFact::unknown(PlatformUnknownReason::OperatorConfigured),
        );
        for (result, status) in [
            (
                App::from_router::<ReplacingHooks>(RouterService::builder().build(), platform),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                App::from_router::<ReplacingFailingHooks>(
                    RouterService::builder().build(),
                    platform,
                ),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                App::from_router::<MemoryPreservingReplacingHooks>(
                    RouterService::builder().build(),
                    platform,
                ),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ] {
            let Err(error) = result else {
                panic!("invalid configuration must not assemble an app");
            };
            assert_eq!(error.status(), status);
            if status == StatusCode::SERVICE_UNAVAILABLE {
                assert_eq!(error.message(), "replacement configuration failed");
            } else {
                assert_eq!(
                    error.to_string(),
                    "internal error: application configuration changed adapter-selected platform metadata"
                );
            }
        }
    }

    #[test]
    fn build_app_propagates_configuration_failure() {
        let Err(error) = App::build::<FailingHooks>(PlatformMetadata::default()) else {
            panic!("configuration failure must stop application assembly");
        };
        assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn build_app_exposes_memory_ceiling_during_configuration() {
        let source = PlatformResourceSource::PlatformLimit {
            provider: "test-platform",
        };
        let ceiling = MemoryCeiling::new(128_000_000, MemoryCeilingScope::PerInstance, None);
        let population = InboundRequestPopulationBound::new(NonZeroU32::MIN);
        let host_accounting = HostIngressMemoryAccounting::OutsideCeiling;
        let platform = PlatformMetadata::new(
            PlatformFact::known(ceiling, source),
            PlatformFact::known(population, source),
            PlatformFact::known(host_accounting, source),
        );

        let app = App::build::<MemoryAwareHooks>(platform).expect("configured app");

        assert_eq!(app.platform(), platform);
        assert_eq!(
            app.platform().inbound_request_population_bound(),
            PlatformFact::known(population, source)
        );
        assert_eq!(
            app.platform().host_ingress_memory_accounting(),
            PlatformFact::known(host_accounting, source)
        );
    }

    #[test]
    fn build_app_preserves_selected_platform_facts_and_hook_errors() {
        let platform = PlatformMetadata::new(
            PlatformFact::known(
                MemoryCeiling::new(128_000_000, MemoryCeilingScope::PerInstance, None),
                PlatformResourceSource::PlatformLimit {
                    provider: "test-platform",
                },
            ),
            PlatformFact::unknown(PlatformUnknownReason::ProviderUnpublished),
            PlatformFact::unknown(PlatformUnknownReason::ProviderUnpublished),
        );
        let operator = PlatformMetadata::new(
            PlatformFact::unknown(PlatformUnknownReason::OperatorConfigured),
            PlatformFact::unknown(PlatformUnknownReason::OperatorConfigured),
            PlatformFact::unknown(PlatformUnknownReason::OperatorConfigured),
        );
        for (case, result, status, message) in [
            (
                "replaced platform",
                App::build::<ReplacingHooks>(platform),
                StatusCode::INTERNAL_SERVER_ERROR,
                Some(
                    "internal error: application configuration changed adapter-selected platform metadata",
                ),
            ),
            (
                "replaced non-memory fact",
                App::build::<MemoryPreservingReplacingHooks>(platform),
                StatusCode::INTERNAL_SERVER_ERROR,
                None,
            ),
            (
                "replacement and hook failure",
                App::build::<ReplacingFailingHooks>(operator),
                StatusCode::SERVICE_UNAVAILABLE,
                Some("replacement configuration failed"),
            ),
        ] {
            let Err(error) = result else {
                panic!("{case}: assembly unexpectedly succeeded")
            };
            assert_eq!(error.status(), status, "{case}: status");
            if let Some(expected) = message {
                if status == StatusCode::SERVICE_UNAVAILABLE {
                    assert_eq!(error.message(), expected, "{case}: original hook failure");
                } else {
                    assert_eq!(error.to_string(), expected, "{case}: replacement error");
                }
            }
        }

        let app = App::build::<DefaultHooks>(PlatformMetadata::default()).expect("default app");

        assert_eq!(app.platform(), PlatformMetadata::default());
        assert_eq!(
            app.platform().memory_ceiling(),
            PlatformFact::unknown(PlatformUnknownReason::Unspecified)
        );
        assert_eq!(
            app.platform().inbound_request_population_bound(),
            PlatformFact::unknown(PlatformUnknownReason::Unspecified)
        );
        assert_eq!(
            app.platform().host_ingress_memory_accounting(),
            PlatformFact::unknown(PlatformUnknownReason::Unspecified)
        );
    }

    #[test]
    fn default_app_uses_constant_name() {
        let app = App::new(empty_router());
        assert_eq!(app.name(), App::default_name());
    }

    #[test]
    fn app_pairs_admitted_ingress_with_its_injected_clock() {
        let start = MonotonicInstant::now();
        let now = Arc::new(Mutex::new(start));
        let observed_now = Arc::clone(&now);
        let mut app = App::new(empty_router());
        app.set_monotonic_clock(MonotonicClock::new(move || {
            *observed_now.lock().expect("clock lock")
        }));

        let request_start = app.monotonic_now();
        assert_eq!(request_start, start);
        let head = IngressHeadParts::new(
            Method::GET,
            "/".parse().expect("URI"),
            Version::HTTP_11,
            HeaderMap::new(),
        );
        let IngressBeginOutcome::Admitted(prepared) =
            app.begin_ingress(head, request_start).expect("admission")
        else {
            panic!("expected admission");
        };
        assert_eq!(prepared.request_start(), start);

        let advanced = start
            .checked_add(Duration::from_secs(1))
            .expect("advanced instant");
        *now.lock().expect("clock lock") = advanced;
        assert_eq!(prepared.monotonic_clock().now(), advanced);
    }

    #[test]
    fn app_owns_default_and_configurable_response_egress_policy() {
        let mut app = App::new(empty_router());
        let headers = HeaderMap::new();
        let request_start = MonotonicInstant::now();
        let egress_started_at = request_start
            .checked_add(Duration::from_millis(5))
            .expect("egress start");
        let route = RouteMetadata::new(Method::GET, "/items/{id}");
        let head = ResponseEgressHead::new(
            StatusCode::OK,
            Version::HTTP_11,
            &headers,
            None,
            request_start,
            Some(&route),
        );

        let default_policy = app.response_egress_policy();
        assert_eq!(
            default_policy(&head, egress_started_at)
                .write_deadline
                .instant(),
            egress_started_at
                .checked_add(DEFAULT_RESPONSE_WRITE_BUDGET)
                .expect("default deadline")
        );

        app.set_response_egress_policy(move |response_head, started_at| {
            assert_eq!(response_head.status(), StatusCode::OK);
            assert_eq!(response_head.request_start(), request_start);
            assert_eq!(
                response_head.route().map(RouteMetadata::pattern),
                Some("/items/{id}")
            );
            assert_eq!(started_at, egress_started_at);
            ResponseEgressPolicy {
                write_deadline: Deadline::at_instant(started_at),
            }
        });
        let configured_policy = app.response_egress_policy();
        assert_eq!(
            configured_policy(&head, egress_started_at)
                .write_deadline
                .instant(),
            egress_started_at
        );
    }

    #[test]
    fn app_owns_configurable_response_egress_observer() {
        let reports = Arc::new(Mutex::new(Vec::new()));
        let mut app = App::new(empty_router());
        app.set_response_egress_observer(AppEgressObserver(Arc::clone(&reports)));

        let started_at = MonotonicInstant::now();
        let headers = HeaderMap::new();
        let head = ResponseEgressHead::new(
            StatusCode::NO_CONTENT,
            Version::HTTP_11,
            &headers,
            None,
            started_at,
            None,
        );
        let mut attempt = ResponseEgressAttempt::new(
            &head,
            started_at,
            ResponseEgressCompletion::empty(),
            app.response_egress_observer(),
            app.monotonic_clock(),
        );
        assert!(attempt.begin_writing());
        assert!(attempt.complete(started_at));

        let observed_reports = reports.lock().expect("reports lock");
        assert_eq!(observed_reports.len(), 1);
        assert_eq!(
            observed_reports[0].outcome,
            ResponseEgressOutcome::Completed
        );
    }

    #[tokio::test]
    async fn config_extraction_limits_are_validated_and_reach_routed_context() {
        let limits = ConfigExtractionLimits {
            max_backend_bytes: 64,
            max_blob_bytes: 32,
            max_secret_bytes: 16,
            max_total_bytes: 48,
            max_json_depth: 8,
            max_json_nodes: 32,
            timeout: Duration::from_secs(2),
        };
        let router = RouterService::builder()
            .get("/limits", move |ctx: RequestContext| async move {
                assert_eq!(ctx.config_extraction_limits(), limits);
                Ok::<_, EdgeError>("ok")
            })
            .build();
        let mut app = App::new(router);
        app.set_config_extraction_limits(limits)
            .expect("valid extraction limits");

        let request = request_builder()
            .method(Method::GET)
            .uri("/limits")
            .body(Body::empty())
            .expect("request");
        let response = complete_dispatch(
            app.dispatch_ingress(
                request,
                MonotonicInstant::now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .expect("response"),
        );
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn dispatch_ingress_enforces_head_limits_and_framing() {
        use crate::http::header::{CONTENT_LENGTH, TRANSFER_ENCODING};
        let calls = Arc::new(AtomicUsize::new(0));
        let handler_calls = Arc::clone(&calls);
        let router = RouterService::builder()
            .get("/x", move |_ctx: RequestContext| {
                let invocations = Arc::clone(&handler_calls);
                async move {
                    invocations.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, EdgeError>("ok")
                }
            })
            .build();
        let mut app = App::new(router);
        app.set_ingress_head_limits(
            IngressHeadLimits::default()
                .with_max_request_target_bytes(16)
                .expect("target limit")
                .with_max_request_header_count(2)
                .expect("header count limit"),
        );
        let ambiguous = |target: String| {
            let mut request = request_builder()
                .method(Method::GET)
                .uri(target)
                .body(Body::empty())
                .expect("request");
            request
                .headers_mut()
                .insert(CONTENT_LENGTH, HeaderValue::from_static("5"));
            request
                .headers_mut()
                .insert(TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
            request
        };

        for (request, status) in [
            (
                ambiguous(format!("/x?{}", "a".repeat(200))),
                StatusCode::URI_TOO_LONG,
            ),
            (ambiguous("/x".to_owned()), StatusCode::BAD_REQUEST),
        ] {
            let response = complete_dispatch(
                app.dispatch_ingress(
                    request,
                    app.monotonic_now(),
                    IngressHeadAccounting::HostManaged,
                    IngressFraming::HostManaged,
                )
                .await
                .expect("dispatch"),
            );
            assert_eq!(response.status(), status);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "handler must not run");
    }

    #[test]
    fn default_app_admits_with_finite_deadline_and_empty_grant() {
        let app = App::new(empty_router());
        let start = MonotonicInstant::now();
        let request = request_builder()
            .method(Method::GET)
            .uri("/")
            .body(Body::empty())
            .expect("request");
        let head = IngressHead::from_request(
            &request,
            start,
            RouteResolution::NotFound,
            IngressHeadAccounting::HostManaged,
            IngressFraming::HostManaged,
        );

        let IngressAdmissionOutcome::Admitted {
            completion,
            ingress: admitted,
        } = app.admit_ingress(&head).expect("admitted")
        else {
            panic!("expected admission");
        };
        drop(completion);
        assert_eq!(admitted.request_start(), start);
        assert!(admitted.read_deadline().instant() > start);
        assert!(
            admitted.read_deadline().instant()
                <= start.checked_add(DEADLINE_FAR_FUTURE).expect("maximum")
        );
        let (_, _, grant, _, _, _) = admitted.into_parts();
        grant.downcast::<()>().expect_err("empty grant");
    }

    #[tokio::test]
    async fn ingress_refusal_skips_handler_and_body_poll() {
        let handler_calls = Arc::new(AtomicUsize::new(0));
        let handler_counter = Arc::clone(&handler_calls);
        let middleware_calls = Arc::new(AtomicUsize::new(0));
        let router = RouterService::builder()
            .post("/upload", move |_ctx: RequestContext| {
                let call_counter = Arc::clone(&handler_counter);
                async move {
                    call_counter.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, EdgeError>("unexpected")
                }
            })
            .middleware(CountingMiddleware(Arc::clone(&middleware_calls)))
            .build();
        let mut app = App::new(router);
        let admission_calls = Arc::new(AtomicUsize::new(0));
        let admission_counter = Arc::clone(&admission_calls);
        app.set_ingress_admission_policy(move |_| {
            admission_counter.fetch_add(1, Ordering::SeqCst);
            AdmissionDecision::Refuse {
                completion: ResponseEgressCompletion::empty(),
                response: response_builder()
                    .status(StatusCode::SERVICE_UNAVAILABLE)
                    .header("x-admission", "saturated")
                    .body(Body::from("busy"))
                    .expect("response"),
            }
        });
        let body_polls = Arc::new(AtomicUsize::new(0));
        let poll_counter = Arc::clone(&body_polls);
        let body = Body::stream(poll_fn(move |_| {
            poll_counter.fetch_add(1, Ordering::SeqCst);
            Poll::Ready(None::<Bytes>)
        }));
        let request = request_builder()
            .method(Method::POST)
            .uri("/upload")
            .body(body)
            .expect("request");

        let response = complete_dispatch(
            app.dispatch_ingress(
                request,
                MonotonicInstant::now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .expect("response"),
        );

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get("x-admission").expect("header"),
            "saturated"
        );
        assert_eq!(response.body().as_bytes().expect("body"), b"busy");
        assert_eq!(admission_calls.load(Ordering::SeqCst), 1);
        assert_eq!(handler_calls.load(Ordering::SeqCst), 0);
        assert_eq!(middleware_calls.load(Ordering::SeqCst), 0);
        assert_eq!(body_polls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn admitted_response_retains_completion_until_terminal_egress() {
        let completions = Arc::new(AtomicUsize::new(0));
        let observed_completions = Arc::clone(&completions);
        let mut app = App::new(
            RouterService::builder()
                .get("/ok", |_ctx: RequestContext| async move {
                    Ok::<_, EdgeError>("ok")
                })
                .build(),
        );
        app.set_ingress_admission_policy(move |head| AdmissionDecision::Admit {
            completion: counted_completion(&observed_completions),
            grant: IngressGrant::empty(),
            read_deadline: head.read_deadline_after(Duration::from_secs(1)),
        });
        let request = request_builder()
            .method(Method::GET)
            .uri("/ok")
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
        assert_eq!(completions.load(Ordering::SeqCst), 0);
        let IngressDispatchOutcome::Response(envelope) = outcome else {
            panic!("expected response");
        };
        assert_eq!(complete_envelope(*envelope).status(), StatusCode::OK);
        assert_eq!(completions.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn refusal_response_retains_completion_until_terminal_egress() {
        let completions = Arc::new(AtomicUsize::new(0));
        let observed_completions = Arc::clone(&completions);
        let mut app = App::new(empty_router());
        app.set_ingress_admission_policy(move |_| AdmissionDecision::Refuse {
            completion: counted_completion(&observed_completions),
            response: response_builder()
                .status(StatusCode::SERVICE_UNAVAILABLE)
                .body(Body::empty())
                .expect("response"),
        });
        let head = IngressHeadParts::new(
            Method::GET,
            "/".parse().expect("URI"),
            Version::HTTP_11,
            HeaderMap::new(),
        );

        let IngressBeginOutcome::Refused(envelope) = app
            .begin_ingress(head, MonotonicInstant::now())
            .expect("begin ingress")
        else {
            panic!("expected refusal");
        };
        assert_eq!(completions.load(Ordering::SeqCst), 0);
        assert_eq!(
            complete_envelope(envelope).status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(completions.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn fallback_terminal_response_retains_completion_until_terminal_egress() {
        let completions = Arc::new(AtomicUsize::new(0));
        let observed_completions = Arc::clone(&completions);
        let mut app = App::new(empty_router());
        app.set_ingress_admission_policy(move |head| AdmissionDecision::ReadBodyBeforeFallback {
            completion: counted_completion(&observed_completions),
            grant: IngressGrant::empty(),
            max_body_bytes: 1,
            read_deadline: head.read_deadline_after(Duration::from_secs(1)),
            on_exceeded: BufferedIngressResponse::text(StatusCode::PAYLOAD_TOO_LARGE, "too large"),
            on_timeout: BufferedIngressResponse::text(StatusCode::REQUEST_TIMEOUT, "late"),
        });
        let request = request_builder()
            .method(Method::POST)
            .uri("/missing")
            .body(Body::from("ab"))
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
        assert_eq!(completions.load(Ordering::SeqCst), 0);
        let IngressDispatchOutcome::Response(envelope) = outcome else {
            panic!("expected response");
        };
        assert_eq!(
            complete_envelope(*envelope).status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(completions.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn admission_abort_has_no_body_or_response_lifecycle() {
        let body_polls = Arc::new(AtomicUsize::new(0));
        let observed_polls = Arc::clone(&body_polls);
        let mut app = App::new(empty_router());
        app.set_ingress_admission_policy(|_| AdmissionDecision::Abort);
        let request = request_builder()
            .method(Method::POST)
            .uri("/missing")
            .body(Body::stream(poll_fn(move |_| {
                observed_polls.fetch_add(1, Ordering::SeqCst);
                Poll::Ready(None::<Bytes>)
            })))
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
        assert!(matches!(outcome, IngressDispatchOutcome::Aborted));
        assert_eq!(body_polls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn ingress_refusal_is_detached_from_application_response_egress() {
        let router = RouterService::builder()
            .post("/upload/{id}", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("unexpected")
            })
            .build();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let policy_calls = Arc::new(AtomicUsize::new(0));
        let mut app = App::new(router);
        app.set_ingress_admission_policy(|_| AdmissionDecision::Refuse {
            completion: ResponseEgressCompletion::empty(),
            response: response_builder()
                .status(StatusCode::TOO_MANY_REQUESTS)
                .body(Body::empty())
                .expect("response"),
        });
        app.set_response_egress_observer(AppEgressObserver(Arc::clone(&reports)));
        let request_start = MonotonicInstant::now();
        let started_at = request_start
            .checked_add(Duration::from_millis(5))
            .expect("egress start");
        app.set_monotonic_clock(MonotonicClock::new(move || started_at));
        let observed_policy_calls = Arc::clone(&policy_calls);
        app.set_response_egress_policy(move |_head, egress_started_at| {
            observed_policy_calls.fetch_add(1, Ordering::SeqCst);
            ResponseEgressPolicy {
                write_deadline: Deadline::at_instant(
                    egress_started_at
                        .checked_add(Duration::from_secs(1))
                        .expect("deadline"),
                ),
            }
        });
        let head = IngressHeadParts::new(
            Method::POST,
            "/upload/42".parse().expect("URI"),
            Version::HTTP_11,
            HeaderMap::new(),
        );

        let IngressBeginOutcome::Refused(egress) =
            app.begin_ingress(head, request_start).expect("refusal")
        else {
            panic!("expected refusal");
        };
        let Ok((prepared, _, mut attempt, egress_clock)) =
            egress.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
        else {
            panic!("begin egress");
        };
        let response = prepared.into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(egress_clock.now(), started_at);
        assert!(attempt.begin_writing());
        assert!(attempt.complete(started_at));

        assert_eq!(policy_calls.load(Ordering::SeqCst), 0);
        assert!(reports.lock().expect("reports lock").is_empty());
    }

    #[test]
    fn detached_ingress_error_send_uses_application_completion_and_earlier_deadline() {
        let router = RouterService::builder().build();
        let factory_calls = Arc::new(AtomicUsize::new(0));
        let completion_calls = Arc::new(AtomicUsize::new(0));
        let observed_heads = Arc::new(Mutex::new(Vec::new()));
        let mut app = App::new(router);
        let observed_factory_calls = Arc::clone(&factory_calls);
        let observed_completion_calls = Arc::clone(&completion_calls);
        let captured_heads = Arc::clone(&observed_heads);
        app.set_detached_response_egress_decision_factory(move |head| {
            observed_factory_calls.fetch_add(1, Ordering::SeqCst);
            captured_heads.lock().expect("heads lock").push((
                head.request_method().clone(),
                head.request_start(),
                head.status(),
                head.error_kind(),
            ));
            let terminal_calls = Arc::clone(&observed_completion_calls);
            DetachedResponseEgressDecision::Send {
                completion: ResponseEgressCompletion::new(move |_report| {
                    terminal_calls.fetch_add(1, Ordering::SeqCst);
                }),
                deadline: head.write_deadline_after(Duration::from_secs(5)),
            }
        });
        let request_start = MonotonicInstant::now();
        let egress_started_at = request_start
            .checked_add(Duration::from_millis(10))
            .expect("egress start");
        app.set_monotonic_clock(MonotonicClock::new(move || egress_started_at));

        let IngressDispatchOutcome::Response(egress) = app.detached_ingress_error_egress(
            EdgeError::uri_too_long("request target exceeded configured limit"),
            Method::POST,
            request_start,
        ) else {
            panic!("expected detached response");
        };

        assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
        assert_eq!(completion_calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            observed_heads.lock().expect("heads lock").as_slice(),
            &[(
                Method::POST,
                request_start,
                StatusCode::URI_TOO_LONG,
                "uri_too_long",
            )]
        );
        let Ok((prepared, policy, mut attempt, clock)) =
            egress.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
        else {
            panic!("begin detached egress");
        };
        assert_eq!(
            policy.write_deadline.instant(),
            request_start
                .checked_add(Duration::from_secs(5))
                .expect("detached deadline")
        );
        assert_eq!(prepared.into_response().status(), StatusCode::URI_TOO_LONG);
        assert!(attempt.begin_writing());
        assert!(attempt.complete(clock.now()));
        assert_eq!(completion_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn detached_ingress_error_send_uses_earlier_default_policy_deadline() {
        let request_start = MonotonicInstant::now();
        let egress_started_at = request_start
            .checked_add(Duration::from_secs(1))
            .expect("egress start");
        let mut app = App::new(RouterService::builder().build());
        app.set_monotonic_clock(MonotonicClock::new(move || egress_started_at));
        app.set_detached_response_egress_decision_factory(|head| {
            DetachedResponseEgressDecision::Send {
                completion: ResponseEgressCompletion::empty(),
                deadline: head.write_deadline_after(Duration::from_mins(1)),
            }
        });

        let IngressDispatchOutcome::Response(egress) = app.detached_ingress_error_egress(
            EdgeError::bad_request("invalid request head"),
            Method::GET,
            request_start,
        ) else {
            panic!("expected detached response");
        };
        let Ok((_prepared, policy, _attempt, _clock)) =
            egress.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
        else {
            panic!("begin detached egress");
        };

        assert_eq!(
            policy.write_deadline.instant(),
            egress_started_at
                .checked_add(DEFAULT_RESPONSE_WRITE_BUDGET)
                .expect("default policy deadline")
        );
    }

    #[test]
    fn detached_ingress_error_send_preserves_expired_deadline() {
        let request_start = MonotonicInstant::now();
        let egress_started_at = request_start
            .checked_add(Duration::from_secs(1))
            .expect("egress start");
        let mut app = App::new(RouterService::builder().build());
        app.set_monotonic_clock(MonotonicClock::new(move || egress_started_at));
        app.set_detached_response_egress_decision_factory(move |_| {
            DetachedResponseEgressDecision::Send {
                completion: ResponseEgressCompletion::empty(),
                deadline: Deadline::at_instant(request_start),
            }
        });

        let IngressDispatchOutcome::Response(egress) = app.detached_ingress_error_egress(
            EdgeError::bad_request("invalid request head"),
            Method::GET,
            request_start,
        ) else {
            panic!("expected detached response");
        };
        let Ok((_prepared, policy, _attempt, _clock)) =
            egress.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
        else {
            panic!("begin detached egress");
        };

        assert_eq!(policy.write_deadline.instant(), request_start);
        assert!(policy.write_deadline.is_expired_at(egress_started_at));
    }

    #[test]
    fn abandoned_detached_ingress_error_releases_factory_resource_without_report() {
        let resource_drops = Arc::new(AtomicUsize::new(0));
        let completion_calls = Arc::new(AtomicUsize::new(0));
        let mut app = App::new(RouterService::builder().build());
        let observed_resource_drops = Arc::clone(&resource_drops);
        let observed_completion_calls = Arc::clone(&completion_calls);
        app.set_detached_response_egress_decision_factory(move |head| {
            let resource = GrantDropProbe(Arc::clone(&observed_resource_drops));
            let terminal_calls = Arc::clone(&observed_completion_calls);
            DetachedResponseEgressDecision::Send {
                completion: ResponseEgressCompletion::new(move |_report| {
                    let _resource = resource;
                    terminal_calls.fetch_add(1, Ordering::SeqCst);
                }),
                deadline: head.write_deadline_after(DEFAULT_RESPONSE_WRITE_BUDGET),
            }
        });

        let IngressDispatchOutcome::Response(egress) = app.detached_ingress_error_egress(
            EdgeError::bad_request("invalid request head"),
            Method::GET,
            MonotonicInstant::now(),
        ) else {
            panic!("expected detached response");
        };
        drop(egress);

        assert_eq!(completion_calls.load(Ordering::SeqCst), 0);
        assert_eq!(resource_drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn detached_ingress_error_abort_returns_non_response_outcome() {
        let factory_calls = Arc::new(AtomicUsize::new(0));
        let completion_calls = Arc::new(AtomicUsize::new(0));
        let observed_factory_calls = Arc::clone(&factory_calls);
        let observed_completion_calls = Arc::clone(&completion_calls);
        let mut app = App::new(RouterService::builder().build());
        app.set_detached_response_egress_decision_factory(move |_head| {
            observed_factory_calls.fetch_add(1, Ordering::SeqCst);
            let terminal_calls = Arc::clone(&observed_completion_calls);
            drop(ResponseEgressCompletion::new(move |_report| {
                terminal_calls.fetch_add(1, Ordering::SeqCst);
            }));
            DetachedResponseEgressDecision::Abort
        });

        let outcome = app.detached_ingress_error_egress(
            EdgeError::bad_request("invalid request head"),
            Method::GET,
            MonotonicInstant::now(),
        );

        assert!(matches!(outcome, IngressDispatchOutcome::Aborted));
        assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
        assert_eq!(completion_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn detached_ingress_error_default_factory_uses_request_start_deadline() {
        let request_start = MonotonicInstant::now();
        let egress_started_at = request_start
            .checked_add(Duration::from_secs(1))
            .expect("egress start");
        let mut app = App::new(RouterService::builder().build());
        app.set_monotonic_clock(MonotonicClock::new(move || egress_started_at));

        let IngressDispatchOutcome::Response(egress) = app.detached_ingress_error_egress(
            EdgeError::bad_request("invalid request head"),
            Method::GET,
            request_start,
        ) else {
            panic!("default detached decision must send a response");
        };
        let Ok((prepared, policy, mut attempt, clock)) =
            egress.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
        else {
            panic!("begin detached egress");
        };

        assert_eq!(
            policy.write_deadline.instant(),
            request_start
                .checked_add(DEFAULT_RESPONSE_WRITE_BUDGET)
                .expect("default detached deadline")
        );
        assert_eq!(prepared.into_response().status(), StatusCode::BAD_REQUEST);
        assert!(attempt.begin_writing());
        assert!(attempt.complete(clock.now()));
    }

    #[test]
    fn post_admission_failure_uses_owned_error_egress() {
        let router = RouterService::builder()
            .post("/upload/{id}", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("unexpected")
            })
            .build();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let grant_drops = Arc::new(AtomicUsize::new(0));
        let observed_grant_drops = Arc::clone(&grant_drops);
        let mut app = App::new(router);
        app.set_ingress_admission_policy(move |head| AdmissionDecision::Admit {
            completion: ResponseEgressCompletion::empty(),
            grant: IngressGrant::new(GrantDropProbe(Arc::clone(&observed_grant_drops))),
            read_deadline: head.read_deadline_after(Duration::from_secs(1)),
        });
        app.set_error_response_renderer(|error| {
            let mut response = Response::new(Body::from(error.kind()));
            *response.status_mut() = error.status();
            response
        });
        app.set_response_egress_observer(AppEgressObserver(Arc::clone(&reports)));
        let request_start = MonotonicInstant::now();
        let head = IngressHeadParts::new(
            Method::POST,
            "/upload/42".parse().expect("URI"),
            Version::HTTP_11,
            HeaderMap::new(),
        );
        let IngressBeginOutcome::Admitted(prepared) =
            app.begin_ingress(head, request_start).expect("admission")
        else {
            panic!("expected admission");
        };

        let egress = app.admitted_error_egress(
            prepared,
            EdgeError::internal(anyhow::anyhow!("post-admission failure")),
        );
        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        let Ok((prepared_egress, _, mut attempt, clock)) =
            egress.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
        else {
            panic!("begin egress");
        };
        let response = prepared_egress.into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            response.body().as_bytes().expect("buffered body"),
            b"internal"
        );
        assert!(attempt.begin_writing());
        assert!(attempt.complete(clock.now()));

        let observed = reports.lock().expect("reports lock");
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].request_start, request_start);
        assert_eq!(
            observed[0].route.as_ref().map(RouteMetadata::pattern),
            Some("/upload/{id}")
        );
    }

    #[test]
    fn ingress_method_reaches_owned_response_framing() {
        let mut app = App::new(RouterService::builder().build());
        app.set_ingress_admission_policy(|_| AdmissionDecision::Refuse {
            completion: ResponseEgressCompletion::empty(),
            response: response_builder()
                .status(StatusCode::OK)
                .header("content-length", "7")
                .body(Body::from("ignored"))
                .expect("response"),
        });
        let head = IngressHeadParts::new(
            Method::HEAD,
            "/missing".parse().expect("URI"),
            Version::HTTP_11,
            HeaderMap::new(),
        );

        let IngressBeginOutcome::Refused(egress) = app
            .begin_ingress(head, MonotonicInstant::now())
            .expect("refusal")
        else {
            panic!("expected refusal");
        };
        let Ok((prepared, _, mut attempt, clock)) =
            egress.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
        else {
            panic!("owned response egress failed");
        };
        assert!(!prepared.transmits_body());
        assert_eq!(
            prepared
                .into_response()
                .body()
                .as_bytes()
                .expect("suppressed body"),
            b""
        );
        assert!(attempt.begin_writing());
        assert!(attempt.complete(clock.now()));
    }

    #[test]
    fn fallback_body_policy_rejects_matched_routes_before_body_construction() {
        let router = RouterService::builder()
            .post("/upload", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("unexpected")
            })
            .build();
        let mut app = App::new(router);
        app.set_ingress_admission_policy(|head| AdmissionDecision::ReadBodyBeforeFallback {
            completion: ResponseEgressCompletion::empty(),
            grant: IngressGrant::empty(),
            max_body_bytes: 4_096,
            read_deadline: head.read_deadline_after(Duration::from_secs(1)),
            on_exceeded: BufferedIngressResponse::text(StatusCode::PAYLOAD_TOO_LARGE, "too large"),
            on_timeout: BufferedIngressResponse::text(StatusCode::REQUEST_TIMEOUT, "timeout"),
        });
        let head = IngressHeadParts::new(
            Method::POST,
            "/upload".parse().expect("URI"),
            Version::HTTP_11,
            HeaderMap::new(),
        );

        assert!(matches!(
            app.begin_ingress(head, MonotonicInstant::now()),
            Err(EdgeError::Internal { .. })
        ));
    }

    #[tokio::test]
    async fn fallback_body_at_the_cap_preserves_routing_error() {
        let router = RouterService::builder()
            .get("/known", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("unexpected")
            })
            .build();
        let mut app = App::new(router);
        app.set_ingress_admission_policy(|head| AdmissionDecision::ReadBodyBeforeFallback {
            completion: ResponseEgressCompletion::empty(),
            grant: IngressGrant::empty(),
            max_body_bytes: 4,
            read_deadline: head.read_deadline_after(Duration::from_secs(1)),
            on_exceeded: BufferedIngressResponse::text(StatusCode::PAYLOAD_TOO_LARGE, "too large"),
            on_timeout: BufferedIngressResponse::text(StatusCode::REQUEST_TIMEOUT, "timeout"),
        });
        for (path, status, allow) in [
            ("/missing", StatusCode::NOT_FOUND, None),
            ("/known", StatusCode::METHOD_NOT_ALLOWED, Some("GET, HEAD")),
        ] {
            let request = request_builder()
                .method(Method::POST)
                .uri(path)
                .body(Body::stream(iter([
                    Bytes::from_static(b"ab"),
                    Bytes::from_static(b"cd"),
                ])))
                .expect(path);
            let response = complete_dispatch(
                app.dispatch_ingress(
                    request,
                    MonotonicInstant::now(),
                    IngressHeadAccounting::HostManaged,
                    IngressFraming::HostManaged,
                )
                .await
                .expect(path),
            );
            assert_eq!(response.status(), status, "{path}: fallback status");
            assert_eq!(
                response
                    .headers()
                    .get("allow")
                    .and_then(|value| value.to_str().ok()),
                allow,
                "{path}: Allow"
            );
        }
    }

    #[tokio::test]
    async fn head_on_get_route_carries_get_metadata_through_ingress() {
        let admissions = Arc::new(Mutex::new(Vec::new()));
        let recorder = Arc::clone(&admissions);
        let router = RouterService::builder()
            .route_with_class(
                "/users/{id}",
                Method::GET,
                "auction",
                |ctx: RequestContext| async move {
                    let metadata = ctx.route_metadata().expect("route metadata");
                    let route = format!(
                        "{} {} {} {}",
                        ctx.method(),
                        metadata.method(),
                        metadata.pattern(),
                        metadata.class().expect("route class")
                    );
                    Ok::<_, EdgeError>(
                        response_builder()
                            .status(StatusCode::OK)
                            .header("x-route", route)
                            .body(Body::from("get body"))
                            .expect("response"),
                    )
                },
            )
            .post("/submit", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("unexpected")
            })
            .build();
        let mut app = App::new(router);
        app.set_ingress_admission_policy(move |head| {
            recorder
                .lock()
                .expect("admissions")
                .push((head.method().clone(), head.route_resolution().clone()));
            AdmissionDecision::Admit {
                completion: ResponseEgressCompletion::empty(),
                grant: IngressGrant::empty(),
                read_deadline: head.read_deadline_after(Duration::from_secs(1)),
            }
        });

        let response = dispatch_request(&app, Method::HEAD, "/users/7", Body::empty()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["x-route"],
            "HEAD GET /users/{id} auction"
        );
        assert_eq!(response.body().as_bytes().expect("buffered"), b"");

        let wrong_method = dispatch_request(&app, Method::HEAD, "/submit", Body::empty()).await;
        assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(wrong_method.headers()["allow"], "POST");

        let observed = admissions.lock().expect("admissions");
        assert_eq!(observed.len(), 2);
        assert_eq!(observed[0].0, Method::HEAD);
        let RouteResolution::Matched(metadata) = &observed[0].1 else {
            panic!("expected HEAD to resolve to the GET route");
        };
        assert_eq!(metadata.method(), Method::GET);
        assert_eq!(metadata.pattern(), "/users/{id}");
        assert_eq!(metadata.class(), Some("auction"));
        assert!(matches!(
            observed[1].1,
            RouteResolution::MethodNotAllowed { .. }
        ));
    }

    #[tokio::test]
    async fn geo_owned_outcome_survives_public_request_mutation() {
        use crate::geo::{GeoOutcome, GeoProviderId, GeoStatus, GeoUnavailableReason};
        use crate::params::PathParams;
        fn selected() -> GeoOutcome {
            GeoOutcome::Selected {
                provider: GeoProviderId::new("owned").unwrap(),
                status: GeoStatus::Unavailable(GeoUnavailableReason::MissingMetadata),
            }
        }
        struct MutatePublic;
        #[async_trait(?Send)]
        impl Middleware for MutatePublic {
            async fn handle(
                &self,
                mut ctx: RequestContext,
                next: Next<'_>,
            ) -> Result<Response, EdgeError> {
                assert_eq!(ctx.geo(), &selected());
                ctx.extensions_mut().insert(GeoOutcome::NoSelection);
                ctx.headers_mut()
                    .insert("cloudfront-viewer-country", HeaderValue::from_static("DE"));
                assert_eq!(ctx.geo(), &selected());
                next.run(ctx).await
            }
        }
        let router = RouterService::builder()
            .middleware(MutatePublic)
            .get("/geo", |mut ctx: RequestContext| async move {
                assert_eq!(ctx.geo(), &selected());
                ctx.extensions_mut().remove::<GeoOutcome>();
                ctx.parts_mut().extensions.insert(GeoOutcome::NoSelection);
                assert_eq!(ctx.geo(), &selected());
                ctx.extensions_mut().insert(selected());
                let reconstructed =
                    RequestContext::new(ctx.into_request().unwrap(), PathParams::default());
                assert_eq!(reconstructed.geo(), &GeoOutcome::NoSelection);
                Ok::<_, EdgeError>("owned")
            })
            .build();
        let app = App::new(router);
        let mut request = request_builder().uri("/geo").body(Body::empty()).unwrap();
        request.extensions_mut().insert(GeoOutcome::NoSelection);
        let head = IngressHeadParts::from_request(
            &request,
            IngressHeadAccounting::HostManaged,
            IngressFraming::HostManaged,
        );
        let IngressBeginOutcome::Admitted(prepared) =
            app.begin_ingress(head, app.monotonic_now()).unwrap()
        else {
            panic!("admission")
        };
        let response = complete_envelope(
            app.dispatch_admitted_with_geo(
                prepared,
                request,
                FrameworkErrorDetail::CategoryOnly,
                selected(),
            )
            .await,
        );
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_bytes().unwrap(), b"owned");
    }

    #[tokio::test]
    async fn default_dispatch_preserves_serde_json_error_detail() {
        let app = App::new(
            RouterService::builder()
                .post("/json", |ctx: RequestContext| async move {
                    ctx.json_within::<u64>(64).await?;
                    Ok::<_, EdgeError>("ok")
                })
                .build(),
        );
        let invalid = "\"not a number\"";
        let request = request_builder()
            .method(Method::POST)
            .uri("/json")
            .header("content-type", "application/json")
            .body(Body::from(invalid))
            .unwrap();
        let response = complete_dispatch(
            app.dispatch_ingress(
                request,
                app.monotonic_now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .expect("dispatch invalid JSON"),
        );
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: serde_json::Value =
            serde_json::from_slice(response.body().as_bytes().unwrap()).unwrap();
        let detail = serde_json::from_str::<u64>(invalid).unwrap_err();
        assert_eq!(
            body["error"]["message"],
            format!("invalid JSON payload: {detail}")
        );
    }

    #[tokio::test]
    async fn admitted_error_finalizer_retains_geo_without_resolving_again() {
        use crate::geo::{
            CountryCode, GeoAssertion, GeoLocation, GeoProviderId, GeoSource, GeoStatus,
            GeoTrustBasis, GeoUnavailableReason,
        };

        for resolution in [
            GeoResolution::Located(GeoLocation::new(CountryCode::new("US").unwrap(), None)),
            GeoResolution::MissingMetadata,
        ] {
            let provider_calls = Arc::new(AtomicUsize::new(0));
            let provider = CountingGeoProvider(resolution, Arc::clone(&provider_calls));
            let status = match provider.resolve(&GeoInput {
                country: GeoAssertion::absent(),
                subdivision: GeoAssertion::absent(),
            }) {
                GeoResolution::Located(location) => GeoStatus::Located {
                    location,
                    source: GeoSource::CloudFront,
                    trust_basis: GeoTrustBasis::DeclaredProtectedAlb,
                },
                GeoResolution::MissingMetadata => {
                    GeoStatus::Unavailable(GeoUnavailableReason::MissingMetadata)
                }
                GeoResolution::Error(_) => panic!("unexpected provider error"),
            };
            let geo = GeoOutcome::Selected {
                provider: GeoProviderId::new("counted").unwrap(),
                status,
            };
            let handler_geo = geo.clone();
            let router = RouterService::builder()
                .get("/fails", move |mut ctx: RequestContext| {
                    let expected = handler_geo.clone();
                    async move {
                        assert_eq!(ctx.geo(), &expected);
                        ctx.headers_mut()
                            .insert("cloudfront-viewer-country", HeaderValue::from_static("DE"));
                        ctx.extensions_mut().insert(GeoOutcome::NoSelection);
                        assert_eq!(ctx.geo(), &expected);
                        Err::<&str, _>(EdgeError::config_out_of_date("private-sentinel", "field"))
                    }
                })
                .build();
            let mut app = App::new(router);
            let renderer_calls = Arc::new(AtomicUsize::new(0));
            let rendered = Arc::clone(&renderer_calls);
            app.set_error_response_renderer(move |error| {
                rendered.fetch_add(1, Ordering::SeqCst);
                assert_eq!(error.message(), "private-sentinel");
                response_builder()
                    .header("connection", "retry-after")
                    .body(Body::from("application-owned"))
                    .unwrap()
            });
            let finalizer_calls = Arc::new(AtomicUsize::new(0));
            let finalized = Arc::clone(&finalizer_calls);
            let finalizer_geo = geo.clone();
            app.set_admitted_error_response_finalizer(move |outcome, response| {
                finalized.fetch_add(1, Ordering::SeqCst);
                assert_eq!(outcome, &finalizer_geo);
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(response.headers()["retry-after"], "60");
                assert_eq!(response.body().as_bytes().unwrap(), b"application-owned");
                response
                    .headers_mut()
                    .insert("x-geo-finalized", HeaderValue::from_static("yes"));
                response.headers_mut().remove("retry-after");
                response.extensions_mut().clear();
                *response.status_mut() = StatusCode::OK;
            });
            let request = request_builder().uri("/fails").body(Body::empty()).unwrap();
            let head = IngressHeadParts::from_request(
                &request,
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            );
            let IngressBeginOutcome::Admitted(prepared) =
                app.begin_ingress(head, app.monotonic_now()).unwrap()
            else {
                panic!("admission");
            };
            let detail = FrameworkErrorDetail::CategoryOnly;
            let envelope = app
                .dispatch_admitted_with_geo(prepared, request, detail, geo)
                .await;
            assert_eq!(
                envelope.failure_classification(),
                Some(ResponseEgressFailureClassification::error(
                    "config_out_of_date"
                ))
            );
            let response = complete_envelope(envelope);
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response.headers()["retry-after"], "60");
            assert_eq!(response.headers()["x-geo-finalized"], "yes");
            assert_eq!(provider_calls.load(Ordering::SeqCst), 1);
            assert_eq!(renderer_calls.load(Ordering::SeqCst), 1);
            assert_eq!(finalizer_calls.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn admitted_error_finalizer_preserves_category_only_routing_errors() {
        let mut app = App::new(
            RouterService::builder()
                .get("/known", |_ctx: RequestContext| async {
                    Ok::<_, EdgeError>("ok")
                })
                .build(),
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&calls);
        app.set_admitted_error_response_finalizer(move |geo, response| {
            observed.fetch_add(1, Ordering::SeqCst);
            assert_eq!(geo, &GeoOutcome::NoSelection);
            assert!(
                !str::from_utf8(response.body().as_bytes().unwrap())
                    .unwrap()
                    .contains("sentinel")
            );
            response
                .headers_mut()
                .insert("x-robots-tag", HeaderValue::from_static("noindex"));
            response.headers_mut().remove("allow");
            *response.status_mut() = StatusCode::OK;
        });
        for (method, path, status, message) in [
            (
                Method::GET,
                "/private-sentinel",
                StatusCode::NOT_FOUND,
                "route not found",
            ),
            (
                Method::from_bytes(b"PRIVATE-SENTINEL").unwrap(),
                "/known",
                StatusCode::METHOD_NOT_ALLOWED,
                "method not allowed",
            ),
        ] {
            let envelope =
                managed_dispatch(&app, method, path, FrameworkErrorDetail::CategoryOnly).await;
            assert_eq!(
                envelope.failure_classification(),
                Some(ResponseEgressFailureClassification::routing(
                    if status == StatusCode::NOT_FOUND {
                        "not_found"
                    } else {
                        "method_not_allowed"
                    }
                ))
            );
            let response = complete_envelope(envelope);
            assert_eq!(response.status(), status);
            if status == StatusCode::METHOD_NOT_ALLOWED {
                assert_eq!(response.headers()["allow"], "GET, HEAD");
            }
            assert_eq!(response.headers()["x-robots-tag"], "noindex");
            let payload: serde_json::Value =
                serde_json::from_slice(response.body().as_bytes().unwrap()).unwrap();
            assert_eq!(payload["error"]["message"], message);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn admitted_error_finalizer_preserves_body_overflow_retry_policy() {
        let mut app = App::new(
            RouterService::builder()
                .get("/overflow", |_ctx: RequestContext| async {
                    Err::<&str, _>(EdgeError::payload_too_large(
                        crate::RequestBodyOverflowOrigin::Inbound,
                    ))
                })
                .build(),
        );
        app.set_admitted_error_response_finalizer(|_, response| {
            *response = response_builder()
                .header("retry-after", "120")
                .header("x-finalized", "yes")
                .body(Body::empty())
                .unwrap();
        });
        let response = complete_envelope(
            managed_dispatch(
                &app,
                Method::GET,
                "/overflow",
                FrameworkErrorDetail::CategoryOnly,
            )
            .await,
        );
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(response.headers()["x-finalized"], "yes");
        assert!(!response.headers().contains_key("retry-after"));
    }

    #[tokio::test]
    async fn admitted_error_finalizer_bypasses_ok_and_errors_without_geo_outcomes() {
        let mut app = App::new(
            RouterService::builder()
                .get("/{status}", |ctx: RequestContext| async move {
                    let status = match ctx.uri().path() {
                        "/401" => StatusCode::UNAUTHORIZED,
                        "/404" => StatusCode::NOT_FOUND,
                        _ => StatusCode::OK,
                    };
                    Ok::<_, EdgeError>(
                        response_builder()
                            .status(status)
                            .body(Body::empty())
                            .unwrap(),
                    )
                })
                .build(),
        );
        app.set_admitted_error_response_finalizer(|_, _| panic!("must not finalize"));
        for (path, status) in [
            ("/200", StatusCode::OK),
            ("/401", StatusCode::UNAUTHORIZED),
            ("/404", StatusCode::NOT_FOUND),
        ] {
            let envelope =
                managed_dispatch(&app, Method::GET, path, FrameworkErrorDetail::CategoryOnly).await;
            assert!(envelope.failure_classification().is_none());
            assert_eq!(complete_envelope(envelope).status(), status);
        }
        let detached = app.detached_ingress_error_egress(
            EdgeError::uri_too_long("private"),
            Method::GET,
            app.monotonic_now(),
        );
        assert_eq!(
            complete_dispatch(detached).status(),
            StatusCode::URI_TOO_LONG
        );
        let head = IngressHeadParts::new(
            Method::GET,
            "/200".parse().unwrap(),
            Version::HTTP_11,
            HeaderMap::new(),
        );
        let IngressBeginOutcome::Admitted(prepared) =
            app.begin_ingress(head, app.monotonic_now()).unwrap()
        else {
            panic!("admission");
        };
        assert_eq!(
            complete_envelope(
                app.admitted_error_egress(prepared, EdgeError::bad_request("conversion"))
            )
            .status(),
            StatusCode::BAD_REQUEST
        );
        app.set_ingress_admission_policy(|_| AdmissionDecision::Refuse {
            completion: ResponseEgressCompletion::empty(),
            response: response_builder()
                .status(StatusCode::FORBIDDEN)
                .body(Body::empty())
                .unwrap(),
        });
        let request = request_builder().uri("/200").body(Body::empty()).unwrap();
        let refused = app
            .dispatch_ingress(
                request,
                app.monotonic_now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .unwrap();
        assert_eq!(complete_dispatch(refused).status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn geo_legacy_dispatch_ignores_forged_extensions() {
        use crate::geo::{GeoError, GeoOutcome, GeoProviderId, GeoStatus};
        use crate::params::PathParams;
        let forged = GeoOutcome::Selected {
            provider: GeoProviderId::new("forged").unwrap(),
            status: GeoStatus::Error(GeoError::ProviderFailure),
        };
        let mut unmanaged = request_builder().body(Body::empty()).unwrap();
        unmanaged.extensions_mut().insert(forged.clone());
        assert_eq!(
            RequestContext::new(unmanaged, PathParams::default()).geo(),
            &GeoOutcome::NoSelection
        );
        let legacy = App::new(
            RouterService::builder()
                .get("/legacy", |ctx: RequestContext| async move {
                    assert_eq!(ctx.geo(), &GeoOutcome::NoSelection);
                    Ok::<_, EdgeError>("legacy")
                })
                .build(),
        );
        let mut legacy_request = request_builder()
            .uri("/legacy")
            .body(Body::empty())
            .unwrap();
        legacy_request.extensions_mut().insert(forged.clone());
        let legacy_head = IngressHeadParts::from_request(
            &legacy_request,
            IngressHeadAccounting::HostManaged,
            IngressFraming::HostManaged,
        );
        let IngressBeginOutcome::Admitted(legacy_prepared) = legacy
            .begin_ingress(legacy_head, legacy.monotonic_now())
            .unwrap()
        else {
            panic!("admission")
        };
        let legacy_response = complete_envelope(
            legacy
                .dispatch_admitted(legacy_prepared, legacy_request)
                .await,
        );
        assert_eq!(legacy_response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn client_info_snapshot_survives_hook_middleware_and_handler_mutation() {
        use crate::client_info::{
            Capture, ClientAddress, ClientInfo, ClientIpSource, UnavailableReason,
        };
        use crate::params::PathParams;
        use crate::pre_dispatch::PreDispatchRequest;
        use crate::router::PreDispatchHook;
        use std::sync::atomic::{AtomicBool, Ordering};
        fn owned() -> ClientInfo {
            ClientInfo::new(
                Capture::Unavailable(UnavailableReason::NotExposed),
                Capture::Captured(ClientAddress::new(
                    "203.0.113.9".parse().unwrap(),
                    ClientIpSource::Fastly,
                )),
                Capture::Unavailable(UnavailableReason::Missing),
                Capture::Unavailable(UnavailableReason::Missing),
            )
        }
        struct Hook;
        #[async_trait(?Send)]
        impl PreDispatchHook for Hook {
            async fn handle(
                &self,
                request: &mut PreDispatchRequest,
            ) -> Result<Option<Response>, EdgeError> {
                assert_eq!(request.client_info(), Some(&owned()));
                request.extensions_mut().insert(ClientInfo::not_exposed());
                request
                    .headers_mut()
                    .insert("x-forwarded-for", HeaderValue::from_static("192.0.2.1"));
                assert_eq!(request.client_info(), Some(&owned()));
                Ok(None)
            }
        }
        struct MutatePublic;
        #[async_trait(?Send)]
        impl Middleware for MutatePublic {
            async fn handle(
                &self,
                mut ctx: RequestContext,
                next: Next<'_>,
            ) -> Result<Response, EdgeError> {
                assert_eq!(ctx.client_info(), Some(&owned()));
                ctx.extensions_mut().remove::<ClientInfo>();
                ctx.headers_mut()
                    .insert("cf-connecting-ip", HeaderValue::from_static("192.0.2.2"));
                assert_eq!(ctx.client_info(), Some(&owned()));
                next.run(ctx).await
            }
        }
        let handled = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&handled);
        let router = RouterService::builder()
            .pre_dispatch_hook(Hook)
            .middleware(MutatePublic)
            .get("/client", move |mut ctx: RequestContext| {
                let handler_seen = Arc::clone(&seen);
                async move {
                    assert_eq!(ctx.client_info(), Some(&owned()));
                    ctx.parts_mut().extensions.insert(ClientInfo::not_exposed());
                    assert_eq!(ctx.client_info(), Some(&owned()));
                    let reconstructed =
                        RequestContext::new(ctx.into_request().unwrap(), PathParams::default());
                    assert_eq!(reconstructed.client_info(), None);
                    handler_seen.store(true, Ordering::SeqCst);
                    Ok::<_, EdgeError>("client")
                }
            })
            .build();
        let app = App::new(router);
        let mut request = request_builder()
            .uri("/client")
            .body(Body::empty())
            .unwrap();
        request.extensions_mut().insert(ClientInfo::not_exposed());
        let head = IngressHeadParts::from_request(
            &request,
            IngressHeadAccounting::HostManaged,
            IngressFraming::HostManaged,
        );
        let IngressBeginOutcome::Admitted(prepared) =
            app.begin_ingress(head, app.monotonic_now()).unwrap()
        else {
            panic!("admission")
        };
        let response = complete_envelope(
            app.dispatch_admitted_with_client_info(
                prepared,
                request,
                FrameworkErrorDetail::Default,
                GeoOutcome::NoSelection,
                owned(),
            )
            .await,
        );
        assert_eq!(response.status(), StatusCode::OK);
        assert!(handled.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn client_info_is_absent_without_an_adapter_snapshot() {
        use crate::client_info::ClientInfo;
        use crate::params::PathParams;
        let mut unmanaged = request_builder().body(Body::empty()).unwrap();
        unmanaged.extensions_mut().insert(ClientInfo::not_exposed());
        assert_eq!(
            RequestContext::new(unmanaged, PathParams::default()).client_info(),
            None
        );
        let app = App::new(
            RouterService::builder()
                .get("/geo-only", |ctx: RequestContext| async move {
                    assert_eq!(ctx.client_info(), None);
                    Ok::<_, EdgeError>("geo-only")
                })
                .build(),
        );
        let mut request = request_builder()
            .uri("/geo-only")
            .body(Body::empty())
            .unwrap();
        request.extensions_mut().insert(ClientInfo::not_exposed());
        let head = IngressHeadParts::from_request(
            &request,
            IngressHeadAccounting::HostManaged,
            IngressFraming::HostManaged,
        );
        let IngressBeginOutcome::Admitted(prepared) =
            app.begin_ingress(head, app.monotonic_now()).unwrap()
        else {
            panic!("admission")
        };
        let response = complete_envelope(
            app.dispatch_admitted_with_geo(
                prepared,
                request,
                FrameworkErrorDetail::Default,
                GeoOutcome::NoSelection,
            )
            .await,
        );
        assert_eq!(response.status(), StatusCode::OK);
    }

    async fn managed_dispatch(
        app: &App,
        method: Method,
        path: &str,
        detail: FrameworkErrorDetail,
    ) -> ResponseEgressEnvelope {
        let request = request_builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .expect("request");
        managed_dispatch_request(app, request, detail).await
    }

    async fn managed_dispatch_request(
        app: &App,
        request: Request,
        detail: FrameworkErrorDetail,
    ) -> ResponseEgressEnvelope {
        let head = IngressHeadParts::from_request(
            &request,
            IngressHeadAccounting::HostManaged,
            IngressFraming::HostManaged,
        );
        let IngressBeginOutcome::Admitted(prepared) = app
            .begin_ingress(head, app.monotonic_now())
            .expect("admission")
        else {
            panic!("admission");
        };
        app.dispatch_admitted_with_framework_error_detail(prepared, request, detail)
            .await
    }

    #[tokio::test]
    async fn native_default_routing_errors_do_not_reflect_path_or_custom_method() {
        let app = App::new(
            RouterService::builder()
                .get("/known", |_ctx: RequestContext| async {
                    Ok::<_, EdgeError>("ok")
                })
                .build(),
        );
        for (method, path, status, fixed) in [
            (
                Method::GET,
                "/private-sentinel",
                StatusCode::NOT_FOUND,
                "route not found",
            ),
            (
                Method::from_bytes(b"PRIVATE-SENTINEL").expect("method"),
                "/known",
                StatusCode::METHOD_NOT_ALLOWED,
                "method not allowed",
            ),
        ] {
            let envelope =
                managed_dispatch(&app, method, path, FrameworkErrorDetail::CategoryOnly).await;
            let failure = envelope.failure_classification().expect("routing category");
            assert!(failure.is_framework_route_error());
            let response = complete_dispatch(IngressDispatchOutcome::Response(Box::new(envelope)));
            assert_eq!(response.status(), status);
            if status == StatusCode::METHOD_NOT_ALLOWED {
                assert_eq!(response.headers()["allow"], "GET, HEAD");
            }
            let payload: serde_json::Value =
                serde_json::from_slice(response.body().as_bytes().expect("body")).expect("json");
            assert_eq!(payload["error"]["message"], fixed);
            assert!(
                !str::from_utf8(response.body().as_bytes().expect("body"))
                    .expect("utf8")
                    .to_ascii_lowercase()
                    .contains("sentinel")
            );
        }
        let legacy = managed_dispatch(
            &app,
            Method::GET,
            "/private-sentinel",
            FrameworkErrorDetail::Default,
        )
        .await;
        let response = complete_dispatch(IngressDispatchOutcome::Response(Box::new(legacy)));
        assert!(
            str::from_utf8(response.body().as_bytes().expect("body"))
                .expect("utf8")
                .contains("private-sentinel")
        );
    }

    #[tokio::test]
    async fn native_routing_detail_preserves_custom_renderer_input_and_handler_errors() {
        let mut app = App::new(
            RouterService::builder()
                .get("/handler", |_ctx: RequestContext| async {
                    Err::<&'static str, _>(EdgeError::not_found("handler-sentinel"))
                })
                .build(),
        );
        let handler = managed_dispatch(
            &app,
            Method::GET,
            "/handler",
            FrameworkErrorDetail::CategoryOnly,
        )
        .await;
        assert!(
            !handler
                .failure_classification()
                .expect("handler error")
                .is_framework_route_error()
        );
        let handler_response =
            complete_dispatch(IngressDispatchOutcome::Response(Box::new(handler)));
        assert!(
            str::from_utf8(handler_response.body().as_bytes().expect("body"))
                .expect("utf8")
                .contains("handler-sentinel")
        );
        let seen = Arc::new(Mutex::new(String::new()));
        let renderer_seen = Arc::clone(&seen);
        app.set_error_response_renderer(move |error| {
            *renderer_seen.lock().expect("seen") = error.to_string();
            Response::new(Body::from("application-owned"))
        });
        let envelope = managed_dispatch(
            &app,
            Method::GET,
            "/route-sentinel",
            FrameworkErrorDetail::CategoryOnly,
        )
        .await;
        assert!(
            envelope
                .failure_classification()
                .expect("routing error")
                .is_framework_route_error()
        );
        let response = complete_dispatch(IngressDispatchOutcome::Response(Box::new(envelope)));
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.body().as_bytes().expect("body"),
            b"application-owned"
        );
        assert!(seen.lock().expect("seen").contains("route-sentinel"));
    }

    #[tokio::test]
    async fn custom_error_response_renderer_handles_admitted_dispatch_errors() {
        let router = RouterService::builder()
            .get("/fails", |_ctx: RequestContext| async move {
                Err::<&'static str, _>(EdgeError::bad_request("private diagnostic"))
            })
            .build();
        let mut app = App::new(router);
        app.set_error_response_renderer(|error| {
            response_builder()
                .status(error.status())
                .header("x-error-renderer", "application")
                .body(Body::from(error.kind()))
                .expect("response")
        });
        let request = request_builder()
            .method(Method::GET)
            .uri("/fails")
            .body(Body::empty())
            .expect("request");

        let response = complete_dispatch(
            app.dispatch_ingress(
                request,
                MonotonicInstant::now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .expect("response"),
        );

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response.headers()["x-error-renderer"], "application");
        assert_eq!(
            response.body().as_bytes().expect("buffered body"),
            b"bad_request"
        );
    }

    #[test]
    fn custom_error_response_renderer_handles_detached_ingress_errors() {
        let mut app = App::new(empty_router());
        app.set_error_response_renderer(|error| {
            response_builder()
                .status(error.status())
                .header("x-error-renderer", "application")
                .body(Body::from(error.kind()))
                .expect("response")
        });

        let response = complete_dispatch(app.detached_ingress_error_egress(
            EdgeError::uri_too_long("private diagnostic"),
            Method::GET,
            MonotonicInstant::now(),
        ));

        assert_eq!(response.status(), StatusCode::URI_TOO_LONG);
        assert_eq!(response.headers()["x-error-renderer"], "application");
        assert_eq!(
            response.body().as_bytes().expect("buffered body"),
            b"uri_too_long"
        );
    }

    #[tokio::test]
    async fn custom_error_response_renderer_cannot_remove_required_allow_header() {
        let router = RouterService::builder()
            .get("/known", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("unexpected")
            })
            .build();
        let mut app = App::new(router);
        app.set_error_response_renderer(|_error| Response::new(Body::from("bounded error")));
        let request = request_builder()
            .method(Method::POST)
            .uri("/known")
            .body(Body::empty())
            .expect("request");

        let response = complete_dispatch(
            app.dispatch_ingress(
                request,
                MonotonicInstant::now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .expect("response"),
        );

        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            response.headers().get("allow").expect("Allow header"),
            "GET, HEAD"
        );
        assert_eq!(
            response.body().as_bytes().expect("buffered body"),
            b"bounded error"
        );
    }

    #[test]
    fn synthesized_headers_preserve_detached_ownership() {
        let mut app = App::new(empty_router());
        let mut headers = HeaderMap::new();
        headers.insert("x-build", HeaderValue::from_static("original"));
        app.set_synthesized_response_headers(headers)
            .expect("configured");
        let calls = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let completed = Arc::clone(&calls);
        let retained = Arc::clone(&drops);
        let mut invalid = HeaderMap::new();
        invalid.insert("content-type", HeaderValue::from_static("text/plain"));
        assert_eq!(
            app.set_synthesized_response_headers(invalid),
            Err(SynthesizedResponseHeadersError::ForbiddenName)
        );
        app.set_detached_response_egress_decision_factory(move |head| {
            let count = Arc::clone(&completed);
            let resource = GrantDropProbe(Arc::clone(&retained));
            DetachedResponseEgressDecision::Send {
                completion: ResponseEgressCompletion::new(move |_| {
                    count.fetch_add(1, Ordering::SeqCst);
                    drop(resource);
                }),
                deadline: head.write_deadline_after(Duration::from_secs(1)),
            }
        });
        let started = app.monotonic_now();
        let IngressDispatchOutcome::Response(envelope) = app.detached_ingress_error_egress(
            EdgeError::uri_too_long("private request"),
            Method::HEAD,
            started,
        ) else {
            panic!("expected detached response");
        };
        app.set_synthesized_response_headers(HeaderMap::new())
            .expect("new policy");
        let Ok((prepared, policy, mut attempt, clock)) =
            envelope.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
        else {
            panic!("valid detached response");
        };
        assert!(!prepared.transmits_body());
        assert_eq!(prepared.into_response().headers()["x-build"], "original");
        assert_eq!(
            policy.write_deadline.instant(),
            started + Duration::from_secs(1)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        assert!(attempt.begin_writing());
        assert!(attempt.complete(clock.now()));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        drop(attempt);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn synthesized_headers_do_not_decorate_routed_errors_or_refusals() {
        let calls = Arc::new(AtomicUsize::new(0));
        let handled = Arc::clone(&calls);
        let mut app = App::new(
            RouterService::builder()
                .get("/", move |_ctx: RequestContext| {
                    handled.fetch_add(1, Ordering::SeqCst);
                    async { Err::<String, _>(EdgeError::bad_request("routed error")) }
                })
                .build(),
        );
        let mut headers = HeaderMap::new();
        headers.insert("x-build", HeaderValue::from_static("configured"));
        app.set_synthesized_response_headers(headers)
            .expect("configured");
        let routed = dispatch_request(&app, Method::GET, "/", Body::empty()).await;
        assert_eq!(routed.status(), StatusCode::BAD_REQUEST);
        assert!(!routed.headers().contains_key("x-build"));
        app.set_ingress_admission_policy(|_| AdmissionDecision::Refuse {
            completion: ResponseEgressCompletion::empty(),
            response: Response::new(Body::from("refused")),
        });
        let refused = dispatch_request(&app, Method::GET, "/", Body::empty()).await;
        assert_eq!(refused.status(), StatusCode::OK);
        assert_eq!(refused.body().as_bytes().expect("refusal body"), b"refused");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!refused.headers().contains_key("x-build"));
    }

    #[tokio::test]
    async fn generated_overflow_retry_after_precedes_synthesized_headers() {
        fn source_error(app: &App, error: EdgeError) -> Response {
            let request = Request::new(Body::empty());
            let head = IngressHeadParts::from_request(
                &request,
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            );
            let IngressBeginOutcome::Admitted(prepared) = app
                .begin_ingress(head, app.monotonic_now())
                .expect("admitted")
            else {
                panic!("admitted");
            };
            complete_envelope(app.admitted_error_egress(prepared, error))
        }
        let mut app = App::new(
            RouterService::builder()
                .get("/", |_ctx: RequestContext| async {
                    Ok::<_, EdgeError>(
                        response_builder()
                            .status(StatusCode::PAYLOAD_TOO_LARGE)
                            .header("retry-after", "120")
                            .body(Body::empty())
                            .expect("upstream"),
                    )
                })
                .build(),
        );
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static("180"));
        headers.insert("x-build", HeaderValue::from_static("configured"));
        headers.insert("allow", HeaderValue::from_static("POST"));
        app.set_synthesized_response_headers(headers)
            .expect("configured");
        app.set_error_response_renderer(|_| {
            response_builder()
                .header("retry-after", "240")
                .body(Body::from("fixed error"))
                .expect("error")
        });
        for origin in [
            crate::RequestBodyOverflowOrigin::Inbound,
            crate::RequestBodyOverflowOrigin::OutboundUpload,
        ] {
            let response = source_error(&app, EdgeError::payload_too_large(origin));
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert!(!response.headers().contains_key("retry-after"));
            assert_eq!(response.headers()["x-build"], "configured");
        }
        let config = source_error(&app, EdgeError::config_out_of_date("private", "field"));
        assert_eq!(config.headers()["retry-after"], "60");
        assert_eq!(config.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(config.headers()["x-build"], "configured");
        assert_eq!(config.headers().get_all("retry-after").iter().count(), 1);
        let wrong_method = dispatch_request(&app, Method::POST, "/", Body::empty()).await;
        assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(wrong_method.headers()["x-build"], "configured");
        assert_eq!(wrong_method.headers()["allow"], "GET, HEAD");
        assert_eq!(wrong_method.headers().get_all("allow").iter().count(), 1);
        let upstream = dispatch_request(&app, Method::GET, "/", Body::empty()).await;
        assert_eq!(upstream.headers()["retry-after"], "120");
        assert!(!upstream.headers().contains_key("x-build"));
    }

    #[tokio::test]
    async fn synthesized_headers_survive_begin_failure_without_reentering_application_code() {
        let drops = Arc::new(AtomicUsize::new(0));
        let retained = Arc::clone(&drops);
        let mut app = App::new(
            RouterService::builder()
                .get("/", |_ctx: RequestContext| async {
                    Ok::<_, EdgeError>(
                        response_builder()
                            .header("trailer", "private")
                            .body(Body::from("x"))
                            .expect("invalid response"),
                    )
                })
                .build(),
        );
        let mut headers = HeaderMap::new();
        headers.insert("x-build", HeaderValue::from_static("configured"));
        app.set_synthesized_response_headers(headers)
            .expect("configured");
        app.set_error_response_renderer(|_| panic!("fallback must not invoke renderer"));
        let mut invalid = HeaderMap::new();
        invalid.insert(
            "x-build",
            HeaderValue::from_str(&"a".repeat(4096)).expect("field"),
        );
        assert_eq!(
            app.set_synthesized_response_headers(invalid),
            Err(SynthesizedResponseHeadersError::TooManyBytes)
        );
        app.set_ingress_admission_policy(move |head| {
            let owned = GrantDropProbe(Arc::clone(&retained));
            AdmissionDecision::Admit {
                grant: IngressGrant::empty(),
                completion: ResponseEgressCompletion::new(move |_| drop(owned)),
                read_deadline: head.read_deadline_after(Duration::from_secs(1)),
            }
        });
        let IngressDispatchOutcome::Response(envelope) = app
            .dispatch_ingress(
                Request::new(Body::empty()),
                app.monotonic_now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .expect("dispatch")
        else {
            panic!("response");
        };
        let Err(failure) = envelope.begin(ResponseEgressFramingMode::ExplicitBufferedLength) else {
            panic!("framing failure");
        };
        let (mut attempt, clock, cause) = failure.into_parts();
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        assert!(attempt.begin_fallback(cause));
        let prepared = attempt
            .prepare_response(
                ResponseEgressFramingMode::ExplicitBufferedLength,
                &Method::GET,
                response_builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Body::from("fixed fallback"))
                    .expect("fallback"),
            )
            .expect("prepared fallback");
        assert_eq!(prepared.into_response().headers()["x-build"], "configured");
        assert!(attempt.begin_writing());
        assert!(attempt.finish_fallback(
            crate::ResponseEgressFallbackDisposition::Completed,
            clock.now()
        ));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        drop(attempt);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn custom_renderer_cannot_add_retry_after_to_body_overflow() {
        let mut app = App::new(empty_router());
        app.set_error_response_renderer(|error| {
            assert_eq!(error.kind(), "payload_too_large");
            response_builder()
                .status(StatusCode::BAD_REQUEST)
                .header("retry-after", "120")
                .body(Body::from("bounded error"))
                .expect("response")
        });
        let error = Body::from("over cap")
            .into_bytes_bounded(1)
            .await
            .expect_err("overflow");
        let response = app.render_error_response(error);
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(response.headers().get("retry-after").is_none());
    }

    #[test]
    fn custom_renderer_overflow_marker_cannot_override_config_retry_policy() {
        let mut app = App::new(empty_router());
        app.set_error_response_renderer(|_| {
            EdgeError::payload_too_large(crate::RequestBodyOverflowOrigin::Inbound)
                .into_response()
                .expect("renderer response")
        });
        for error in [
            EdgeError::config_out_of_date("stale", "field"),
            EdgeError::store_extraction(StoreExtractionReason::MissingSecret, "missing", None),
        ] {
            let response = app.render_error_response(error);
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                response
                    .headers()
                    .get("retry-after")
                    .expect("required retry"),
                "60"
            );
            let prepared = prepare_response_egress(
                ResponseEgressFramingMode::ExplicitBufferedLength,
                &Method::POST,
                response,
            )
            .expect("prepared")
            .into_response();
            assert_eq!(
                prepared
                    .headers()
                    .get("retry-after")
                    .expect("retry survives egress"),
                "60"
            );
        }
    }

    #[test]
    fn custom_error_response_renderer_cannot_remove_config_retry_after_header() {
        let mut app = App::new(empty_router());
        app.set_error_response_renderer(|_error| {
            response_builder()
                .header("retry-after", "1")
                .body(Body::from("bounded error"))
                .expect("response")
        });

        for error in [
            EdgeError::config_out_of_date("stale config", "feature.enabled"),
            EdgeError::StoreExtraction {
                reason: StoreExtractionReason::MissingSecret,
                message: "missing secret".to_owned(),
                field_path: Some("credentials.token".to_owned()),
            },
        ] {
            let response = app.render_error_response(error);

            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                response
                    .headers()
                    .get("retry-after")
                    .expect("Retry-After header"),
                "60"
            );
            assert_eq!(
                response.body().as_bytes().expect("buffered body"),
                b"bounded error"
            );
        }
    }

    #[test]
    fn custom_renderer_nominations_cannot_remove_required_config_retry_after() {
        let mut app = App::new(empty_router());
        app.set_error_response_renderer(|_| {
            response_builder()
                .status(StatusCode::ACCEPTED)
                .header("connection", "rEtRy-AfTeR, x-renderer-hop")
                .header("retry-after", "1")
                .header("x-renderer-hop", "private")
                .body(Body::from("bounded error"))
                .expect("renderer response")
        });
        for error in [
            EdgeError::config_out_of_date("stale", "field"),
            EdgeError::store_extraction(StoreExtractionReason::MissingSecret, "missing", None),
        ] {
            let response = complete_dispatch(app.detached_ingress_error_egress(
                error,
                Method::POST,
                app.monotonic_now(),
            ));
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response.headers().get_all("retry-after").iter().count(), 1);
            assert_eq!(response.headers()["retry-after"], "60");
            assert!(
                response
                    .extensions()
                    .get::<RequiredErrorResponseHeaders>()
                    .is_none()
            );
            assert!(!response.headers().contains_key("connection"));
            assert!(!response.headers().contains_key("x-renderer-hop"));
            assert_eq!(response.body().as_bytes().expect("body"), b"bounded error");
        }
    }

    #[test]
    fn custom_renderer_required_headers_do_not_hide_invalid_framing() {
        use crate::response_egress_framing::{
            ResponseEgressFramingError, ResponseEgressFramingMode, prepare_response_egress,
        };
        for (headers, expected) in [
            (
                vec![("connection", "retry-after, bad name")],
                ResponseEgressFramingError::InvalidConnectionHeader,
            ),
            (
                vec![
                    ("connection", "content-length"),
                    ("content-length", "bogus"),
                ],
                ResponseEgressFramingError::InvalidContentLength,
            ),
            (
                vec![
                    ("connection", "content-length"),
                    ("content-length", "1"),
                    ("content-length", "2"),
                ],
                ResponseEgressFramingError::InvalidContentLength,
            ),
            (
                vec![("connection", "trailer"), ("trailer", "x-end")],
                ResponseEgressFramingError::UnsupportedTrailers,
            ),
        ] {
            let mut app = App::new(empty_router());
            app.set_error_response_renderer(move |_| {
                let mut builder = response_builder();
                for (name, value) in &headers {
                    builder = builder.header(*name, *value);
                }
                builder.body(Body::from("error")).expect("renderer")
            });
            let response =
                app.render_error_response(EdgeError::config_out_of_date("stale", "field"));
            let actual = prepare_response_egress(
                ResponseEgressFramingMode::ExplicitBufferedLength,
                &Method::GET,
                response,
            )
            .err()
            .expect("invalid renderer framing");
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn fallback_drain_renderer_nominations_cannot_remove_required_allow() {
        let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
        let grant_drops = Arc::new(AtomicUsize::new(0));
        configure_fallback_policy(
            &mut app,
            &grant_drops,
            4,
            Deadline::after(Duration::from_secs(1)),
            buffered_terminal(StatusCode::PAYLOAD_TOO_LARGE, "exceeded", b"over"),
            buffered_terminal(StatusCode::REQUEST_TIMEOUT, "timeout", b"late"),
        );
        app.set_error_response_renderer(|_| {
            response_builder()
                .status(StatusCode::ACCEPTED)
                .header("connection", "aLlOw")
                .header("connection", "x-renderer-hop")
                .header("allow", "DELETE")
                .header("x-renderer-hop", "private")
                .body(Body::from("bounded error"))
                .expect("renderer response")
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        app.set_response_egress_observer(AppEgressObserver(Arc::clone(&reports)));
        let polls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&polls);
        let retained = Arc::clone(&grant_drops);
        let mut chunks = [Bytes::from_static(b"ab"), Bytes::from_static(b"cd")].into_iter();
        let body = Body::stream(poll_fn(move |_| {
            assert_eq!(retained.load(Ordering::SeqCst), 0);
            counted.fetch_add(1, Ordering::SeqCst);
            Poll::Ready(chunks.next())
        }));
        let response = dispatch_fallback(&app, body).await;
        assert_eq!(polls.load(Ordering::SeqCst), 3);
        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(response.headers().get_all("allow").iter().count(), 1);
        assert_eq!(response.headers()["allow"], "GET, HEAD");
        assert!(
            response
                .extensions()
                .get::<RequiredErrorResponseHeaders>()
                .is_none()
        );
        assert!(!response.headers().contains_key("connection"));
        assert!(!response.headers().contains_key("x-renderer-hop"));
        assert_eq!(response.body().as_bytes().expect("body"), b"bounded error");
        assert_eq!(reports.lock().expect("reports").len(), 1);
        assert_no_fallback_dispatch(&handler_calls, &middleware_calls);
    }

    #[test]
    fn custom_error_response_renderer_does_not_add_retry_after_to_generic_503() {
        let mut app = App::new(empty_router());
        app.set_error_response_renderer(|_error| Response::new(Body::from("bounded error")));

        let response = app.render_error_response(EdgeError::service_unavailable("busy"));

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(response.headers().get("retry-after").is_none());
    }

    #[tokio::test]
    async fn fallback_body_overflow_precedes_method_not_allowed() {
        let router = RouterService::builder()
            .get("/known", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("unexpected")
            })
            .build();
        let mut app = App::new(router);
        app.set_ingress_admission_policy(|head| AdmissionDecision::ReadBodyBeforeFallback {
            completion: ResponseEgressCompletion::empty(),
            grant: IngressGrant::empty(),
            max_body_bytes: 4,
            read_deadline: head.read_deadline_after(Duration::from_secs(1)),
            on_exceeded: BufferedIngressResponse::text(StatusCode::PAYLOAD_TOO_LARGE, "too large"),
            on_timeout: BufferedIngressResponse::text(StatusCode::REQUEST_TIMEOUT, "timeout"),
        });
        let request = request_builder()
            .method(Method::POST)
            .uri("/known")
            .body(Body::stream(iter([
                Bytes::from_static(b"abcd"),
                Bytes::from_static(b"e"),
            ])))
            .expect("request");

        let response = complete_dispatch(
            app.dispatch_ingress(
                request,
                MonotonicInstant::now(),
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .expect("response"),
        );

        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn fallback_body_zero_cap_accepts_only_empty_body() {
        let mut app = App::new(empty_router());
        app.set_ingress_admission_policy(|head| AdmissionDecision::ReadBodyBeforeFallback {
            completion: ResponseEgressCompletion::empty(),
            grant: IngressGrant::empty(),
            max_body_bytes: 0,
            read_deadline: head.read_deadline_after(Duration::from_secs(1)),
            on_exceeded: BufferedIngressResponse::text(StatusCode::PAYLOAD_TOO_LARGE, "too large"),
            on_timeout: BufferedIngressResponse::text(StatusCode::REQUEST_TIMEOUT, "timeout"),
        });

        for (body, expected) in [
            (Body::empty(), StatusCode::NOT_FOUND),
            (Body::from_bytes("a"), StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let request = request_builder()
                .method(Method::POST)
                .uri("/missing")
                .body(body)
                .expect("request");
            let response = complete_dispatch(
                app.dispatch_ingress(
                    request,
                    MonotonicInstant::now(),
                    IngressHeadAccounting::HostManaged,
                    IngressFraming::HostManaged,
                )
                .await
                .expect("response"),
            );

            assert_eq!(response.status(), expected);
        }
    }

    #[tokio::test]
    async fn fallback_body_deadline_precedes_body_poll_and_not_found() {
        let start = MonotonicInstant::now();
        let body_polls = Arc::new(AtomicUsize::new(0));
        let observed_polls = Arc::clone(&body_polls);
        let body = Body::stream(poll_fn(move |_| {
            observed_polls.fetch_add(1, Ordering::SeqCst);
            Poll::Ready(Some(Bytes::from_static(b"a")))
        }));
        let mut app = App::new(empty_router());
        app.set_monotonic_clock(MonotonicClock::new(move || start));
        app.set_ingress_admission_policy(|head| AdmissionDecision::ReadBodyBeforeFallback {
            completion: ResponseEgressCompletion::empty(),
            grant: IngressGrant::empty(),
            max_body_bytes: 4_096,
            read_deadline: Deadline::at_instant(head.request_start()),
            on_exceeded: BufferedIngressResponse::text(StatusCode::PAYLOAD_TOO_LARGE, "too large"),
            on_timeout: BufferedIngressResponse::text(
                StatusCode::GATEWAY_TIMEOUT,
                "fallback timeout",
            ),
        });
        let request = request_builder()
            .method(Method::POST)
            .uri("/missing")
            .body(body)
            .expect("request");

        let response = complete_dispatch(
            app.dispatch_ingress(
                request,
                start,
                IngressHeadAccounting::HostManaged,
                IngressFraming::HostManaged,
            )
            .await
            .expect("response"),
        );

        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(
            response.body().as_bytes().expect("buffered body"),
            b"fallback timeout"
        );
        assert_eq!(body_polls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn fallback_grant_is_live_during_exact_cap_eof_and_drops_before_egress() {
        let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
        let grant_drops = Arc::new(AtomicUsize::new(0));
        configure_fallback_policy(
            &mut app,
            &grant_drops,
            4,
            Deadline::after(Duration::from_secs(1)),
            buffered_terminal(StatusCode::PAYLOAD_TOO_LARGE, "exceeded", b"over"),
            buffered_terminal(StatusCode::GATEWAY_TIMEOUT, "timeout", b"late"),
        );
        let observed_drops = Arc::clone(&grant_drops);
        let mut poll = 0_usize;
        let body = Body::stream(poll_fn(move |_| {
            assert_eq!(observed_drops.load(Ordering::SeqCst), 0);
            let next = match poll {
                0 => Some(Bytes::from_static(b"ab")),
                1 => Some(Bytes::from_static(b"cd")),
                2 => None,
                _ => panic!("body polled after EOF"),
            };
            poll += 1;
            Poll::Ready(next)
        }));
        let head = IngressHeadParts::new(
            Method::POST,
            "/known".parse().expect("URI"),
            Version::HTTP_11,
            HeaderMap::new(),
        );
        let IngressBeginOutcome::Admitted(prepared) = app
            .begin_ingress(head, MonotonicInstant::now())
            .expect("begin ingress")
        else {
            panic!("expected admission");
        };
        let request = request_builder()
            .method(Method::POST)
            .uri("/known")
            .body(body)
            .expect("request");

        let egress = app.dispatch_admitted(prepared, request).await;

        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        assert_eq!(
            complete_envelope(egress).status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_no_fallback_dispatch(&handler_calls, &middleware_calls);
    }

    #[tokio::test]
    async fn fallback_overflow_returns_exact_application_response_and_drops_grant_once() {
        let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
        let grant_drops = Arc::new(AtomicUsize::new(0));
        configure_fallback_policy(
            &mut app,
            &grant_drops,
            4,
            Deadline::after(Duration::from_secs(1)),
            buffered_terminal(
                StatusCode::PAYLOAD_TOO_LARGE,
                "exceeded",
                b"limit\0exceeded",
            ),
            buffered_terminal(StatusCode::GATEWAY_TIMEOUT, "timeout", b"late"),
        );
        let observed_drops = Arc::clone(&grant_drops);
        let body = Body::stream(
            iter([Bytes::from_static(b"abcd"), Bytes::from_static(b"e")]).inspect(move |_| {
                assert_eq!(observed_drops.load(Ordering::SeqCst), 0);
            }),
        );

        let response = dispatch_fallback(&app, body).await;

        assert_buffered_terminal_response(
            &response,
            StatusCode::PAYLOAD_TOO_LARGE,
            "exceeded",
            b"limit\0exceeded",
        );
        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        assert_no_fallback_dispatch(&handler_calls, &middleware_calls);
    }

    #[tokio::test]
    async fn fallback_deadline_expiry_returns_exact_application_response_and_drops_grant_once() {
        let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
        let start = MonotonicInstant::now();
        let deadline = start.checked_add(Duration::from_secs(1)).expect("deadline");
        let now = Arc::new(Mutex::new(start));
        let observed_now = Arc::clone(&now);
        app.set_monotonic_clock(MonotonicClock::new(move || {
            *observed_now.lock().expect("clock lock")
        }));
        let grant_drops = Arc::new(AtomicUsize::new(0));
        configure_fallback_policy(
            &mut app,
            &grant_drops,
            4,
            Deadline::at_instant(deadline),
            buffered_terminal(StatusCode::PAYLOAD_TOO_LARGE, "exceeded", b"over"),
            buffered_terminal(StatusCode::GATEWAY_TIMEOUT, "timeout", b"deadline\0expired"),
        );
        let observed_drops = Arc::clone(&grant_drops);
        let body = Body::stream(poll_fn(move |_| {
            assert_eq!(observed_drops.load(Ordering::SeqCst), 0);
            *now.lock().expect("clock lock") = deadline;
            Poll::Ready(Some(Bytes::from_static(b"a")))
        }));

        let response = dispatch_fallback(&app, body).await;

        assert_buffered_terminal_response(
            &response,
            StatusCode::GATEWAY_TIMEOUT,
            "timeout",
            b"deadline\0expired",
        );
        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        assert_no_fallback_dispatch(&handler_calls, &middleware_calls);
    }

    #[tokio::test]
    async fn fallback_adapter_request_timeout_uses_application_timeout_response() {
        let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
        let grant_drops = Arc::new(AtomicUsize::new(0));
        configure_fallback_policy(
            &mut app,
            &grant_drops,
            4,
            Deadline::after(Duration::from_secs(1)),
            buffered_terminal(StatusCode::PAYLOAD_TOO_LARGE, "exceeded", b"over"),
            buffered_terminal(StatusCode::GATEWAY_TIMEOUT, "timeout", b"adapter timeout"),
        );
        let observed_drops = Arc::clone(&grant_drops);
        let body = Body::from_stream(poll_fn(move |_| {
            assert_eq!(observed_drops.load(Ordering::SeqCst), 0);
            Poll::Ready(Some(Err(EdgeError::request_timeout(
                "adapter deadline wrapper expired",
            ))))
        }));

        let response = dispatch_fallback(&app, body).await;

        assert_buffered_terminal_response(
            &response,
            StatusCode::GATEWAY_TIMEOUT,
            "timeout",
            b"adapter timeout",
        );
        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        assert_no_fallback_dispatch(&handler_calls, &middleware_calls);
    }

    #[tokio::test]
    async fn fallback_non_timeout_source_error_is_preserved_and_drops_grant_once() {
        let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
        let grant_drops = Arc::new(AtomicUsize::new(0));
        configure_fallback_policy(
            &mut app,
            &grant_drops,
            4,
            Deadline::after(Duration::from_secs(1)),
            buffered_terminal(StatusCode::PAYLOAD_TOO_LARGE, "exceeded", b"over"),
            buffered_terminal(StatusCode::GATEWAY_TIMEOUT, "timeout", b"late"),
        );
        let observed_drops = Arc::clone(&grant_drops);
        let body = Body::from_stream(poll_fn(move |_| {
            assert_eq!(observed_drops.load(Ordering::SeqCst), 0);
            Poll::Ready(Some(Err(EdgeError::service_unavailable(
                "source unavailable",
            ))))
        }));

        let response = dispatch_fallback(&app, body).await;

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(response.headers().get("x-fallback-terminal").is_none());
        assert!(
            str::from_utf8(response.body().as_bytes().expect("buffered body"))
                .expect("JSON body")
                .contains("service_unavailable")
        );
        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        assert_no_fallback_dispatch(&handler_calls, &middleware_calls);
    }

    #[test]
    fn cancelling_fallback_dispatch_drops_live_grant_once() {
        let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
        let grant_drops = Arc::new(AtomicUsize::new(0));
        configure_fallback_policy(
            &mut app,
            &grant_drops,
            4,
            Deadline::after(Duration::from_secs(1)),
            buffered_terminal(StatusCode::PAYLOAD_TOO_LARGE, "exceeded", b"over"),
            buffered_terminal(StatusCode::GATEWAY_TIMEOUT, "timeout", b"late"),
        );
        let observed_drops = Arc::clone(&grant_drops);
        let body_polls = Arc::new(AtomicUsize::new(0));
        let observed_polls = Arc::clone(&body_polls);
        let body = Body::stream(poll_fn(move |_| {
            assert_eq!(observed_drops.load(Ordering::SeqCst), 0);
            observed_polls.fetch_add(1, Ordering::SeqCst);
            Poll::Pending::<Option<Bytes>>
        }));
        let head = IngressHeadParts::new(
            Method::POST,
            "/known".parse().expect("URI"),
            Version::HTTP_11,
            HeaderMap::new(),
        );
        let IngressBeginOutcome::Admitted(prepared) = app
            .begin_ingress(head, MonotonicInstant::now())
            .expect("begin ingress")
        else {
            panic!("expected admission");
        };
        let request = request_builder()
            .method(Method::POST)
            .uri("/known")
            .body(body)
            .expect("request");
        let mut dispatch = Box::pin(app.dispatch_admitted(prepared, request));
        let mut cx = Context::from_waker(noop_waker_ref());

        assert!(matches!(dispatch.as_mut().poll(&mut cx), Poll::Pending));
        assert_eq!(body_polls.load(Ordering::SeqCst), 1);
        assert_eq!(grant_drops.load(Ordering::SeqCst), 0);

        drop(dispatch);

        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        assert_no_fallback_dispatch(&handler_calls, &middleware_calls);
    }

    #[tokio::test]
    async fn ordinary_admit_does_not_poll_fallback_bodies() {
        let router = RouterService::builder()
            .get("/known", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("unexpected")
            })
            .build();
        let app = App::new(router);

        for (path, expected) in [
            ("/missing", StatusCode::NOT_FOUND),
            ("/known", StatusCode::METHOD_NOT_ALLOWED),
        ] {
            let body_polls = Arc::new(AtomicUsize::new(0));
            let observed_polls = Arc::clone(&body_polls);
            let body = Body::stream(poll_fn(move |_| {
                observed_polls.fetch_add(1, Ordering::SeqCst);
                Poll::Ready(None::<Bytes>)
            }));
            let request = request_builder()
                .method(Method::POST)
                .uri(path)
                .body(body)
                .expect("request");

            let response = complete_dispatch(
                app.dispatch_ingress(
                    request,
                    MonotonicInstant::now(),
                    IngressHeadAccounting::HostManaged,
                    IngressFraming::HostManaged,
                )
                .await
                .expect("response"),
            );

            assert_eq!(response.status(), expected);
            assert_eq!(body_polls.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn ingress_two_phase_admission_precedes_body_construction() {
        let router = RouterService::builder()
            .post("/upload", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("accepted")
            })
            .build();
        let mut app = App::new(router);
        app.set_ingress_admission_policy(|head| {
            assert!(matches!(
                head.route_resolution(),
                RouteResolution::Matched(metadata) if metadata.pattern() == "/upload"
            ));
            AdmissionDecision::Admit {
                completion: ResponseEgressCompletion::empty(),
                grant: IngressGrant::empty(),
                read_deadline: Deadline::after(Duration::from_secs(1)),
            }
        });
        let head = IngressHeadParts::new(
            Method::POST,
            "/upload".parse().expect("URI"),
            Version::HTTP_11,
            HeaderMap::new(),
        );
        let start = MonotonicInstant::now();

        let IngressBeginOutcome::Admitted(prepared) =
            app.begin_ingress(head, start).expect("begin ingress")
        else {
            panic!("expected admission");
        };
        assert_eq!(prepared.request_start(), start);

        let request = request_builder()
            .method(Method::POST)
            .uri("/upload")
            .body(Body::from("payload"))
            .expect("request");
        let response = app.dispatch_admitted(prepared, request).await;
        assert_eq!(complete_envelope(response).status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn startup_state_forks_router_and_invalidates_old_admission() {
        use crate::extractor::State;

        #[crate::action]
        async fn state(State(value): State<Arc<str>>) -> Result<String, EdgeError> {
            Ok(value.to_string())
        }

        let router = RouterService::builder()
            .get("/state/{id}", state)
            .with_state(Arc::<str>::from("builder"))
            .build();
        let peer = App::new(router.clone());
        let mut app = App::new(router);
        let head = || {
            IngressHeadParts::new(
                Method::GET,
                "/state/42".parse().expect("URI"),
                Version::HTTP_11,
                HeaderMap::new(),
            )
        };
        let IngressBeginOutcome::Admitted(old) = app
            .begin_ingress(head(), MonotonicInstant::now())
            .expect("admission")
        else {
            panic!("expected admission")
        };
        let request = || {
            request_builder()
                .uri("/state/42")
                .body(Body::empty())
                .expect("request")
        };
        app.insert_state(Arc::<str>::from("first"));
        app.insert_state(Arc::<str>::from("startup"));
        assert_eq!(app.router().routes(), peer.router().routes());
        let rejected = complete_envelope(app.dispatch_admitted(old, request()).await);
        assert_eq!(rejected.status(), StatusCode::INTERNAL_SERVER_ERROR);
        for _ in 0..2_u8 {
            let IngressBeginOutcome::Admitted(new) = app
                .begin_ingress(head(), MonotonicInstant::now())
                .expect("admission")
            else {
                panic!("expected admission")
            };
            let response = complete_envelope(app.dispatch_admitted(new, request()).await);
            assert_eq!(response.body().as_bytes().expect("body"), b"startup");
        }
        let response = peer
            .router()
            .oneshot(request())
            .await
            .expect("peer response");
        assert_eq!(response.body().as_bytes().expect("body"), b"builder");
    }

    #[tokio::test]
    async fn startup_router_replacement_rejects_admission_for_a_different_router() {
        #[crate::action]
        async fn route() -> &'static str {
            "replacement"
        }
        let router = || RouterService::builder().get("/startup", route).build();
        let mut app = App::new(router());
        let admit = |application: &App| {
            let head = IngressHeadParts::new(
                Method::GET,
                "/startup".parse().expect("URI"),
                Version::HTTP_11,
                HeaderMap::new(),
            );
            let IngressBeginOutcome::Admitted(admitted) = application
                .begin_ingress(head, MonotonicInstant::now())
                .expect("admission")
            else {
                panic!("expected admission")
            };
            admitted
        };
        let request = || {
            request_builder()
                .uri("/startup")
                .body(Body::empty())
                .expect("request")
        };
        let old = admit(&app);
        app.set_router(router());
        let rejected = complete_envelope(app.dispatch_admitted(old, request()).await);
        assert_eq!(rejected.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let current = complete_envelope(app.dispatch_admitted(admit(&app), request()).await);
        assert_eq!(current.status(), StatusCode::OK);
        assert_eq!(current.body().as_bytes().expect("body"), b"replacement");
    }

    #[test]
    fn default_hooks_use_default_name_and_into_router() {
        assert!(!DefaultHooks::owns_logging());
        for adapter in ["fastly", "custom"] {
            let logging = DefaultHooks::logging_for(adapter);
            assert_eq!(logging.level, LogLevel::Info, "{adapter}: level");
            assert!(logging.endpoint.is_none(), "{adapter}: no endpoint");
            assert!(logging.echo_stdout.is_none(), "{adapter}: default echo");
        }
        let app = App::build::<DefaultHooks>(PlatformMetadata::default()).expect("default app");
        assert_eq!(app.name(), App::default_name());
        assert!(matches!(DefaultHooks::manifest(), BakedManifest::Absent));
        assert_eq!(DefaultHooks::manifest_json(), None);
        assert_eq!(DefaultHooks::stores(), StoresMetadata::default());
        let router = app.into_router();
        assert!(router.routes().is_empty(), "{:?}", router.routes());
    }
}
