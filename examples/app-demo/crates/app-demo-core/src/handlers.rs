use std::io::Error as IoError;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use edgezero_core::ResponseEgressDeadline;
use edgezero_core::action;
use edgezero_core::body::Body;
use edgezero_core::context::RequestContext;
use edgezero_core::error::EdgeError;
use edgezero_core::extractor::{
    AppConfig, Headers, Json, Kv, Path, Query, Secrets, State, ValidatedPath,
};
use edgezero_core::http::{self, Method, Response, StatusCode, Uri};
use edgezero_core::outbound::{
    OutboundBatchTermination, OutboundCachePolicy, OutboundCollectedSlot, OutboundFollowFailure,
    OutboundImageFormat, OutboundImageOptimizerOptions, OutboundImageOptimizerRegion,
    OutboundRedirectAction, OutboundRedirectLimit, OutboundRequest, ResponseDecoding,
};
use edgezero_core::response::Text;
use futures::{StreamExt as _, stream};

use crate::{AdmissionLease, config::AppDemoConfig};

const ALLOWED_CONFIG_KEYS: &[&str] = &["greeting", "feature.new_checkout", "service.timeout_ms"];
const DEFAULT_PROXY_BASE: &str = "https://httpbin.org";
const MAX_DECODER_BYTES: u64 = 0x0200_0000;
const MAX_BROTLI_WINDOW_BITS: u8 = 24;
/// Maximum request body size (25 MB, matches KV value limit).
const MAX_BODY_SIZE: usize = 25 * 1024 * 1024;
const MAX_DECODED_RESPONSE_BYTES: u64 = 0x0010_0000;
const MAX_ENCODED_RESPONSE_BYTES: u64 = 0x0020_0000;
const MAX_FANOUT_INPUT_BYTES: usize = 0x4000;
const MAX_FANOUT_REQUESTS: usize = 8;
const MAX_FINAL_RESPONSE_BYTES: u64 = 0x0020_0000;
const MAX_OUTBOUND_REQUEST_BODY_BYTES: u64 = 0x0010_0000;
const MAX_RESPONSE_CHUNK_BYTES: u64 = 0x0001_0000;
const MAX_RESPONSE_HEADER_BYTES: u64 = 0x0001_0000;
const MAX_RESPONSE_HEADER_COUNT: u64 = 100;
// 512 (KV key limit) - 5 (len of "note:") = 507
const MAX_NOTE_ID_LEN: u64 = 507;
const OUTBOUND_BATCH_BUDGET: Duration = Duration::from_secs(5);
const OUTBOUND_FOLLOW_BUDGET: Duration = Duration::from_secs(5);
const OUTBOUND_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const RESPONSE_EGRESS_BUDGET: Duration = Duration::from_secs(2);
const SMOKE_SECRET_MISSING_NAME: &str = "SMOKE_SECRET_MISSING";
const SMOKE_SECRET_NAME: &str = "SMOKE_SECRET";

#[derive(serde::Serialize)]
struct AdmissionView {
    grant_consumed_once: bool,
    route_class: Option<String>,
}

#[derive(serde::Deserialize)]
struct ConfigParams {
    name: String,
}

#[derive(serde::Deserialize)]
struct FanoutRequest {
    paths: Vec<String>,
}

#[derive(serde::Serialize)]
struct FanoutSlot {
    elapsed_ms: Option<u128>,
    index: usize,
    outcome: FanoutSlotOutcome,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
enum FanoutSlotOutcome {
    Error { category: &'static str, status: u16 },
    Response { status: u16 },
    Unresolved,
}

#[derive(serde::Deserialize)]
pub struct EchoBody {
    pub name: String,
}

#[derive(serde::Deserialize)]
pub struct EchoParams {
    pub name: String,
}

#[derive(serde::Deserialize, validator::Validate)]
pub struct NoteIdPath {
    #[validate(length(
        min = 1_u64,
        max = "MAX_NOTE_ID_LEN",
        message = "note id must be 1–507 bytes"
    ))]
    pub id: String,
}

#[derive(serde::Deserialize)]
struct ProxyPath {
    #[serde(default)]
    rest: String,
}

#[action]
pub async fn root() -> Text<&'static str> {
    Text::new("app-demo app")
}

#[action]
pub async fn echo(Path(params): Path<EchoParams>) -> Text<String> {
    Text::new(format!("Hello, {}!", params.name))
}

#[action]
pub async fn headers(Headers(headers): Headers) -> Text<String> {
    let ua = headers
        .get("user-agent")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("(unknown)");
    Text::new(format!("ua={ua}"))
}

#[action]
pub async fn stream() -> Result<Response, EdgeError> {
    let body = Body::stream(
        stream::iter(0_i32..3_i32).map(|index| Bytes::from(format!("chunk {index}\n"))),
    );

    http::response_builder()
        .status(StatusCode::OK)
        .header("content-type", "text/plain; charset=utf-8")
        .body(body)
        .map_err(EdgeError::internal)
}

#[action]
pub async fn echo_json(Json(body): Json<EchoBody>) -> Text<String> {
    Text::new(format!("Hello, {}!", body.name))
}

#[action]
pub async fn admission(RequestContext(ctx): RequestContext) -> Result<Response, EdgeError> {
    let route_class = ctx
        .route_metadata()
        .and_then(|metadata| metadata.class())
        .map(str::to_owned);
    let grant = ctx
        .take_ingress_grant()
        .ok_or_else(|| EdgeError::internal(IoError::other("admission grant was not installed")))?;
    let lease = grant
        .downcast::<AdmissionLease>()
        .map_err(|_grant| EdgeError::internal(IoError::other("admission grant type mismatch")))?;
    if lease.route_class != route_class {
        return Err(EdgeError::internal(IoError::other(
            "admission grant route class mismatch",
        )));
    }
    lease
        .install_response_permit()
        .map_err(EdgeError::internal)?;

    json_response(&AdmissionView {
        grant_consumed_once: ctx.take_ingress_grant().is_none(),
        route_class,
    })
}

#[action]
pub async fn image_demo(RequestContext(ctx): RequestContext) -> Result<Response, EdgeError> {
    let Some(client) = ctx.http_client() else {
        return proxy_not_available_response();
    };
    client
        .with_proxy_marker(false)
        .send(image_demo_request()?)
        .await?
        .into_response()
}

fn image_demo_request() -> Result<OutboundRequest, EdgeError> {
    let options = OutboundImageOptimizerOptions::new()
        .region(OutboundImageOptimizerRegion::UsEast)
        .format(OutboundImageFormat::WebP)
        .width(100)?;
    Ok(
        outbound_policy(OutboundRequest::get("https://httpbin.org/image/jpeg")?)
            .cache_policy(OutboundCachePolicy::PlatformDefault)
            .image_optimizer(options)
            .stream_response(),
    )
}

#[action]
pub async fn fanout(RequestContext(ctx): RequestContext) -> Result<Response, EdgeError> {
    let Some(client) = ctx.http_client() else {
        return proxy_not_available_response();
    };
    let input: FanoutRequest = ctx.json_within(MAX_FANOUT_INPUT_BYTES).await?;
    if input.paths.len() > MAX_FANOUT_REQUESTS {
        return Err(EdgeError::validation(format!(
            "fanout accepts at most {MAX_FANOUT_REQUESTS} paths"
        )));
    }

    let base = ctx
        .variable("API_BASE_URL")
        .unwrap_or_else(|| DEFAULT_PROXY_BASE.to_owned());
    let deadline = ctx.monotonic_clock().deadline_after(OUTBOUND_BATCH_BUDGET);
    let source_uri = Uri::from_static("/fanout");
    let requests = input
        .paths
        .into_iter()
        .map(|path| {
            let target = build_proxy_target(&base, &path, &source_uri)?;
            Ok(outbound_policy(OutboundRequest::new(Method::GET, target)?).deadline(deadline))
        })
        .collect::<Result<Vec<_>, EdgeError>>()?;
    let results = client
        .send_all_until(requests, deadline)
        .await
        .map_err(|failure| failure.into_parts().0)?;
    let (slots, termination) = results.into_parts();
    let output = slots
        .into_iter()
        .enumerate()
        .map(|(index, slot)| fanout_slot(index, slot, termination))
        .collect::<Result<Vec<_>, EdgeError>>()?;

    let mut response = json_response(&output)?;
    response
        .extensions_mut()
        .insert(ResponseEgressDeadline::after(RESPONSE_EGRESS_BUDGET));
    Ok(response)
}

#[action]
pub async fn follow_demo(RequestContext(ctx): RequestContext) -> Result<Response, EdgeError> {
    let Some(client) = ctx.http_client() else {
        return proxy_not_available_response();
    };
    let base = ctx
        .variable("API_BASE_URL")
        .unwrap_or_else(|| DEFAULT_PROXY_BASE.to_owned());
    let allowed = base.parse::<Uri>().map_err(|_error| {
        EdgeError::internal(IoError::other("invalid configured outbound base URI"))
    })?;
    let target = build_proxy_target(&base, "redirect/1", &Uri::from_static("/follow"))?;
    if !follow_target_allowed(&allowed, &target) {
        return follow_denied_response();
    }
    let deadline = ctx.monotonic_clock().deadline_after(OUTBOUND_FOLLOW_BUDGET);
    let request = outbound_policy(OutboundRequest::new(Method::GET, target)?).deadline(deadline);
    let allowed_origin = request.uri().clone();
    let followed = client
        .follow(request, OutboundRedirectLimit::new(4)?, move |redirect| {
            if redirect
                .prepared_request()
                .is_some_and(|next| follow_target_allowed(&allowed_origin, next.uri()))
            {
                Ok(OutboundRedirectAction::FollowPrepared)
            } else {
                Err(EdgeError::bad_request("redirect target is not allowed"))
            }
        })
        .await;
    let result = match followed {
        Ok(result) => result,
        Err(OutboundFollowFailure::Hop { error, .. }) => return Err(error),
        Err(OutboundFollowFailure::Policy { .. }) => return follow_denied_response(),
    };
    let (upstream, _, redirects_followed, _) = result.into_parts();
    let mut response = upstream.into_response()?;
    response.headers_mut().insert(
        "x-follow-redirects",
        http::HeaderValue::from(redirects_followed),
    );
    Ok(response)
}

fn follow_denied_response() -> Result<Response, EdgeError> {
    http::response_builder()
        .status(StatusCode::FORBIDDEN)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Body::text("redirect target is not allowed\n"))
        .map_err(EdgeError::internal)
}

fn follow_target_allowed(allowed: &Uri, target: &Uri) -> bool {
    matches!(allowed.scheme_str(), Some("http" | "https"))
        && allowed
            .authority()
            .is_some_and(|authority| !authority.as_str().contains('@'))
        && target.scheme() == allowed.scheme()
        && target.authority() == allowed.authority()
}

#[action]
pub async fn proxy_demo(RequestContext(ctx): RequestContext) -> Result<Response, EdgeError> {
    let params: ProxyPath = ctx.path()?;
    let http_client = ctx
        .http_client()
        .map(|client| client.with_proxy_marker(false));
    let base = ctx
        .variable("API_BASE_URL")
        .unwrap_or_else(|| DEFAULT_PROXY_BASE.to_owned());
    let request = ctx.into_request()?;
    let target = build_proxy_target(&base, &params.rest, request.uri())?;
    let outbound_request = outbound_policy(OutboundRequest::from_request(request, target)?)
        .response_decoding(ResponseDecoding::Original);

    if let Some(client) = http_client {
        client.send(outbound_request).await?.into_response()
    } else {
        proxy_not_available_response()
    }
}

fn error_category(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST => "bad_request",
        StatusCode::BAD_GATEWAY => "bad_gateway",
        StatusCode::GATEWAY_TIMEOUT => "gateway_timeout",
        StatusCode::REQUEST_TIMEOUT => "request_timeout",
        StatusCode::UNPROCESSABLE_ENTITY => "validation",
        _ => "error",
    }
}

fn fanout_slot(
    index: usize,
    slot_result: OutboundCollectedSlot,
    termination: OutboundBatchTermination,
) -> Result<FanoutSlot, EdgeError> {
    match slot_result {
        OutboundCollectedSlot::Resolved(slot) => {
            let outcome = match slot.outcome {
                Ok(response) => FanoutSlotOutcome::Response {
                    status: response.status().as_u16(),
                },
                Err(error) => FanoutSlotOutcome::Error {
                    category: error_category(error.status()),
                    status: error.status().as_u16(),
                },
            };
            Ok(FanoutSlot {
                elapsed_ms: Some(slot.elapsed.as_millis()),
                index,
                outcome,
            })
        }
        OutboundCollectedSlot::Unresolved if termination == OutboundBatchTermination::Cutoff => {
            Ok(FanoutSlot {
                elapsed_ms: None,
                index,
                outcome: FanoutSlotOutcome::Unresolved,
            })
        }
        OutboundCollectedSlot::Unresolved if termination == OutboundBatchTermination::Completed => {
            Err(EdgeError::internal(IoError::other(
                "completed outbound batch contained an unresolved slot",
            )))
        }
        OutboundCollectedSlot::AlreadyDelivered => Err(EdgeError::internal(IoError::other(
            "fanout collection unexpectedly contained an already-delivered slot",
        ))),
        OutboundCollectedSlot::Unresolved => Err(EdgeError::internal(IoError::other(
            "outbound batch contained an unresolved slot for an unsupported termination reason",
        ))),
    }
}

fn outbound_policy(request: OutboundRequest) -> OutboundRequest {
    request
        .cache_policy(OutboundCachePolicy::Bypass)
        .max_decoder_bytes(MAX_DECODER_BYTES)
        .max_brotli_window_bits(MAX_BROTLI_WINDOW_BITS)
        .max_decoded_response_bytes(MAX_DECODED_RESPONSE_BYTES)
        .max_encoded_response_bytes(MAX_ENCODED_RESPONSE_BYTES)
        .max_request_body_bytes(MAX_OUTBOUND_REQUEST_BODY_BYTES)
        .max_response_bytes(MAX_FINAL_RESPONSE_BYTES)
        .max_chunk_bytes(NonZeroU64::new(MAX_RESPONSE_CHUNK_BYTES).unwrap_or(NonZeroU64::MIN))
        .max_response_header_bytes(MAX_RESPONSE_HEADER_BYTES)
        .max_response_header_count(MAX_RESPONSE_HEADER_COUNT)
        .timeout(OUTBOUND_REQUEST_TIMEOUT)
}

fn build_proxy_target(base: &str, rest: &str, original_uri: &Uri) -> Result<Uri, EdgeError> {
    base.parse::<Uri>().map_err(|_error| {
        EdgeError::internal(IoError::other("invalid configured outbound base URI"))
    })?;
    let mut target = base.trim_end_matches('/').to_owned();
    let trimmed_rest = rest.trim_start_matches('/');
    if !trimmed_rest.is_empty() {
        target.push('/');
        target.push_str(trimmed_rest);
    }

    if let Some(query) = original_uri.query()
        && !query.is_empty()
    {
        target.push('?');
        target.push_str(query);
    }

    target
        .parse::<Uri>()
        .map_err(|_error| EdgeError::bad_request("invalid proxy target URI"))
}

fn proxy_not_available_response() -> Result<Response, EdgeError> {
    let body = Body::text("outbound HTTP is not enabled for this adapter build");
    http::response_builder()
        .status(StatusCode::NOT_IMPLEMENTED)
        .header("content-type", "text/plain; charset=utf-8")
        .body(body)
        .map_err(EdgeError::internal)
}

fn json_response<T>(value: &T) -> Result<Response, EdgeError>
where
    T: serde::Serialize,
{
    let body = Body::json(value).map_err(EdgeError::internal)?;
    http::response_builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(body)
        .map_err(EdgeError::internal)
}

fn text_response(status: StatusCode, message: impl Into<String>) -> Result<Response, EdgeError> {
    http::response_builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Body::text(message.into()))
        .map_err(EdgeError::internal)
}

#[action]
pub async fn config_get(RequestContext(ctx): RequestContext) -> Result<Response, EdgeError> {
    let params: ConfigParams = ctx.path()?;
    if !ALLOWED_CONFIG_KEYS.contains(&params.name.as_str()) {
        return text_response(
            StatusCode::NOT_FOUND,
            format!("config key '{}' is not exposed by the demo", params.name),
        );
    }

    // The registry-aware accessor reads the wired `ConfigRegistry`
    // (adapter dispatchers synthesise one from any legacy bare handle
    // before reaching the router).
    let Some(store) = ctx.config_store_default() else {
        return text_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "config store is unavailable for this adapter",
        );
    };

    match store.get(&params.name).await? {
        Some(value) => text_response(StatusCode::OK, value.as_str()),
        None => text_response(
            StatusCode::NOT_FOUND,
            format!("config key '{}' not found", params.name),
        ),
    }
}

/// Return the greeting from the typed blob config.
///
/// Demonstrates the blob-model extractor (`AppConfig<AppDemoConfig>`): the
/// adapter pushes a signed JSON envelope into the config store via
/// `app-demo-cli config push`, and the extractor deserialises + secret-walks
/// it on every request. No manual `config_store_default()` or
/// `secret_store.require_str()` calls needed.
#[action]
pub async fn config_typed(AppConfig(cfg): AppConfig<AppDemoConfig>) -> Result<Response, EdgeError> {
    text_response(StatusCode::OK, cfg.greeting)
}

/// Increment and return a visit counter stored in the `sessions`
/// KV store. The `[stores.kv]` manifest declares both `sessions`
/// and `cache` ids; the counter lives in `sessions` because it
/// tracks per-deployment session-flavoured state — the demo
/// exercises [`Kv::named`] (not `.default()`) so the multi-store
/// surface is visible end-to-end.
#[action]
pub async fn kv_counter(kv: Kv) -> Result<Response, EdgeError> {
    let store = kv
        .named("sessions")
        .ok_or_else(|| EdgeError::service_unavailable("KV store `sessions` is not registered"))?;
    let count: i64 = store
        .read_modify_write("demo:counter", 0_i64, |n| n.wrapping_add(1))
        .await?;
    let body = serde_json::json!({ "count": count }).to_string();
    http::response_builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::text(body))
        .map_err(EdgeError::internal)
}

/// Store a note by id (body = note text) in the `cache` KV store.
/// Notes are short-lived, cache-flavoured payloads — separate
/// from the `sessions` store the counter writes to, so the demo
/// exercises both named ids declared in `[stores.kv]`.
#[action]
pub async fn kv_note_put(
    kv: Kv,
    ValidatedPath(path): ValidatedPath<NoteIdPath>,
    RequestContext(ctx): RequestContext,
) -> Result<Response, EdgeError> {
    let store = kv
        .named("cache")
        .ok_or_else(|| EdgeError::service_unavailable("KV store `cache` is not registered"))?;
    let body = ctx.into_request()?.into_body();
    let body_bytes = body.into_bytes_bounded(MAX_BODY_SIZE).await?;
    store
        .put_bytes(&format!("note:{}", path.id), body_bytes)
        .await?;
    http::response_builder()
        .status(StatusCode::CREATED)
        .body(Body::empty())
        .map_err(EdgeError::internal)
}

/// Read a note by id from the `cache` KV store.
#[action]
pub async fn kv_note_get(
    kv: Kv,
    ValidatedPath(path): ValidatedPath<NoteIdPath>,
) -> Result<Response, EdgeError> {
    let store = kv
        .named("cache")
        .ok_or_else(|| EdgeError::service_unavailable("KV store `cache` is not registered"))?;
    match store.get_bytes(&format!("note:{}", path.id)).await? {
        Some(data) => http::response_builder()
            .status(StatusCode::OK)
            .header("content-type", "text/plain; charset=utf-8")
            .body(Body::from(data.to_vec()))
            .map_err(EdgeError::internal),
        None => Err(EdgeError::not_found(format!("note:{}", path.id))),
    }
}

/// Delete a note by id from the `cache` KV store.
#[action]
pub async fn kv_note_delete(
    kv: Kv,
    ValidatedPath(path): ValidatedPath<NoteIdPath>,
) -> Result<Response, EdgeError> {
    let store = kv
        .named("cache")
        .ok_or_else(|| EdgeError::service_unavailable("KV store `cache` is not registered"))?;
    store.delete(&format!("note:{}", path.id)).await?;
    http::response_builder()
        .status(StatusCode::NO_CONTENT)
        .body(Body::empty())
        .map_err(EdgeError::internal)
}

// ---------------------------------------------------------------------------
// Secrets demo handler — illustrates platform-neutral secret access.
// WARNING: This handler returns the raw secret value in the response body.
//          It exists solely for smoke-testing. Never do this in production.
//          Only fixed smoke-test key names are accepted.
// ---------------------------------------------------------------------------

/// Echo the value of an allowlisted smoke-test secret from the configured store.
///
/// Usage: `GET /secrets/echo?name=SMOKE_SECRET`
#[action]
pub async fn secrets_echo(
    secrets: Secrets,
    Query(params): Query<EchoParams>,
) -> Result<Text<String>, EdgeError> {
    match params.name.as_str() {
        SMOKE_SECRET_NAME | SMOKE_SECRET_MISSING_NAME => {}
        _ => {
            return Err(EdgeError::bad_request(
                "only smoke-test secret names are allowed",
            ));
        }
    }

    // `BoundSecretStore` is pre-bound to a platform store name by the
    // adapter (`EDGEZERO__STORES__SECRETS__<ID>__NAME` or the logical id);
    // the handler passes only the key.
    let store = secrets
        .default()
        .ok_or_else(|| EdgeError::service_unavailable("no default secret store registered"))?;
    let value = store
        .require_str(&params.name)
        .await
        .map_err(EdgeError::from)?;
    Ok(Text::new(value))
}

/// Demonstrates app-owned shared state injected via `app!(..., state = ...)`:
/// the `State<Arc<DemoState>>` extractor resolves the value the macro-generated
/// router registered with `RouterBuilder::with_state`.
#[action]
pub async fn state_demo(
    State(state): State<Arc<crate::DemoState>>,
) -> Result<Text<String>, EdgeError> {
    Ok(Text::new(state.greeting.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use edgezero_core::app::App as EdgeZeroApp;
    use edgezero_core::blob_envelope::BlobEnvelope;
    use edgezero_core::body::Body;
    use edgezero_core::config_store::{
        BoundedStoreRead, ConfigStore, ConfigStoreError, ConfigStoreHandle,
        finish_bounded_config_read,
    };
    use edgezero_core::context::{RequestContext, RuntimeVariables};
    use edgezero_core::http::header::{HeaderName, HeaderValue};
    use edgezero_core::http::{HeaderMap, Method, StatusCode, Uri, request_builder};
    use edgezero_core::key_value_store::{KvError, KvHandle, KvPage, KvStore};
    use edgezero_core::outbound::{
        HttpClient, OutboundBatch, OutboundBatchCheck, OutboundDispatchRequest,
        OutboundExchangeOwner, OutboundFuture, OutboundHead, OutboundHeaderFidelity,
        OutboundHeaderInput, OutboundHttpClient, OutboundPending, OutboundPreparedBatch,
        OutboundProxyMarker, OutboundRequestParts, OutboundResponse, OutboundResponseContext,
        OutboundSendMode, OutboundTime, ResponseMode,
    };
    use edgezero_core::params::PathParams;
    use edgezero_core::record_store::{
        Record, RecordBinding, RecordPage, RecordPartition, RecordWrite, RecordWriteOutcome,
    };
    use edgezero_core::response::IntoResponse as _;
    use edgezero_core::response_egress_framing::ResponseEgressFramingMode;
    use edgezero_core::secret_store::{InMemorySecretStore, SecretHandle};
    use edgezero_core::store_registry::{
        ConfigRegistry, ConfigStoreBinding, KvRegistry, StoreRegistry,
    };
    use edgezero_core::{
        BodyPayload, BudgetSource, Deadline, IndependentOutboundProgress, MonotonicClock,
        MonotonicInstant, OutboundBatchDriverEvent, OutboundProgressRuntime,
    };
    use futures::FutureExt as _;
    use futures::executor::block_on;
    use futures::future::ready;
    use std::collections::{BTreeMap, HashMap};
    use std::future::Future;
    use std::pin::Pin;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    struct MapConfigStore(HashMap<String, String>);

    struct MockKv {
        data: Mutex<BTreeMap<String, Bytes>>,
    }

    #[derive(Clone)]
    struct TestTime {
        state: Arc<Mutex<TestTimeState>>,
    }

    struct TestTimeState {
        next_timer: usize,
        now: MonotonicInstant,
        waiters: BTreeMap<usize, Waker>,
    }

    struct TestTimer {
        clock: MonotonicClock,
        deadline: Deadline,
        id: usize,
        state: Arc<Mutex<TestTimeState>>,
    }

    impl Default for TestTime {
        fn default() -> Self {
            Self {
                state: Arc::new(Mutex::new(TestTimeState {
                    next_timer: 0,
                    now: MonotonicInstant::now(),
                    waiters: BTreeMap::new(),
                })),
            }
        }
    }

    impl TestTime {
        fn advance_to(&self, now: MonotonicInstant) {
            let wakers = {
                let mut state = self.state.lock().expect("fake time");
                state.now = now;
                state.waiters.values().cloned().collect::<Vec<_>>()
            };
            for waker in wakers {
                waker.wake();
            }
        }

        fn clock(&self) -> MonotonicClock {
            let state = Arc::clone(&self.state);
            MonotonicClock::new(move || state.lock().expect("clock").now)
        }

        fn pair(&self) -> OutboundTime {
            let state = Arc::clone(&self.state);
            OutboundTime::new(self.clock(), move |deadline, clock| {
                let id = {
                    let mut registration = state.lock().expect("timer registration");
                    let id = registration.next_timer;
                    registration.next_timer =
                        registration.next_timer.checked_add(1).expect("timer id");
                    id
                };
                Box::pin(TestTimer {
                    clock,
                    deadline,
                    id,
                    state: Arc::clone(&state),
                })
            })
        }
    }

    impl Future for TestTimer {
        type Output = Result<(), EdgeError>;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            if self.deadline.is_expired_at(self.clock.now()) {
                Poll::Ready(Ok(()))
            } else {
                self.state
                    .lock()
                    .expect("timer waiter")
                    .waiters
                    .insert(self.id, cx.waker().clone());
                Poll::Pending
            }
        }
    }

    #[expect(clippy::missing_trait_methods, reason = "Drop::pin_drop is unstable")]
    impl Drop for TestTimer {
        fn drop(&mut self) {
            self.state
                .lock()
                .expect("timer cancellation")
                .waiters
                .remove(&self.id);
        }
    }

    #[derive(Clone)]
    struct TestOutboundClient {
        clock: TestTime,
        follow_requests: Arc<Mutex<Vec<(Uri, Deadline)>>>,
        redirect_location: Option<&'static str>,
        time: OutboundTime,
    }

    impl Default for TestOutboundClient {
        fn default() -> Self {
            let clock = TestTime::default();
            Self {
                time: clock.pair(),
                clock,
                follow_requests: Arc::default(),
                redirect_location: None,
            }
        }
    }

    impl TestOutboundClient {
        fn finish_ready(
            &self,
            request: OutboundDispatchRequest,
            expected_deadline: Option<Deadline>,
        ) -> Result<OutboundResponse, EdgeError> {
            let mut future =
                Box::pin(async move { self.head(request, expected_deadline)?.finish().await });
            // Fixed replies have at most one chunk; the finalizer yields once before EOF.
            for _ in 0_u8..2 {
                if let Some(outcome) = future.as_mut().now_or_never() {
                    return outcome;
                }
            }
            Err(EdgeError::internal(IoError::other(
                "scripted response exceeded its fixed poll bound",
            )))
        }

        #[expect(
            clippy::panic_in_result_fn,
            reason = "scripted transport assertions preserve effective request checks"
        )]
        fn head(
            &self,
            request: OutboundDispatchRequest,
            expected_deadline: Option<Deadline>,
        ) -> Result<OutboundHead, EdgeError> {
            let (parts, context) = request.into_parts();
            assert_outbound_policy(&parts);
            if context.mode() == OutboundSendMode::Follow {
                assert_eq!(parts.method, Method::GET);
                assert_eq!(parts.response_decoding, ResponseDecoding::Decode);
                assert_eq!(parts.proxy_marker, OutboundProxyMarker::On);
                let deadline = parts.deadline.ok_or_else(|| {
                    EdgeError::internal(IoError::other("missing scripted chain deadline"))
                })?;
                self.follow_requests
                    .lock()
                    .map_err(|_error| {
                        EdgeError::internal(IoError::other("scripted request log poisoned"))
                    })?
                    .push((parts.uri.clone(), deadline));
            } else if context.mode() == OutboundSendMode::Batch {
                assert_eq!(parts.response_decoding, ResponseDecoding::Decode);
                assert_eq!(parts.proxy_marker, OutboundProxyMarker::On);
                let deadline = parts.deadline.expect("batch deadline");
                if let Some(expected) = expected_deadline {
                    assert_eq!(deadline.instant(), expected.instant());
                }
            } else {
                assert_eq!(parts.method, Method::POST);
                assert!(
                    parts
                        .uri
                        .path_and_query()
                        .is_some_and(|value| value.as_str() == "/status/201?source=demo")
                );
                assert!(parts.deadline.is_none());
                assert_eq!(parts.response_decoding, ResponseDecoding::Original);
                assert_eq!(parts.proxy_marker, OutboundProxyMarker::Off);
            }
            response_for(&parts, context, self.redirect_location)
        }
    }

    struct UnavailableConfigStore;

    #[async_trait::async_trait(?Send)]
    impl ConfigStore for MapConfigStore {
        async fn get(
            &self,
            key: &str,
        ) -> Result<Option<edgezero_core::ConfigValue>, ConfigStoreError> {
            Ok(self.0.get(key).cloned().map(Into::into))
        }

        async fn get_bounded(
            &self,
            key: &str,
            clock: &MonotonicClock,
            deadline: Deadline,
            max_backend_bytes: u64,
            max_value_bytes: u64,
        ) -> Result<BoundedStoreRead<edgezero_core::ConfigValue>, ConfigStoreError> {
            if deadline.is_expired_at(clock.now()) {
                return Err(ConfigStoreError::DeadlineExceeded);
            }
            finish_bounded_config_read(
                Ok(self.0.get(key).cloned()),
                clock,
                deadline,
                max_backend_bytes,
                max_value_bytes,
            )
        }
    }

    impl MockKv {
        fn new() -> Self {
            Self {
                data: Mutex::new(BTreeMap::new()),
            }
        }
    }

    #[async_trait(?Send)]
    impl KvStore for MockKv {
        async fn delete(&self, key: &str) -> Result<(), KvError> {
            self.data.lock().unwrap().remove(key);
            Ok(())
        }

        async fn exists(&self, key: &str) -> Result<bool, KvError> {
            Ok(self.data.lock().unwrap().contains_key(key))
        }

        async fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, KvError> {
            Ok(self.data.lock().unwrap().get(key).cloned())
        }

        async fn list_keys_page(
            &self,
            prefix: &str,
            cursor: Option<&str>,
            limit: usize,
        ) -> Result<KvPage, KvError> {
            let data = self.data.lock().unwrap();
            let mut keys = data
                .keys()
                .filter(|key| {
                    key.starts_with(prefix) && cursor.is_none_or(|cur| key.as_str() > cur)
                })
                .cloned()
                .collect::<Vec<_>>();
            let has_more = keys.len() > limit;
            keys.truncate(limit);

            Ok(KvPage {
                cursor: has_more.then(|| keys.last().cloned()).flatten(),
                keys,
            })
        }

        async fn put_bytes(&self, key: &str, value: Bytes) -> Result<(), KvError> {
            self.data.lock().unwrap().insert(key.to_owned(), value);
            Ok(())
        }

        async fn put_bytes_with_ttl(
            &self,
            key: &str,
            value: Bytes,
            _ttl: Duration,
        ) -> Result<(), KvError> {
            self.data.lock().unwrap().insert(key.to_owned(), value);
            Ok(())
        }

        fn record_binding(&self) -> Option<RecordBinding> {
            None
        }

        async fn record_delete(
            &self,
            _key: &str,
            _partition: &RecordPartition,
        ) -> Result<(), KvError> {
            Err(KvError::Unsupported {
                operation: "record_delete".to_owned(),
            })
        }

        async fn record_exists_strong(
            &self,
            _key: &str,
            _partition: &RecordPartition,
        ) -> Result<bool, KvError> {
            Err(KvError::Unsupported {
                operation: "record_exists_strong".to_owned(),
            })
        }

        async fn record_insert(
            &self,
            _key: &str,
            _partition: &RecordPartition,
            _write: RecordWrite<'_>,
        ) -> Result<RecordWriteOutcome, KvError> {
            Err(KvError::Unsupported {
                operation: "record_insert".to_owned(),
            })
        }

        async fn record_list_partition(
            &self,
            _partition: &RecordPartition,
            _cursor: Option<&str>,
            _limit: usize,
        ) -> Result<RecordPage, KvError> {
            Err(KvError::Unsupported {
                operation: "record_list_partition".to_owned(),
            })
        }

        async fn record_lookup(
            &self,
            _key: &str,
            _partition: &RecordPartition,
        ) -> Result<Option<Record>, KvError> {
            Err(KvError::Unsupported {
                operation: "record_lookup".to_owned(),
            })
        }
    }

    impl OutboundHttpClient for TestOutboundClient {
        fn begin(&self, request: OutboundDispatchRequest) -> Result<OutboundPending, EdgeError> {
            let outcome = self.finish_ready(request, None);
            Ok(OutboundPending::new(
                Box::pin(ready(outcome)),
                OutboundExchangeOwner::new(|| {}),
            ))
        }

        fn dispatch_head(&self, request: OutboundDispatchRequest) -> OutboundFuture<OutboundHead> {
            Box::pin(ready(self.head(request, None)))
        }

        fn progress(&self) -> Rc<dyn OutboundProgressRuntime> {
            Rc::new(IndependentOutboundProgress)
        }

        fn start_batch_until(&self, batch: OutboundPreparedBatch) -> OutboundBatch {
            let started_at = batch.started_at();
            let observation_cutoff = batch.observation_cutoff();
            let (context, requests) = batch.into_slots();
            if observation_cutoff.is_expired_at(context.clock().now()) {
                return OutboundBatch::cutoff(context);
            }
            let mut results = Vec::with_capacity(requests.len());
            let mut cutoff_unresolved = false;
            for (index, request) in requests {
                let budget = request.budget();
                let elapsed = Duration::from_millis(
                    u64::try_from(index).expect("slot index").saturating_add(1),
                );
                self.clock
                    .advance_to(started_at.checked_add(elapsed).expect("terminal instant"));
                let outcome = self.finish_ready(request, Some(observation_cutoff));
                let completed_at = self.time.clock().now();
                cutoff_unresolved |= observation_cutoff.is_expired_at(completed_at)
                    && budget.deadline.instant() >= observation_cutoff.instant();
                results.push(OutboundBatchDriverEvent::Item {
                    index,
                    completed_at,
                    outcome,
                });
            }
            if cutoff_unresolved {
                results.push(OutboundBatchDriverEvent::Cutoff);
            }
            OutboundBatch::from_driver(
                context,
                stream::iter(results),
                OutboundExchangeOwner::new(|| {}),
            )
        }

        fn time(&self) -> OutboundTime {
            self.time.clone()
        }

        fn validate_supported_options(
            &self,
            _request: &OutboundRequest,
            _mode: OutboundSendMode,
        ) -> Result<(), EdgeError> {
            Ok(())
        }
    }

    #[async_trait::async_trait(?Send)]
    impl ConfigStore for UnavailableConfigStore {
        async fn get(
            &self,
            _key: &str,
        ) -> Result<Option<edgezero_core::ConfigValue>, ConfigStoreError> {
            Err(ConfigStoreError::unavailable("backend offline"))
        }

        async fn get_bounded(
            &self,
            key: &str,
            clock: &MonotonicClock,
            deadline: Deadline,
            max_backend_bytes: u64,
            max_value_bytes: u64,
        ) -> Result<BoundedStoreRead<edgezero_core::ConfigValue>, ConfigStoreError> {
            if deadline.is_expired_at(clock.now()) {
                return Err(ConfigStoreError::DeadlineExceeded);
            }
            finish_bounded_config_read(
                self.get(key).await,
                clock,
                deadline,
                max_backend_bytes,
                max_value_bytes,
            )
        }
    }

    struct FixedStore(String);

    #[async_trait(?Send)]
    impl ConfigStore for FixedStore {
        async fn get(
            &self,
            _key: &str,
        ) -> Result<Option<edgezero_core::ConfigValue>, ConfigStoreError> {
            Ok(Some(self.0.clone().into()))
        }

        async fn get_bounded(
            &self,
            key: &str,
            clock: &MonotonicClock,
            deadline: Deadline,
            max_backend_bytes: u64,
            max_value_bytes: u64,
        ) -> Result<BoundedStoreRead<edgezero_core::ConfigValue>, ConfigStoreError> {
            if deadline.is_expired_at(clock.now()) {
                return Err(ConfigStoreError::DeadlineExceeded);
            }
            finish_bounded_config_read(
                self.get(key).await,
                clock,
                deadline,
                max_backend_bytes,
                max_value_bytes,
            )
        }
    }

    fn assert_outbound_policy(parts: &OutboundRequestParts) {
        assert_eq!(parts.cache_policy, OutboundCachePolicy::Bypass);
        assert_eq!(parts.timeout, Some(OUTBOUND_REQUEST_TIMEOUT));
        assert_eq!(
            parts.max_request_body_bytes,
            MAX_OUTBOUND_REQUEST_BODY_BYTES
        );
        assert_eq!(
            parts.max_encoded_response_bytes,
            Some(MAX_ENCODED_RESPONSE_BYTES)
        );
        assert_eq!(
            parts.max_decoded_response_bytes,
            Some(MAX_DECODED_RESPONSE_BYTES)
        );
        assert_eq!(
            parts.response_mode,
            ResponseMode::Buffered {
                max_bytes: MAX_FINAL_RESPONSE_BYTES,
            }
        );
        assert_eq!(
            parts.max_response_header_bytes,
            Some(MAX_RESPONSE_HEADER_BYTES)
        );
        assert_eq!(
            parts.max_response_header_count,
            Some(MAX_RESPONSE_HEADER_COUNT)
        );
        assert_eq!(
            parts.max_chunk_bytes,
            Some(NonZeroU64::new(MAX_RESPONSE_CHUNK_BYTES).unwrap_or(NonZeroU64::MIN))
        );
        assert_eq!(parts.max_brotli_window_bits, MAX_BROTLI_WINDOW_BITS);
        assert_eq!(parts.max_decoder_bytes, MAX_DECODER_BYTES);
    }

    fn response_for(
        parts: &OutboundRequestParts,
        context: OutboundResponseContext,
        redirect_location: Option<&'static str>,
    ) -> Result<OutboundHead, EdgeError> {
        if parts.uri.path() == "/fail" {
            return Err(EdgeError::gateway_timeout_caused(
                "provider URL https://user:token@example.invalid",
                BudgetSource::RequestDeadline,
            ));
        }
        let status = match parts.uri.path() {
            "/redirect/1" => StatusCode::FOUND,
            "/status/201" => StatusCode::CREATED,
            "/status/204" => StatusCode::NO_CONTENT,
            _ => StatusCode::OK,
        };
        let mut headers = HeaderMap::new();
        headers.insert("x-outbound-test", HeaderValue::from_static("preserved"));
        if status == StatusCode::FOUND {
            headers.insert(
                "location",
                HeaderValue::from_static(redirect_location.expect("scripted redirect target")),
            );
        }
        let encoded = if status == StatusCode::NO_CONTENT {
            stream::empty().boxed_local()
        } else {
            stream::iter([Ok(Bytes::from_static(b"outbound-response"))]).boxed_local()
        };
        OutboundHead::new(
            status,
            OutboundHeaderInput::new(
                "scripted",
                headers,
                OutboundHeaderFidelity::AdapterVisibleFields,
            ),
            encoded,
            context,
            OutboundExchangeOwner::new(|| {}),
        )
    }

    #[test]
    fn follow_demo_uses_supplied_head_client_and_app_deadline() {
        let scripted = TestOutboundClient {
            redirect_location: Some("/status/201"),
            ..TestOutboundClient::default()
        };
        let start = scripted.time.clock().now();
        let requests = Arc::clone(&scripted.follow_requests);
        let response = run_follow_demo(scripted, "https://allowed.example");
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(response.headers()["x-follow-redirects"], "1");
        assert_eq!(response.headers()["x-outbound-test"], "preserved");
        assert_eq!(
            response.into_body().into_bytes().expect("buffered"),
            Bytes::from_static(b"outbound-response")
        );
        let recorded = requests.lock().expect("recorded requests");
        let expected_deadline = start.checked_add(Duration::from_secs(5)).expect("deadline");
        assert_eq!(recorded.len(), 2);
        for (request, path) in recorded.iter().zip(["/redirect/1", "/status/201"]) {
            assert_eq!(request.0.scheme_str(), Some("https"));
            assert_eq!(
                request.0.authority().expect("authority").as_str(),
                "allowed.example"
            );
            assert_eq!(request.0.path(), path);
            assert_eq!(request.1.instant(), expected_deadline);
        }
    }

    #[test]
    fn follow_demo_allows_canonical_equivalent_origins() {
        for base in [
            "https://example.com:443",
            "https://ExAmPlE.CoM",
            "https://ExAmPlE.CoM:443",
        ] {
            let scripted = TestOutboundClient {
                redirect_location: Some("/status/201"),
                ..TestOutboundClient::default()
            };
            let requests = Arc::clone(&scripted.follow_requests);
            let response = run_follow_demo(scripted, base);
            assert_eq!(response.status(), StatusCode::CREATED);
            assert_eq!(response.headers()["x-follow-redirects"], "1");
            let recorded = requests.lock().expect("recorded requests");
            assert_eq!(recorded.len(), 2);
            for (request, path) in recorded.iter().zip(["/redirect/1", "/status/201"]) {
                assert_eq!(request.0.scheme_str(), Some("https"));
                assert_eq!(
                    request.0.authority().expect("authority").as_str(),
                    "example.com"
                );
                assert_eq!(request.0.path(), path);
            }
        }
    }

    #[test]
    fn follow_demo_checks_initial_target_before_dispatch() {
        for base in [
            "ftp://allowed.example",
            "https://user:secret@allowed.example",
        ] {
            let scripted = TestOutboundClient::default();
            let requests = Arc::clone(&scripted.follow_requests);
            let response = run_follow_demo(scripted, base);
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            assert_eq!(
                response.into_body().into_bytes().expect("buffered"),
                Bytes::from_static(b"redirect target is not allowed\n")
            );
            assert!(requests.lock().expect("recorded requests").is_empty());
        }
    }

    #[test]
    fn malformed_configured_follow_base_is_a_redacted_server_error_without_dispatch() {
        let scripted = TestOutboundClient::default();
        let requests = Arc::clone(&scripted.follow_requests);
        let response = run_follow_demo(scripted, "https://[configuration-token");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = response.into_body().into_bytes().expect("buffered");
        assert!(!String::from_utf8_lossy(&body).contains("configuration-token"));
        assert!(requests.lock().expect("requests").is_empty());
    }

    #[test]
    fn follow_demo_stops_after_four_redirects() {
        let scripted = TestOutboundClient {
            redirect_location: Some("/redirect/1"),
            ..TestOutboundClient::default()
        };
        let requests = Arc::clone(&scripted.follow_requests);
        let response = run_follow_demo(scripted, "https://allowed.example");
        assert_eq!(response.status(), StatusCode::FOUND);
        assert_eq!(response.headers()["location"], "/redirect/1");
        assert_eq!(response.headers()["x-follow-redirects"], "4");
        assert_eq!(requests.lock().expect("recorded requests").len(), 5);
    }

    #[test]
    fn follow_demo_denies_changed_origin_without_sending_another_hop() {
        for base in ["https://allowed.example", "https://AlLoWeD.ExAmPlE:443"] {
            for target in [
                "https://other.example/private?token=secret",
                "http://allowed.example/private?token=secret",
                "https://allowed.example:8443/private?token=secret",
                "mailto:user@example.invalid",
            ] {
                let scripted = TestOutboundClient {
                    redirect_location: Some(target),
                    ..TestOutboundClient::default()
                };
                let requests = Arc::clone(&scripted.follow_requests);
                let response = run_follow_demo(scripted, base);
                assert_eq!(response.status(), StatusCode::FORBIDDEN);
                assert_eq!(
                    response.into_body().into_bytes().expect("buffered"),
                    Bytes::from_static(b"redirect target is not allowed\n")
                );
                assert_eq!(requests.lock().expect("recorded requests").len(), 1);
            }
        }
    }

    fn run_follow_demo(scripted: TestOutboundClient, base: &str) -> Response {
        let mut app = EdgeZeroApp::new(crate::build_router().expect("demo routes"));
        app.set_monotonic_clock(scripted.time.clock().clone());
        let mut request = request_builder()
            .uri("/follow")
            .body(Body::empty())
            .expect("request");
        request
            .extensions_mut()
            .insert(HttpClient::with_client(scripted));
        request
            .extensions_mut()
            .insert(RuntimeVariables::from_vars([(
                "API_BASE_URL".to_owned(),
                base.to_owned(),
            )]));
        let outcome = block_on(app.dispatch_ingress(
            request,
            app.monotonic_now(),
            edgezero_core::IngressHeadAccounting::HostManaged,
            edgezero_core::IngressFraming::HostManaged,
        ))
        .expect("ingress dispatch");
        let edgezero_core::IngressDispatchOutcome::Response(envelope) = outcome else {
            panic!("response outcome");
        };
        let Ok((prepared, _, mut attempt, clock)) =
            envelope.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
        else {
            panic!("response egress");
        };
        assert!(attempt.begin_writing());
        assert!(attempt.complete(clock.now()));
        prepared.into_response()
    }

    #[test]
    fn introspection_routes_are_wired() {
        let router = crate::build_router().expect("demo router");

        // manifest: 200 + JSON body whose [app].name is "app-demo".
        let manifest_req = request_builder()
            .method(Method::GET)
            .uri("/_app-demo/manifest")
            .body(Body::empty())
            .unwrap();
        let manifest_resp = block_on(router.oneshot(manifest_req)).unwrap();
        assert_eq!(manifest_resp.status(), StatusCode::OK);
        assert_eq!(
            manifest_resp.headers().get("content-type").unwrap(),
            "application/json"
        );
        let manifest_body: serde_json::Value = manifest_resp.into_body().to_json().unwrap();
        assert_eq!(manifest_body["app"]["name"], "app-demo");

        // routes: 200 + [{method,path}] including the root route.
        let routes_req = request_builder()
            .method(Method::GET)
            .uri("/_app-demo/routes")
            .body(Body::empty())
            .unwrap();
        let routes_resp = block_on(router.oneshot(routes_req)).unwrap();
        assert_eq!(routes_resp.status(), StatusCode::OK);
        let routes_body: serde_json::Value = routes_resp.into_body().to_json().unwrap();
        let arr = routes_body.as_array().expect("routes array");
        assert!(
            arr.iter()
                .any(|entry| entry["method"] == "GET" && entry["path"] == "/")
        );

        // /config: seed a default config store with a valid envelope so a wired
        // route returns 200 (a routing miss would be 404, proving nothing).
        let data = serde_json::json!({ "greeting": "hi", "api_token": "demo_api_token" });
        let blob =
            serde_json::to_string(&BlobEnvelope::new(data, "2026-01-01T00:00:00Z".to_owned()))
                .unwrap();
        let registry: ConfigRegistry = StoreRegistry::new(
            [(
                "app_config".to_owned(),
                ConfigStoreBinding {
                    handle: ConfigStoreHandle::new(Arc::new(FixedStore(blob))),
                    default_key: "app_config".to_owned(),
                },
            )]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
            "app_config".to_owned(),
        );
        let mut config_req = request_builder()
            .method(Method::GET)
            .uri("/_app-demo/config")
            .body(Body::empty())
            .unwrap();
        config_req.extensions_mut().insert(registry);
        let config_resp = block_on(router.oneshot(config_req)).unwrap();
        assert_eq!(
            config_resp.status(),
            StatusCode::OK,
            "/config should be wired and 200 with a store"
        );
        // Raw envelope `data`: secret field holds the KEY NAME, not a resolved value.
        let config_body: serde_json::Value = config_resp.into_body().to_json().unwrap();
        assert_eq!(config_body["api_token"], "demo_api_token");
        assert_eq!(config_body["greeting"], "hi");
    }

    #[test]
    fn build_proxy_target_merges_segments_and_query() {
        let original = Uri::from_static("/proxy/status?foo=bar");
        let target = build_proxy_target("https://example.com/api", "status/200", &original)
            .expect("target uri");
        assert_eq!(
            target.to_string(),
            "https://example.com/api/status/200?foo=bar"
        );
    }

    #[test]
    fn target_builder_distinguishes_invalid_configuration_from_invalid_caller_paths() {
        let original = Uri::from_static("/proxy");
        let base_error = build_proxy_target("https://[configuration-token", "ok", &original)
            .expect_err("invalid config");
        assert_eq!(base_error.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let caller_error = build_proxy_target(
            "https://example.test",
            "invalid caller-token path",
            &original,
        )
        .expect_err("invalid suffix");
        assert_eq!(caller_error.status(), StatusCode::BAD_REQUEST);
        assert!(!caller_error.message().contains("caller-token"));
    }

    #[test]
    fn config_get_returns_404_for_keys_outside_demo_allowlist() {
        let ctx = context_with_config_key("missing.key", &[("missing.key", "value")]);
        let response = block_on(config_get(ctx)).expect("handler ok");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn config_get_returns_404_when_key_not_in_allowlist() {
        let ctx = context_with_config_key("missing.key", &[("other.key", "value")]);
        let response = block_on(config_get(ctx)).expect("handler ok");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn config_get_returns_404_when_key_not_in_store() {
        let ctx = context_with_config_key("greeting", &[("other_key", "value")]);
        let response = block_on(config_get(ctx)).expect("handler ok");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn config_get_returns_503_when_no_store_injected() {
        let ctx = context_with_params("/config/greeting", &[("name", "greeting")]);
        let response = block_on(config_get(ctx)).expect("handler ok");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn config_get_returns_503_when_store_lookup_fails() {
        let ctx = context_with_unavailable_config_store("greeting");
        let err = block_on(config_get(ctx)).expect_err("expected store error");
        assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn config_get_returns_value_when_key_exists() {
        let ctx = context_with_config_key("greeting", &[("greeting", "hello from config store")]);
        let response = block_on(config_get(ctx)).expect("handler ok");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .into_body()
                .into_bytes()
                .expect("buffered")
                .as_ref(),
            b"hello from config store"
        );
    }

    #[test]
    fn config_get_resolves_through_registry_when_wired() {
        // Adapters wire `ConfigRegistry` into request extensions; the
        // handler must read it via `ctx.config_store_default()` instead of
        // the legacy single-handle accessor (which would 503).
        use edgezero_core::store_registry::{ConfigRegistry, StoreRegistry};
        use std::collections::BTreeMap;

        let store = MapConfigStore(
            [("greeting".to_owned(), "hello from registry".to_owned())]
                .into_iter()
                .collect(),
        );
        let by_id: BTreeMap<String, ConfigStoreBinding> = [(
            "app_config".to_owned(),
            ConfigStoreBinding {
                handle: ConfigStoreHandle::new(Arc::new(store)),
                default_key: "app_config".to_owned(),
            },
        )]
        .into_iter()
        .collect();
        let registry: ConfigRegistry = StoreRegistry::new(by_id, "app_config".to_owned());

        let mut request = request_builder()
            .method(Method::GET)
            .uri("/config/greeting")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);
        let mut params = HashMap::new();
        params.insert("name".to_owned(), "greeting".to_owned());
        let ctx = RequestContext::new(request, PathParams::new(params));

        let response = block_on(config_get(ctx)).expect("handler ok");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .into_body()
                .into_bytes()
                .expect("buffered")
                .as_ref(),
            b"hello from registry"
        );
    }

    fn context_with_config_key(key: &str, entries: &[(&str, &str)]) -> RequestContext {
        // Hard-cutoff: wire a real `ConfigRegistry`
        // rather than a bare `ConfigStoreHandle`. The
        // registry-aware accessor `ctx.config_store_default()`
        // no longer falls back to a wired bare handle.
        use edgezero_core::store_registry::{ConfigRegistry, StoreRegistry};
        let mut request = request_builder()
            .method(Method::GET)
            .uri(format!("/config/{key}"))
            .body(Body::empty())
            .expect("request");
        let store = MapConfigStore(
            entries
                .iter()
                .map(|&(name, value)| (name.to_owned(), value.to_owned()))
                .collect(),
        );
        let binding = ConfigStoreBinding {
            handle: ConfigStoreHandle::new(Arc::new(store)),
            default_key: "app_config".to_owned(),
        };
        let registry: ConfigRegistry = StoreRegistry::single_id("app_config".to_owned(), binding);
        request.extensions_mut().insert(registry);
        let mut params = HashMap::new();
        params.insert("name".to_owned(), key.to_owned());
        RequestContext::new(request, PathParams::new(params))
    }

    fn context_with_header(path: &str, header: HeaderName, value: HeaderValue) -> RequestContext {
        let mut request = request_builder()
            .method(Method::GET)
            .uri(path)
            .body(Body::empty())
            .expect("request");
        request.headers_mut().insert(header, value);
        RequestContext::new(request, PathParams::default())
    }

    fn context_with_json(path: &str, json: &str) -> RequestContext {
        let request = request_builder()
            .method(Method::POST)
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(json))
            .expect("request");
        RequestContext::new(request, PathParams::default())
    }

    /// Build a `KvRegistry` with the two named stores
    /// (`sessions` + `cache`) the manifest declares, each backed
    /// by its own `MockKv`. The registry's `Clone` is cheap (each
    /// `KvHandle` is `Arc`-backed), so a test can share the same
    /// registry across two contexts to verify cross-request
    /// persistence — which is what the put-then-get and put-then-
    /// delete tests need.
    fn context_with_kv(
        path: &str,
        method: Method,
        body: Body,
        params: &[(&str, &str)],
    ) -> (RequestContext, KvRegistry) {
        use edgezero_core::store_registry::StoreRegistry;
        let sessions = KvHandle::new(Arc::new(MockKv::new()));
        let cache = KvHandle::new(Arc::new(MockKv::new()));
        let by_id: BTreeMap<String, KvHandle> = [
            ("sessions".to_owned(), sessions),
            ("cache".to_owned(), cache),
        ]
        .into_iter()
        .collect();
        let registry: KvRegistry = StoreRegistry::new(by_id, "sessions".to_owned());
        let mut request = request_builder()
            .method(method)
            .uri(path)
            .body(body)
            .expect("request");
        request.extensions_mut().insert(registry.clone());
        let map = params
            .iter()
            .map(|&(key, value)| (key.to_owned(), value.to_owned()))
            .collect::<HashMap<_, _>>();
        (RequestContext::new(request, PathParams::new(map)), registry)
    }

    fn context_with_params(path: &str, params: &[(&str, &str)]) -> RequestContext {
        let request = request_builder()
            .method(Method::GET)
            .uri(path)
            .body(Body::empty())
            .expect("request");
        let map = params
            .iter()
            .map(|&(key, value)| (key.to_owned(), value.to_owned()))
            .collect::<HashMap<_, _>>();
        RequestContext::new(request, PathParams::new(map))
    }

    fn context_with_secrets(path: &str, query: &str, entries: &[(&str, &str)]) -> RequestContext {
        // Exercise the production registry path: build a one-id
        // `SecretRegistry` whose bound platform store name matches the
        // prefix the `InMemorySecretStore` is keyed under. The handler
        // uses `secrets.default()?.require_str(key)` against the bound
        // `default` store; the `InMemorySecretStore` looks up
        // `"default/<key>"`.
        use edgezero_core::store_registry::{BoundSecretStore, SecretRegistry, StoreRegistry};
        use std::collections::BTreeMap;

        const PLATFORM_NAME: &str = "default";
        let provider = InMemorySecretStore::new(entries.iter().map(|&(name, value)| {
            (
                format!("{PLATFORM_NAME}/{name}"),
                bytes::Bytes::from(value.to_owned()),
            )
        }));
        let handle = SecretHandle::new(Arc::new(provider));
        let bound = BoundSecretStore::new(handle, PLATFORM_NAME.to_owned());
        let by_id: BTreeMap<String, BoundSecretStore> =
            [("default".to_owned(), bound)].into_iter().collect();
        let registry: SecretRegistry = StoreRegistry::new(by_id, "default".to_owned());
        let uri = format!("{path}?{query}");
        let mut request = request_builder()
            .method(Method::GET)
            .uri(uri.as_str())
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);
        RequestContext::new(request, PathParams::default())
    }

    fn context_with_unavailable_config_store(key: &str) -> RequestContext {
        // Hard-cutoff: same registry wiring as
        // `context_with_config_key` — wire a one-id
        // `ConfigRegistry` so the registry-aware accessor
        // resolves a backend (the `UnavailableConfigStore` then
        // errors on lookup, which is what the test asserts).
        use edgezero_core::store_registry::{ConfigRegistry, StoreRegistry};
        let mut request = request_builder()
            .method(Method::GET)
            .uri(format!("/config/{key}"))
            .body(Body::empty())
            .expect("request");
        let binding = ConfigStoreBinding {
            handle: ConfigStoreHandle::new(Arc::new(UnavailableConfigStore)),
            default_key: "app_config".to_owned(),
        };
        let registry: ConfigRegistry = StoreRegistry::single_id("app_config".to_owned(), binding);
        request.extensions_mut().insert(registry);
        let mut params = HashMap::new();
        params.insert("name".to_owned(), key.to_owned());
        RequestContext::new(request, PathParams::new(params))
    }

    #[test]
    fn echo_formats_name_from_path() {
        let ctx = context_with_params("/echo/alice", &[("name", "alice")]);
        let response = block_on(echo(ctx))
            .expect("handler ok")
            .into_response()
            .expect("response");
        let bytes = response.into_body().into_bytes().expect("buffered");
        assert_eq!(bytes.as_ref(), b"Hello, alice!");
    }

    #[test]
    fn echo_json_formats_payload() {
        let ctx = context_with_json("/echo", &serde_json::json!({"name": "Edge"}).to_string());
        let response = block_on(echo_json(ctx))
            .expect("handler ok")
            .into_response()
            .expect("response");
        let bytes = response.into_body().into_bytes().expect("buffered");
        assert_eq!(bytes.as_ref(), b"Hello, Edge!");
    }

    fn empty_context(path: &str) -> RequestContext {
        let request = request_builder()
            .method(Method::GET)
            .uri(path)
            .body(Body::empty())
            .expect("request");
        RequestContext::new(request, PathParams::default())
    }

    #[test]
    fn headers_reports_user_agent() {
        let ctx = context_with_header(
            "/headers",
            HeaderName::from_static("user-agent"),
            HeaderValue::from_static("DemoAgent"),
        );

        let response = block_on(headers(ctx))
            .expect("handler ok")
            .into_response()
            .expect("response");
        let bytes = response.into_body().into_bytes().expect("buffered");
        assert_eq!(bytes.as_ref(), b"ua=DemoAgent");
    }

    #[test]
    fn kv_counter_increments() {
        let (ctx, _) = context_with_kv("/kv/counter", Method::POST, Body::empty(), &[]);
        let resp = block_on(kv_counter(ctx)).expect("response");
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().into_bytes().expect("buffered");
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["count"], 1_i64);
    }

    #[test]
    fn kv_note_delete_returns_no_content() {
        let (ctx, registry) = context_with_kv(
            "/kv/notes/del",
            Method::POST,
            Body::from("to-delete"),
            &[("id", "del")],
        );
        block_on(kv_note_put(ctx)).unwrap();

        // Reuse the same registry so the delete sees the put's
        // write — KvHandle is Arc-backed, so cloning the registry
        // shares the underlying `cache` store across both ctxs.
        let ctx2 = {
            let mut request = request_builder()
                .method(Method::DELETE)
                .uri("/kv/notes/del")
                .body(Body::empty())
                .expect("request");
            request.extensions_mut().insert(registry);
            let mut map = HashMap::new();
            map.insert("id".to_owned(), "del".to_owned());
            RequestContext::new(request, PathParams::new(map))
        };
        let resp = block_on(kv_note_delete(ctx2)).expect("response");
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    }

    #[test]
    fn kv_note_get_missing_returns_404() {
        let (ctx, _) = context_with_kv(
            "/kv/notes/xyz",
            Method::GET,
            Body::empty(),
            &[("id", "xyz")],
        );
        let err = block_on(kv_note_get(ctx)).expect_err("should be NotFound");
        assert_eq!(err.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn kv_note_put_and_get() {
        let (ctx, registry) = context_with_kv(
            "/kv/notes/abc",
            Method::POST,
            Body::from("hello world"),
            &[("id", "abc")],
        );
        let put_resp = block_on(kv_note_put(ctx)).expect("response");
        assert_eq!(put_resp.status(), StatusCode::CREATED);

        // Same registry → same `cache` store, so the get reads
        // the value the put just wrote.
        let ctx2 = {
            let mut request = request_builder()
                .method(Method::GET)
                .uri("/kv/notes/abc")
                .body(Body::empty())
                .expect("request");
            request.extensions_mut().insert(registry);
            let mut map = HashMap::new();
            map.insert("id".to_owned(), "abc".to_owned());
            RequestContext::new(request, PathParams::new(map))
        };
        let get_resp = block_on(kv_note_get(ctx2)).expect("response");
        assert_eq!(get_resp.status(), StatusCode::OK);
        assert_eq!(
            get_resp
                .into_body()
                .into_bytes()
                .expect("buffered")
                .as_ref(),
            b"hello world"
        );
    }

    #[test]
    fn app_demo_outbound_client_preserves_method_and_uri() {
        let mut request = request_builder()
            .method(Method::POST)
            .uri("/proxy/status/201?source=demo")
            .body(Body::text("request-body"))
            .expect("request");
        request
            .extensions_mut()
            .insert(HttpClient::with_client(TestOutboundClient::default()));

        let mut params = HashMap::new();
        params.insert("rest".to_owned(), "status/201".to_owned());
        let ctx = RequestContext::new(request, PathParams::new(params));

        let response = block_on(proxy_demo(ctx)).expect("response");
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(response.headers()["x-outbound-test"], "preserved");
        assert_eq!(
            response
                .into_body()
                .into_bytes()
                .expect("buffered")
                .as_ref(),
            b"outbound-response"
        );
    }

    #[test]
    fn app_demo_outbound_client_retains_its_clock_in_responses() {
        let scripted = TestOutboundClient::default();
        let start = scripted.time.clock().now();
        let clock = scripted.clock.clone();
        let client = HttpClient::with_client(scripted).with_proxy_marker(false);
        let request = outbound_policy(
            OutboundRequest::post("https://example.com/status/201?source=demo").expect("request"),
        )
        .response_decoding(ResponseDecoding::Original);
        let response = block_on(client.send(request)).expect("response");
        let deadline = start.checked_add(Duration::from_secs(1)).expect("deadline");
        clock.advance_to(deadline);

        let error = block_on(response.into_bytes_bounded_until(64, Deadline::at_instant(deadline)))
            .expect_err("retained clock reached deadline");

        assert!(matches!(error, EdgeError::GatewayTimeout { .. }));
    }

    #[test]
    fn fanout_rejects_delivered_and_completed_unresolved_slots() {
        for slot in [
            OutboundCollectedSlot::AlreadyDelivered,
            OutboundCollectedSlot::Unresolved,
        ] {
            let error = fanout_slot(0, slot, OutboundBatchTermination::Completed)
                .err()
                .expect("invalid collection state");
            assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
        }
        let slot = fanout_slot(
            0,
            OutboundCollectedSlot::Unresolved,
            OutboundBatchTermination::Cutoff,
        )
        .expect("cutoff slot");
        assert!(matches!(slot.outcome, FanoutSlotOutcome::Unresolved));
    }

    #[test]
    fn scripted_batch_cutoff_retains_only_earlier_completions() {
        let scripted = TestOutboundClient::default();
        let time = scripted.time.clone();
        let observation_cutoff = time.clock().deadline_after(Duration::from_millis(2));
        let requests = ["status/200", "status/204"].map(|path| {
            outbound_policy(
                OutboundRequest::get(format!("https://example.com/{path}")).expect("request"),
            )
            .deadline(observation_cutoff)
        });
        let batch = HttpClient::with_client(scripted)
            .start_batch_until(requests.into(), observation_cutoff);
        let results = block_on(batch.collect()).expect("cutoff must not become a driver failure");
        let (collected, termination) = results.into_parts();
        assert_eq!(termination, OutboundBatchTermination::Cutoff);
        assert_eq!(collected.len(), 2);
        let mut slots = collected.into_iter();
        let Some(OutboundCollectedSlot::Resolved(first)) = slots.next() else {
            panic!("first response completed before cutoff");
        };
        assert_eq!(first.elapsed, Duration::from_millis(1));
        assert_eq!(
            first.outcome.as_ref().expect("first response").status(),
            StatusCode::OK
        );
        assert!(matches!(
            slots.next(),
            Some(OutboundCollectedSlot::Unresolved)
        ));
        assert!(slots.next().is_none());
        assert_eq!(time.clock().now(), observation_cutoff.instant());
    }

    #[test]
    fn scripted_batch_expired_cutoff_keeps_preflight_outcomes() {
        for invalid_sibling in [false, true] {
            let scripted = TestOutboundClient::default();
            let time = scripted.time.clone();
            let entered_at = time.clock().now();
            let observation_cutoff = Deadline::at_instant(entered_at);
            let first = outbound_policy(
                OutboundRequest::get("https://example.com/status/200").expect("request"),
            );
            let mut second = outbound_policy(
                OutboundRequest::get("https://example.com/status/204").expect("request"),
            );
            if invalid_sibling {
                second = second.stream_response();
            }
            let batch = HttpClient::with_client(scripted)
                .start_batch_until(vec![first, second], observation_cutoff);
            let results = block_on(batch.collect()).expect("expired entry preserves its context");
            let (collected, termination) = results.into_parts();
            assert_eq!(termination, OutboundBatchTermination::Cutoff);
            assert_eq!(collected.len(), 2);
            assert!(matches!(collected[0], OutboundCollectedSlot::Unresolved));
            let last = collected.into_iter().nth(1).expect("second slot");
            if invalid_sibling {
                let OutboundCollectedSlot::Resolved(rejected) = last else {
                    panic!("original preflight rejection must survive");
                };
                assert_eq!(
                    rejected
                        .outcome
                        .as_ref()
                        .expect_err("streamed batch response")
                        .status(),
                    StatusCode::INTERNAL_SERVER_ERROR
                );
            } else {
                assert!(matches!(last, OutboundCollectedSlot::Unresolved));
            }
            assert_eq!(time.clock().now(), entered_at, "no eligible scripted work");
        }
    }

    #[test]
    fn scripted_batch_preserves_receipts_through_mixed_collection() {
        let scripted = TestOutboundClient::default();
        let observation_cutoff = scripted.time.clock().deadline_after(OUTBOUND_BATCH_BUDGET);
        let client = HttpClient::with_client(scripted);
        let requests = ["status/200", "status/204", "fail"].map(|path| {
            outbound_policy(
                OutboundRequest::get(format!("https://example.com/{path}")).expect("request"),
            )
            .deadline(observation_cutoff)
        });
        let mut batch = client.start_batch_until(requests.into(), observation_cutoff);
        let mut accumulator = batch.accumulator();
        let OutboundBatchCheck::Item(item) = batch.check().expect("ready scripted item") else {
            panic!("scripted work must already be complete");
        };
        assert_eq!(item.index(), 0);
        accumulator.insert(item).expect("receipt belongs to batch");
        let result = block_on(batch.collect()).expect("remaining collection");
        assert!(matches!(
            result.slots()[0],
            OutboundCollectedSlot::AlreadyDelivered
        ));
        let merged = accumulator
            .merge_success(result)
            .expect("merge original receipt");
        assert_eq!(merged.termination(), OutboundBatchTermination::Completed);
        assert!(
            merged
                .slots()
                .iter()
                .all(|slot| matches!(slot, OutboundCollectedSlot::Resolved(_)))
        );
    }

    #[test]
    fn fanout_reports_positional_elapsed_and_typed_outcomes() {
        let ctx = fanout_context(
            &serde_json::json!({"paths": ["status/200", "status/204", "fail"]}).to_string(),
        );
        let response = block_on(fanout(ctx)).expect("fanout response");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "application/json");
        assert!(
            response
                .extensions()
                .get::<ResponseEgressDeadline>()
                .is_some()
        );
        assert!(
            !String::from_utf8_lossy(response.body().as_bytes().expect("buffered"))
                .contains("token@example.invalid")
        );

        let payload: serde_json::Value = response.body().to_json().expect("json");
        assert_eq!(payload[0]["index"], 0_i64);
        assert_eq!(payload[0]["elapsed_ms"], 1_i64);
        assert_eq!(payload[0]["outcome"]["kind"], "response");
        assert_eq!(payload[0]["outcome"]["status"], 200_i64);
        assert_eq!(payload[1]["index"], 1_i64);
        assert_eq!(payload[1]["elapsed_ms"], 2_i64);
        assert_eq!(payload[1]["outcome"]["status"], 204_i64);
        assert_eq!(payload[2]["index"], 2_i64);
        assert_eq!(payload[2]["elapsed_ms"], 3_i64);
        assert_eq!(payload[2]["outcome"]["kind"], "error");
        assert_eq!(payload[2]["outcome"]["category"], "gateway_timeout");
        assert_eq!(payload[2]["outcome"]["status"], 504_i64);
    }

    #[test]
    fn outbound_fixture_settles_no_content_body_at_source() {
        let scripted = TestOutboundClient::default();
        let observation_cutoff = scripted.time.clock().deadline_after(OUTBOUND_BATCH_BUDGET);
        let request = outbound_policy(
            OutboundRequest::get("https://example.com/status/204").expect("request"),
        )
        .deadline(observation_cutoff);
        let results = block_on(
            HttpClient::with_client(scripted).send_all_until(vec![request], observation_cutoff),
        )
        .expect("collection");
        let (slots, _) = results.into_parts();
        let Some(OutboundCollectedSlot::Resolved(slot)) = slots.into_iter().next() else {
            panic!("resolved no-content response");
        };
        let response = slot.outcome.expect("response");

        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            response
                .into_response()
                .expect("portable response")
                .into_body()
                .into_bytes()
                .expect("buffered"),
            Bytes::new()
        );
    }

    #[test]
    fn fanout_with_empty_input_returns_an_empty_array() {
        let ctx = fanout_context(&serde_json::json!({"paths": []}).to_string());
        let response = block_on(fanout(ctx)).expect("fanout response");
        let payload: serde_json::Value = response.body().to_json().expect("json");
        assert_eq!(payload, serde_json::json!([]));
    }

    #[test]
    fn fanout_rejects_more_than_eight_paths() {
        let ctx = fanout_context(
            &serde_json::json!({"paths": ["1", "2", "3", "4", "5", "6", "7", "8", "9"]})
                .to_string(),
        );
        let error = block_on(fanout(ctx)).expect_err("oversized fanout must fail");
        assert_eq!(error.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[test]
    fn proxy_demo_without_client_returns_placeholder() {
        let ctx = context_with_params("/proxy/status/200", &[("rest", "status/200")]);
        let response = block_on(proxy_demo(ctx)).expect("response");
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    }

    #[test]
    fn image_demo_uses_default_cache_and_preserves_outbound_limits() {
        let request = image_demo_request().expect("native image example");
        let options = request
            .image_optimizer_options()
            .expect("optimizer options");
        assert_eq!(
            options.region_setting(),
            Some(&OutboundImageOptimizerRegion::UsEast)
        );
        assert_eq!(options.width_setting(), Some(100));
        assert_eq!(options.format_setting(), Some(OutboundImageFormat::WebP));
        let parts = request.into_parts();
        assert_eq!(parts.cache_policy, OutboundCachePolicy::PlatformDefault);
        assert_eq!(parts.response_mode, edgezero_core::ResponseMode::Streamed);
        assert_eq!(
            parts.max_encoded_response_bytes,
            Some(MAX_ENCODED_RESPONSE_BYTES)
        );
        assert_eq!(
            parts.max_decoded_response_bytes,
            Some(MAX_DECODED_RESPONSE_BYTES)
        );
        assert_eq!(
            parts.max_response_header_bytes,
            Some(MAX_RESPONSE_HEADER_BYTES)
        );
    }

    fn fanout_context(json: &str) -> RequestContext {
        let mut request = request_builder()
            .method(Method::POST)
            .uri("/fanout")
            .body(Body::from(json))
            .expect("request");
        request
            .extensions_mut()
            .insert(HttpClient::with_client(TestOutboundClient::default()));
        RequestContext::new(request, PathParams::default())
    }

    #[test]
    fn root_returns_static_body() {
        let ctx = empty_context("/");
        let response = block_on(root(ctx))
            .expect("handler ok")
            .into_response()
            .expect("response");
        let bytes = response.into_body().into_bytes().expect("buffered");
        assert_eq!(bytes.as_ref(), b"app-demo app");
    }

    #[test]
    fn secrets_echo_rejects_non_smoke_secret_names() {
        use edgezero_core::http::StatusCode;

        let ctx = context_with_secrets("/secrets/echo", "name=API_KEY", &[("API_KEY", "secret")]);
        let response = block_on(secrets_echo(ctx))
            .expect_err("should reject arbitrary secret names")
            .into_response()
            .expect("response");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = String::from_utf8(
            response
                .into_body()
                .into_bytes()
                .expect("buffered")
                .to_vec(),
        )
        .expect("utf8");
        assert!(body.contains("only smoke-test secret names are allowed"));
        assert!(!body.contains("API_KEY"));
    }

    #[test]
    fn secrets_echo_returns_sanitized_500_for_missing_allowed_secret() {
        use edgezero_core::http::StatusCode;

        let ctx = context_with_secrets("/secrets/echo", "name=SMOKE_SECRET_MISSING", &[]);
        let response = block_on(secrets_echo(ctx))
            .expect_err("should fail")
            .into_response()
            .expect("response");

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = String::from_utf8(
            response
                .into_body()
                .into_bytes()
                .expect("buffered")
                .to_vec(),
        )
        .expect("utf8");
        assert!(body.contains("internal server error"));
        assert!(!body.contains("required secret is not configured"));
        assert!(!body.contains("SMOKE_SECRET_MISSING"));
    }

    #[test]
    fn secrets_echo_returns_secret_value() {
        let ctx = context_with_secrets(
            "/secrets/echo",
            "name=SMOKE_SECRET",
            &[("SMOKE_SECRET", "my-secret-value")],
        );
        let response = block_on(secrets_echo(ctx))
            .expect("handler ok")
            .into_response()
            .expect("response");
        let bytes = response.into_body().into_bytes().expect("buffered");
        assert_eq!(bytes.as_ref(), b"my-secret-value");
    }

    #[test]
    fn stream_emits_expected_chunks() {
        let ctx = empty_context("/stream");
        let response = block_on(stream(ctx)).expect("handler ok");
        assert_eq!(response.status(), StatusCode::OK);

        let (payload, body_owner) = response.into_body().into_parts();
        let BodyPayload::Stream(mut chunks) = payload else {
            panic!("stream body");
        };
        let collected = block_on(async {
            let mut buf = Vec::new();
            while let Some(item) = chunks.next().await {
                let chunk = item.expect("chunk");
                buf.extend_from_slice(&chunk);
            }
            buf
        });
        assert_eq!(
            String::from_utf8(collected).expect("utf8"),
            "chunk 0\nchunk 1\nchunk 2\n"
        );
        drop(body_owner);
    }

    #[test]
    fn state_demo_handler_reads_app_state_through_macro_router() {
        // build_router() is macro-generated and now calls `.with_state(crate::app_state())`.
        let service = crate::build_router().expect("demo router");

        let request = request_builder()
            .method(Method::GET)
            .uri("/state-demo")
            .body(Body::empty())
            .expect("request");

        let response = block_on(service.oneshot(request)).expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.body().as_bytes().expect("buffered"),
            b"hello from app state"
        );
    }
}
