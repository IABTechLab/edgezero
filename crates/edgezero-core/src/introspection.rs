//! Framework-supplied introspection handlers. Bind via `[[triggers.http]]`:
//! `handler = "edgezero_core::introspection::manifest"` etc.

use crate::blob_envelope::BlobEnvelope;
use crate::body::Body;
use crate::context::RequestContext;
use crate::error::EdgeError;
use crate::extractor::FromRequest;
// NOTE: `Response` is an HTTP alias exported from `crate::http`, NOT
// `crate::response` (response.rs itself imports it from crate::http).
use crate::http::{Response, StatusCode, response_builder};
use crate::router::RouteInfo;
use async_trait::async_trait;
use edgezero_core::action;
use serde::Serialize;
use std::sync::Arc;

#[derive(Serialize)]
struct RouteView {
    method: String,
    path: String,
}

/// Extractor for the baked manifest JSON. It is also the payload the router
/// injects (via `dispatch`) for a route whose handler is `#[action(manifest)]`;
/// `from_request` clones it back out. Errors with 500 if the route did not opt
/// into the `manifest` capability (or no manifest was baked).
#[derive(Clone)]
pub struct ManifestJson(pub Arc<str>);

#[async_trait(?Send)]
impl FromRequest for ManifestJson {
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        ctx.extension::<ManifestJson>().ok_or_else(|| {
            EdgeError::internal(anyhow::anyhow!("manifest introspection data not available"))
        })
    }
}

/// Extractor for the live route index. It is also the payload the router injects
/// for a route whose handler is `#[action(routes)]`; `from_request` clones it
/// back out. Errors with 500 if the route did not opt into the `routes`
/// capability.
#[derive(Clone)]
pub struct RouteTable(pub Arc<[RouteInfo]>);

#[async_trait(?Send)]
impl FromRequest for RouteTable {
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        ctx.extension::<RouteTable>().ok_or_else(|| {
            EdgeError::internal(anyhow::anyhow!(
                "route-table introspection data not available"
            ))
        })
    }
}

fn json_response(status: StatusCode, body: Body) -> Result<Response, EdgeError> {
    response_builder()
        .status(status)
        .header("content-type", "application/json")
        .body(body)
        .map_err(EdgeError::internal)
}

/// GET — the app manifest as JSON (baked at compile time by `app!`).
#[action(manifest)]
pub async fn manifest(ManifestJson(json): ManifestJson) -> Result<Response, EdgeError> {
    json_response(StatusCode::OK, Body::text(json.to_string()))
}

/// GET — `[{ "method", "path" }]` for every registered route.
#[action(routes)]
pub async fn routes(RouteTable(table): RouteTable) -> Result<Response, EdgeError> {
    let views: Vec<RouteView> = table
        .iter()
        .map(|route| RouteView {
            method: route.method().as_str().to_owned(),
            path: route.path().to_owned(),
        })
        .collect();
    let body = Body::json(&views).map_err(EdgeError::internal)?;
    json_response(StatusCode::OK, body)
}

/// GET — the default config-store envelope `data` (secret-safe: secret
/// fields remain unresolved key-name references).
#[action]
pub async fn config(ctx: RequestContext) -> Result<Response, EdgeError> {
    let binding = ctx
        .config_store_default_binding()
        .ok_or_else(|| EdgeError::not_found("no default config store registered"))?;
    // ConfigStoreError → EdgeError preserves 503/400/500 (see extractor.rs).
    let raw = binding
        .handle
        .get(&binding.default_key)
        .await
        .map_err(EdgeError::from)?
        .ok_or_else(|| EdgeError::not_found("no config blob in default store"))?;
    // Neither error echoes the stored value: a serde parse error embeds the
    // input, and the envelope integrity error is redacted at its source. `raw`
    // is the stored config blob and may hold secrets; this reaches the HTTP body.
    let envelope: BlobEnvelope = serde_json::from_str(&raw).map_err(|_err| {
        EdgeError::internal(anyhow::anyhow!(
            "config blob is not a valid envelope (details redacted)"
        ))
    })?;
    envelope
        .verify()
        .map_err(|err| EdgeError::internal(anyhow::anyhow!("config blob {err}")))?;
    let body = Body::json(&envelope.into_data()).map_err(EdgeError::internal)?;
    json_response(StatusCode::OK, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_store::{
        ConfigStore, ConfigStoreError, ConfigStoreHandle, ready_config_store_bounded_read,
    };
    use crate::http::{Method, Response, request_builder};
    use crate::router::RouterService;
    use crate::store_registry::{ConfigRegistry, ConfigStoreBinding, StoreRegistry};
    use async_trait::async_trait;
    use std::sync::Arc;

    // A config store returning a fixed result for `get`, used to drive the
    // config handler's status-code mapping. Mirrors the pattern in
    // extractor.rs::config_extractor_resolves_from_registry.
    struct StubStore(Result<Option<crate::ConfigValue>, ConfigStoreError>);
    #[async_trait(?Send)]
    impl ConfigStore for StubStore {
        async fn get(&self, _key: &str) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
            match &self.0 {
                Ok(val) => Ok(val.clone()),
                Err(ConfigStoreError::Unavailable { .. }) => {
                    Err(ConfigStoreError::unavailable("down"))
                }
                Err(ConfigStoreError::InvalidKey { .. }) => {
                    Err(ConfigStoreError::invalid_key("bad"))
                }
                Err(_) => Err(ConfigStoreError::internal(anyhow::anyhow!("boom"))),
            }
        }

        ready_config_store_bounded_read!();
    }

    // Collect a buffered response body into JSON (introspection responses are
    // always `BodyPayload::Once`). `Body::to_json` works on the buffered payload.
    fn body_json(resp: Response) -> serde_json::Value {
        resp.into_body().to_json().expect("buffered JSON body")
    }

    // Dispatch through the router so the test checks the public response, including error mapping.
    async fn run_config(backend: Option<StubStore>) -> Response {
        let router = RouterService::builder().get("/c", config).build();
        let mut request = request_builder()
            .method(Method::GET)
            .uri("/c")
            .body(Body::empty())
            .unwrap();
        if let Some(store) = backend {
            let registry: ConfigRegistry = StoreRegistry::single_id(
                "default".to_owned(),
                ConfigStoreBinding {
                    handle: ConfigStoreHandle::new(Arc::new(store)),
                    default_key: "default".to_owned(),
                },
            );
            request.extensions_mut().insert(registry);
        }
        router.oneshot(request).await.unwrap()
    }

    fn valid_envelope_json(data: serde_json::Value) -> String {
        // Build a real envelope so sha/version are correct.
        serde_json::to_string(&BlobEnvelope::new(data, "2026-01-01T00:00:00Z".to_owned())).unwrap()
    }

    #[tokio::test]
    async fn manifest_route_requires_baked_json() {
        let document = serde_json::json!({ "app": { "name": "t" } });
        for (case, baked, expected) in [
            ("baked", Some(document.to_string()), StatusCode::OK),
            ("not baked", None, StatusCode::INTERNAL_SERVER_ERROR),
        ] {
            let builder = RouterService::builder();
            let router = match baked {
                Some(value) => builder.with_manifest_json(value),
                None => builder,
            }
            .get("/m", manifest)
            .build();
            let request = request_builder()
                .method(Method::GET)
                .uri("/m")
                .body(Body::empty())
                .expect(case);
            let response = router.oneshot(request).await.expect(case);
            assert_eq!(response.status(), expected, "{case}: status");
            if expected == StatusCode::OK {
                assert_eq!(
                    response.headers().get("content-type").expect(case),
                    "application/json",
                    "{case}: content type"
                );
                assert_eq!(body_json(response), document, "{case}: JSON document");
            }
        }
    }

    #[tokio::test]
    async fn routes_lists_registered_routes() {
        let router = RouterService::builder().get("/r", routes).build();
        let req = request_builder()
            .method(Method::GET)
            .uri("/r")
            .body(Body::empty())
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get("content-type").unwrap(),
            "application/json"
        );
        // Shape: [{ "method", "path" }] — the /r route itself is present.
        let body = body_json(resp);
        let arr = body.as_array().expect("routes array");
        assert!(
            arr.iter()
                .any(|entry| entry["method"] == "GET" && entry["path"] == "/r")
        );
    }

    #[tokio::test]
    async fn config_route_returns_only_envelope_data_and_maps_store_failures() {
        use serde_json::json;
        let data = json!({ "greeting": "hi", "api_token": "demo_api_token" });
        let mismatch = json!({ "data": {"a": 1_u32}, "generated_at": "t", "sha256": "deadbeef", "version": 1_u32 });
        let unknown_version =
            json!({ "data": {}, "generated_at": "t", "sha256": "x", "version": 99_u32 });
        for (case, store, status) in [
            (
                "valid envelope",
                Some(StubStore(Ok(Some(
                    valid_envelope_json(data.clone()).into(),
                )))),
                StatusCode::OK,
            ),
            ("no store", None, StatusCode::NOT_FOUND),
            (
                "missing blob",
                Some(StubStore(Ok(None))),
                StatusCode::NOT_FOUND,
            ),
            (
                "backend unavailable",
                Some(StubStore(Err(ConfigStoreError::unavailable("x")))),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                "bad key",
                Some(StubStore(Err(ConfigStoreError::invalid_key("x")))),
                StatusCode::BAD_REQUEST,
            ),
            (
                "backend internal failure",
                Some(StubStore(Err(ConfigStoreError::internal(anyhow::anyhow!(
                    "x"
                ))))),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                "malformed envelope",
                Some(StubStore(Ok(Some("not json".into())))),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                "SHA mismatch",
                Some(StubStore(Ok(Some(mismatch.to_string().into())))),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                "unknown version",
                Some(StubStore(Ok(Some(unknown_version.to_string().into())))),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ] {
            let response = run_config(store).await;
            assert_eq!(response.status(), status, "{case}: status");
            if status == StatusCode::OK {
                assert_eq!(
                    body_json(response),
                    data,
                    "{case}: original data including the secret key name"
                );
            }
        }
    }
}
