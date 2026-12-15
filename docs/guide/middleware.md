# Middleware

EdgeZero supports composable middleware for cross-cutting concerns like logging, authentication, and CORS.

## Defining Middleware

Middleware implements the `Middleware` trait:

```rust
use async_trait::async_trait;
use edgezero_core::context::RequestContext;
use edgezero_core::error::EdgeError;
use edgezero_core::http::Response;
use edgezero_core::middleware::{Middleware, Next};

pub struct RequestLogger;

#[async_trait(?Send)]
impl Middleware for RequestLogger {
    async fn handle(
        &self,
        ctx: RequestContext,
        next: Next<'_>,
    ) -> Result<Response, EdgeError> {
        let method = ctx.method().clone();
        let path = ctx.uri().path().to_string();
        let start = edgezero_core::MonotonicInstant::now();

        let response = next.run(ctx).await?;

        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        tracing::info!(
            "request method={} path={} status={} elapsed_ms={:.2}",
            method,
            path,
            response.status().as_u16(),
            elapsed_ms
        );

        Ok(response)
    }
}
```

`MonotonicInstant` is portable across adapters; `std::time::Instant::now()`
panics on `wasm32-unknown-unknown`.

## Registering Middleware

### Via Manifest

Define middleware in `edgezero.toml`:

```toml
[app]
name = "my-app"
entry = "crates/my-app-core"
middleware = [
  "edgezero_core::middleware::RequestLogger",
  "my_app_core::middleware::Auth"
]
```

Middleware runs in registration order after a route matches, before its handler;
unmatched 404/405 requests bypass the middleware chain.
Use a pre-dispatch hook for work before handler or 404/405 fallback execution.
Canonical admission has already resolved the route before that hook.

### Programmatically

Register middleware when building the router:

```rust
use edgezero_core::router::RouterService;

let router = RouterService::builder()
    .middleware(RequestLogger)
    .middleware(CorsMiddleware::default())
    .get("/hello", hello)
    .build();
```

## Middleware Order

Middleware execute in registration order for requests, and reverse order for responses:

```
Request Flow:
  Client → Logger → Auth → CORS → Handler

Response Flow:
  Handler → CORS → Auth → Logger → Client
```

## Common Patterns

### Authentication

```rust
use edgezero_core::body::Body;

pub struct AuthMiddleware {
    secret: String,
}

#[async_trait(?Send)]
impl Middleware for AuthMiddleware {
    async fn handle(
        &self,
        ctx: RequestContext,
        next: Next<'_>,
    ) -> Result<Response, EdgeError> {
        // Check authorization header
        let auth_header = ctx.headers().get("authorization");

        match auth_header {
            Some(value) if self.verify_token(value) => {
                // Token valid, continue to handler
                next.run(ctx).await
            }
            _ => {
                // Return 401 Unauthorized
                let response = Response::builder()
                    .status(401)
                    .body(Body::from("Unauthorized"))
                    .map_err(EdgeError::internal)?;
                Ok(response)
            }
        }
    }
}
```

### CORS

```rust
pub struct CorsMiddleware {
    allowed_origins: Vec<String>,
}

#[async_trait(?Send)]
impl Middleware for CorsMiddleware {
    async fn handle(
        &self,
        ctx: RequestContext,
        next: Next<'_>,
    ) -> Result<Response, EdgeError> {
        let origin = ctx
            .headers()
            .get("origin")
            .and_then(|v| v.to_str().ok())
            .map(String::from);

        let mut response = next.run(ctx).await?;

        if let Some(origin) = origin {
            if self.allowed_origins.contains(&origin) {
                response.headers_mut().insert(
                    "access-control-allow-origin",
                    origin.parse().unwrap(),
                );
            }
        }

        Ok(response)
    }
}
```

### Request Timing

`RequestTimingMiddleware<N, D>` attaches a fresh `RequestTimings<N, D>` only when
that exact type is absent. All clones share one immutable clock origin and one
state mutex, including the application-owned payload. Register it before timing
consumers. The default excludes no paths; static exclusions compare exact URI paths
for every method, including `/health?check=1`, without removing preinstalled handles.
Calling `with_excluded_paths` replaces any previous list.

On [deployed Cloudflare Workers](https://developers.cloudflare.com/workers/runtime-apis/performance/),
timers advance only after I/O, so CPU-only phases may record zero. Local
Wrangler/workerd and browser tests do not reproduce that restriction.

Applications own their phase enum and map it to bounded slots through a facade:

```rust
use std::time::Duration;
use edgezero_core::context::RequestContext;
use edgezero_core::middleware::RequestTimingMiddleware;
use edgezero_core::request_timing::{RequestTimings, TimingError};
use edgezero_core::router::RouterService;

#[derive(Default)]
pub struct AppData {
    attempts: u32,
    started: Option<Duration>,
}

type Handle = RequestTimings<1, AppData>;
type TimingMiddleware = RequestTimingMiddleware<1, AppData>;

enum Phase {
    Fetch,
}

impl Phase {
    fn slot(self) -> usize {
        match self {
            Self::Fetch => 0,
        }
    }
}

struct AppTimings(Handle);

impl AppTimings {
    fn from_context(ctx: &RequestContext) -> Option<Self> {
        ctx.extensions().get::<Handle>().cloned().map(Self)
    }

    fn record(&self, phase: Phase, duration: Duration) -> Result<(), TimingError> {
        self.0.record_with(phase.slot(), duration, |data, elapsed| {
            data.attempts = data.attempts.saturating_add(1);
            data.started.get_or_insert(elapsed);
        })
    }
}

let router = RouterService::builder()
    .middleware(TimingMiddleware::new().with_excluded_paths(&["/health"]))
    .build();
```

Register application routes on that builder. Keep the handle and middleware
aliases paired: a different `N` or `D` produces a different extension type and
lookup returns `None`. The facade reads `Handle` from extensions; it is not a
second installed extension or clock. Do not use `RouterBuilder::with_state` for
collectors: router state is shared across requests and overwrites same-type
request extensions. Avoid `State<Handle>` too: a missing handle fails the request
with a 500 and its generic error suggests `with_state`. Use optional extension
lookup for best-effort timing instead. Middleware payloads need only
`Default + Send + 'static`; manual `with_data(data)` construction needs no `Default`.

For manifest registration, export a named const from your core crate's timing module:

```rust
pub const TIMING: TimingMiddleware =
    TimingMiddleware::new().with_excluded_paths(&["/health"]);
```

```toml
[app]
middleware = ["my_app_core::timing::TIMING"]
```

The const holds configuration, not a collector. Each eligible request still gets
fresh data. The manifest names values; it cannot call constructors itself.

- `record(slot, duration)` saturating-adds; absent and recorded zero stay distinct.
  Overlapping spans on one slot sum and may exceed wall-clock time. Use one span
  around a join to measure concurrent latency.
  `let _span = timings.span(slot).ok();` records work on drop, including cancelled
  work, but not completion. Bind the span to a named variable; `let _ = ...` drops
  it immediately. Destructor execution is not guaranteed in panic-abort environments.
- `record_with` updates phase and payload together; `update_data` updates payload
  alone using elapsed time from the same origin. `snapshot(|view| ...)` projects
  generic fields and borrowed payload under that same lock, without cloning it.
  Borrowed payload cannot escape the projection.
- `elapsed()` reads the immutable origin without locking and remains available
  during contention and inside callbacks. `TimingError` and `TimingSnapshot` are
  non-exhaustive; downstream matches need a fallback and snapshot destructuring
  needs `..`.
- Invalid slots return `TimingError::InvalidSlot` before mutation or callbacks.
  Contention returns `TimingError::Unavailable`, dropping the whole operation
  without invoking its callback. There is no blocking or retry. Span drop discards
  an unavailable sample. Missing facts must not be interpreted as zero.
- Callbacks must be short, synchronous and non-reentrant: never call a lock-taking
  collector operation inside one. Panics propagate and may leave partial state;
  poisoned locks recover best-effort, **without rollback or payload validation**.
  Application callbacks must keep data valid even on unwind.
- Call `mark_headers_ready()` and `mark_request_complete()` at explicit application
  boundaries, first successful write wins; `set_response_bytes(bytes)` is last-write.
  T0 is collector creation at the chosen boundary, not socket ingress or browser
  navigation. Wrapping or reattaching a handle never resets that origin. For time
  since adapter ingress, use
  `ctx.monotonic_clock().now().saturating_duration_since(ctx.request_start())`,
  which reads the application clock that stamped `request_start`. The collector
  reads the platform monotonic clock, not a clock injected with
  `App::set_monotonic_clock`.

Attachment does not finalize a request, consume a streamed body, render
`Server-Timing`, or change cache/privacy policy. Header rendering and exposure
remain application-owned. Unmatched routes bypass middleware, and
`RouterService::oneshot` renders handler errors outside the chain. The available
measurement boundary depends on the adapter. On every adapter, a
[pre-dispatch hook](./routing#intercepting-before-dispatch) can install or reuse
request extensions after adapter conversion and before router state injection,
middleware, the handler and 404/405 fallback rendering. Adapter dispatch has already
resolved the route by then; direct router calls resolve it after the hook. This
includes unmatched 404/405 requests. The hook cannot observe downstream results or
mark their completion.

- **Fastly:** the request closure of `run_app_with_hooks` or
  `serve_app_with_hooks` can preinstall a handle before conversion; their response
  closure runs only for routed responses. Applications that own dispatch and
  delivery can use `lifecycle::run_custom`. See
  [Fastly raw-request signals](./adapters/fastly.md#capturing-raw-request-signals-h2-fingerprint-and-others).
- **Axum:** the runners and `AxumDevServer` accept no per-request wrapper, so use
  the hook and boundary pattern below, as on Cloudflare and Spin. Wrapping
  `RouterService` requires running your own server, which bypasses the Axum
  adapter's managed ingress and egress handling.
- **Cloudflare and Spin:** use `PreDispatchHook` for installation within standard
  dispatch and application middleware for matched-route result marks. Their
  registry-aware dispatchers remain private; manually converting and dispatching
  a platform request does not preserve manifest store bindings automatically.

The following hook and boundary reuse the `Handle` alias above. A newly created
handle starts T0 in the hook, not at socket ingress; an existing handle keeps its
original T0. The boundary retains a clone across both successful and failed
downstream results and also works without the hook:

![The adapter converts the request, then the hook installs or reuses a handle. Matched routes run middleware and the handler before the boundary marks headers ready. Unmatched routes render 404 or 405 without a mark.](./assets/request-timing-flow.svg)

```rust
use async_trait::async_trait;
use edgezero_core::error::EdgeError;
use edgezero_core::http::Response;
use edgezero_core::middleware::{Middleware, Next};
use edgezero_core::pre_dispatch::PreDispatchRequest;
use edgezero_core::router::PreDispatchHook;

struct TimingHook;

#[async_trait(?Send)]
impl PreDispatchHook for TimingHook {
    async fn handle(&self, request: &mut PreDispatchRequest) -> Result<Option<Response>, EdgeError> {
        let existing = request.extensions().get::<Handle>().cloned();
        let timings = existing.unwrap_or_else(Handle::new);
        request.extensions_mut().insert(timings);
        Ok(None)
    }
}

struct TimingBoundary;

#[async_trait(?Send)]
impl Middleware for TimingBoundary {
    async fn handle(&self, mut ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError> {
        let existing = ctx.extensions().get::<Handle>().cloned();
        let timings = existing.unwrap_or_else(Handle::new);
        ctx.extensions_mut().insert(timings.clone());
        let result = next.run(ctx).await;
        let _ = timings.mark_headers_ready();
        result
    }
}

let router = RouterService::builder()
    .pre_dispatch_hook(TimingHook)
    .middleware(TimingBoundary)
    .middleware(TimingMiddleware::new())
    .build();
```

Register application routes on that builder and add `async-trait = "0.1"` to
compile this example. A router accepts only one pre-dispatch hook; incorporate
installation into an existing hook rather than registering a second one. Keep
collectors request-local, not in the shared hook value or router state.

`app!` cannot register a hook or modify its built router. Use a hand-written
`Hooks` implementation as shown in the
[routing guide](./routing#intercepting-before-dispatch), preserving routes,
middleware, state, introspection and application metadata. Point every adapter
entry point at that implementation.

This example deliberately installs a handle on **every path**, including `/health`
and unmatched routes. An exclusion on the later attachment middleware does not
remove a preinstalled handle. Applications that exclude paths must apply the
same creation policy in the hook, boundary middleware and attachment middleware;
skipping installation in only one of them is not sufficient. To share one list,
register the attachment middleware from a named const and, before creating a
handle, check `TIMING.excludes(request.uri().path())` in the hook and
`TIMING.excludes(ctx.uri().path())` in the boundary. Pass the path without its
query string.

The mark records when the downstream result becomes available. For a handler
error it precedes `oneshot`'s error-response rendering; it does not observe that
final response or add its headers. Unmatched 404/405 requests bypass this boundary,
and returning a streamed body does not measure its consumption, delivery or
completion. Request completion must still be marked where it is actually
observable. An observer registered with `App::set_response_egress_observer`
reports terminal delivery but does not receive request extensions, so it cannot
reach the handle. An after-dispatch hook with handle access remains deferred;
pre-dispatch installation is available today.

Outer layers must retain a clone of the handle they preinstall; attachment does
not copy the handle into response extensions.

## Early Returns

Middleware can short-circuit the chain by not calling `next`:

```rust
use edgezero_core::body::Body;

impl Middleware for RateLimiter {
    async fn handle(
        &self,
        ctx: RequestContext,
        next: Next<'_>,
    ) -> Result<Response, EdgeError> {
        if self.is_rate_limited(&ctx) {
            // Don't call next - return immediately
            let response = Response::builder()
                .status(429)
                .body(Body::from("Too Many Requests"))
                .map_err(EdgeError::internal)?;
            return Ok(response);
        }

        next.run(ctx).await
    }
}
```

## Built-in Middleware

EdgeZero provides these middleware out of the box:

| Middleware                      | Purpose                                                                                                                                                              |
| ------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `RequestTimingMiddleware<N, D>` | Attaches a per-request timing collector if absent; configurable exact-path exclusions                                                                                |
| `RequestLogger`                 | Logs request method, path, and response status                                                                                                                       |
| `FnMiddleware`                  | Wraps a closure `Fn(RequestContext, Next<'_>) -> impl Future<Output = Result<Response, EdgeError>>`; build one with `middleware_fn(...)` or `FnMiddleware::new(...)` |

If you already hold an `Arc<dyn Middleware>` (`BoxMiddleware`), register it with
`.middleware_arc(...)` instead of `.middleware(...)`.

## Work before dispatch

Ordinary middleware runs after route selection and router-owned extension setup.
For method-independent interception before 404/405, use the
[pre-dispatch hook](./routing#intercepting-before-dispatch). A terminal hook
response or error bypasses ordinary middleware and handlers. A continuing hook
passes header, extension, body and query changes into the existing middleware
chain. Canonical adapter admission resolves the route before the hook; changing
the method or path returns an internal error rather than selecting a new route.
Only direct router calls perform lookup after the hook. Hook responses still
pass through canonical response egress when dispatched by an adapter.

## Next Steps

- Learn about [Streaming](/guide/streaming) for progressive responses
- Explore [Outbound HTTP](/guide/proxying) for upstream requests
