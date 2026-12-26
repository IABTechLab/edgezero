use std::future::Future;
use std::sync::Arc;

use crate::context::RequestContext;
use crate::error::EdgeError;
use crate::http::HandlerFuture;
use crate::response::IntoResponse;

/// Which introspection payloads a route's handler needs injected at dispatch.
///
/// Reported per handler via [`DynHandler::introspection_needs`]. Handlers written
/// with `#[action(manifest)]` / `#[action(routes)]` set the matching field(s);
/// every other handler reports the default (all-false).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IntrospectionNeeds {
    pub manifest: bool,
    pub routes: bool,
}

impl IntrospectionNeeds {
    /// Whether this handler needs any introspection payload injected.
    #[must_use]
    #[inline]
    pub fn any(self) -> bool {
        self.manifest || self.routes
    }
}

pub trait DynHandler: Send + Sync {
    fn call(&self, ctx: RequestContext) -> HandlerFuture;

    /// Introspection payloads a route bound to this handler needs injected into
    /// the request at dispatch. Defaults to none; `#[action(manifest)]` /
    /// `#[action(routes)]` handlers override it.
    #[inline]
    fn introspection_needs(&self) -> IntrospectionNeeds {
        IntrospectionNeeds::default()
    }
}

impl<F, Fut, Res> DynHandler for F
where
    F: Fn(RequestContext) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Res, EdgeError>> + 'static,
    Res: IntoResponse,
{
    #[inline]
    fn call(&self, ctx: RequestContext) -> HandlerFuture {
        let fut = (self)(ctx);
        Box::pin(async move { fut.await?.into_response() })
    }

    // `missing_trait_methods` (deny) forbids relying on the trait default here;
    // spell out the same all-false result that fn/closure handlers report.
    #[inline]
    fn introspection_needs(&self) -> IntrospectionNeeds {
        IntrospectionNeeds::default()
    }
}

pub type BoxHandler = Arc<dyn DynHandler>;

pub trait IntoHandler {
    fn into_handler(self) -> BoxHandler;
}

impl<H> IntoHandler for H
where
    H: DynHandler + Sized + 'static,
{
    #[inline]
    fn into_handler(self) -> BoxHandler {
        Arc::new(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::Body;
    use crate::http::{Method, StatusCode, request_builder};
    use crate::params::PathParams;

    fn ctx() -> RequestContext {
        let request = request_builder()
            .method(Method::GET)
            .uri("/")
            .body(Body::empty())
            .expect("request");
        RequestContext::new(request, PathParams::default())
    }

    #[tokio::test]
    async fn into_handler_wraps_closure_and_preserves_outcomes() {
        for (case, outcome) in [("success", Ok("hi")), ("error", Err("boom"))] {
            let handler = move |_ctx: RequestContext| async move {
                outcome.map_err(|message| EdgeError::internal(anyhow::anyhow!(message)))
            };
            assert_eq!(
                DynHandler::introspection_needs(&handler),
                IntrospectionNeeds::default(),
                "{case}: ordinary handlers report default introspection needs",
            );
            assert!(
                !IntrospectionNeeds::default().any(),
                "{case}: no introspection needs"
            );

            match (outcome, handler.into_handler().call(ctx()).await) {
                (Ok(expected), Ok(response)) => {
                    assert_eq!(response.status(), StatusCode::OK, "{case}: status");
                    assert_eq!(
                        response.body().as_bytes(),
                        Some(expected.as_bytes()),
                        "{case}: body"
                    );
                }
                (Err(_), Err(error)) => {
                    assert_eq!(
                        error.status(),
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "{case}: status"
                    );
                }
                _ => panic!("{case}: unexpected handler outcome"),
            }
        }
    }
}
