# Handlers & Extractors

EdgeZero provides ergonomic handler definitions using the `#[action]` macro and type-safe extractors.

## The #[action] Macro

The `#[action]` macro transforms async functions into EdgeZero handlers with automatic extractor wiring:

```rust
use edgezero_core::action;
use edgezero_core::extractor::Json;
use edgezero_core::response::Text;

#[derive(serde::Deserialize)]
struct CreateUser {
    name: String,
    email: String,
}

#[action]
async fn create_user(Json(body): Json<CreateUser>) -> Text<String> {
    Text::new(format!("Created user: {}", body.name))
}
```

The macro:

- Generates the `FromRequest` boilerplate for each extractor
- Handles async execution
- Converts the return type into a proper response

## Built-in Extractors

### Path Parameters

Extract typed parameters from the URL path into a struct whose fields are named
after the route's `{name}` segments. A bare scalar such as `Path<u64>` is not
supported:

```rust
use edgezero_core::extractor::Path;

// Single parameter: /users/{id}
#[derive(serde::Deserialize)]
struct UserPath {
    id: u64,
}

#[action]
async fn get_user(Path(params): Path<UserPath>) -> Text<String> {
    Text::new(format!("User ID: {}", params.id))
}

// Multiple parameters via struct
#[derive(serde::Deserialize)]
struct PostPath {
    user_id: u64,
    post_id: u64,
}

#[action]
async fn get_post(Path(params): Path<PostPath>) -> Text<String> {
    Text::new(format!("User {} Post {}", params.user_id, params.post_id))
}
```

### Query Parameters

Extract query string parameters:

```rust
use edgezero_core::extractor::Query;

#[derive(serde::Deserialize)]
struct Pagination {
    page: Option<u32>,
    limit: Option<u32>,
}

#[action]
async fn list_items(Query(params): Query<Pagination>) -> Text<String> {
    let page = params.page.unwrap_or(1);
    let limit = params.limit.unwrap_or(10);
    Text::new(format!("Page {} with {} items", page, limit))
}
```

### JSON Body

Parse JSON request bodies:

```rust
use edgezero_core::extractor::Json;

#[derive(serde::Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}

#[action]
async fn login(Json(body): Json<LoginRequest>) -> Text<String> {
    Text::new(format!("Logging in: {}", body.username))
}
```

#### Content-Type

`Json`, `ValidatedJson` and `ValidatedJsonWithin` require a `Content-Type` of
`application/json` or `application/*+json` (parameters such as `charset` are allowed). Any
other type, or none, is rejected with HTTP 415 `unsupported_media_type` before the body is
read. This blocks cross-site HTML forms: a form can post a JSON-shaped body as `text/plain`
without a CORS preflight, and a cookie-authenticated handler would otherwise run it.

`RequestContext::json_within(max)` does not check the Content-Type. Call it directly only
when you need to accept JSON sent under another type, and protect state-changing handlers
some other way, such as `SameSite` cookies or a CSRF token.
`edgezero_core::media_type::has_json_content_type` performs the same check.

#### Buffered body limits

Portable ordinary JSON extraction defaults to 8 MiB. On Axum, ordinary `Json` and
`ValidatedJson` instead use the native ceiling, which defaults to 2 MiB, exactly 2,097,152 bytes.
See [Axum body-limit configuration](./adapters/axum.md#buffered-json-body-limits).

`json_within(max)` and `ValidatedJsonWithin<T, MAX>` use the lower of the caller cap and the
Axum ceiling; `json_within` does so even without a JSON Content-Type. Generic buffered reads do the same only on
original `application/json` or `application/*+json` ingress. That includes `body_bytes`,
`form_within`, the Form family, and pre-dispatch buffered reads. Ordinary Form still asks for
at most 1 MiB. Other generic reads keep their existing caps. Size overflow returns typed
HTTP 413; malformed JSON within the limit remains 400.

The original ceiling and classification survive `into_request` followed by fresh or routed
context construction with the same `Body`, even after headers or extensions change. Successful
cached reconstruction reuses the bytes. A tighter size check does not poison that cache, but
a failure during the initial drain stays sticky.

If middleware extracts raw bytes or a stream and constructs a new body, it discards that policy.
Ordinary JSON extraction on the replacement body uses the portable 8 MiB default. For protected
pre-dispatch rewrites, use `PreDispatchRequest::map_body` or `PreDispatchRequest::transform_body`
to keep the policy for subsequent buffered reads.

`take_body` and stream forwarding remain incremental without a new total-size cap. Low-level
manual collection uses only its supplied cap and retains typed 413 overflow behavior.
`Body` remains a struct and `BodyPayload` is still exhaustive. Raw transport splitting with
`Body::into_parts` removes ingress metadata while retaining the exact optional egress owner,
which the transport must keep through terminal response egress.

### Validated Extractors

Use `validator` crate integration for input validation:

```rust
use edgezero_core::extractor::{ValidatedJson, ValidatedQuery};
use validator::Validate;

#[derive(serde::Deserialize, Validate)]
struct CreatePost {
    #[validate(length(min = 1, max = 200))]
    title: String,
    #[validate(length(min = 1))]
    content: String,
}

#[action]
async fn create_post(ValidatedJson(body): ValidatedJson<CreatePost>) -> Text<String> {
    Text::new(format!("Created post: {}", body.title))
}
```

If validation fails, EdgeZero automatically returns a 400 Bad Request with error details.

### Headers

Extract request headers directly:

```rust
use edgezero_core::extractor::Headers;

#[action]
async fn check_auth(Headers(headers): Headers) -> Text<String> {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("none");
    Text::new(format!("Auth: {}", token))
}
```

### Form Data

Parse URL-encoded form bodies:

```rust
use edgezero_core::extractor::Form;

#[derive(serde::Deserialize)]
struct ContactForm {
    name: String,
    email: String,
}

#[action]
async fn submit_form(Form(data): Form<ContactForm>) -> Text<String> {
    Text::new(format!("Received from: {}", data.email))
}
```

Use `ValidatedForm<T>` for form data with validation, and `ValidatedPath<T>` for validated path parameters.

### Host Extractors

Extract the hostname from request headers:

```rust
use edgezero_core::extractor::{Host, ForwardedHost};

// Extract from the Host header (falls back to "localhost")
#[action]
async fn check_host(Host(host): Host) -> Text<String> {
    Text::new(format!("Host: {}", host))
}

// Managed Axum: the trust-checked public host (configure EDGEZERO__ADAPTER__TRUSTED_PROXY_CIDRS
// and FORWARDING_HEADER_FAMILY). Without trust it is the direct Host.
// Fastly, Cloudflare, Spin and the low-level Axum converter: raw, client-controlled
// X-Forwarded-Host, then Host. Do not use it for redirects, cache keys or tenant routing
// unless a proxy you control sets or strips it.
#[action]
async fn check_forwarded(ForwardedHost(host): ForwardedHost) -> Text<String> {
    Text::new(format!("Effective host: {}", host))
}
```

On managed Axum, see
[Migrate applications from raw headers](/guide/axum-diagnostics#migrate-applications-from-raw-headers).

### Request Context

For full request access, handlers can receive `RequestContext` directly (no `#[action]` needed):

```rust
use edgezero_core::context::RequestContext;
use edgezero_core::response::Text;
use edgezero_core::EdgeError;

async fn inspect(ctx: RequestContext) -> Result<Text<String>, EdgeError> {
    let method = ctx.method();
    let path = ctx.uri().path();
    let user_agent = ctx.headers()
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown");

    Ok(Text::new(format!("{} {} from {}", method, path, user_agent)))
}
```

`RequestContext` provides these methods:

`Json<T>` and `ValidatedJson<T>` default to an 8 MiB body cap; `Form<T>` and
`ValidatedForm<T>` default to 1 MiB. Exceeding the cap returns 413. Use
`ValidatedJsonWithin<T, MAX_BYTES>` or `ValidatedFormWithin<T, MAX_BYTES>` for
explicit validated-extractor limits. For unvalidated data, use
`ctx.json_within::<T>(max).await` or `ctx.form_within::<T>(max).await`.

| Method                         | Returns                                                      |
| ------------------------------ | ------------------------------------------------------------ |
| `method()`                     | `&Method` - request method                                   |
| `uri()`                        | `&Uri` - request URI                                         |
| `headers()`                    | `&HeaderMap` - request headers                               |
| `path_params()`                | `&PathParams` - raw path parameters                          |
| `path::<T>()`                  | Deserialize path params to `T`                               |
| `query::<T>()`                 | Deserialize query string to `T`                              |
| `json_within::<T>(max).await`  | Bounded JSON deserialization as `Result<T, EdgeError>`       |
| `form_within::<T>(max).await`  | Bounded form deserialization as `Result<T, EdgeError>`       |
| `body_bytes(max).await`        | `Result<Bytes, EdgeError>` - bounded, cached body read       |
| `take_body()`                  | `Result<Body, EdgeError>` - transfer body ownership          |
| `into_request()`               | `Result<Request, EdgeError>` - consume context, take request |
| `http_client()`                | `Option<HttpClient>` - adapter outbound HTTP client          |
| `client_info()`                | `Option<&ClientInfo>` - client address and viewer TLS facts  |
| `geo()`                        | `&GeoOutcome` - geography for this request                   |
| `ja4()`                        | `Option<&CapturedJa4>` - client TLS fingerprint              |
| `after_response(budget, task)` | `Result<(), EdgeError>` - run `task` after the response      |

### Client metadata

A handler reads three kinds of client facts without importing an adapter crate:

- `ctx.client_info()`: the client address and the viewer's negotiated TLS protocol and cipher.
- [`ctx.geo()`](./native-geo.md): estimated country and subdivision.
- [`ctx.ja4()`](./adapters/overview.md#client-tls-fingerprint-ja4): the client's JA4 fingerprint.

The managed adapter captures all three once at ingress. `client_info()` and `geo()` are a
private snapshot: headers or extensions that middleware, pre-dispatch hooks or handlers
change do not alter them. Pre-dispatch hooks read the same `ClientInfo` through
`PreDispatchRequest::client_info()`. `ja4()` reads the public `RequestIngress` request
extension, so application code that replaces or removes that extension changes what later
code sees; see [Client TLS fingerprint (JA4)](./adapters/overview.md#client-tls-fingerprint-ja4).

```rust
use edgezero_core::client_info::{Capture, ClientIpSource};
use edgezero_core::context::RequestContext;

fn visitor_ip(ctx: &RequestContext) -> Option<std::net::IpAddr> {
    // `None` for an unmanaged request, an unavailable address, or a `PeerFallback` proxy address.
    ctx.client_info()?.effective_client_ip()
}

fn describe(ctx: &RequestContext) -> &'static str {
    let Some(info) = ctx.client_info() else {
        return "no adapter snapshot";
    };
    match info.effective_client() {
        Capture::Captured(address) if address.source() == ClientIpSource::DirectPeer => {
            "socket peer"
        }
        Capture::Captured(_) => "provider or trusted proxy",
        Capture::Unavailable(_) => "unavailable",
        _ => "unknown",
    }
}
```

`client_info()` returns `None` only when no adapter attached a snapshot, for example on a
request a test or custom adapter built by hand. Every managed Fastly, Axum, Cloudflare and Spin
request has one. Each field is either captured with its source or unavailable with a reason:

| Reason       | Meaning                                                                             |
| ------------ | ----------------------------------------------------------------------------------- |
| `NotExposed` | The adapter, or the way it is configured, cannot supply this field                  |
| `Missing`    | A supported source supplied no value for this request                               |
| `Rejected`   | A value was present but could not be accepted, for example because it was malformed |

`direct_peer()` is the transport peer, when the adapter can see one. `effective_client()` is
the address the adapter accepted as the client, with a `ClientIpSource`.
`effective_client_ip()` returns it unless the source is `PeerFallback`, which means the peer is
a trusted proxy and no client behind it could be resolved. `DirectPeer` assumes the peer is the
visitor, not a proxy missing from the adapter's trusted proxy configuration; on Axum, see
[Client info](./adapters/axum.md#client-info). Check the source when that matters.

`tls_version()` and `tls_cipher()` keep provider strings exactly as reported. Fastly reports
OpenSSL cipher names such as `ECDHE-RSA-AES128-GCM-SHA256`; Cloudflare reports names such as
`AEAD-AES128-GCM-SHA256`, so the same cipher can have different names. They describe the
viewer's connection, never the connection from a proxy to the origin.

`Debug` output for the snapshot shows sources and reasons but never addresses or TLS values.
The [capability matrix](./capabilities.md#client-metadata-matrix) lists what each adapter
supplies.

### After-Response Tasks

Work that must not delay the response, such as a follow-up store write or a sync request, can run
after it. The task becomes eligible once the response attempt ends, and its budget starts then. Once
the budget expires, the adapter cancels the task before its next poll. A request may register at
most 64 tasks, each with a budget of at most 30 s:

```rust
use std::time::Duration;
use edgezero_core::context::RequestContext;
use edgezero_core::outbound::OutboundRequest;
use edgezero_core::EdgeError;

async fn page(ctx: RequestContext) -> Result<&'static str, EdgeError> {
    if let Some(client) = ctx.http_client() {
        let registered = ctx.after_response(Duration::from_secs(2), async move {
            // Build and send the request inside the task, not before it.
            let sent = match OutboundRequest::get("https://sync.example.com/ping") {
                Ok(request) => client.send(request).await.map(|_response| ()),
                Err(error) => Err(error),
            };
            if let Err(error) = sent {
                log::warn!("after-response sync failed: {error}");
            }
        });
        // Optional work must not fail the page on an adapter without support.
        if let Err(error) = registered {
            log::warn!("after-response sync not scheduled: {error}");
        }
    }
    Ok("ok")
}
```

Without an installed handle, registration returns `501 Not Implemented` for any budget. An
installed handle checks the budget and task limit first, returning `500` for invalid limits;
unsupported schedulers return `501` after those checks pass. See the
[after-response task matrix](./capabilities.md#after-response-task-matrix). Declare
`after-response-tasks` as a required capability when the work is not optional. Tasks return `()`, so
handle and log their own failures. A task cannot register further tasks. On Cloudflare the shared
Workers lifetime may end tasks sooner than their budget; use durable platform queues when
completion and retries must survive an invocation.

### Store Extractors

Registries for the stores declared in `edgezero.toml` are injected by the adapter
and extracted by id:

| Extractor      | Gives you                                                                                                                          |
| -------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| `Kv`           | `.default()` / `.named(id)` → a KV handle. See [KV](/guide/kv).                                                                    |
| `Config`       | `.default()` / `.named(id)` → a config-store handle (`get(key)`).                                                                  |
| `Secrets`      | `.default()` / `.named(id)` → a secret-store handle (`require_str(name)`).                                                         |
| `AppConfig<C>` | Your typed app config, deserialised from the blob and with `#[secret]` fields resolved. See [Configuration](/guide/configuration). |

```rust,ignore
// MyAppConfig is the application's derived configuration schema.
use edgezero_core::extractor::{AppConfig, Kv};
use edgezero_core::response::Text;
use edgezero_core::{action, EdgeError};

#[action]
async fn handler(
    AppConfig(cfg): AppConfig<MyAppConfig>,
    kv: Kv,
) -> Result<Text<String>, EdgeError> {
    let store = kv.default().ok_or_else(|| EdgeError::internal(anyhow::anyhow!("no kv")))?;
    let hits: u64 = store.get_or("hits", 0).await?;
    Ok(Text::new(format!("{} {hits}", cfg.greeting)))
}
```

`AppConfig`, `Kv`, `Config`, and `Secrets` live in `edgezero_core::extractor`.
`edgezero_core::AppConfig` at the crate root is the derive macro, not the
extractor.

## Sharing app state

Request-derived extractors (`Json`, `Query`, `Path`, …) cover per-request data.
For app-owned state that outlives a single request — a settings object, a
connection registry, an orchestrator — register it once on the router and read
it back with the `State<T>` extractor.

Register the value with `RouterBuilder::with_state`. It is cloned into every
request's extensions before dispatch, so `T` must be `Clone + Send + Sync +
'static` — typically an `Arc<AppState>`, where the clone is a cheap refcount
bump:

```rust
use std::sync::Arc;
use edgezero_core::extractor::State;
use edgezero_core::router::RouterService;

#[derive(Clone)]
struct AppState {
    greeting: String,
}

let state = Arc::new(AppState { greeting: "hello".into() });

let service = RouterService::builder()
    .with_state(Arc::clone(&state))
    .get("/greet", greet)
    .build();
```

Read it in any `#[action]` handler by adding a `State<T>` argument — it composes
with the other extractors:

```rust
use edgezero_core::action;
use edgezero_core::error::EdgeError;
use edgezero_core::extractor::State;
use std::sync::Arc;

#[action]
async fn greet(
    State(state): State<Arc<AppState>>,
) -> Result<String, EdgeError> {
    Ok(state.greeting.clone())
}
```

Register different types independently (`with_state(a).with_state(b)`); each is
resolved by its own type. Registering the same `T` twice is last-write-wins. If
a handler asks for a `State<T>` that was never registered, extraction fails with
a `500` — register it before `build()`.

### With the `app!` macro

If your app is fully macro-driven (`app!("edgezero.toml")` builds the router from
the manifest), you don't hand-write `RouterBuilder::with_state`. Instead pass a
`state` argument — the macro emits `.with_state(<expr>)` into the generated
router:

```rust
// lib.rs
use std::sync::{Arc, OnceLock};

pub struct AppState { /* settings, registries, orchestrator, … */ }

pub fn app_state() -> Arc<AppState> {
    static STATE: OnceLock<Arc<AppState>> = OnceLock::new();
    Arc::clone(STATE.get_or_init(|| Arc::new(AppState { /* … */ })))
}

edgezero_core::app!("edgezero.toml", state = crate::app_state());
```

`state = <expr>` is any expression evaluating to the state value — write the call
(`crate::app_state()`), not a bare function path. Handlers then extract
`State<Arc<AppState>>` exactly as above. Only **one** `state = <expr>` is
allowed per `app!` — to share more than one value, wrap them in an aggregate
app-state struct and register that.

For fallible state, use `state = crate::load_state()?`, where the call returns
`Result<T, EdgeError>`. The generated `build_router()` returns `Result`; `?`
propagates the original error before configuration and registers `T`, not `Result<T, EdgeError>`.
Never turn a transient initialization error into a successful error-response router or cache it
in `OnceLock<Result<_, _>>`. Retain only successfully assembled state or applications.

> **Make `app_state()` cheap.** The macro emits the `state` expression inside the
> generated `build_router()`, which each adapter's `run_app` calls through
> `App::build::<A>(platform)` — **once at startup** for Axum, but **once per
> invocation** for the default Fastly, Cloudflare, and Spin entry points.
> Opt-in retained paths build only until an app is successfully retained; host
> eviction can require fresh initialization on any request. A reused Fastly
> sandbox does not imply that the app is retained unless the entry point chooses it.
> So the `state` expression runs on that cadence: build heavy state **once** and
> hand out clones (e.g. a `OnceLock<Arc<AppState>>` as above, or a `static`), and
> let `T = Arc<AppState>` so each call is just a refcount bump. Do **not** `Arc::new(HeavyThing::build())` directly in the `state` expression.

### Configuring the application lifecycle

Macro-driven apps can customize the generated `App` through the existing
`Hooks::configure` seam without replacing manifest-driven routing:

```rust
use edgezero_core::{
    AdmissionDecision, DetachedResponseEgressDecision, EdgeError, IngressGrant,
    ResponseEgressCompletion, DEFAULT_RESPONSE_WRITE_BUDGET,
};
use std::time::Duration;

fn configure_app(app: &mut edgezero_core::app::App) -> Result<(), EdgeError> {
    app.set_ingress_admission_policy(|head| AdmissionDecision::Admit {
        completion: ResponseEgressCompletion::empty(),
        grant: IngressGrant::empty(),
        read_deadline: head.read_deadline_after(Duration::from_secs(30)),
    });
    app.set_detached_response_egress_decision_factory(|head| {
        DetachedResponseEgressDecision::Send {
            completion: ResponseEgressCompletion::empty(),
            deadline: head.write_deadline_after(DEFAULT_RESPONSE_WRITE_BUDGET),
        }
    });
    Ok(())
}

edgezero_core::app!("edgezero.toml", configure = crate::configure_app);
```

`configure = <expr>` must evaluate to a callable that accepts `&mut App` and returns
`Result<(), EdgeError>`. It is
invoked after the manifest router is built and before the app begins serving, so
it can install ingress admission, request-head limits, config extraction limits,
the monotonic clock, an error-response renderer, and response-egress policy or observation hooks. Keep the
callback cheap for the same adapter-lifecycle reasons as `state = <expr>` above. A configuration
error prevents EdgeZero request conversion, body polling, and dispatch; Axum also fails before
binding its listener.

`App::build::<A>(PLATFORM) -> Result<App, EdgeError>` is the hook-based assembly
path. `Hooks::routes() -> Result<RouterService, EdgeError>` builds routes and their
state first; its original error skips configuration and produces no app. The
macro-generated `build_router()` also returns `Result`, without an infallible
compatibility helper.

For state loaded from provider bindings, asynchronous reads or explicit settings,
build the router yourself, then call `App::from_router::<A>(router, PLATFORM)`.
It does not call `A::routes`: it applies the same application name, configuration
and complete platform-metadata check as `App::build`, exactly once. Raw constructors
such as `App::new` do not apply hooks and are not substitutes for this assembly path.

`App::state::<T>() -> Option<&T>` borrows the exact registered type from the
router's existing state registry, without a request, copying the value or rebuilding
it. Configuration may read state before choosing policies. For `with_state(Arc<S>)`,
read `state::<Arc<S>>()`; handlers' `State<Arc<S>>` shares those same interiors.
Missing types return `None`, and repeated registration of one type remains
last-write-wins. `RouterService::state` exposes the same borrowed view.

Both assembly paths install the selected platform before calling `Hooks::configure`
and reject a successful configuration that replaces that metadata. Publish or retain
only the completed successful app, never an initialization error. Retaining the app
does not retain request admission grants, registries, bodies, or response-egress
resources; those are fresh for every dispatch. See
[application retention](/guide/adapters/overview#opt-in-application-retention).

All standard Fastly, Cloudflare and Spin entrypoints deliver route/state or configuration
failures through the same default error renderer and canonical adapter response converter.
The error's status is preserved; internal details remain off the wire. Full failure details
are logged once per failed attempt on `edgezero::boot`, so install the application's logging
backend before assembly when the adapter does not provide one. Axum logs its failed assembly
once on the same boot target and fails startup before binding, without constructing a response.

No successful app configuration exists on failure, even if `configure` installed some policies
before returning an error. The failure response therefore uses no configured renderer,
application headers, completion factory, egress policy or observer. It uses the default finite
write budget anchored to the request start captured before assembly. This deadline does not
interrupt synchronous initialization itself. Fastly retained serving keeps its app slot empty
and retries on the next request when failure-response delivery succeeds; transport failures
retain their existing terminal behavior.

Custom entrypoints can construct the same envelope without an app using
`App::assembly_error_egress(error, method, request_start, clock)`. Use the adapter's
`request::send_assembly_error` helper to release the unread native request and enter its
existing converter once. Fastly returns `FastlyRequestDelivery::Detached` with the exact
terminal report; Cloudflare and Spin return their adapter-owned response. The supplied
start and clock must share one monotonic domain. Never send a second native response after
unknown or committed delivery. Fastly's confirmed `NotCommitted` replacement permission
remains an explicit caller decision outside EdgeZero accounting, never an automatic resend.

Use the synchronous error renderer when framework and handler errors must use an application-owned,
fixed-size wire body:

```rust
use edgezero_core::http::Response;
use edgezero_core::{Body, EdgeError};

fn configure_app(app: &mut edgezero_core::app::App) -> Result<(), EdgeError> {
    app.set_error_response_renderer(|error| Response::new(Body::from(error.kind())));
    Ok(())
}
```

The renderer handles admitted routing/handler errors, post-admission conversion errors, and
detached normalized-ingress errors. EdgeZero reapplies mandatory protocol metadata after the
callback, including the error's status, so the status returned by the callback is ignored;
canonical 405 responses therefore retain their sorted, deduplicated `Allow` field.
Effective `config_out_of_date` responses retain `Retry-After: 60`.
Typed request-body overflow responses always retain status 413 and lose `Retry-After`, even
when a custom renderer adds it. This does not remove an upstream 413 response's retry policy.
Explicit admission refusals and fallback `on_exceeded`/`on_timeout` responses are already complete
application responses and bypass this renderer. Avoid serializing `error.to_string()` when the
body must remain bounded or diagnostics must remain private.

Every response-producing admission decision owns one explicit `ResponseEgressCompletion`. Use
`ResponseEgressCompletion::empty()` when there is no response-scoped resource. To hold a permit
acquired during admission through terminal egress, move it directly into
`ResponseEgressCompletion::new(move |report| ... )`. The completion is non-clone.
It never belongs in response extensions. It follows admitted, refused, fallback, handler-error,
and middleware-error responses into the adapter's exactly-once egress attempt.
`AdmissionDecision::Abort` is different: it returns no response and therefore owns no completion.

A handler can place a response-specific write bound in the response extensions without teaching
the global policy callback about application response categories:

```rust
use edgezero_core::ResponseEgressDeadline;
use std::time::Duration;

response
    .extensions_mut()
    .insert(ResponseEgressDeadline::after(Duration::from_secs(2)));
```

`after(duration)` starts at the injected-clock instant when response egress begins. EdgeZero
clamps the duration to seven days and fails closed to that start instant on arithmetic overflow.
Use `ResponseEgressDeadline::at(deadline)` when the application already owns an absolute cutoff,
such as a queue-through-egress deadline. EdgeZero removes either extension in `begin()`, exposes
the resolved absolute value to the policy callback, and enforces the earlier application or policy
deadline. The retired `new()` and unresolved `deadline()` APIs are not available.

Use `left.join(right)` when two independently owned completion actions must follow the same
response. The joined completion invokes the left callback and then the right callback with the
same borrowed terminal report, at most once. Abandoning it before terminal egress releases the
resources captured by both children. On unwind-capable targets, each child has an independent
panic boundary, so a left-callback panic does not suppress the right callback. On panic-abort
targets, termination may occur before the right callback runs. Joining callbacks does not
strengthen the adapter's documented provider-completion boundary.

When the handler acquires the permit later, use EdgeZero's late-bound resource owner. Put the
non-clone installer in the typed `IngressGrant` and transfer its paired completion with the
admission decision. The handler consumes the grant and installs the permit; terminal completion
takes and drops it:

```rust
use edgezero_core::{
    IngressGrant, ResponseEgressCompletion, ResponseEgressResource,
    ResponseEgressResourceInstallError,
};

struct Permit;

struct AdmissionLease {
    response_resource: ResponseEgressResource<Permit>,
}

impl AdmissionLease {
    fn install(&self, permit: Permit) -> Result<(), ResponseEgressResourceInstallError> {
        self.response_resource.install(permit)
    }
}

fn response_lifecycle() -> (IngressGrant, ResponseEgressCompletion) {
    let (response_resource, completion) = ResponseEgressCompletion::late_bound();
    (
        IngressGrant::new(AdmissionLease { response_resource }),
        completion,
    )
}
```

`install` consumes the permit. A second install returns `AlreadyInstalled`; an install after
terminal completion or pre-egress abandonment returns `Closed`. Both failures release the rejected
permit before returning. `ResponseEgressResourceInstallError` implements `std::error::Error`, so a
handler returning `Result<_, EdgeError>` can use
`lease.install(permit).map_err(EdgeError::internal)?`. Do not keep the permit only in a
handler-local guard: that releases it when the handler returns, before response transmission. If
the response envelope is abandoned before egress begins, dropping the completion closes the
surviving installer and releases an installed permit without fabricating a terminal report.

Normalized request-head rejections happen before admission; admission-policy errors can also fail
before an admission decision transfers its completion. Configure
`App::set_detached_response_egress_decision_factory` to return
`DetachedResponseEgressDecision::Send { completion, deadline }` when those responses need an
application-owned completion resource. Every `Send` deadline is mandatory and absolute in the
request's injected monotonic-clock domain. Construct relative deadlines with
`head.write_deadline_after(duration)`, which anchors to captured `request_start`, clamps to
`DEADLINE_FAR_FUTURE`, and fails closed to `request_start` on arithmetic overflow. The default
factory combines `ResponseEgressCompletion::empty()` with `DEFAULT_RESPONSE_WRITE_BUDGET` measured
from request start. The effective bound is the earlier of the factory deadline and the default
response-egress policy, so a later factory deadline cannot extend the default policy and the policy
cannot extend an earlier factory deadline. Admission-selected detached responses retain their
response-owned deadline path and are outside this factory contract.

Return `DetachedResponseEgressDecision::Abort` when no bounded response resource is available.
`Abort` creates no response or egress attempt and invokes no completion callback, observer,
handler, middleware, or body poll. Raw parser failures that occur before EdgeZero receives a
request, and platform-to-core head-conversion failures that occur before a normalized head exists,
remain outside this hook.

## Response Types

### Text Responses

```rust
use edgezero_core::response::Text;

#[action]
async fn hello() -> Text<&'static str> {
    Text::new("Hello, World!")
}
```

### JSON Responses

Build JSON responses using `Body::json`:

```rust
use edgezero_core::body::Body;
use edgezero_core::http::{Response, StatusCode};
use edgezero_core::error::EdgeError;

#[derive(serde::Serialize)]
struct User {
    id: u64,
    name: String,
}

#[action]
async fn get_user() -> Result<Response, EdgeError> {
    let user = User { id: 1, name: "Alice".into() };
    let body = Body::json(&user).map_err(EdgeError::internal)?;

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(body)
        .unwrap())
}
```

### Status Codes

```rust
use edgezero_core::http::StatusCode;
use edgezero_core::response::Text;

#[action]
async fn not_found() -> (StatusCode, Text<&'static str>) {
    (StatusCode::NOT_FOUND, Text::new("Resource not found"))
}
```

### Custom Headers

```rust
use edgezero_core::body::Body;
use edgezero_core::http::{HeaderValue, Response, StatusCode};

#[action]
async fn with_headers() -> Response {
    let mut response = Response::builder()
        .status(StatusCode::OK)
        .body(Body::from("Response with custom header"))
        .unwrap();
    response
        .headers_mut()
        .insert("x-custom", HeaderValue::from_static("value"));
    response
}
```

## Combining Extractors

You can use multiple extractors in a single handler:

```rust
#[action]
async fn update_user(
    Path(path): Path<UserPath>,
    Query(params): Query<UpdateOptions>,
    Json(body): Json<UpdateUser>,
) -> Text<String> {
    Text::new(format!("Updated user {} with name {}", path.id, body.name))
}
```

## Error Handling

Extractors return `EdgeError` on failure, which automatically converts to appropriate HTTP responses:

| Error                                                  | Status Code                |
| ------------------------------------------------------ | -------------------------- |
| JSON parse error                                       | 400 Bad Request            |
| Missing or non-JSON `Content-Type` on a JSON extractor | 415 Unsupported Media Type |
| Body byte-cap overflow                                 | 413 Payload Too Large      |
| Inbound read deadline                                  | 408 Request Timeout        |
| Validation error                                       | 422 Unprocessable Entity   |
| Missing path param                                     | 400 Bad Request            |
| Type conversion error                                  | 400 Bad Request            |

`body_bytes`, `json_within`, `form_within`, and the body extractors return
`EdgeError::PayloadTooLarge` for overflow; malformed JSON or form input remains 400.
`request_body_overflow_origin()` distinguishes `RequestBodyOverflowOrigin::Inbound` from
`OutboundUpload` without parsing messages. The origin is not serialized. An oversized single
normalized `Content-Length` rejects without reading, unless the read deadline has already
expired (408). This early rejection and a stricter cached cap remain reusable at a larger cap;
overflow while consuming a stream is sticky and never retries the source.

For custom error handling, return `Result`:

```rust
use edgezero_core::error::EdgeError;

#[action]
async fn fallible(Json(body): Json<MyRequest>) -> Result<Text<String>, EdgeError> {
    if body.invalid {
        return Err(EdgeError::bad_request("Invalid request"));
    }
    Ok(Text::new("Success"))
}
```

### EdgeError Methods

`EdgeError` provides factory methods for common HTTP errors:

```rust
use edgezero_core::error::EdgeError;

// Client errors
EdgeError::bad_request("Invalid input")           // 400
EdgeError::not_found("/missing/path")             // 404
EdgeError::method_not_allowed(&method, &allowed)  // 405
EdgeError::unsupported_media_type("Not JSON")     // 415
EdgeError::validation("Field too short")          // 422

// Server errors
EdgeError::internal("Unexpected failure")         // 500
EdgeError::internal(some_error)                   // 500 (from any error type)
```

`method_not_allowed` sorts and deduplicates the structured method list. Its response includes the
required `Allow` header; this remains true when an application error renderer supplies the body.

## Custom Extractors

Implement the `FromRequest` trait to create custom extractors:

```rust
use async_trait::async_trait;
use edgezero_core::extractor::FromRequest;
use edgezero_core::context::RequestContext;
use edgezero_core::response::Text;
use edgezero_core::{action, EdgeError};

pub struct BearerToken(pub String);

#[async_trait(?Send)]
impl FromRequest for BearerToken {
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        let header = ctx.headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| EdgeError::bad_request("Missing Authorization header"))?;

        let token = header
            .strip_prefix("Bearer ")
            .ok_or_else(|| EdgeError::bad_request("Invalid Bearer token format"))?;

        Ok(BearerToken(token.to_string()))
    }
}

// Use in handlers:
#[action]
async fn protected(BearerToken(_token): BearerToken) -> Text<&'static str> {
    Text::new("Authenticated")
}
```

## Custom Response Types

Implement `IntoResponse` for custom response types:

```rust
use edgezero_core::body::Body;
use edgezero_core::error::EdgeError;
use edgezero_core::http::{Response, StatusCode};
use edgezero_core::response::IntoResponse;

pub struct HtmlResponse(pub String);

impl IntoResponse for HtmlResponse {
    fn into_response(self) -> Result<Response, EdgeError> {
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/html; charset=utf-8")
            .body(Body::from(self.0))
            .map_err(EdgeError::internal)
    }
}

// Use in handlers:
#[action]
async fn page() -> HtmlResponse {
    HtmlResponse("<h1>Hello</h1>".to_string())
}
```

## Next Steps

- Learn about [Middleware](/guide/middleware) for request/response processing
- Explore [Streaming](/guide/streaming) for large response bodies
