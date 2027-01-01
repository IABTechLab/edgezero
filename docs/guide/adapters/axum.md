# Axum (Native)

Run EdgeZero applications natively using Axum and Tokio for local development, testing, and container deployments.

## Overview

The Axum adapter provides:

- **Local development server** - Fast iteration without Wasm compilation
- **Native testing** - Run tests with standard `cargo test`
- **Container deployments** - Deploy to any platform supporting native binaries

## Project Setup

When scaffolding with `edgezero new my-app`, the Axum adapter includes:

```
crates/my-app-adapter-axum/
├── Cargo.toml
├── axum.toml
└── src/
    └── main.rs
```

### Entrypoint

New scaffolds use `run_generated_app`. If your native `main` calls `run_app` and you want it to
support native bindings, switch to the generated entrypoint:

```rust
use edgezero_adapter_axum::dev_server::run_generated_app;
use my_app_core::App;

fn main() -> anyhow::Result<()> {
    run_generated_app::<App>()
}
```

Without `EDGEZERO__STORE_BINDINGS_FILE`, this calls the same `run_app` development runner.
With the locator set, it uses strict startup and requires an absolute bindings file. An empty,
invalid, or unreadable locator fails startup. The legacy `run_app` and `run_app_with_preflight`
reject the locator rather than silently starting with local stores. Without it, preflight still
runs after logging and policy validation and before application configuration.

The runner installs `simple_logger` unless `owns_logging = true` and reads bind, store, and
logging settings from `EDGEZERO__*` environment variables. See
[the manifest migration guide](../manifest-store-migration.md).

Incoming proxy trust defaults to no trusted networks. Managed hosting strips raw forwarding
headers before admission and exposes checked ingress metadata instead. See
[Axum diagnostics and trusted proxies](/guide/axum-diagnostics) for configuration, migration,
request records, and work snapshots.

The portable store metadata baked into `App` by the `app!` macro
drives which logical stores are exposed; no `edgezero.toml` needs to
be loaded by the runtime.
If `Hooks::configure` fails, `run_app` returns the source-preserving
`application configuration failed` error before binding the listener.

### Native I/O Boundaries

The outbound client retains reqwest's environment-proxy behavior, including
`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, and `NO_PROXY`. A configured proxy changes
the network peer; the request URI remains the application-selected destination.
Provider failure details do not prove which network hop failed. Tests that disable
proxies to isolate an origin do not establish a direct-egress production policy.

The persistent development KV backend uses synchronous redb operations, including
write commits and expired-entry cleanup. These run on the server's current-thread
runtime and can delay unrelated connections and timer observation. Async trait
signatures do not make disk I/O preemptible. Do not treat this backend as certified
deadline-isolated storage; offloading requires bounded admission and explicit
cancellation/shutdown ownership for writes that have already started.

## Development Server

Run your project locally on the Axum adapter:

```bash
edgezero serve --adapter axum
```

This starts a server at `http://127.0.0.1:8787` with standard logging to stdout.

### Manual Start

Run the Axum entrypoint directly:

```bash
# Using the CLI
edgezero serve --adapter axum

# Or directly with cargo
cargo run -p my-app-adapter-axum
```

## Building

Build a native release binary:

```bash
# Using the CLI
edgezero build --adapter axum

# Or directly
cargo build -p my-app-adapter-axum --release
```

The binary is placed in `target/release/my-app-adapter-axum`.

## Choose an entrypoint

- **Development.** Generated Axum apps call `run_generated_app`. Without
  `EDGEZERO__STORE_BINDINGS_FILE` it runs the `run_app` development runner, which keeps
  local bind and store defaults; with the locator it uses strict production startup.
  After binding, `run_app` logs the listening URL. Ctrl-C closes
  owned connections, including in-flight requests, and returns success. The
  lower-level `AxumDevServer::run` and `serve` do the same on Ctrl-C when
  `enable_ctrl_c` is true. With `serve`, a caller can also cancel using its shutdown
  future. These dev paths do not handle SIGTERM or read a shutdown grace setting.
- **Standalone production.** Call `dev_server::run_production_app` to validate
  native settings, required declared stores, application assembly, and HTTP
  transport before binding. Use `run_production_app_with_initializer` when
  the app must check its own settings or bootstrap state before readiness. The
  managed logger is available during app configuration unless the app owns logging.
- **Embedded production.** Use `run_app_with_options` or
  `run_app_with_options_and_initializer` with explicit `AxumRunOptions` and a
  caller-owned stop future. The host owns logging and signal handling. These
  entrypoints do not merge ambient hosting or store settings unless the caller
  explicitly builds options with `AxumRunOptions::from_env`. Environment-backed
  secret values still use the existing secret backend.

Production requires explicit absolute roots for declared local config and KV
stores. Set `EDGEZERO__ADAPTER__CONFIG_DIR` and `EDGEZERO__ADAPTER__DATA_DIR`
for standalone production, or use `with_config_dir` and `with_data_dir` when
building embedding options explicitly. A required config snapshot is read
from `local-config-<id>.json` under the config root. A supplied config `NAME` override is validated, but
the filename still uses the logical ID. The `KEY` override controls the default
lookup key. Development does not require either root.

The initializer receives the same `PreparedStores` bindings handlers will use.
Load required typed config with `AppConfig::from_binding` and retain it for
handlers with `App::insert_state`. If an initializer assembles a new router
with `App::set_router`, install that router before inserting state into it.
Readiness does not imply app-specific checks unless the app performs them.

Bind `edgezero_core::probe::readiness` and `liveness` as ordinary app routes
at paths you choose. No routes are reserved or added by the adapter.
Readiness returns 200 only in Ready. After the listener closes, a new health
check can get a connection failure rather than an HTTP response.

### Production shutdown

| Setting                                     | Default    | Behavior                                                                                                                                                          |
| ------------------------------------------- | ---------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `EDGEZERO__ADAPTER__SHUTDOWN_GRACE_SECONDS` | 10 seconds | Positive integer seconds, used by standalone production and by embedders that explicitly load options from the environment. Invalid supplied values fail startup. |

In a standalone process, SIGINT or Unix SIGTERM stops acceptance, revokes
readiness, and allows already dispatched work to finish. Embedding starts the
same bounded drain when its stop future resolves. A completed drain returns
success. Grace expiry, or a second observed termination signal in standalone
mode, cancels remaining work and returns an error. Give the supervisor a
longer stop timeout than the drain budget. The runner cannot preempt blocking
application code.

## Buffered JSON body limits

Every standard Axum hosting path defaults framework-managed JSON buffering to 2 MiB,
exactly 2,097,152 bytes. Valid JSON at the effective limit succeeds; one byte over returns
HTTP 413. Malformed JSON within the limit remains HTTP 400.

For standalone development or production, select decimal integer bytes at startup:

```bash
EDGEZERO__ADAPTER__JSON_BODY_LIMIT_BYTES=4194304 cargo run -p my-app-adapter-axum
```

The value must be positive and representable by the collector. Zero, signs, whitespace,
suffixes, fractions, overflowing values, and non-Unicode values fail startup before application
configuration or readiness. There is no unlimited sentinel, CLI flag, or manifest setting.
The selected value is captured once per run. It governs buffering after admission. The separate
[`AxumIngressConfig` settings](#bounded-http-1-ingress) govern HTTP/1 connections and request heads
before admission.

For explicit production embedding or a router-only server, use the fallible builder:

```rust
use edgezero_adapter_axum::dev_server::{AxumDevServer, AxumRunOptions};

let options = AxumRunOptions::new("127.0.0.1:8787".parse()?)?
    .with_json_body_limit_bytes(4 * 1024 * 1024)?;
let server = AxumDevServer::new(app).with_json_body_limit_bytes(4 * 1024 * 1024)?;
```

Explicit options and router builders do not merge ambient settings. `AxumRunOptions::from_env`
is the deliberate environment-driven alternative. The low-level `into_core_request` converter
attaches the finite default without reading this environment setting.

Ordinary `Json` and `ValidatedJson` use the selected ceiling, including overrides above the
portable 8 MiB fallback. Explicit JSON caps take the minimum of the caller cap and native ceiling,
regardless of Content-Type. Generic buffered helpers clamp their caller cap only when the original
ingress media type is `application/json` or `application/*+json`. For classification, the adapter
uses the first Content-Type field value. A missing or malformed value does not classify the body as
JSON or cause the adapter to reject it. The `Json`, `ValidatedJson` and `ValidatedJsonWithin`
extractors do reject any request without a JSON Content-Type, with HTTP 415; see
[Content-Type](../handlers.md#content-type). Ordinary Form retains its 1 MiB caller cap, which the
native ceiling can lower on JSON ingress.

Header and extension edits do not change policy, and rebuilding a request with the original
`Body` preserves it. Extracting the raw payload and constructing a new body does not carry it
over. See [buffered body limits](../handlers.md#buffered-body-limits) for middleware options.

Axum JSON deserialization failures on bodies carrying the native buffering policy return HTTP 400
with the fixed text `invalid JSON payload`. This includes the managed host and the low-level
`into_core_request` converter. Custom renderers receive that same fixed error, not serde detail.
Bodies without that policy, and application-authored `EdgeError` messages, retain their
existing behavior. See [privacy limits](/guide/axum-diagnostics#timing-failures-and-privacy-limits).

Taken streams and proxy forwarding receive no new aggregate size cap. Manual body collection
keeps its supplied cap and existing typed 413 overflow behavior. The ceiling bounds logical buffered
body bytes, not parsed JSON allocations, host buffers, concurrent requests, or process memory.
It does not promise client receipt or keep-alive reuse after rejection.

## Bounded HTTP/1 Ingress

The standard server entrypoints own a bounded pool of HTTP/1 connections. These limits apply
before application admission, including to sockets that never finish a request head. No custom
listener or router is needed. HTTP/2 is not enabled, and protocol upgrades cannot transfer the
socket out of this pool.

`run_app` resolves these runtime variables once, before application configuration or binding:

| Variable (`EDGEZERO__ADAPTER__INGRESS__` prefix) | Default | Supported range |
| ------------------------------------------------ | ------- | --------------- |
| `MAX_CONNECTIONS`                                | 256     | 1–4096          |
| `MAX_RAW_HEAD_BYTES`                             | 65536   | 8192–1048576    |
| `MAX_HEADER_COUNT`                               | 100     | 1–1024          |
| `HEAD_READ_TIMEOUT_MS`                           | 10000   | 1–120000        |

Only missing settings use defaults. Explicit values must be unsigned decimal integers within
the supported ranges; empty, signed, malformed, overflowing, and zero values fail startup.
Diagnostics identify the setting, never its supplied value. The effective validated
`AxumIngressConfig` is logged at `Info`. Applications can resolve the same configuration with
`AxumIngressConfig::from_env(&EnvConfig::from_env())` and inspect its getters. Programmatic
servers install the validated value in `AxumDevServerConfig::ingress`:

```rust
use std::time::Duration;
use edgezero_adapter_axum::{ingress_config::AxumIngressConfig, dev_server::AxumDevServerConfig};

let config = AxumDevServerConfig {
    ingress: AxumIngressConfig::new(64, 16384, 64, Duration::from_secs(5))?,
    ..AxumDevServerConfig::default()
};
```

Manifest defaults can be supplied through adapter-filtered `[[environment.variables]]` entries.
The Axum CLI forwards the selected manifest's defaults to its Cargo child without mutating the
parent environment. An existing parent variable, including an empty one, takes precedence;
duplicate applicable defaults retain declaration order, with the last taking precedence.
Running the binary directly requires setting the runtime variables directly.

### Connection Ownership And Deadlines

Let `C` be `max_connections()`. At most `C` connection futures own parser state, sockets, and
application work, including keep-alive connections. There is no per-connection spawned task or
permit-waiter queue. The accept loop may own **one additional transient accepted socket**; if
capacity is exhausted it closes that socket immediately, without a parser, response, or
background task. Completed connections are reaped before accepting more work. Disconnect,
parser failure, timeout, cancellation, and shutdown drop the single connection owner and release
capacity; unwinding handler failures are isolated to their connection. On shutdown,
development cancels owned connections and production drains within its grace budget.

The first absolute idle-plus-header deadline starts when the accepted socket enters the pool,
before its future is first polled. Each subsequent deadline starts when Hyper first polls the
next request head after the previous exchange permits it. Idle keep-alive time and incomplete-head
time share this budget; a byte arriving does **not** reset it. Pipelined bytes may already be
buffered, so this is not a deadline starting at the network arrival of each pipelined request.
An independent timer wakes without incoming data, and ready I/O and completed heads also check
expiry before admission. Equality is expired. Slow/trickled or idle connections close when the
deadline expires; an HTTP timeout response is not promised.

After a complete head is accepted, the header clock is disarmed for application work. Existing
application body-read and response-write deadlines remain in force. Infrastructure timers use
the native Tokio monotonic clock, independently of an application's injectable clock, so a
frozen application clock cannot disable pre-admission expiry. These timers are cooperatively
scheduled: blocking application code can delay all work on the connection executor.

### Wire Limits And Parser Storage

Let `H = max_raw_head_bytes()` and `N = max_header_count()`. The pinned Hyper 1.13.1 parser
rejects a complete raw head above `H` bytes or above `N` field lines **before** constructing an
admitted request. The byte budget includes the entire request line, field names, colons,
whitespace, line endings, and the final empty line. Duplicate field lines count separately.
Request-line and header bytes share one combined budget, not independent allowances. Exactly
`H` bytes and `N` fields pass the size/count checks; other protocol, type, or application validation
can still reject an in-budget head. Hyper additionally limits request targets to 65534 bytes
(414). Overflow closes the connection and Hyper attempts a bounded 431 response; other malformed
syntax may receive a bounded 400 response. Expiry or disconnect can prevent response delivery.
Application admission and rendering hooks do not run for raw parser rejections.

`parser_buffer_bytes()` is Hyper's logical threshold `H`, **not** a hard allocation ceiling.
The receive scratch audit pins Hyper 1.13.1, bytes 1.12.2, http 1.6.0, and Rust 1.100.1:

- `parser_read_allocation_bytes()` reports the conservative requested-capacity bound `R = 4H`
  for each receive backing allocation. Adaptive reads expose spare capacity and shared-buffer
  splits can cause a larger replacement allocation than the logical threshold.
- `parser_trailer_allocation_bytes()` reports `T = next_power_of_two(H)` for the separate raw
  chunked-trailer buffer. Hyper applies its byte budget separately to trailers, whose completed
  raw field section must be **strictly smaller** than `H`; this is not a combined head-plus-trailer
  allowance. The trailer field count remains at most `N`.
- Conservative simultaneous receive scratch, including an outstanding channel frame, replacement
  allocation, raw trailer growth, and copied field bytes, is `3R + 2T + H`, **plus** parser/header
  metadata, URI/method storage, and fixed connection state. These are requested capacities, not
  allocator-resident bytes or a complete per-request memory certificate.
- `parser_header_map_allocation_bytes()` reports `M`, a conservative per-map requested-capacity
  charge covering both ordinary and adversarial collision-driven growth, duplicate-value storage,
  and capacity retained across clear/reuse. For `P = max(100, N) + 1`, raw index capacity is bounded
  by the largest power of two at most `10P`, bucket capacity by three quarters of that number,
  and duplicate capacity by `next_power_of_two(max(4, P - 1))`. http 1.6 moves the duplicate list
  and adaptive hash state into one lazily boxed node, charged once per map as
  `size_of::<RandomState>()` plus eight machine words. The getter uses public header-type sizes
  plus conservative machine-word padding for private map nodes. Charge up to `1.5M` for
  one map's reallocating peak, or `3.5M` for overlapping request, response/cache, and trailer maps.
  An application-retained request map or admission's temporary header clone is an additional
  owner, not included in those three maps.
- Raw parse workspaces additionally retain the default 100-field inline arrays and, above that,
  bounded heap arrays. On 64-bit native builds a conservative payload charge for these two
  workspaces is `64 * max(100, N)` bytes, plus their fixed container state. Parsed URI/method data
  and field-name/value backing bytes are separate charges bounded by the raw input sizes.

Response header maps become reusable request-parser storage in Hyper. Before handoff, EdgeZero
therefore bounds application response fields to `max_response_header_count() = max(100, N)`
and `max_response_header_bytes() = H`. Field-byte accounting is the sum of name bytes, value
bytes, and four bytes per field (`: ` and CRLF), including duplicates. EdgeZero copies the map
and field data into fresh storage, discarding application-supplied spare capacity and large
shared backing buffers; duplicate values and sensitive flags are preserved. Custom Hyper
reason phrases are removed in favor of canonical status phrases. Hyper's own status line,
framing, connection, and date fields need additional fixed overhead. An oversized response head
closes the connection and reports a transport error to any active egress attempt; it does not
allocate a replacement error response.

The pool bounds retention of receive scratch, parser-generated error responses, and parser
metadata, not arbitrary application allocations. A budget must additionally charge parsed
request/response metadata and copies, application-held body frames, response buffers, handler
state, stores, outbound exchanges, and allocator overhead. Kernel socket buffers, the OS listen
backlog, and resources outside EdgeZero are excluded. The connection bound is not a published
platform memory ceiling or a whole-process RSS guarantee.

This combined HTTP/1 resource policy does not implement the stricter independent raw-target /
field-section accounting or raw framing-rejection policy. Admission still receives
`IngressHeadAccounting::HostManaged` and `IngressFraming::HostManaged`; both raw-ingress
capabilities remain `Unsupported`. See [Capabilities](/guide/capabilities).

## Checked ingress and diagnostics

Managed hosting validates the original normalized request head, removes raw forwarding fields,
and exposes checked metadata from the actual socket peer. Proxy trust is off by default.
Configure a bounded `TrustedProxyPolicy` only for deployment-owned peers. Native request records
omit raw headers, addresses, paths/queries, and source error strings; application-owned loggers
and observers remain responsible for their own output. See
[Axum diagnostics and trusted proxies](../axum-diagnostics.md) for configuration, metadata,
request identity, counters, and deployment examples.

## Client info

[`ctx.client_info()`](../handlers.md#client-metadata) projects the same checked ingress result.
`direct_peer()` is the listener's owned socket address. `effective_client()` follows the
trusted proxy policy and never parses forwarding headers a second time:

| Checked ingress                                                                 | `effective_client()`                         | `effective_client_ip()` |
| ------------------------------------------------------------------------------- | -------------------------------------------- | ----------------------- |
| Client accepted from a trusted chain                                            | `TrustedForwarded` or `TrustedXForwardedFor` | The client              |
| Peer not in the trusted proxy policy, including the default no-trust policy     | `DirectPeer`                                 | The peer                |
| Trusted peer that sent no client node, or a chain whose every hop is trusted    | `PeerFallback(Missing)`                      | `None`                  |
| Trusted peer with an obfuscated node such as `for=_hidden`                      | `PeerFallback(Missing)`                      | `None`                  |
| Trusted peer with a malformed assertion in the part of the chain the walk reads | `PeerFallback(Rejected)`                     | `None`                  |

An untrusted peer that sends `Forwarded` or `X-Forwarded-For` is reported as `DirectPeer`: its
socket address is the client. Only the [trusted proxy policy](../axum-diagnostics.md) makes a
peer a proxy here. A peer listed only in the protected CloudFront ALB networks
(`alb_peer_cidrs`) or in `EDGEZERO__ADAPTER__JA4_TRUSTED_PROXY_CIDRS` is still `DirectPeer`, so
`effective_client_ip()` returns that proxy's own address. Add those networks to
`EDGEZERO__ADAPTER__TRUSTED_PROXY_CIDRS`, with a forwarding header family, for
`effective_client_ip()` to skip them; the client then follows the forwarding headers those
proxies send, as in the rows above. A host accepted from a trusted proxy does not mean the
client was: the client can still fall back to the proxy while the host is forwarded. Repeated
`X-Forwarded-For` fields join into one chain, but a duplicate `X-Forwarded-Host` or
`X-Forwarded-Proto` rejects the whole assertion, including a valid client. IPv4-mapped IPv6
addresses are reported as IPv4. Viewer TLS is `NotExposed`: the listener serves plain HTTP, and
a forwarded `https` scheme or a trusted JA4 does not change that.

## Native Geo providers

Geo is off by default. Select it with `[adapters.axum.geo]` in `edgezero.toml` and
`EDGEZERO__ADAPTER__GEO__*` settings, or in code with `AxumRunOptions::with_geo`. The opt-in
`geo-cloudfront` feature adds a bounded local CloudFront parser, not AWS SDKs or store setup.
Both built-in and supplied providers require a separate `ProtectedCloudFrontAlb` policy using
the actual socket peer. Ordinary trusted-proxy configuration does not admit geographic assertions.

Read the immutable outcome through `RequestContext::geo()`. Missing metadata, untrusted ingress,
invalid assertions, and provider failures remain distinct; none grants permission or chooses an
HTTP status. The [native Geo guide](../native-geo.md) covers the Rust API, mandatory HTTPS origin
credential gate and network isolation, header generation, disabled shared caching, rotation,
and the separate cloud/downstream acceptance checks.

## Outbound HTTP

The Axum adapter uses a `HttpClient` registered in the assembled app's router state when present,
without initializing its default transport. Otherwise it injects `AxumOutboundClient`, backed by
`reqwest` and the application clock. Handlers use `RequestContext::http_client()`; the standard
entrypoints own and drive its executor automatically.

Direct wiring requires one explicit `outbound_executor::AxumOutboundExecutor`. Pass its
`handle()` to `AxumOutboundClient::try_new(handle)` or `try_with_time(handle, time)`, and drive
that same owner with `run_until`. This replaces the previous zero-argument constructor; an
ambient Tokio `LocalSet` is not a substitute. The owner does not create another Tokio runtime.
Use a live runtime with I/O and time enabled; an injected `OutboundTime` must pair its clock
with a valid cancellable timer factory. Disabled timer-driver misuse is not certified to
return a typed error in `panic=abort` builds.

Clients remain sendable, but outbound use on another thread or after owner destruction returns
Internal before polling request work. Dropping the owner cancels its spawned producers; a
retained direct-send future rejects on its next poll. Queuing eager work while the owner is idle
is allowed, but progress requires driving it. The request extensions carry the adapter-owned
`AxumOutboundExecutorHandle` for native factories that need to reuse the existing owner.
Do not create a second owner in a handler or rebuild the pooled transport per request.

After admission, request conversion preserves a transport-certified empty body
(`http_body::Body::is_end_stream()`) as buffered empty without polling it. This applies to every
method, not only GET/HEAD; headers and size hints alone never certify emptiness. The request
context still reports Initial, not Cached, and ingress framing stays `HostManaged`.

Local HTTP/1 TCP checks forward GET/HEAD with absent framing or `Content-Length: 0`, even with an
expired inbound read deadline, without outbound body bytes or length/chunked framing. The demo
and generated proxy handlers benefit through this same converter and their unchanged client API.
This does not change core's first `body_bytes` deadline check: that accessor can still return 408
for an initial buffered-empty body after expiry.

Unknown GET/HEAD bodies are settled under the original outbound and admitted inbound deadlines.
Chunked-empty EOF permits dispatch; the first nonempty byte returns 400 before origin contact.
Unread rejected bytes cannot become the next HTTP/1 request. Other methods keep streamed uploads.
When a rejected request declared a `Content-Length` of at most 8 MiB (the core's default JSON
extractor limit), the connection half-closes and drains upload bytes that are still arriving, for at
most 2 s and until 250 ms pass without a byte, before it closes. A client that writes its whole
body before reading then receives the 413 rather than a reset. Larger declared or chunked uploads,
and clients that have stopped sending, close at once.
Eager begin/batch work requires the explicit live executor described above; invalid ownership
returns a typed setup error before provider I/O. No capability level is promoted by this migration.

Axum provides native total deadlines, completion-order batching, pending-future cancellation,
batch slot isolation, cache bypass, wire-authority override, elastic phase budgeting, header
fidelity, and streamed upload cancellation. Downstream responses run on a connection-local Hyper
HTTP/1 executor, so portable non-`Send` streams remain lazy and are polled under Hyper demand.
The connection supervisor enforces the absolute response-write deadline, but frame acceptance is
not proof of socket or client receipt; response-egress capabilities therefore remain BestEffort.
See [Capabilities](/guide/capabilities).

An upstream response that carries both `Transfer-Encoding` and `Content-Length` is accepted, and
its body decodes by the transfer coding. Hyper's client drops `Content-Length` when
`Transfer-Encoding` is present (RFC 9112 §6.3), so core's ambiguous-framing check, a 502 with
reason `Protocol`, never sees both fields on Axum. Earlier releases rejected such responses.

For streamed responses with `Content-Length`, Axum retains only the final chunk until source EOF
validates, because Hyper stops polling once the declared length is satisfied. A bad tail is not
sent, and a pending tail remains subject to the write deadline. A declared zero-length stream is
validated before handoff. Suppressed HEAD/status bodies are dropped without polling. Clean source
EOF remains `HostHandoff`, not proof of socket flush or client receipt.

### Client certificates

Axum supports [outbound client identities](/guide/proxying#client-certificates-mtls) natively.
Declare the name in the application manifest and select it on each request. For example,
`[capabilities.outbound.client-identities.prebid-server]` declares `prebid-server`.
Axum gets the binding from files, independently of the manifest's logical stores.

Set `EDGEZERO__ADAPTER__CLIENT_IDENTITY_DIR` to an absolute, existing directory accessible
only to the operator and the service account. Keep it outside the application and config
store directories. For example, mount these files under `/run/secrets/edgezero` and set
the variable to that directory.

| File                        | Contents                                                                      |
| --------------------------- | ----------------------------------------------------------------------------- |
| `prebid-server.hosts`       | One exact HTTPS origin per line, e.g. `https://pbs.example.com` (4,000 bytes) |
| `prebid-server.certificate` | PEM client certificate followed by its intermediates (64 KiB)                 |
| `prebid-server.private-key` | One unencrypted, matching PEM private key (64 KiB)                            |

The sizes above are maxima. Certificates must be X.509 v3. `openssl x509 -req` can issue v1
unless you pass extensions, for example with `-extfile`. Every listed origin must also match
`[capabilities.outbound].hosts`. Axum checks the destination again on every redirect. Identity
requests connect directly, ignore environment proxies and use the usual server certificate
verification. Requests with `require_public_destination()` also use the public destination
filter. Axum keeps separate connection pools for different identities and for filtered traffic.
A request without an identity sends no client certificate, even to the same origin.

The development and production runners capture the directory at startup. For explicit
hosting, use `AxumRunOptions::with_client_identity_dir` or `AxumDevServer::with_client_identity_dir`.
If you supply your own `AxumOutboundClient`, call its `with_client_identity_dir` method directly.
The runner leaves application-provided clients unchanged.

Axum loads each binding on first use and retains the result, including missing or invalid files.
Concurrent requests share one load. It continues if a request reaches its deadline first, so a
later request can use the result. Axum loads the binding again on the next request if the host
could not open or read an existing file, or could not set up TLS.

A missing directory setting, or a file that is absent or cannot be opened, yields
`MaterialMissing` on use. Malformed files, an oversized entry, a mismatched key or a failed TLS
setup yield `MaterialInvalid`. Axum logs the identity name and the cause of a failed load at
`warn`, never file contents. Repeats of the same failure log at `debug`. An origin can still
reject a well-formed certificate during TLS negotiation.

To rotate or repair a binding, stage all three files together and restart the service. For
direct wiring, replace the client and its clones.

## Logging

The Axum adapter's `run_app` helper installs `simple_logger` at the level read from
`EDGEZERO__LOGGING__LEVEL`, falling back to `info` when the variable is unset or
unparseable. It does not read `edgezero.toml`, and `echo_stdout` has no effect on
the runtime. To install a different logger, set `owns_logging = true` on your `app!`
declaration so `run_app` skips its own logger, then install yours in `main` **before** `run_app`.
Logger setup now precedes application configuration, and setup failures are returned rather than
ignored. The contributor-only `edgezero demo` uses `run_app_with_preflight::<App, _>(check)`
for its capability gate and does not accept the bindings locator. The standalone `app-demo`
Axum package uses `run_generated_app` and can select native bindings with the same opt-in
features as a generated project.

Managed boot warnings use `edgezero::boot` at `Warn`, even when runtime logging is `Off`.
Application-owned loggers can reuse the shared resolver and constants:

```rust
use edgezero_core::{BOOT_LOG_LEVEL, BOOT_LOG_TARGET, resolve_logging_level};
use edgezero_core::env_config::EnvConfig;

let env = EnvConfig::from_env();
simple_logger::SimpleLogger::new()
    .with_level(resolve_logging_level(&env))
    .with_module_level(BOOT_LOG_TARGET, BOOT_LOG_LEVEL)
    .init()?;
// Then call run_app::<App>() with owns_logging = true.
```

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

For custom bind addresses or store wiring, build an assembled application and pass it directly
to `AxumDevServer::new(app)` or `AxumDevServer::with_config(app, config)`. These constructors no
longer accept a router or rebuild default policies. All configured policies, state, clock, name
and platform metadata are preserved. Attach store handles/registries with the server's setters.
The standard `run_app` uses the same server construction and serving loop after startup setup.

Use `server.run()` for a blocking runner, or
`server.serve(listener, shutdown).await` for an already-bound Tokio listener. The listener's actual
address takes precedence over `config.addr`. Resolving the shutdown future cancels active
connections and waits for the local worker and its resources; it does not drain responses.
Dropping the serving future signals cancellation but cannot wait for cleanup.

The development `run_app` helper installs `simple_logger` at the level read from
`EDGEZERO__LOGGING__LEVEL`, falling back to `info` when that variable is unset or unparseable.
Production `AxumRunOptions` rejects an invalid supplied level. Neither reads `edgezero.toml`
for logger setup, and `echo_stdout` has no runtime effect.

To install your own logger, set `owns_logging = true` in the `app!` declaration and initialize
it once in `main` before entering the runner. Ownership controls installation, not framework
facade output. Safe native request and lifecycle records use target `edgezero::native`.

Request records are on by default. `EDGEZERO__LOGGING__REQUEST_RECORDS` accepts exactly
`true` or `false`; invalid supplied values fail startup in development and production.
`AxumRunOptions::with_request_records(false)` and `AxumDevServer::with_request_records(false)`
suppress only default native request logs. Application/native observers, lifecycle records,
counts, and snapshots remain active. Explicit builders do not merge ambient record settings.

Use `with_diagnostics` to attach a `NativeDiagnosticsHandle` for snapshots or an optional
native request observer. No exporter or public metrics endpoint is installed. See
[logger ownership](/guide/axum-diagnostics#records-and-logger-ownership) and
[snapshots and metrics](/guide/axum-diagnostics#snapshots-and-optional-metrics) for examples
and the synchronous sink limitations.

## Testing

Enable `edgezero-adapter-axum`'s `test-utils` feature for `AxumTestServer`. It binds real TCP and
runs the same bounded HTTP/1 parser, admission, body-read deadlines, response framing, streaming,
write deadlines and egress coordinator as the production server, with its own local executor:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use edgezero_adapter_axum::dev_server::{AxumDevServer, AxumDevServerConfig};
    use edgezero_adapter_axum::test_utils::AxumTestServer;
    use edgezero_core::app::App as EdgeZeroApp;

    #[tokio::test]
    async fn test_handler() {
        let app = EdgeZeroApp::build::<App>(edgezero_adapter_axum::AXUM_PLATFORM)
            .expect("configured app");
        let server = AxumDevServer::with_config(app, AxumDevServerConfig {
            addr: "127.0.0.1:0".parse().unwrap(),
            enable_ctrl_c: false,
            ..AxumDevServerConfig::default()
        });
        let running = AxumTestServer::start(server).await.unwrap();
        let response = reqwest::get(format!("http://{}/hello", running.address()))
            .await.unwrap();
        assert_eq!(response.status(), 200);
        running.shutdown().await.unwrap();
    }
}
```

Use an HTTP client such as `reqwest` in the application's dev-dependencies. Select loopback port
zero explicitly to avoid port conflicts. `shutdown().await` cancels live connections, waits for
resource cleanup and returns the serving result; dropping the handle only signals cancellation.
Startup binding failures are returned by `start`, and later serving failures by `shutdown`.

The helper skips logger initialization, startup preflight and metadata-driven store opening;
attach stores to the supplied server explicitly. It does not install a global test executor.
An app assembled with Cloudflare or Spin platform metadata keeps that metadata and all configured
policies, but receives Axum connection context, not a Cloudflare or Spin provider request context.
`router.oneshot` remains a routing-only unit-test facility: it skips this ingress and egress path.
Begun outbound requests and spawned local work complete under this facility as in production.

Run tests:

```bash
cargo test -p my-app-core
cargo test -p my-app-adapter-axum
```

## KV Storage

In development, each declared `[stores.kv]` ID resolves to a `redb`-backed store in
`.edgezero/`, so values persist across server restarts. The file name is derived from
the platform store name, which comes from
`EDGEZERO__STORES__KV__<ID>__NAME` or defaults to the logical id:

```
.edgezero/kv-<slug>-<hash>.redb
```

The database file grows over time and does not shrink after deletions. To reclaim
space, delete the file in `.edgezero/`; the data is lost. See [KV Storage](/guide/kv)
for the portable API.

The store uses redb 5. A file that holds [KV records](/guide/kv-records) written by an
earlier EdgeZero release (redb 4) fails to open, and startup reports
`file format upgrade required`; delete the file to start empty. Plain KV values in such a
file still open.

## Native store providers

The portable manifest still declares logical IDs and defaults only. Select a provider per
ID in a separate native bindings file. Strict startup checks all selected sources and compiled
features before preparing stores and running the initializer. AppConfig Agent and Secrets
Manager load snapshots before listening. DynamoDB checks the table at startup and handles live
KV requests after startup. AWS failures never fall back to a local provider. See the
[native AWS stores guide](../native-aws-stores.md) for setup and limits.

Strict startup requires an existing absolute `EDGEZERO__ADAPTER__CONFIG_DIR` for any remaining
local config store and an existing writable absolute `EDGEZERO__ADAPTER__DATA_DIR` for any
remaining local KV store. Remote, ready, or deferred handles do not require the corresponding
local root. Local `NAME` and `KEY` overrides cannot be used on an explicitly bound ID.

The independent [native celld KV provider](../native-celld-stores.md) adds live KV
through the EdgeZero store service, which runs on an official celld release.

Programmatic applications can select bindings explicitly with `AxumRunOptions` and set the
roots with `with_config_dir` and `with_data_dir`. Options constructed in code do not merge
ambient EdgeZero settings. `run_app_with_native_stores` also accepts ready handles or deferred
setup. Construct deferred setup without performing provider work; the runner polls it on its
current-thread runtime only after validating sources.

## Secret Store

An `EnvSecretStore` reads the uppercase key under `EDGEZERO__SECRETS__`. For example, it reads
`api_key` from `EDGEZERO__SECRETS__API_KEY`. Env-backed secret key names may contain only ASCII
letters, digits, and `_`. Typed validation rejects invalid names and case-only collisions.

```bash
EDGEZERO__SECRETS__API_KEY=mysecret edgezero serve --adapter axum
```

Typed project-CLI provisioning writes inactive `# EDGEZERO__SECRETS__<KEY>=`
hints into the project root's `.edgezero/.env`. Uncomment and fill them, or
export the variable, before serving. An untouched hint remains a missing
credential. Re-provision preserves existing operator values.

With no bindings locator, development keeps existing aliases: all implicit local secret IDs
read the same `EDGEZERO__SECRETS__` namespace. `EDGEZERO__STORES__SECRETS__<ID>__NAME` does not
create a separate environment prefix. Strict startup and explicit CLI bindings validation
reject more than one implicit local environment-backed secret ID. Bind other IDs to Secrets
Manager or, in a programmatic runner, supply separate ready or deferred handles. Ordinary
manifest validation without a bindings file keeps its existing checks.

## Config Store

In development, each declared `[stores.config]` ID reads an immutable snapshot from
`.edgezero/local-config-<id>.json` before listening. A missing file gives an empty store. A
malformed file leaves a failing binding, while an allocation-limit violation fails startup.
Strict startup requires a readable, valid regular snapshot file for every remaining local
config ID in `CONFIG_DIR`; it does not start with empty or failing bindings. Changes made by
`config push` take effect at restart. Use a snapshot for defaults instead of the removed
`[stores.config.defaults]` table. See the [manifest migration guide](../manifest-store-migration.md).

```toml
[stores.config]
ids     = ["app_config"]
# default = "app_config"   # required when ids.len() > 1
```

```jsonc
// .edgezero/local-config-app_config.json — what `<your-cli> config push` writes.
// The outer object maps the selected config key (defaults to the logical store
// id; override with `--key`, e.g. for a `staging` blob) to ONE BlobEnvelope,
// JSON-encoded as a string (see the blob migration guide for the envelope's
// fields). `data` holds the typed config verbatim; `#[secret]` fields store
// their key NAMES, which the runtime resolves at request time — never the
// secret values.
{
  "app_config": "{\"version\":1,\"generated_at\":\"…\",\"sha256\":\"…\",\"data\":{\"greeting\":\"hello\",\"feature\":{\"new_checkout\":false},\"service\":{\"timeout_ms\":1500},\"api_token\":\"demo_api_token\",\"vault\":\"default\"}}",
}
```

Typed apps read the whole config in one shot with the `AppConfig<C>` extractor,
which parses the envelope and resolves `#[secret]` fields before handing you `cfg`:

```rust
async fn handler(AppConfig(cfg): AppConfig<MyConfig>) -> Result<Response, EdgeError> {
    let greeting = &cfg.greeting;
    // …
}
```

The lower-level `Config` extractor / `ctx.config_store(id)` exposes the raw
key/value store — `store.get("app_config")` returns the envelope string, and a
hand-seeded flat file returns individual values. Do not pass raw user input
straight to `store.get(…)` in production handlers; validate or allowlist keys
first.

Seed the per-ID files with `<your-cli> config push --adapter axum`. The typed CLI writes
`.edgezero/local-config-<id>.json` without a shell-out or a server; the bundled `edgezero`
binary cannot push. For strict startup, put those files in the selected `CONFIG_DIR`.
The typed push accepts an explicit absolute `--store-bindings` path as a guard. If it finds an
AWS binding for the selected config ID, it rejects the operation before diffing, prompting, or
writing. Push does not read the runtime locator and never publishes to AppConfig.

### Snapshot Allocation Limits

Set `EDGEZERO__ADAPTER__CONFIG_STORE__<SETTING>` through the normal environment
configuration/startup path. Absent settings use finite defaults; explicit invalid,
zero, overflowing or inconsistent settings fail before listener binding.

| Setting              | Default | Supported Range / Scope                                                    |
| -------------------- | ------- | -------------------------------------------------------------------------- |
| `MAX_FILE_BYTES`     | 16 MiB  | 1 byte to 256 MiB per file, including JSON syntax and escaping             |
| `MAX_ENTRIES`        | 1024    | 1 to 65536 entries per file, including duplicate-key attempts              |
| `MAX_KEY_BYTES`      | 1024    | 1 byte to 64 KiB decoded UTF-8 per key, no larger than the file cap        |
| `MAX_VALUE_BYTES`    | 8 MiB   | 1 byte to 256 MiB decoded UTF-8 per value, no larger than the file cap     |
| `MAX_RESIDENT_BYTES` | 32 MiB  | 1 byte to 256 MiB across every config snapshot in the startup registry     |
| `MAX_STARTUP_BYTES`  | 112 MiB | 1 byte to 1 GiB across resident snapshots plus one file's reserved staging |

These are requested-allocation charges, not an RSS ceiling. Stores load sequentially.
For wire cap `W`, staging reserves `5 * max(W, 32)` bytes: input growth, escaped-string
decoder growth (including old/new allocation overlap), and temporary decoded key/value
strings. A separate 4096-byte read buffer lives on the stack. The startup limit must
cover staging; every index/payload reservation also checks residency plus staging.
This decoder allowance is audited against pinned `serde_json 1.0.157` and Rust 1.100.1;
changing those allocation implementations requires repeating the audit.

The sorted snapshot index reserves `MAX_ENTRIES * size_of::<(String, ConfigValue)>()`
bytes per store. Each entry additionally charges key UTF-8 bytes, value UTF-8 bytes,
two `Arc` reference counts and up to `size_of::<usize>() - 1` alignment bytes. Duplicate
keys are rejected. Keys/values are size-checked before their owned copies; actual reads
detect file growth and reject the first excess byte without appending it. Non-string
values are rejected without constructing a JSON tree. Failed loads drop staging and
partial snapshots. Diagnostics never contain file contents.

`get` and `get_bounded` return `ConfigValue`, an independently owned, shared UTF-8
payload. Clones allocate no payload and never retain the whole file. Bounded reads
check both extraction caps and the injected deadline before returning an `Arc` clone;
there is no request-time file read. Borrow with `as_str()` or `as_ref()`; `to_string()`
is an explicit allocating boundary. Already-owned `from_map` inputs are caller allocations
outside these startup-reader charges.

Budget fixed manifest/registry/handle metadata separately, as well as allocator overhead,
environment-backed secret reads, concurrently parsed config trees, typed outputs and
application retention of returned handles. Canonical hashing streams into SHA-256 rather
than staging a second full JSON string. The extractor drops its raw handle before resolving
secrets. Kernel buffers, filesystem page cache, allocator fragmentation and total RSS are
not guaranteed. Local file reads are synchronous; no finite startup I/O interruption is
claimed. The broad `config-read-allocation-bounds` capability remains `Unsupported`;
this bounded local config-snapshot path does not certify every secret/provider allocation.

## Optional AWS features

Generated native targets opt into `aws-appconfig-agent`, `aws-secrets-manager`, and
`aws-dynamodb` independently. `aws-stores` enables AppConfig Agent and Secrets Manager only;
combine it with `aws-dynamodb` to enable all three. These are application features, separate
from the CLI binary's features. They are off by default, and the AWS SDK and provider clients
stay out of default native and WASM target graphs. A bindings file cannot enable a provider
that the application did not compile.

EdgeZero adds no per-request store logs and redacts its own provider diagnostics. The AWS SDK
and its dependencies can still emit sensitive fields at `DEBUG` or `TRACE`. See
[dependency logging](../native-aws-stores.md#dependency-logging) before enabling those levels.

## Container packaging

`edgezero new` generates a workspace-root `Dockerfile` and `.dockerignore` when
Axum is registered in the CLI build. The recipe builds only the native Axum
application binary with `--release --locked`, using a Bookworm GNU/Linux Rust
builder and a shell-free Debian 13 distroless runtime compatible with that binary.
The Rust builder has a reviewed digest pin; the runtime deliberately follows
`gcr.io/distroless/cc-debian13:nonroot`.
That floating tag and builder package installation require network access and do
not provide a byte-reproducible build. Release and rollback use the exact tested
image digest, not a rebuild from the runtime tag. If you deploy without that
digest-based release flow, pin the runtime image by digest in the `Dockerfile`
and refresh it yourself.

### Prepare the application

Generated EdgeZero dependencies may point into the developer's local checkout.
Those paths are not portable Docker inputs. Before building, edit the root
`[workspace.dependencies]` entries to use the same approved release tag or
commit for every EdgeZero crate. For example:

```toml
# Replace the placeholder with a reviewed release compatible with this app.
edgezero-core = { git = "https://github.com/IABTechLab/edgezero.git", tag = "<approved-release>", default-features = false }
edgezero-adapter-axum = { git = "https://github.com/IABTechLab/edgezero.git", tag = "<approved-release>", default-features = false }
edgezero-cli = { git = "https://github.com/IABTechLab/edgezero.git", tag = "<approved-release>" }
```

Apply that ref to the other generated EdgeZero adapter entries too. Preserve
member feature settings, including Axum's `axum` feature and the operator CLI's
default features. Keep relative paths between the application's own crates.
There is no new dependency-selection flag; this is ordinary manifest preparation.

```sh
cargo generate-lockfile
cargo metadata --locked --format-version 1
# Review dependency sources, then commit the app manifests and Cargo.lock.
```

Do not copy EdgeZero's workspace lockfile. Scaffolding stays offline; these
explicit preparation commands may fetch dependencies. Docker requires a present,
current application lockfile and never repairs dependencies during the build.

The builder compiler must match the exact Rust pin in the generated
`.tool-versions`. An optional `rust-toolchain.toml` must have a matching quoted
`channel = "X.Y.Z"` under `[toolchain]`. The small container check supports that
conventional format, not arbitrary TOML/channel syntax; legacy `rust-toolchain`
files are rejected. Update the declarations, Docker Rust version and reviewed
builder digest together when upgrading. The image uses the installed compiler
without downloading toolchain-file targets/components. It selects the native
host target explicitly rather than inheriting a consumer's WASM build target.

The image compiles the features listed in `[adapters.axum.build].features` in
`edgezero.toml`, as `edgezero build` does. Keep that table, and write the list as an
array of double-quoted names; the Docker build stops if it cannot read them.

### Build and run

Run from the application workspace root, which must retain all workspace member
manifests, `edgezero.toml` and required build-time sources/assets:

```sh
docker build -t my-app:local .
docker run --rm --read-only --cap-drop=ALL \
  --security-opt=no-new-privileges:true \
  -p 127.0.0.1:8787:8787 my-app:local
# From another terminal:
curl --fail http://127.0.0.1:8787/
```

The runtime contains the binary, system CA trust and required native libraries,
not the source workspace, Rust, Node or the operator CLI. It runs as UID/GID
10001:10001 with exec startup and binds `0.0.0.0:8787` inside the container. The
publication above is localhost-only. EXPOSE does not publish ports, and the
read-only/capability settings are Docker run options, not Dockerfile guarantees.
To change the internal port, set `EDGEZERO__ADAPTER__PORT` and adjust the published
port mapping. Local development still defaults to localhost.

The default generated app declares no stores and needs no writable mount. Apps
using current embedded stores must provide `/app/.edgezero`, owned/readable as
needed by UID 10001. Provision permissions outside startup; do not run a root
chown wrapper or use world-writable state. Config-only mounts can be read-only.
Embedded redb needs one writer; a shared volume does not establish multi-replica
safety. Runtime configuration, secrets, signing keys and mutable state remain
external inputs. The image does not generate them.

Review `.dockerignore` before building. It excludes common credentials, local
state, Git and host build output, plus the same adapter-owned local files that
the generated `.gitignore` lists, such as `axum.toml` and `spin.toml`. It cannot
identify custom secret filenames.
Keep required manifests and assets. Private build credentials need an explicit
app-owned BuildKit secret/SSH setup, never COPY, ARG or ENV.

### Optional application asset builds

Node is not required for the generic template. Applications that embed JS during
Rust compilation can add a separate pinned asset stage before the Rust builder.
For example, an application with locked assets under `assets/` can use:

```dockerfile
FROM node:26.15.0-bookworm-slim@sha256:4a5807762790d6e489c993634938788d597859e636be4c5219f4f3690119ba2f AS assets
WORKDIR /assets
COPY assets/package.json assets/package-lock.json ./
RUN npm ci
COPY assets/ ./
RUN npm run build

# In the existing Rust builder, before Cargo compilation:
# COPY --from=assets /assets/dist /build/assets/dist
```

Choose the version/digest from the application's declared Node pin and retain its
npm lockfile. Adapt the paths and build command to its asset layout. Its Rust
build must embed the fresh stage output rather than host-generated bundles and
must not implicitly rerun npm. Check bundle completeness and embedded bytes.
Any application-specific build flags, native package names and binary selection
belong in that application's repository. Node stays out of the final runtime.

### Packaging verification and limits

From an EdgeZero checkout, the opt-in smoke accepts a **disposable generated
workspace** after the preparation above:

```sh
npm ci --prefix scripts --ignore-scripts
./scripts/test_generated_axum_container.sh /path/to/container-probe
```

See the [smoke script prerequisites](https://github.com/IABTechLab/edgezero/blob/main/scripts/test_generated_axum_container.sh)
for the authoritative tool list. CI uses the Node version in `.tool-versions`;
this is a tested pin, not a different minimum-version requirement. The separate
handoff helper additionally needs jq, rustup and Cargo for its advisory inventory.
It tests actual context exclusions, final filesystem/native libraries, UID,
inspected read-only root/capability restrictions, explicit tmpfs configuration,
published-port HTTP and the real proxy's controlled TLS trust and hostname rejection. It uses
private test CA material, not production secrets or public upstreams, and cleans
up its containers/network/image. Failure diagnostics are retained in a temporary
directory, with private test keys removed.

For unmerged framework changes, a separate disposable fixture can explicitly
stage EdgeZero sources and point test-only dependencies within the context.
Include all needed workspace manifests and the CLI's optional app-demo source
path. Resolve that fixture's own lockfile. This local-source evidence is not a
substitute for a standalone consumer with portable Git references.

These are packaging checks, not production certification. Production acceptance
still requires readiness, required-config failure, durable restart and bounded
SIGTERM draining through the accepted runtime. A response from `/` is not
application readiness, and exec startup alone does not implement signal handling.
The generated `run_generated_app` runs the development `run_app` unless
`EDGEZERO__STORE_BINDINGS_FILE` selects `run_production_app`. These packaging
checks exercise only the development path. The scaffold's `STOPSIGNAL SIGINT`
makes that path close owned connections, including in-flight requests, and exit
successfully. As container PID 1, the development path ignores SIGTERM: a direct
`docker kill -s TERM` or an orchestrator override to SIGTERM does not stop it,
and a stop operation can reach its kill timeout and send SIGKILL instead. The
production path drains on SIGINT or SIGTERM within its
[shutdown grace](#production-shutdown); these checks do not certify that drain
through the image.
Application owners publish their own images. No public EdgeZero image is needed.

See [Publishing Axum containers](../publishing-axum-containers.md) for native
architecture CI, artifact identity, the strict scan gate and the app-owned GHCR
recipe. [Deploying Axum containers](../deploying-axum-containers.md) covers the
no-store Docker/Compose example and the remaining runtime, Kubernetes and
ECS/Fargate acceptance gates.

## Configuration

Configure the Axum adapter in `edgezero.toml`. See [Configuration](/guide/configuration) for the full
manifest reference.

The `axum.toml` file is used by the Axum CLI helper to locate the crate and carry a
default port. `edgezero serve --adapter axum` resolves the bind address with this
precedence, highest first: the `EDGEZERO__ADAPTER__HOST` / `EDGEZERO__ADAPTER__PORT`
environment variables, then `[adapters.axum.adapter]` in `edgezero.toml`, then
`axum.toml`, then `127.0.0.1:8787`. The CLI passes the resolved address to the child
process as `EDGEZERO__ADAPTER__HOST` / `EDGEZERO__ADAPTER__PORT`. Running the binary
directly bypasses that resolution: it reads only those two environment variables and
otherwise falls back to `127.0.0.1:8787`.

::: warning `axum.toml` is generated + gitignored
Since the 2026-07 amendment, `axum.toml` is treated the same way as every other adapter
manifest (`wrangler.toml`, `fastly.toml`, `spin.toml`, `runtime-config.toml`) — it is
**provision-generated** and **gitignored**. `edgezero new` runs scaffold-time provision to
write it, and a fresh clone will not have `axum.toml` on disk until you run (the project
CLI isn't installed on a fresh clone, so build-and-run it from source):

```bash
cargo run -p <app>-cli -- provision --adapter axum --local
```

If you edit `axum.toml` (custom host / port / crate name) your changes are preserved on
re-run — `provision --local`'s merge path is a no-op on operator edits. But because the
file is not tracked, teammates need to run the command above (or a fresh `edgezero new`)
to reproduce your local state; share durable settings via `edgezero.toml` instead.

The Axum blueprint has NO scaffold `.hbs` template for `axum.toml`, so scaffold and
clean-clone provision produce byte-identical output — the single writer is
`AxumCliAdapter::synthesise_baseline_manifest`.
:::

## Development Workflow

A typical development workflow:

1. **Run locally**: `edgezero serve --adapter axum`
2. **Make changes** to handlers in `my-app-core`
3. **Test locally** with curl or browser
4. **Run tests**: `cargo test`
5. **Build for edge**: `edgezero build --adapter fastly`
6. **Deploy**: `edgezero deploy --adapter fastly`

## Differences from Edge Adapters

| Aspect      | Axum                            | Fastly/Cloudflare |
| ----------- | ------------------------------- | ----------------- |
| Compilation | Native                          | Wasm              |
| Cold start  | ~0ms                            | ~0ms (Wasm)       |
| Memory      | Operator configured             | Provider quota    |
| Filesystem  | Full access                     | Sandboxed         |
| Network     | Direct                          | Backend/fetch     |
| Concurrency | Bounded, connection-local async | Runtime dependent |

::: tip Development Parity
While Axum provides a convenient development environment, always test on actual edge platforms before deploying. Provider-specific behaviour such as store backends and request context differs on the real targets.
:::

## Application lifetime

`dev_server::run_app` constructs one app per server startup and shares one `Arc<App>`,
including its router and configured policies. No additional reuse option is needed. Retained application
state must support concurrent requests; each request gets its own metadata,
extensions, and body. Restarting the server creates a fresh app. Native Axum
measurements are a useful ownership reference but do not establish WASM runtime
performance or resource lifetimes.

## After-response tasks

`ctx.after_response(budget, task)` spawns the task on the server's executor. It starts when Hyper
drops the response body, after the final frame is handed over or when the connection ends early. The
budget starts at that drop, even when the executor reaches the task later, and the task is cancelled
before its next poll once the budget expires. A request may register at most 64 tasks, each with a
budget of at most 30 s. On SIGINT or Unix SIGTERM, the standalone production entrypoints
(`run_production_app*`) first drain connections, then wait for registered tasks, all within one
[shutdown grace](#production-shutdown). Tasks still pending at the grace are cancelled and the
process exits non-zero with `grace exhausted`; a second signal still stops immediately. The
embedded entrypoints (`run_app_with_options*`, `run_app_with_native_stores`) wait the same way when
their stop future resolves and return the `grace exhausted` error to the host. The development
`run_app`, `AxumDevServer::run` and `AxumDevServer::serve` cancel registered tasks at shutdown, like
their in-flight connections, and log how many were abandoned.
Tasks share the server's single-threaded executor with every connection. The budget cancels a
task only at an await point, so a CPU-bound or blocking task overruns its budget and delays all
request serving.

## Ingress provenance

Conversion captures runtime URI parts and retains the original HeaderMap and
extensions. Canonical dispatch attaches the body lazily after admission, under
the admitted limits and deadline. The standard
plain HTTP listener supplies a private transport marker. Origin is available
only with that marker and one valid Host consistent with any URI authority and
scheme; forwarded headers do not supply a scheme. Generic conversion without
the marker leaves origin unavailable.

The historical raw TCP observations imported from main `87456c70` retain
extension methods, tested path spelling, same-name duplicates and FF values.
Rerun the fixture with the merged candidate's dependencies before citing a new
result. In that record, Hyper folds identical Content-Length values and
rejects conflicting lengths before the hook. Common field multiplicity remains
`Unknown`, including Content-Length: the runtime binding does not reveal whether
the parser folded original fields. Global wire order remains unavailable.
See [the capability matrix](./overview#inbound-request-fidelity).

Origin validation checks HTTP(S) URI authority syntax, including registered
names and trailing-dot hosts. It does not establish DNS resolution or ownership.
Consumers that require DNS-label syntax must apply that additional policy.

## JA4 from a trusted proxy

The Axum adapter serves plain HTTP and never sees a TLS handshake, so by
default `ctx.ja4()` reports `Unavailable(NotExposed)` and JA4 headers such as
`cloudfront-viewer-ja4-fingerprint` are ignored. See
[Client TLS fingerprint](./overview#client-tls-fingerprint-ja4).

When a TLS-terminating proxy in front of Axum computes JA4 (FoxIO's
[ja4-nginx-module](https://github.com/FoxIO-LLC/ja4-nginx-module), HAProxy's
ja4 module, the Apache Traffic Server JA4 plugin, …), Axum can read it from a
header, but only when the direct TCP peer is one of the proxies you name:

```sh
EDGEZERO__ADAPTER__JA4_HEADER=x-ja4
EDGEZERO__ADAPTER__JA4_TRUSTED_PROXY_CIDRS=10.0.0.0/8,192.0.2.7
```

Both variables must be set together. Use a comma-separated list of CIDRs or bare
IPs. Startup fails if the list exceeds 256 entries (including duplicates) or
16 KiB (including commas and whitespace). Only spaces and horizontal tabs are
allowed around entries. Other ASCII control characters, invalid entries and
empty entries (including a trailing comma) are errors. The error identifies the
JA4 proxy list without printing the offending entry.

Startup rejects any `/0` network and lists that cover all of IPv4, such as
`0.0.0.0/1,128.0.0.0/1`. IPv4-mapped IPv6 peers and
entries match as IPv4, so `::ffff:192.0.2.7` trusts the same peer as `192.0.2.7`.
An IPv6 entry covering every mapped address, such as `::ffff:0:0/96` or `::/64`,
is rejected like `/0`.

| Request                                          | `ctx.ja4()`                                      |
| ------------------------------------------------ | ------------------------------------------------ |
| From a trusted proxy, one valid header           | `Captured { source: TrustedProxyHeader, .. }`    |
| From a trusted proxy, no or empty header         | `Unavailable(Missing)`                           |
| From a trusted proxy, invalid or repeated header | `Unavailable(Malformed)`                         |
| From any other peer                              | `Unavailable(NotExposed)`; the header is ignored |

::: warning The proxy must overwrite the header
The peer check proves which hop sent the request, not who wrote the header.
Configure the proxy to set the header on every request and drop any copy the
client sent, including when it has no JA4. With FoxIO's nginx module,
`proxy_set_header` does both, because it replaces the client's header and
omits it when the value is empty:

```nginx
proxy_set_header X-JA4 $http_ssl_ja4;
```

Without FoxIO's module, `$http_ssl_ja4` is not JA4: nginx resolves it as the
client's own `Ssl-Ja4` request header, and `nginx -t` still accepts the
configuration, so the client chooses the value Axum records. Before relying on
it, send a request with a valid fingerprint in a client `Ssl-Ja4` header, over
HTTPS and over plain HTTP, and confirm `ctx.ja4()` never reports that value.
Also confirm the module is loaded: `nginx -V` lists it, or a `load_module`
line loads it.

nginx inherits `proxy_set_header` from an enclosing block only when the
current block defines none. A `location` that sets its own
`proxy_set_header Host …` silently drops an `X-JA4` set at the `server` or
`http` level, and the client's own `X-JA4` then reaches Axum from a trusted
peer. Set it in every block that has its own `proxy_set_header`, and in every
server block that proxies to Axum, including plain-HTTP ones.
:::

::: danger Only list proxies you operate
The allowlist works only when nobody else can send requests from those
addresses. Do not list shared provider ranges such as CloudFront's: any AWS
customer can point their own distribution at your origin and add any header
they like, so its requests pass the peer check. Use
[protected CloudFront JA4](#ja4-from-protected-cloudfront) instead.
:::

In code, use `TrustedJa4Header::parse(header, cidrs)?` for a string or
`TrustedJa4Header::new(header, networks)?` for a `HeaderName` and a `Vec<IpNet>`.
Both validate the allowlist before you pass it to `AxumDevServer::with_trusted_ja4_header`.

The header cannot be `Forwarded` or an `X-Forwarded-*` name. The listener
removes those before it reads JA4, so startup fails on one, from the variables
or from `with_trusted_ja4_header`.

The managed listener checks the peer against its own socket address. An
application's received-head preparer cannot change the decision by editing
request extensions.

This allowlist covers JA4 only. Unless the trusted proxy policy also lists the
proxy, [`ctx.client_info()`](#client-info) reports it as the visitor.

### JA4 from protected CloudFront

Behind CloudFront and an ALB, select the fixed `CloudFront-Viewer-JA4-Fingerprint`
header in the manifest. It reuses the protected path of the
[CloudFront Geo selection](../native-geo.md), so there are no separate JA4 network
settings:

```toml
[adapters.axum.geo]
provider = "cloudfront"
origin_credential_header_name = "x-origin-verify"
# alb_peer_cidrs usually comes from EDGEZERO__ADAPTER__GEO__ALB_PEER_CIDRS

[adapters.axum.ja4]
source = "protected-cloudfront"
```

| Request                                       | `ctx.ja4()`                                   |
| --------------------------------------------- | --------------------------------------------- |
| Admitted ALB peer, one valid header           | `Captured { source: TrustedProxyHeader, .. }` |
| Admitted ALB peer, no or empty header         | `Unavailable(Missing)`                        |
| Admitted ALB peer, invalid or repeated header | `Unavailable(Malformed)`                      |
| Any other peer                                | `Unavailable(NotExposed)`; header not parsed  |

Startup fails before listening when protected JA4 is selected and Geo is off, Geo uses
KV, or the `EDGEZERO__ADAPTER__JA4_*` variables are also set. An unknown country or a failed
Geo lookup does not change JA4. The credential header is removed before handlers, as for Geo.
The ALB networks admit Geo and JA4 only. Unless the trusted proxy policy also lists them,
[`ctx.client_info()`](#client-info) reports the ALB node as the visitor.
The development runner reads settings only and ignores this manifest table, as it does for Geo.
A generated project's `main` calls `run_generated_app`, which stays on the development runner
unless `EDGEZERO__STORE_BINDINGS_FILE` selects a native bindings file. Without that file, call
`run_production_app` or `run_production_app_with_initializer` from `main`; otherwise protected
JA4 stays off, and `ctx.ja4()` reports `Unavailable(NotExposed)` unless the generic
`EDGEZERO__ADAPTER__JA4_*` settings are configured.

The peer check proves the route to Axum, not who generated the header. Before enabling this
mode, meet two CloudFront requirements that EdgeZero cannot check:

1. The origin request policy includes `CloudFront-Viewer-JA4-Fingerprint`, so CloudFront
   generates it. CloudFront adds it only to HTTPS requests.
2. No viewer-supplied header of that name reaches the origin. AWS does not document what
   CloudFront does with one, so verify it on your distribution.

Then check the live deployment: an HTTPS request carries a fingerprint, a plain HTTP request
carries none, and a request with a forged `CloudFront-Viewer-JA4-Fingerprint` header arrives
without the forged value.

## Next Steps

- Configure [native diagnostics and trusted proxies](/guide/axum-diagnostics)
- Deploy to [Fastly Compute](/guide/adapters/fastly) for production
- Deploy to [Cloudflare Workers](/guide/adapters/cloudflare) as an alternative
- Explore [Configuration](/guide/configuration) for manifest options
