# Cloudflare Workers

Deploy EdgeZero applications to Cloudflare Workers using WebAssembly.

## Prerequisites

- [Wrangler CLI](https://developers.cloudflare.com/workers/wrangler/install-and-update/)
- worker-build: `cargo install worker-build`
- Rust `wasm32-unknown-unknown` target: `rustup target add wasm32-unknown-unknown`

## Project Setup

When scaffolding with `edgezero new my-app`, the Cloudflare adapter includes:

```
crates/my-app-adapter-cloudflare/
├── Cargo.toml
├── wrangler.toml
└── src/
    ├── lib.rs
    └── main.rs
```

### wrangler.toml

The Wrangler manifest configures your Worker:

```toml
name = "my-app"
main = "build/worker/shim.mjs"
compatibility_date = "2023-05-01"
compatibility_flags = ["enable_request_signal", "enable_weak_ref", "cache_option_enabled"]

[build]
command = "worker-build --release"
```

Keep all three compatibility flags when migrating an existing application. `enable_request_signal`
exposes incoming-request cancellation. Bounded config KV reads require `FinalizationRegistry`
for wasm-bindgen cleanup callbacks and fail before dispatch if it is absent; `enable_weak_ref`
enables that support even with an older compatibility date. GC timing is nondeterministic and
does not provide a certified allocation or teardown bound. See
[Cloudflare's compatibility contract](https://developers.cloudflare.com/workers/configuration/compatibility-flags/#enable-finalizationregistry-and-weakref).
`OutboundCachePolicy::Bypass` sends `cache: "no-store"`, which workerd rejects before compatibility
date `2024-11-11` unless `cache_option_enabled` is set; without it, a bypass request fails with an
internal error. Drop the flag only when the compatibility date is `2024-11-11` or later.

### Entrypoint

The Cloudflare Wasm entrypoint in `src/lib.rs` wires the adapter:

```rust
use my_app_core::App;
use worker::*;

#[event(fetch)]
pub async fn main(req: Request, env: Env, ctx: Context) -> Result<Response> {
    edgezero_adapter_cloudflare::run_app::<App>(req, env, ctx).await
}
```

`run_app` reads the portable store metadata baked into `App` by the
`app!` macro and the `EDGEZERO__*` env vars exposed on the worker
`Env` (Workers cannot enumerate `Env`, so the canonical key set is
derived from the baked store ids and queried individually). Per-id
`KV` / `Config` / `Secret` registries are built and injected into
request extensions automatically. No `edgezero.toml` is loaded by
the runtime — see [the migration guide](../manifest-store-migration.md).
If route/state assembly or `Hooks::configure` fails, `run_app` delivers the typed error's
status and standard JSON body through canonical detached egress, without reading the request
body or opening registries. Internal details stay off the wire and the full failure is logged
once on `edgezero::boot`. No failed app's renderer, headers or callbacks apply. The finite default
write deadline starts before assembly; see [application assembly](/guide/handlers#configuring-the-application-lifecycle).

For fully manual wiring, `CloudflareService::new(&app)` builds a dispatcher one
store at a time: `.with_config(binding)` (a KV binding name),
`.with_config_handle(handle)`, `.with_kv(binding)`, `.with_secrets()`, the
matching `.require_kv()` / `.require_secrets()` flags, and finally
`.dispatch(req, env, ctx).await`, which needs the worker `Env` and `Context`
to open bindings:

```rust
use edgezero_adapter_cloudflare::{CLOUDFLARE_PLATFORM, request::CloudflareService};
use edgezero_core::app::App as EdgeZeroApp;
use edgezero_core::MonotonicClock;
use my_app_core::App;
use worker::*;

#[event(fetch)]
pub async fn main(req: Request, env: Env, ctx: Context) -> Result<Response> {
    let clock = MonotonicClock::default();
    let start = clock.now();
    let app = match EdgeZeroApp::build::<App>(CLOUDFLARE_PLATFORM) {
        Ok(app) => app,
        Err(error) => return edgezero_adapter_cloudflare::request::send_assembly_error(
            req, error, ctx, start, clock,
        ),
    };
    CloudflareService::new(&app)
        .with_config("app_config")
        .with_kv("sessions")
        .dispatch(req, env, ctx)
        .await
}
```

This path takes bindings verbatim and does not resolve `EDGEZERO__STORES__*`
selectors, so prefer `run_app` unless you are mocking a backend.
`run_app` delegates to the public `dispatch_app::<A>` registry-aware path.
Use [application retention](#retaining-an-application) with that function when the
caller owns a prebuilt app and wants fresh per-request store bindings.

## Geographic context

`run_app` and `dispatch_app` expose Cloudflare's request geography through `ctx.geo()` once the
manifest declares [direct ingress](#client-info). No geo setting or store is required.
Without the declaration, including every `CloudflareService` dispatch, the adapter does not read
`cf`, because a service-binding caller can supply it. `ctx.geo()` then reports provider
`cloudflare` with `GeoStatus::Unavailable(GeoUnavailableReason::UntrustedIngress)`.
For `GeoOutcome::Selected` with `GeoStatus::Located`, read `location.country().as_str()` and
`location.subdivision().map(|code| code.as_str())` using the types in `edgezero_core::geo`.
The provider is `cloudflare`, source is `GeoSource::Cloudflare`, and trust basis is
`GeoTrustBasis::PlatformMetadata`.

Country comes from `cf.country`; subdivision comes from `cf.regionCode` (for example `CA`),
not the descriptive `cf.region` (`California`). A valid country with absent or unusable
subdivision stays country-only. Missing or unusable country, including Cloudflare's `XX`
and `T1` placeholders, yields selected `GeoUnavailableReason::MissingMetadata`.
Neither `CF-IPCountry` nor CloudFront geographic headers provide a fallback. Public request
extensions cannot replace the framework-owned outcome, and a retained application receives
fresh geography on every dispatch.

Geography is an estimate, not proof of residence, identity, or consent. Local Worker tests
with host-controlled metadata verify adapter wiring; they do not qualify Cloudflare's live
IP geolocation accuracy or an application's permission policy.

## Client info

[`ctx.client_info()`](../handlers.md#client-metadata) reports the visitor address and viewer
TLS, and [`ctx.geo()`](#geographic-context) and [`ctx.ja4()`](#context-access) read `cf`, only
after the operator declares direct ingress in the baked manifest:

```toml
[adapters.cloudflare.client_info]
direct_ingress = true
```

The default is off. Every `ClientInfo` field is then `NotExposed`, geography is
`UntrustedIngress` and JA4 is `Unavailable(NotExposed)`. The setting is a declaration the Worker
cannot check: Cloudflare routes only direct visitor traffic to this entrypoint, and no service
binding reaches it. These facts can otherwise come from another Worker:

- In same-zone Worker subrequests, `CF-Connecting-IP` takes the value of `x-real-ip`, which the
  calling Worker can set ([Cloudflare HTTP headers](https://developers.cloudflare.com/fundamentals/reference/http-headers/)).
- A Worker can construct a request with its own `cf` object and send it through a service
  binding, where it becomes the receiving Worker's `request.cf`.

Enforce the routing at the edge, for example with the
[`cf.worker.upstream_zone`](https://developers.cloudflare.com/ruleset-engine/rules-language/fields/reference/cf.worker.upstream_zone/)
firewall field. Leave Pseudo IPv4 **Overwrite Headers** disabled: recovering the original IPv6
address in that mode is not supported.

| Field            | With `direct_ingress`                                    | Unavailable                                                                                 |
| ---------------- | -------------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| Direct peer      | Not exposed                                              | Always `NotExposed`                                                                         |
| Effective client | `CF-Connecting-IP` parsed as one IP, source `Cloudflare` | `Missing` without the header; `Rejected` for any other value                                |
| TLS version      | `cf.tlsVersion`, for example `TLSv1.3`                   | `Missing` for `""` (plaintext), no `cf`, `undefined` or `null`; `Rejected` for a non-string |
| TLS cipher       | `cf.tlsCipher`, for example `AEAD-AES128-GCM-SHA256`     | Same as TLS version                                                                         |

The adapter reads `cf` through `Reflect`, not `worker::Cf::tls_version()`, which panics when the
value is missing. Manual `CloudflareService` dispatch and the `into_core_request` converter have
no manifest, so direct ingress stays off there. Local and test Workers carry synthetic or absent
`cf` data, which proves adapter wiring, not live provenance.

## Ingress Body Conversion

The converter preserves a genuine native Fetch request's null `body` as buffered empty, without
calling a reader. The standard dispatch path inspects this property only after admission, so
refusal and abort do not acquire a source. A present body always stays on the lazy stream path,
including zero-length ArrayBuffer/Uint8Array bodies and streams that will immediately end.
Neither `Content-Length` nor SDK read-once bookkeeping is an absence signal; consumed present
bodies retain their existing stream-construction error.

This preserves a transport fact before the shared facade settles unknown GET/HEAD streams.
The facade accepts only EOF, rejects the first nonempty byte before fetch, and races the paired
outbound/inbound limits without restarting either deadline. Request-context state
remains Initial and framing remains `HostManaged`. `into_request()` transfers buffered empty
without draining, while the first `body_bytes()` read still checks the admitted deadline and
returns sticky 408 after expiry. No capability is promoted. Demo and generated handlers inherit
the converter without an API change; local runtime checks do not qualify hosted behavior.

## Building

Build for Cloudflare's Wasm target:

```bash
# Using the CLI
edgezero build --adapter cloudflare
```

## Local Development

Run locally with Wrangler:

```bash
# Using the CLI
edgezero serve --adapter cloudflare
```

This starts a local server at `http://127.0.0.1:8787`.

## Deployment

Deploy to Cloudflare Workers:

```bash
# Using the CLI
edgezero deploy --adapter cloudflare

# Or directly
wrangler deploy --cwd crates/my-app-adapter-cloudflare
```

## Fetch API

`CloudflareOutboundClient` uses the Workers global `fetch` API for requests without a client
identity and is injected into core request extensions. Workers needs no backend registration,
but application manifests still declare outbound hosts so the same portable contract validates
on every target.

The adapter requests raw encoded upstream bytes with manual fetch encoding, disables automatic
redirect following, and owns an abort signal for the absolute request deadline. When an encoded
body is passed through to the downstream response, the response converter separately selects
manual response-body encoding so Workers does not encode it again. These are two distinct
controls. The abort path is implemented, but outbound and streamed-upload deadlines remain
BestEffort until a deployed host-observed cancellation fixture proves a finite bound. Cloudflare
drives batch slots in completion order, maps cache bypass to `NoStore`, and applies a validated
wire-authority override. The platform has not yet proved finite abort teardown or that its final
wire request preserves authority independently from the connection target, so cancellation and
authority override remain BestEffort. Cloudflare and Axum have Native lazy streamed response passthrough;
raw header octets and original non-`set-cookie` field boundaries remain unavailable, so header
fidelity is BestEffort. See [Capabilities](/guide/capabilities).

Downstream response delivery uses one JavaScript stream writer owned by a coordinator registered
with `Context::wait_until`. It awaits writer backpressure and races the request abort signal and
absolute write deadline. Writer acceptance and close are host-handoff observations; deployed
disconnect and network-completion timing remain unproved, so response-egress capabilities are
BestEffort.

## Client Certificates

Declare the identity in `edgezero.toml` and select it on an outbound request as shown in
[Client Certificates (mTLS)](/guide/proxying#client-certificates-mtls). In each Wrangler
environment, provision one mTLS binding and one text variable per identity. Uppercase the
identity name and replace each hyphen with an underscore to form the suffix for both names.

For an identity named `prebid-server`, upload its certificate and private key:

```bash
wrangler mtls-certificate upload --cert cert.pem --key key.pem --name prebid-server
```

Use the returned certificate ID in the Worker's `wrangler.toml`:

```toml
[[mtls_certificates]]
binding = "EDGEZERO_MTLS_CERT_PREBID_SERVER"
certificate_id = "<uploaded certificate ID>"

[vars]
EDGEZERO_MTLS_HOSTS_PREBID_SERVER = """
https://pbs.example.com
https://pbs-backup.example.com:8443
"""
```

Configure the certificate name specifically under `[[mtls_certificates]]`. Service and asset
bindings also expose `fetch`, so the Worker cannot detect a different fetcher bound to that name.

List one exact HTTPS origin per line. Each origin must be permitted by the application's
`[capabilities.outbound].hosts`. The adapter checks the destination on the initial request
and on every redirect hop before using the bound fetcher. Identity requests bypass the
response cache. A missing binding or hosts variable fails the request before fetch.
To rotate certificates, upload the replacement and redeploy with its new certificate ID.

Only the request's `HttpClient`, from `RequestContext::http_client()`, holds the Worker bindings.
An `HttpClient` registered as router state in `configure` replaces that client for every
handler, and `configure` has no Worker `Env`, so identity requests through it fail with
`Unsupported { adapter: "cloudflare" }` (500) before fetch. Requests without an identity are
unaffected. Do not register an `HttpClient` as router state in an application that presents
identities on Cloudflare.

Cloudflare reports `BestEffort` for this capability. To verify certificate presentation, use
a [remote mTLS binding](https://developers.cloudflare.com/workers/local-development/bindings-per-env/)
or `wrangler dev --remote` and an origin that requires a client certificate. Check which
certificate the origin receives for each selected identity and that the origin rejects an
ordinary request. Local binding tests cannot verify the TLS handshake.
Cloudflare returns HTTP 520 when the destination is a Cloudflare-proxied zone. See the
[Workers mTLS binding documentation](https://developers.cloudflare.com/workers/runtime-apis/bindings/mtls/).

## Logging

`run_app` installs a Rust `log` backend using Workers console methods before application assembly.
It resolves `EDGEZERO__LOGGING__LEVEL` from Worker bindings with the shared resolver: absent or
invalid means `Info`, and valid values are case-insensitive. View output in Wrangler or the
Cloudflare dashboard. `edgezero::boot` retains Error/Warn independently of ordinary Error/Off.

Manual lifecycle owners call `init_logger(level)?` before assembly. Repeated same-level setup is
idempotent; changed instance configuration or a foreign logger returns a typed error. The old
parameterless no-op API is removed. Manifest logging defaults are not applied implicitly.

For application-owned logging, install your backend and configure its filter and facade maximum
before `run_app`, and set `owns_logging = true`. EdgeZero then leaves all logging state untouched.

Inside a hand-written `Hooks` implementation, obtain the same compile-time logging
metadata as `app!` without generating routes:

```rust
fn logging_for(adapter: &str) -> edgezero_core::manifest::ResolvedLoggingConfig {
    edgezero_core::logging_config!("edgezero.toml", adapter)
}
```

The path is relative to the consuming crate's `CARGO_MANIFEST_DIR` (for example,
`"../../edgezero.toml"` in scaffolded core crates). This lookup performs no runtime
manifest I/O or parsing. It does not initialize a logger, configure filters, read
runtime overrides or change `owns_logging`. Existing runner and application-owned
logging responsibilities remain unchanged.

## Context Access

Access Cloudflare-specific APIs via the request context extensions:

```rust
use edgezero_core::context::RequestContext;
use edgezero_adapter_cloudflare::context::CloudflareRequestContext;

async fn handler(ctx: RequestContext) -> Result<Response, EdgeError> {
    if let Some(cf_ctx) = ctx.extensions().get::<CloudflareRequestContext>() {
        // Access Cloudflare-specific data
        let env = cf_ctx.env();
        let ctx = cf_ctx.ctx();
        // ...
    }

    // ...
}
```

The Cloudflare adapter does not trust-check forwarded hosts. `ForwardedHost` returns the raw
`X-Forwarded-Host` header when the request carries one, otherwise `Host`, so any client can
choose the value. Only the managed Axum host checks it against trusted proxies.

`ctx.ja4()` returns the client's JA4 fingerprint only with
[direct ingress](#client-info) declared and on zones with Enterprise Bot
Management. With the declaration but no fingerprint, including local
development and tests (no `cf` object), it reports `Unavailable(Missing)`.
Without the declaration it reports `Unavailable(NotExposed)` and does not read
`cf`. See [Client TLS fingerprint](./overview#client-tls-fingerprint-ja4).

## Environment Variables

Define non-secret variables in `wrangler.toml`; the adapter reads the
`EDGEZERO__*` selectors from the same `[vars]` table:

```toml
[vars]
API_URL = "https://api.example.com"
```

Secrets go through the Worker secret store instead; see
[Secret Store](#secret-store).

## Config Store

Cloudflare does not expose a Fastly-style mutable config-store product, so each
declared `[stores.config]` id maps to a **KV namespace binding**. Reads are
asynchronous (`worker::kv::KvStore::get(key).text().await`).

```toml
# edgezero.toml
[stores.config]
ids     = ["app_config"]
# default = "app_config"   # required when ids.len() > 1
```

```toml
# wrangler.toml
[[kv_namespaces]]
binding = "app_config"
id      = "abc123…"
```

The binding name comes from `EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME`
(defaulting to the logical id `app_config` when unset). Populate the
namespace via `wrangler kv key put`. Missing bindings log a one-time
warning; the declared id retains a failing handle whose reads return
`ConfigStoreError::Unavailable`, rather than becoming an absent binding. See
[the migration guide](../manifest-store-migration.md) if you are coming
from the pre-rewrite `[vars]`-backed JSON-string form.

KV and config share the same `[[kv_namespaces]]` binding space on Cloudflare,
so the same logical id must not appear under both `[stores.kv]` and
`[stores.config]`; both would resolve to a single underlying namespace at
runtime. `edgezero config validate` rejects the collision.

## Secret Store

Worker Secrets is a single flat bag with no namespace concept, so exactly one
`[stores.secrets]` id is permitted; `edgezero config validate --strict` rejects
more than one. Handlers read values through the `Secrets` extractor or
`ctx.secret_store(id)`, and a secret with no matching binding resolves to `None`
rather than erroring.

```toml
# edgezero.toml
[stores.secrets]
ids = ["default"]
```

Populate secrets with the Wrangler CLI; there is no binding flag, since the
secret name is the binding:

```bash
wrangler secret put API_KEY
```

## KV Storage

Each declared `[stores.kv]` id maps to a KV namespace binding, exactly like a
config id:

```toml
# edgezero.toml
[stores.kv]
ids = ["sessions"]
```

```toml
# wrangler.toml
[[kv_namespaces]]
binding = "sessions"
id      = "abc123…"
```

The binding name comes from `EDGEZERO__STORES__KV__SESSIONS__NAME`, defaulting
to the logical id. `edgezero provision --adapter cloudflare` creates the
namespace and appends the binding for you. Handlers reach the store through the
portable `Kv` extractor or `ctx.kv_store(id)`; a hand-picked binding that is not
declared under `[stores.kv]` is never opened. See [KV Storage](/guide/kv) for
the API.

## Durable Objects

For stateful edge computing, configure Durable Objects:

```toml
# wrangler.toml
[durable_objects]
bindings = [
  { name = "COUNTER", class_name = "Counter" }
]
```

## Streaming

Cloudflare Workers support streaming via `ReadableStream`. Construct a core
streaming body with `Body::stream(...)`; the adapter owns lazy conversion and
delivery under the admitted response-egress policy.

See the [Streaming guide](/guide/streaming) for examples and patterns.

## Testing

Run contract tests for the Cloudflare adapter:

```bash
WASM_BINDGEN_VERSION=$(
  awk '
    $1 == "name" && $3 == "\"wasm-bindgen\"" { in_pkg=1; next }
    in_pkg && $1 == "version" {
      gsub(/"/, "", $3)
      print $3
      exit
    }
  ' Cargo.lock
)
cargo install wasm-bindgen-cli --version "$WASM_BINDGEN_VERSION" --locked --force
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner
cargo test -p edgezero-adapter-cloudflare --features cloudflare --target wasm32-unknown-unknown --test contract
```

These tests use `wasm-bindgen-test-runner` and execute the adapter's real
wasm32 request path. The CLI version must exactly match the workspace's
`wasm-bindgen` version from `Cargo.lock`.

## Manifest Configuration

Configure the Cloudflare adapter in `edgezero.toml`. See [Configuration](/guide/configuration) for the full manifest reference.

## Comparison with Fastly

| Feature           | Cloudflare Workers       | Fastly Compute                      |
| ----------------- | ------------------------ | ----------------------------------- |
| Target            | `wasm32-unknown-unknown` | `wasm32-wasip1`                     |
| Outbound requests | Global `fetch`           | Dynamic backends (derived from URI) |
| Storage           | KV, Durable Objects, R2  | KV Store, Object Store              |
| Logging           | `console.log`            | Log endpoints                       |
| CLI               | Wrangler                 | Fastly CLI                          |

## Retaining an application

For explicit retention, keep a cache owned by one concrete application and
select its `Hooks` type with `dispatch_app::<MyApp>` on every fetch:

```rust
use edgezero_adapter_cloudflare::CLOUDFLARE_PLATFORM;
use edgezero_core::{app::App, EdgeError, MonotonicClock};
use my_app_core::App as MyApp;
use std::sync::OnceLock;

static APP: OnceLock<App> = OnceLock::new();

fn retained_app() -> Result<&'static App, EdgeError> {
    if let Some(app) = APP.get() {
        return Ok(app);
    }
    let app = App::build::<MyApp>(CLOUDFLARE_PLATFORM)?;
    Ok(APP.get_or_init(|| app))
}

#[worker::event(fetch)]
async fn fetch(req: worker::Request, env: worker::Env, ctx: worker::Context)
    -> worker::Result<worker::Response>
{
    // Install application-owned logging before attempting assembly.
    let clock = MonotonicClock::default();
    let start = clock.now();
    let app = match retained_app() {
        Ok(app) => app,
        Err(error) => return edgezero_adapter_cloudflare::request::send_assembly_error(
            req, error, ctx, start, clock,
        ),
    };
    edgezero_adapter_cloudflare::dispatch_app::<MyApp>(app, req, env, ctx).await
}
```

Repeated response headers such as multiple `Set-Cookie` values are preserved;
the first application value replaces any body-generated default. This correction
also applies to existing `run_app` users.

`dispatch_app::<MyApp>` reads `MyApp::stores()` and does not initialize logging
or construct an app. Its signature is
`dispatch_app<A: Hooks>(&App, Request, Env, Context) -> Result<Response, worker::Error>`.
Pass an app built from the same `Hooks` type with `CLOUDFLARE_PLATFORM`; the caller
owns logging setup before construction. `App::build` returns `Result<App, EdgeError>`
and invokes fallible `Hooks::configure` after installing platform metadata.
Only a complete successful app enters the cache; an initialization error leaves it
empty for a later attempt. Concurrent construction attempts may build separate
successful candidates, but only one is retained.

Each invocation resolves fresh configuration, runtime variables, and store
registries, then runs fresh admission and response egress. Never retain `Env`,
`Context`, request bodies, admission resources, or delivery coordinators in the
app cache. Construction is synchronous and must not recursively access the cache
or block waiting for async initialization. Apps needing async initialization or
refresh own that state machine and publish only a complete successful snapshot.

Fetch invocations may overlap. Verify isolation while two requests are actually
in flight in the same instance. A serialized test or two separate instances does
not establish this property. Restore the existing `run_app` entry point to remove
explicit retention. The generated default remains unchanged.

## Runtime request fidelity

Inbound conversion reads `req.inner().method()` rather than the closed Workers
method enum. Valid runtime extension tokens retain their spelling.
`Headers.entries()` values follow workerd's UTF-8 string convention and are copied through `HeaderValue::from_bytes(value.as_bytes())`. Invalid runtime HeaderValues produce bounded conversion errors. Conversion never comma-splits combined fields. Browser ByteString construction is not evidence of Worker wire-byte preservation.

Ingress captures `req.inner().url()` before additional parsing. It records a
runtime URL and validated runtime origin. Fetch can already have normalized dot
segments and combined repeated fields; those changes cannot be reversed by
EdgeZero. Header fidelity remains conservative.

Browser converter tests cover custom methods, high bytes, metadata and service
hook dispatch in the separate `ingress_fidelity` target. Existing contracts and
outbound runtime unit tests remain Node-based. The historical local workerd
observations imported from main `87456c70` distinguish pre-Worker rejections:
its HTTP parser returns 501 for extension methods. These are not results from
the merged candidate; rerun the locked fixture before citing current evidence.
Real Worker tests assert valid UTF-8 values C3 A9 and C4 80 survive conversion. Local wire FF becomes U+FFFD in Web Headers before Rust, so its runtime UTF-8 copy EF BF BD cannot prove original bytes. Common octet and multiplicity fidelity is `Unknown`: the observed transformations do not prove every particular field changed. Local absolute-form and duplicate Content-Length requests return 500 without a hook verdict. These transport/runtime limits remain separate from runtime-to-core conversion correctness.
See [the capability matrix](./overview#inbound-request-fidelity).

Captured runtime-target preservation is `Unknown`. Fetch URL normalization is
a known runtime capability, but the original request target is unavailable, so
a transformation cannot be established for each individual incoming request.

### Conversion compatibility

Unknown method tokens are retained rather than coerced to GET, so they no longer
match a GET route. Invalid runtime header values fail conversion with a bounded
`EdgeError::bad_request`. Direct converter callers receive that error;
`run_app`, `dispatch_app` and `CloudflareService` surface it as `worker::Error`,
which the standard fetch wrapper returns as HTTP 500.
Method, URL, URI and header conversion errors use bounded messages without parse
details. Primary routing still uses the existing SDK URL conversion, including
Unicode percent encoding and backslash normalization; ingress target metadata is
captured separately before that conversion.

## After-response tasks

`ctx.after_response(budget, task)` uses Workers `waitUntil` and keeps the task unpolled
until the adapter's response writer terminates, or a bodyless response is handed off.
Errors, cancellation and bounded fallback also release the tasks. This is a terminal
host handoff, not confirmation that the client received the response.

Before the first user-task poll, the adapter yields to a host event turn so synchronous
work cannot delay the response Promise handoff, including for a 204 response.
The cooperative budget (at most 30 seconds, enforced at registration) is measured from one
shared release instant. Host-turn and executor scheduling delays consume that budget;
a task first polled after expiry is cancelled without polling its user future.
Construct outbound requests inside the task so they use its fresh callback scope.
Registration requires the matching active request dispatch and closes at release.
A handle retained from another request is rejected even while its original response
is still streaming; late and recursive registrations also fail.

Workers shares up to 30 seconds after response completion or disconnect across all
`waitUntil` work, independently of these task budgets. CPU/memory limits and platform
termination can shorten execution. Blocking code cannot be preempted within a poll.
Tasks are not persistent and have no automatic retries. Use a durable queue for work
that must survive invocation loss. See the [capability matrix](../capabilities.md#after-response-task-matrix).

## Next Steps

- Learn about [Fastly Compute](/guide/adapters/fastly) as an alternative
- Explore the [Axum adapter](/guide/adapters/axum) for local development
