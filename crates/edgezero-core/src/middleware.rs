use std::future::Future;
use std::marker::PhantomData;
use std::sync::Arc;
use web_time::Instant;

use async_trait::async_trait;

use crate::context::RequestContext;
use crate::error::EdgeError;
use crate::handler::DynHandler;
use crate::http::Response;
use crate::request_timing::RequestTimings;

pub type BoxMiddleware = Arc<dyn Middleware>;

pub struct FnMiddleware<F>
where
    F: Send + Sync + 'static,
{
    func: F,
}

impl<F> FnMiddleware<F>
where
    F: Send + Sync + 'static,
{
    #[inline]
    pub fn new(func: F) -> Self {
        Self { func }
    }
}

#[async_trait(?Send)]
impl<F, Fut> Middleware for FnMiddleware<F>
where
    F: Fn(RequestContext, Next<'_>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Response, EdgeError>>,
{
    #[inline]
    async fn handle(&self, ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError> {
        (self.func)(ctx, next).await
    }
}

#[async_trait(?Send)]
pub trait Middleware: Send + Sync + 'static {
    async fn handle(&self, ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError>;
}

pub struct Next<'mw> {
    handler: &'mw dyn DynHandler,
    middlewares: &'mw [BoxMiddleware],
}

impl<'mw> Next<'mw> {
    #[inline]
    pub fn new(middlewares: &'mw [BoxMiddleware], handler: &'mw dyn DynHandler) -> Self {
        Self {
            handler,
            middlewares,
        }
    }

    /// # Errors
    /// Returns whatever error the next middleware or the final handler produces.
    #[inline]
    pub async fn run(self, ctx: RequestContext) -> Result<Response, EdgeError> {
        if let Some((head, tail)) = self.middlewares.split_first() {
            head.handle(ctx, Next::new(tail, self.handler)).await
        } else {
            self.handler.call(ctx).await
        }
    }
}

/// Opt-in, insert-if-absent attachment of a request-local timing handle.
///
/// Register before timing consumers. This never finalizes timings or renders
/// headers. Routes are matched before middleware, so unmatched 404/405 requests
/// bypass attachment. Do not install collectors with `RouterBuilder::with_state`.
pub struct RequestTimingMiddleware<const N: usize, D = ()> {
    data: PhantomData<fn() -> D>,
    excluded_paths: &'static [&'static str],
}

impl<const N: usize, D> Default for RequestTimingMiddleware<N, D> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize, D> RequestTimingMiddleware<N, D> {
    /// Whether this exact URI path, without its query string, is excluded from fresh
    /// installation. Hooks and boundaries that create handles share the list through it.
    #[must_use]
    #[inline]
    pub fn excludes(&self, path: &str) -> bool {
        self.excluded_paths.contains(&path)
    }

    /// Creates attachment middleware with no excluded paths.
    #[must_use]
    #[inline]
    pub const fn new() -> Self {
        Self {
            data: PhantomData,
            excluded_paths: &[],
        }
    }

    /// Excludes exact URI paths for every method, ignoring query strings.
    /// Replaces any previous list. Existing handles are preserved even on excluded paths.
    #[must_use]
    #[inline]
    pub const fn with_excluded_paths(mut self, paths: &'static [&'static str]) -> Self {
        self.excluded_paths = paths;
        self
    }
}

#[async_trait(?Send)]
impl<const N: usize, D: Default + Send + 'static> Middleware for RequestTimingMiddleware<N, D> {
    #[inline]
    async fn handle(&self, mut ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError> {
        if ctx.extensions().get::<RequestTimings<N, D>>().is_none()
            && !self.excludes(ctx.uri().path())
        {
            ctx.extensions_mut().insert(RequestTimings::<N, D>::new());
        }
        next.run(ctx).await
    }
}

pub struct RequestLogger;

#[async_trait(?Send)]
impl Middleware for RequestLogger {
    #[inline]
    async fn handle(&self, ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError> {
        let method = ctx.method().clone();
        let path = ctx.uri().path().to_owned();
        let start = Instant::now();

        match next.run(ctx).await {
            Ok(response) => {
                let status = response.status();
                let elapsed = start.elapsed().as_millis();
                tracing::info!(
                    "request method={} path={} status={} elapsed_ms={}",
                    method,
                    path,
                    status.as_u16(),
                    elapsed
                );
                Ok(response)
            }
            Err(err) => {
                let status = err.status();
                let message = err.operator_message();
                let elapsed = start.elapsed().as_millis();
                tracing::error!(
                    "request method={} path={} status={} error={} elapsed_ms={}",
                    method,
                    path,
                    status.as_u16(),
                    message,
                    elapsed
                );
                Err(err)
            }
        }
    }
}

#[inline]
pub fn middleware_fn<F, Fut>(func: F) -> FnMiddleware<F>
where
    F: Fn(RequestContext, Next<'_>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Response, EdgeError>>,
{
    FnMiddleware::new(func)
}

#[cfg(test)]
mod request_timing_tests {
    use super::*;
    use crate::body::Body;
    use crate::handler::IntoHandler as _;
    use crate::http::{Method, Request, StatusCode, request_builder};
    use crate::params::PathParams;
    use crate::response::response_with_body;
    use crate::router::RouterService;
    use futures::executor::block_on;
    use std::sync::Mutex;
    use std::time::Duration;
    use tower_service::Service as _;

    type Timings = RequestTimings<1>;

    struct BeforeAttachment;
    #[async_trait(?Send)]
    impl Middleware for BeforeAttachment {
        async fn handle(&self, ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError> {
            assert!(ctx.extensions().get::<Timings>().is_none());
            next.run(ctx).await
        }
    }

    struct Capture {
        handles: Arc<Mutex<Vec<Timings>>>,
        short_circuit: bool,
    }

    #[async_trait(?Send)]
    impl Middleware for Capture {
        async fn handle(&self, ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError> {
            let timings = ctx.extensions().get::<Timings>().unwrap().clone();
            self.handles.lock().unwrap().push(timings);
            if self.short_circuit {
                response_with_body(StatusCode::UNAUTHORIZED, Body::text("stopped"))
            } else {
                next.run(ctx).await
            }
        }
    }

    #[crate::action]
    async fn presence(ctx: RequestContext) -> Result<Response, EdgeError> {
        let installed = ctx.extensions().get::<Timings>();
        if let Some(timings) = installed {
            timings.record(0, Duration::from_millis(3)).unwrap();
        }
        response_with_body(
            StatusCode::OK,
            Body::text(if installed.is_some() { "yes" } else { "no" }),
        )
    }

    #[crate::action]
    async fn failure(_ctx: RequestContext) -> Result<Response, EdgeError> {
        Err(EdgeError::bad_request("unchanged timing error"))
    }

    fn request(method: Method, uri: &str) -> Request {
        request_builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .unwrap()
    }

    #[test]
    fn request_timing_exclusions_are_exact_paths_for_every_method_and_query() {
        let router = RouterService::builder()
            .middleware(RequestTimingMiddleware::<1>::default().with_excluded_paths(&["/health"]))
            .get("/health", presence)
            .post("/health", presence)
            .get("/health/", presence)
            .get("/healthy", presence)
            .build();
        for method in [Method::GET, Method::POST] {
            for uri in ["/health", "/health?check=1"] {
                let response = block_on(router.oneshot(request(method.clone(), uri))).unwrap();
                assert_eq!(response.body().as_bytes().unwrap(), b"no");
                let timings = Timings::new();
                timings.record(0, Duration::from_millis(8)).unwrap();
                let mut preinstalled = request(method.clone(), uri);
                preinstalled.extensions_mut().insert(timings.clone());
                let preserved = block_on(router.oneshot(preinstalled)).unwrap();
                assert_eq!(preserved.body().as_bytes().unwrap(), b"yes");
                assert_eq!(
                    timings.snapshot(|view| view.phases).unwrap(),
                    [Some(Duration::from_millis(11))]
                );
            }
        }
        for uri in ["/health/", "/healthy"] {
            let response = block_on(router.oneshot(request(Method::GET, uri))).unwrap();
            assert_eq!(response.body().as_bytes().unwrap(), b"yes");
        }
        let default_router = RouterService::builder()
            .middleware(RequestTimingMiddleware::<1>::default())
            .get("/health", presence)
            .build();
        let response = block_on(default_router.oneshot(request(Method::GET, "/health"))).unwrap();
        assert_eq!(response.body().as_bytes().unwrap(), b"yes");
    }

    #[test]
    fn request_timing_excludes_matches_only_exact_listed_paths() {
        const TIMING: RequestTimingMiddleware<1> =
            RequestTimingMiddleware::new().with_excluded_paths(&["/health", "/ready"]);
        assert!(TIMING.excludes("/health"));
        assert!(TIMING.excludes("/ready"));
        for path in [
            "/health/",
            "/healthy",
            "/Health",
            "/health?check=1",
            "/",
            "",
        ] {
            assert!(!TIMING.excludes(path), "{path:?} must not be excluded");
        }
        assert!(!RequestTimingMiddleware::<1>::default().excludes("/health"));
    }

    #[test]
    fn request_timing_const_exclusions_replace_previous_list() {
        const TIMING: RequestTimingMiddleware<1> = RequestTimingMiddleware::new()
            .with_excluded_paths(&["/health"])
            .with_excluded_paths(&["/ready"]);
        let router = RouterService::builder()
            .middleware(TIMING)
            .get("/health", presence)
            .get("/ready", presence)
            .build();
        for (uri, expected) in [("/health", "yes"), ("/ready", "no")] {
            let response = block_on(router.oneshot(request(Method::GET, uri))).unwrap();
            assert_eq!(response.body().as_bytes().unwrap(), expected.as_bytes());
        }
    }

    #[test]
    fn request_timing_duplicate_installation_preserves_state_and_requests_are_fresh() {
        let handles = Arc::new(Mutex::new(Vec::<Timings>::new()));
        let router = RouterService::builder()
            .middleware(RequestTimingMiddleware::<1>::default())
            .middleware(Capture {
                handles: Arc::clone(&handles),
                short_circuit: false,
            })
            .middleware(RequestTimingMiddleware::<1>::default())
            .get("/timed", presence)
            .build();
        let timings = Timings::new();
        timings.record(0, Duration::from_millis(8)).unwrap();
        let mut preinstalled = request(Method::GET, "/timed");
        preinstalled.extensions_mut().insert(timings.clone());
        let response = block_on(router.oneshot(preinstalled)).unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key("server-timing"));
        assert_eq!(
            timings.snapshot(|view| view.phases).unwrap(),
            [Some(Duration::from_millis(11))]
        );
        for _ in 0_u8..2 {
            block_on(router.oneshot(request(Method::GET, "/timed"))).unwrap();
        }
        let saved = handles.lock().unwrap();
        assert_eq!(saved.len(), 3);
        saved[1].record(0, Duration::from_millis(5)).unwrap();
        assert_eq!(
            saved[1].snapshot(|view| view.phases).unwrap(),
            [Some(Duration::from_millis(8))]
        );
        assert_eq!(
            saved[2].snapshot(|view| view.phases).unwrap(),
            [Some(Duration::from_millis(3))]
        );
        for handle in saved.iter() {
            assert_eq!(
                handle
                    .snapshot(|view| (view.headers_ready, view.request_complete))
                    .unwrap(),
                (None, None)
            );
        }
    }

    #[test]
    fn request_timing_preserves_short_circuits_and_errors_without_finalization() {
        let handles = Arc::new(Mutex::new(Vec::<Timings>::new()));
        let short_router = RouterService::builder()
            .middleware(RequestTimingMiddleware::<1>::default())
            .middleware(Capture {
                handles: Arc::clone(&handles),
                short_circuit: true,
            })
            .get("/timed", presence)
            .build();
        let response = block_on(short_router.oneshot(request(Method::GET, "/timed"))).unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.body().as_bytes().unwrap(), b"stopped");
        assert_eq!(
            handles.lock().unwrap()[0]
                .snapshot(|view| (view.phases, view.request_complete))
                .unwrap(),
            ([None], None)
        );

        let mut router = RouterService::builder()
            .middleware(RequestTimingMiddleware::<1>::default())
            .middleware(Capture {
                handles: Arc::clone(&handles),
                short_circuit: false,
            })
            .get("/error", failure)
            .build();
        let error = block_on(router.call(request(Method::GET, "/error"))).unwrap_err();
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        assert_eq!(error.message(), "unchanged timing error");
        let rendered = block_on(router.oneshot(request(Method::GET, "/error"))).unwrap();
        assert_eq!(rendered.status(), StatusCode::BAD_REQUEST);
        let saved = handles.lock().unwrap();
        assert_eq!(saved.len(), 3);
        for handle in saved.iter() {
            assert_eq!(
                handle
                    .snapshot(|view| (view.headers_ready, view.request_complete))
                    .unwrap(),
                (None, None)
            );
        }
    }

    #[test]
    fn request_timing_runs_after_prior_middleware_and_unmatched_routes_bypass_it() {
        let handles = Arc::new(Mutex::new(Vec::<Timings>::new()));
        let router = RouterService::builder()
            .middleware(RequestTimingMiddleware::<1>::default())
            .middleware(Capture {
                handles: Arc::clone(&handles),
                short_circuit: false,
            })
            .get("/timed", presence)
            .build();
        for (method, uri, status) in [
            (Method::GET, "/missing", StatusCode::NOT_FOUND),
            (Method::POST, "/timed", StatusCode::METHOD_NOT_ALLOWED),
        ] {
            let response = block_on(router.oneshot(request(method, uri))).unwrap();
            assert_eq!(response.status(), status);
        }
        assert!(handles.lock().unwrap().is_empty());

        let ordered = RouterService::builder()
            .middleware(BeforeAttachment)
            .middleware(RequestTimingMiddleware::<1>::default())
            .get("/timed", presence)
            .build();
        assert_eq!(
            block_on(ordered.oneshot(request(Method::GET, "/timed")))
                .unwrap()
                .body()
                .as_bytes()
                .unwrap(),
            b"yes"
        );
    }

    #[test]
    fn request_timing_next_preserves_handler_error() {
        let handler = failure.into_handler();
        let ctx = RequestContext::new(request(Method::GET, "/error"), PathParams::default());
        let error = block_on(
            RequestTimingMiddleware::<1>::default().handle(ctx, Next::new(&[], handler.as_ref())),
        )
        .unwrap_err();
        assert_eq!(error.message(), "unchanged timing error");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::Body;
    use crate::handler::IntoHandler as _;
    use crate::http::{Method, Response, StatusCode, request_builder};
    use crate::params::PathParams;
    use crate::response::response_with_body;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    struct RecordingMiddleware {
        log: Arc<Mutex<Vec<String>>>,
        name: &'static str,
    }

    struct ShortCircuit;

    #[async_trait(?Send)]
    impl Middleware for RecordingMiddleware {
        async fn handle(&self, ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError> {
            self.log.lock().unwrap().push(self.name.to_owned());
            next.run(ctx).await
        }
    }

    #[async_trait(?Send)]
    impl Middleware for ShortCircuit {
        async fn handle(
            &self,
            _ctx: RequestContext,
            _next: Next<'_>,
        ) -> Result<Response, EdgeError> {
            response_with_body(StatusCode::UNAUTHORIZED, Body::empty())
        }
    }

    fn empty_context() -> RequestContext {
        let request = request_builder()
            .method(Method::GET)
            .uri("/test")
            .body(Body::empty())
            .expect("request");
        RequestContext::new(request, PathParams::default())
    }

    async fn ok_handler(_ctx: RequestContext) -> Result<Response, EdgeError> {
        response_with_body(StatusCode::OK, Body::empty())
    }

    #[tokio::test]
    async fn middleware_can_short_circuit() {
        let handler = ok_handler.into_handler();
        let middlewares: Vec<BoxMiddleware> = vec![Arc::new(ShortCircuit)];
        let response = Next::new(&middlewares, handler.as_ref())
            .run(empty_context())
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn middleware_chain_runs_in_order() {
        let handler = ok_handler.into_handler();
        for (case, names) in [
            ("two middlewares", &["first", "second"][..]),
            ("no middleware", &[][..]),
        ] {
            let log = Arc::new(Mutex::new(Vec::new()));
            let middlewares: Vec<BoxMiddleware> = names
                .iter()
                .map(|&name| -> BoxMiddleware {
                    Arc::new(RecordingMiddleware {
                        log: Arc::clone(&log),
                        name,
                    })
                })
                .collect();
            let result = Next::new(&middlewares, handler.as_ref())
                .run(empty_context())
                .await
                .unwrap_or_else(|error| panic!("{case}: {error}"));
            assert_eq!(result.status(), StatusCode::OK, "{case}: status");
            assert_eq!(*log.lock().expect("log"), names, "{case}: middleware calls");
        }
    }

    #[tokio::test]
    async fn middleware_fn_executes_closure() {
        let called = Arc::new(AtomicBool::new(false));
        let outer_flag = Arc::clone(&called);
        let middleware = middleware_fn(move |_ctx, _next| {
            let inner_flag = Arc::clone(&outer_flag);
            async move {
                inner_flag.store(true, Ordering::SeqCst);
                response_with_body(StatusCode::OK, Body::empty())
            }
        });

        let handler = ok_handler.into_handler();
        let middlewares: Vec<BoxMiddleware> = vec![Arc::new(middleware)];
        let response = Next::new(&middlewares, handler.as_ref())
            .run(empty_context())
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        assert!(called.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn request_logger_preserves_handler_outcomes() {
        for (case, error, status) in [
            ("success", false, StatusCode::OK),
            ("error", true, StatusCode::BAD_REQUEST),
        ] {
            let handler = (move |_ctx: RequestContext| async move {
                if error {
                    Err(EdgeError::bad_request("boom"))
                } else {
                    response_with_body(StatusCode::OK, Body::empty())
                }
            })
            .into_handler();
            let outcome = RequestLogger
                .handle(empty_context(), Next::new(&[], handler.as_ref()))
                .await;
            match (error, outcome) {
                (false, Ok(response)) => {
                    assert_eq!(response.status(), status, "{case}: response status");
                }
                (true, Err(err)) => assert_eq!(err.status(), status, "{case}: error status"),
                _ => panic!("{case}: unexpected logger outcome"),
            }
        }
    }

    #[test]
    fn request_logger_emits_approved_operator_diagnostic() {
        use crate::config_diagnostics::{
            ApprovedDiagnostic, ValidationPathSegment, ValidationReport,
        };
        use futures::executor::block_on;
        use std::fmt::{Debug, Write as _};
        use std::sync::Mutex;
        use tracing::subscriber::with_default;
        use tracing::{
            Event, Metadata, Subscriber,
            field::{Field, Visit},
            span::{Attributes, Id, Record},
        };

        struct Capture(Arc<Mutex<String>>);
        #[expect(
            clippy::missing_trait_methods,
            reason = "typed value recording defaults route to record_debug"
        )]
        impl Visit for Capture {
            #[expect(
                clippy::use_debug,
                reason = "tracing Visit supplies values through the Debug trait"
            )]
            fn record_debug(&mut self, _field: &Field, value: &dyn Debug) {
                write!(self.0.lock().expect("capture"), "{value:?}")
                    .expect("String writes cannot fail");
            }
        }
        #[expect(
            clippy::missing_trait_methods,
            clippy::arbitrary_source_item_ordering,
            reason = "subscriber methods follow the trait lifecycle; defaults suffice for scoped capture"
        )]
        impl Subscriber for Capture {
            fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _attributes: &Attributes<'_>) -> Id {
                Id::from_u64(1)
            }
            fn record(&self, _span: &Id, _values: &Record<'_>) {}
            fn record_follows_from(&self, _span: &Id, _follows: &Id) {}
            fn event(&self, event: &Event<'_>) {
                event.record(&mut Self(Arc::clone(&self.0)));
            }
            fn enter(&self, _span: &Id) {}
            fn exit(&self, _span: &Id) {}
        }
        let mut errors = validator::ValidationErrors::new();
        let mut detail = validator::ValidationError::new("unavailable");
        detail.message = Some("UNTRUSTED_LOG_MESSAGE_CANARY".into());
        errors.add("implementation", detail);
        let report = ValidationReport::from_errors(
            &errors,
            &[ApprovedDiagnostic {
                path: &[ValidationPathSegment::Field("implementation")],
                code: "unavailable",
                explanation: "Rebuild CLI and guest with feature bidder-x.",
            }],
        );
        let handler = (move |_ctx: RequestContext| {
            let safe_report = report.clone();
            async move { Err::<Response, EdgeError>(EdgeError::config_validation(safe_report)) }
        })
        .into_handler();
        let output = Arc::new(Mutex::new(String::new()));
        with_default(Capture(Arc::clone(&output)), || {
            let error =
                block_on(RequestLogger.handle(empty_context(), Next::new(&[], handler.as_ref())))
                    .expect_err("refused");
            assert_eq!(error.validation_diagnostics().len(), 1);
        });
        let captured = output.lock().expect("capture");
        assert!(captured.contains("Rebuild CLI and guest with feature bidder-x."));
        assert!(!captured.contains("UNTRUSTED_LOG_MESSAGE_CANARY"));
    }
}
