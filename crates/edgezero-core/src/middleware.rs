use std::future::Future;
use std::sync::Arc;
use web_time::Instant;

use async_trait::async_trait;

use crate::context::RequestContext;
use crate::error::EdgeError;
use crate::handler::DynHandler;
use crate::http::Response;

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
                let message = err.message();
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
}
