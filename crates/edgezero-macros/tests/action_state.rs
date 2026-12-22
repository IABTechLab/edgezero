//! Integration coverage: `#[action]` composes the `State<T>` extractor with a
//! request-derived extractor (`Query<T>`) and runs end-to-end through the
//! router. Lives in `edgezero-macros/tests` because the `#[action]` macro
//! emits absolute `::edgezero_core::…` paths that only resolve when
//! `edgezero_core` is an external crate (as it is here, via the dev-dep).

#[cfg(test)]
mod tests {
    use edgezero_core::action;
    use edgezero_core::body::Body;
    use edgezero_core::context::RequestContext;
    use edgezero_core::error::EdgeError;
    use edgezero_core::extractor::{FromRequest, Query, State};
    use edgezero_core::handler::{DynHandler as _, IntrospectionNeeds};
    use edgezero_core::http::{Method, StatusCode, request_builder};
    use edgezero_core::introspection::{ManifestJson, RouteTable};
    use edgezero_core::router::RouterService;
    use serde::Deserialize;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone)]
    struct AppState {
        greeting: String,
    }

    #[derive(Deserialize)]
    struct Params {
        n: u32,
    }

    struct RecordingExtractor(String);

    #[async_trait::async_trait(?Send)]
    impl FromRequest for RecordingExtractor {
        async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
            ctx.extensions()
                .get::<Arc<AtomicUsize>>()
                .expect("record calls")
                .fetch_add(1, Ordering::SeqCst);
            Ok(Self(ctx.uri().path().to_owned()))
        }
    }

    #[action]
    async fn handler(
        State(state): State<Arc<AppState>>,
        Query(params): Query<Params>,
    ) -> Result<String, EdgeError> {
        Ok(format!("{}:{}", state.greeting, params.n))
    }

    #[tokio::test]
    async fn action_composes_state_and_query() {
        assert_eq!(handler.introspection_needs(), IntrospectionNeeds::default());
        let service = RouterService::builder()
            .with_state(Arc::new(AppState {
                greeting: "hi".to_owned(),
            }))
            .get("/h", handler)
            .build();

        let request = request_builder()
            .method(Method::GET)
            .uri("/h?n=5")
            .body(Body::empty())
            .expect("request");

        let response = service.oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_bytes().expect("buffered"), b"hi:5");
    }

    #[action(manifest)]
    async fn manifest_only(ManifestJson(_): ManifestJson) -> &'static str {
        "manifest"
    }

    #[action(manifest, routes)]
    async fn manifest_and_routes(
        ManifestJson(_): ManifestJson,
        RouteTable(_): RouteTable,
    ) -> &'static str {
        "manifest and routes"
    }

    #[test]
    fn opted_in_actions_report_their_introspection_needs() {
        for (case, needs, routes) in [
            ("manifest only", manifest_only.introspection_needs(), false),
            (
                "manifest and routes",
                manifest_and_routes.introspection_needs(),
                true,
            ),
        ] {
            assert!(needs.manifest, "{case}: manifest");
            assert_eq!(needs.routes, routes, "{case}: routes");
        }
    }

    #[action]
    async fn direct_context(ctx: RequestContext) -> String {
        ctx.uri().path().to_owned()
    }

    #[action]
    async fn destructured_context(RequestContext(ctx): RequestContext) -> String {
        ctx.uri().path().to_owned()
    }

    #[tokio::test]
    async fn both_context_bindings_receive_the_actual_request() {
        let router = RouterService::builder()
            .get("/direct", direct_context)
            .get("/destructured", destructured_context)
            .build();
        for path in ["/direct", "/destructured"] {
            let request = request_builder().uri(path).body(Body::empty()).expect(path);
            let response = router.oneshot(request).await.expect(path);
            assert_eq!(response.status(), StatusCode::OK, "{path}: status");
            assert_eq!(
                response.body().as_bytes(),
                Some(path.as_bytes()),
                "{path}: actual request path"
            );
        }
    }

    #[action]
    async fn from_extractor(RecordingExtractor(path): RecordingExtractor) -> String {
        path
    }

    #[tokio::test]
    async fn action_invokes_the_extractor_and_returns_its_value() {
        let router = RouterService::builder().get("/spy", from_extractor).build();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut request = request_builder()
            .uri("/spy")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(Arc::clone(&calls));
        let response = router.oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_bytes(), Some(b"/spy".as_slice()));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
