# Fastly Compute@Edge

Deploy EdgeZero applications to Fastly's Compute@Edge platform using WebAssembly.

## Prerequisites

- [Fastly CLI](https://developer.fastly.com/learning/compute/#install-the-fastly-cli)
- Rust `wasm32-wasip1` target: `rustup target add wasm32-wasip1`
- [Viceroy](https://github.com/fastly/Viceroy) 0.22.0 for local execution and testing

The adapter pins the Fastly SDK to 0.13.3. Older Viceroy releases may reject its
host imports before application code executes; use the repository's pinned runtime.

## Project Setup

When scaffolding with `edgezero new my-app`, the Fastly adapter includes:

```
crates/my-app-adapter-fastly/
├── Cargo.toml
├── fastly.toml
└── src/
    └── main.rs
```

### fastly.toml

The Fastly manifest configures your service:

```toml
manifest_version = 3
name = "my-app"
language = "rust"
authors = ["you@example.com"]

[local_server]
  [local_server.backends]
    [local_server.backends."origin"]
    url = "https://your-origin.example.com"
```

`edgezero provision --adapter fastly` creates each declared store and writes a
`[setup.kv_stores]`, `[setup.secret_stores]` or `[setup.config_stores]` entry
into `fastly.toml`, keyed by the store's logical ID. It writes that entry only
when the physical store name equals the logical ID. A different physical name
needs a selected service (`service_id` in `fastly.toml` or `FASTLY_SERVICE_ID`),
and provision leaves `fastly.toml` unchanged for that store. Whenever a service
is selected, provision prints the `fastly service resource-link create` command
that links each new store under its logical ID, because an existing service does
not re-run `[setup]`. Provision leaves the Viceroy-only `[local_server.*]` tables
alone. The config-store stanzas there are written by your generated app CLI,
`<app-cli> config push --adapter fastly --local` (the bundled `edgezero` binary
has no typed app config and exits 2), and KV / secret local-server seeding is
hand-edited.

### Entrypoint

The Fastly entrypoint wires the adapter:

```rust
use my_app_core::App;

pub fn main() -> Result<(), fastly::Error> {
    edgezero_adapter_fastly::run_app::<App>()
}
```

Do not add Fastly's response-returning entrypoint attribute. EdgeZero initializes the ABI,
receives the client request, commits the response head once, and owns the streaming response
lifetime through final body-handle close.

`run_app` builds per-id `KV` / `Config` / `Secret` registries from the portable
store metadata baked into `App` by the `app!` macro. Logging settings are baked
in at the same time. Managed deployments resolve `EDGEZERO__*` store selectors
and link each physical resource under its logical ID; neither `edgezero.toml`
nor the deployment environment is read by the runtime. See
[the migration guide](../manifest-store-migration.md).
If route/state assembly or `Hooks::configure` fails, `run_app`, `run_app_with_hooks` and
`run_app_with_config` deliver the error's status and standard JSON body through canonical
detached egress. They release the unread request, skip preparation/finalization and registries,
and log the full failure once on `edgezero::boot`. Internal details stay off the wire. No failed
app's renderer, headers or callbacks apply; the finite default write deadline starts before assembly.

For fully manual wiring, build `FastlyService`, attach stores as needed, and call its send-owning
`send()` method. Prefer `run_app` for manifest-driven store resolution.

Fastly store `__NAME` selectors are deployment inputs. The runtime opens logical
aliases directly, and Config Stores use the logical ID as the entry key. Remove
runtime selector-store reads and Fastly `__KEY` overrides when migrating a custom
entrypoint; use the canonical send-owning helper below. Logging endpoint and stdout
behavior come from `Hooks::logging_for("fastly")`. Its level is the default;
the logging-only override described below can change it without rebuilding.

### Capturing raw-request signals (H2 fingerprint and others)

`run_app` receives and converts the `fastly::Request` into a neutral core request before
dispatch. The client IP is carried across automatically; read it via
`FastlyRequestContext` (see [Context Access](#context-access) below). The JA4
TLS fingerprint is also captured automatically: read it with `ctx.ja4()` (see
[Client TLS fingerprint](./overview#client-tls-fingerprint-ja4)). Other
Fastly-only signals that are readable only on the raw request (such as
`get_client_h2_fingerprint()`) aren't reachable from handlers by default. Use
`run_app_with_hooks`, which runs a request closure against a scratch
`Extensions` **before** conversion and merges the values into the core request.
Its response closure runs only for routed responses before egress policy and
framing; EdgeZero retains delivery ownership:

```rust
#[derive(Clone)]
struct H2Fingerprint(String);

pub fn main() -> Result<(), fastly::Error> {
    edgezero_adapter_fastly::run_app_with_hooks::<App, _, _, ()>(
        |raw, ext| {
            if let Some(fingerprint) = raw.get_client_h2_fingerprint() {
                ext.insert(H2Fingerprint(fingerprint.to_owned()));
            }
        },
        |_response| (),
    )
    .map(|_post_send_state| ())
}
```

The request closure runs once before admission for each request that reaches
preparation; insert whatever typed values your handlers need, then read them via a custom extractor or
`ctx.extensions().get::<H2Fingerprint>()`. The optional state returned by
`run_app_with_hooks` is available only after EdgeZero reaches its strongest
terminal delivery boundary. Detached admission responses skip the response
closure and return `None`.

For fully manual wiring, `FastlyService::send_request_with_hooks` provides the
same closed lifecycle for an already-received request. It does not expose a
response-returning dispatch operation.

### Owning your own logging

By default `run_app` initializes the Fastly logger when the baked
`[adapters.fastly.logging]` table sets an `endpoint`. If your app already installs
a `log` backend, opt out with the platform-neutral `Hooks::owns_logging()` flag —
via the `app!` macro:

```rust
edgezero_core::app!("edgezero.toml", owns_logging = true);
```

or on a hand-written `Hooks` impl (`fn owns_logging() -> bool { true }`). Every
adapter's `run_app` honors it. The app must install its backend **before** entering the runner,
apply its chosen logging policy, and set both backend and facade filters. Raising only
`log::set_max_level` does not override `log_fastly`'s internal filter.

## Building

Build for Fastly's Wasm target:

```bash
# Using the CLI
edgezero build --adapter fastly

# Or directly
fastly compute build -C crates/my-app-adapter-fastly
```

The compiled Wasm binary is placed in `target/wasm32-wasip1/release/`.

## Local Development

Run locally with Viceroy (Fastly's local simulator):

```bash
# Using the CLI
edgezero serve --adapter fastly

# Or directly
fastly compute serve -C crates/my-app-adapter-fastly
```

This starts a local server at `http://127.0.0.1:7676`.

## Deployment

Deploy a verified application release with the adapter-managed lifecycle:

```bash
EDGEZERO_MANIFEST="$RELEASE_ROOT/edgezero.toml" \
edgezero deploy --adapter fastly \
  --service-id "$FASTLY_SERVICE_ID" \
  --application-release "$RELEASE_ROOT"
```

The release fixes the package, `edgezero.toml`, and its referenced Fastly
manifest before deployment selects physical resource links. A bare
`edgezero deploy --adapter fastly` supports store-free production deployments
using a manifest command. Staging and any deployment that
declares a Config, KV, or Secret Store require the verified release-backed
managed command above.

## Ingress Body Conversion

Direct request conversion and admitted dispatch preserve actual SDK body absence:
`try_take_body() == None` becomes core `Body::empty()` without constructing an SDK body.
Every `Some(body)` stays on the existing lazy stream/read-deadline path, even when
`known_length()` reports zero. The admitted path transfers the body after the prepare hook,
preserving SDK-prefetched read bytes and pending writes. Conversion does not infer emptiness
from headers or hints, repack the SDK body, read it or flush it.

Actual WASI SDK tests demonstrate that prefetched read bytes and pending writes can contain
payload despite zero host length. Host length is not EOF even beyond SDK buffering: Viceroy
uses Hyper exact size hints, not a terminal-body signal. A present body is never discarded
on that basis. An absent body remains Initial, not Cached, in the request context; core's first
`body_bytes` read-deadline check is unchanged and can still return 408. Ingress framing remains
`HostManaged`.

Normal `from_client()` requests carry a body handle even with absent framing or `Content-Length: 0`.
The shared facade now settles those present GET/HEAD sources to EOF or the first nonempty byte
before backend setup. It preserves the original outbound budget and inbound 408 precedence.
The synchronous inbound host read remains non-preemptible, so its read deadline is BestEffort;
post-return checks are not prompt interruption. Demo and generated proxy handlers share this path.
No capability cell or SDK/runtime pin is promoted.

## Backends

Buffered Send and batch slots use the same Fastly SDK `Request::send_async` cache selection
and pending-response finalizer. `PlatformDefault` retains SDK guest caching where the host
supports it; `Bypass` sets pass explicitly. Local Viceroy controls verify selection and pass
behavior, not hosted guest-cache hits. Native Image Optimizer keeps its direct SDK send path.

Outbound HTTP uses deterministic **dynamic backends** derived from the canonical origin,
wire authority (including `host_authority_override`), TLS identity, connect setting, and B31
timer class. This replaces the dynamic-backend model of the historical outbound design.
Do not let untrusted input choose outbound hosts: every distinct origin consumes service-wide
backend capacity. You do not predeclare those destinations in
`fastly.toml`, but dynamic backends must be enabled on the deployed Fastly service. The local CLI
cannot prove that service entitlement, so `outbound-http` is BestEffort. A disabled service
returns a typed 502 with an enablement diagnostic.

`context::FastlyOutboundObservation::current()` exposes the current Fastly serving callback's
registration statistics. The same handle is installed in request extensions before `prepare`;
preparation cannot replace it with a handle from another request. Read `snapshot()` for actual
registration attempts, distinct eligible configurations, total registration duration and longest
registration duration. Cache hits count as configurations, not registrations. Failed and late
registration attempts count; unsupported or already-expired preflight does not.

Measurements bracket the provider registration call using the client's paired application clock.
Calls lasting at least 50 ms emit a fixed warning without URLs, keys or provider diagnostics.
A backwards clock preserves the transport outcome and emits a fixed warning instead of inventing
a duration; a frozen clock contributes zero elapsed time. These observations do not bound host
blocking or certify registration latency.

The numeric handle is `Clone + Send + Sync`; snapshots are immutable and `Copy`. Retaining a
handle does not retain requests, configuration keys, scopes or SDK work. Callback exit freezes
its record, even if an accepted response body survives. Nested helpers and response cleanup do
not freeze an active outer callback; a standalone helper owns only its fallback record.
Outside EdgeZero's Fastly callback/helper lifecycle, `current()` returns `None`.

Fastly also has documented deadline, upload, elastic-budget, batch-isolation, and lazy downstream
streaming limitations. EdgeZero owns the low-level streaming response lifetime and writes portable
response chunks without whole-body collection. Synchronous source polls and hostcalls cannot be
preempted, so downstream streaming and response-egress guarantees remain BestEffort. See
[Capabilities](/guide/capabilities) before marking a capability required.

## Client Certificates

Fastly presents a [client identity](/guide/proxying#client-certificates-mtls) on a dynamic
backend with `provide_client_certificate`. Provision three entries per identity `<name>`:

| Store                         | Entry                | Contents                                                                 |
| ----------------------------- | -------------------- | ------------------------------------------------------------------------ |
| Config Store (`config-store`) | `<name>.certificate` | PEM chain, leaf first, at most 8,000 characters                          |
| Config Store (`config-store`) | `<name>.hosts`       | `https://host` or `https://host:port`, one per line, at most 4,000 bytes |
| Secret Store (`secret-store`) | `<name>.private-key` | Unencrypted PEM private key                                              |

The certificate is public and the hosts list is not secret, so only the key uses the Secret
Store. EdgeZero opens the key as a `Secret` handle and never reads its plaintext. Fastly allows 5
Secret Store reads per Compute request by default, shared with the application's own reads. The
config entries are read once per inbound request; the key is opened only when a backend must be
registered, so a request that reuses a registered backend spends no Secret Store read. Each
identity backend registration costs one read.

Hosts use the outbound host grammar without wildcards: ASCII only (write internationalized names
in punycode), a missing port means 443, and every origin must be allowed by
`[capabilities.outbound].hosts`. A chain longer than 8,000 characters fails as `MaterialInvalid`.
EdgeZero checks only that the certificate entry contains PEM `CERTIFICATE` blocks; the origin's
handshake decides expiry, extended key usage and whether the key matches.

The backend name includes the identity name and a SHA-256 over the whole certificate chain under
the `ez_b31v2_` prefix. Requests with and without an identity, different identities, and any change
to the chain, intermediates included, never share a backend or a pooled connection. Debug logs
show the leaf certificate's SHA-256, which matches `openssl x509 -fingerprint -sha256`.

`edgezero build`, `serve` and `deploy` reject an identity whose config store or secret store
cannot be resolved from its explicit field or the declared default.

### Rotation

Write the new `<name>.private-key` to the Secret Store first. As soon as it has propagated, write
the new `<name>.certificate` to the Config Store, then confirm with a request. The order matters.
Each inbound request that uses the identity reads the certificate again, but the key is read only
when a backend is registered. The backend name covers the identity name and the chain, not the key, and a sandbox
reuses a registered backend for every later request that reads the same chain. `run_app` starts a
fresh sandbox per request, while `serve_app`, `serve_app_with_hooks` and `serve_custom` keep their
backends until the sandbox ends.

The two writes go to two stores and are not atomic, so rotation always has a failure window.
Between the key and the certificate propagating, each new registration pairs the old chain with
the new key and fails its handshake: every request under `run_app`, and each sandbox that had
not yet registered the old chain under `serve_app`. That window closes once the new certificate
propagates, because a changed chain registers a new backend with the new key. If the certificate
propagates before the key instead, a sandbox can register the new chain with the old key and
keep reusing that backend after the key arrives. Under `serve_app` that sandbox fails every
request to that identity until the sandbox ends. No request reuses a connection made with the old
certificate.

### Local Development

Viceroy reads the binding from `fastly.toml`. Viceroy reports a rejected handshake as a generic
`InternalError` rather than a TLS cause, and trusts the system roots; point `SSL_CERT_FILE` at a
test CA to trust a local origin's server certificate.

```toml
# [local_server.config_stores.app_config]
# format = "inline-toml"
# [local_server.config_stores.app_config.contents]
# "prebid-server.certificate" = """
# -----BEGIN CERTIFICATE-----
# ...
# -----END CERTIFICATE-----
# """
# "prebid-server.hosts" = "https://pbs.example.com"
#
# [[local_server.secret_stores.default]]
# key = "prebid-server.private-key"
# file = "certs/prebid-server.key"
```

## Logging

Fastly uses endpoint-based logging. Configure logging in `edgezero.toml`:

```toml
[adapters.fastly.logging]
endpoint = "app_log"
level = "info"
echo_stdout = true
```

Use a provisioned Fastly endpoint name; `echo_stdout` independently enables stdout.
Manifest loading and `app!` expansion reject empty names, LF, colon and the exact
reserved names `stdout` and `stderr`. Diagnostics identify the effective manifest
field without echoing its value. A specified `[adapters.fastly.logging]` section
replaces the whole global `[logging.fastly]` section, including when it specifies
only a level. Host availability and other provider restrictions are checked at runtime.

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

Managed Fastly logging keeps the `edgezero::boot` target at `Warn` while ordinary records use
the configured level. Both the SDK and facade allow boot warnings even at ordinary `Off`;
raising the facade maximum alone is insufficient. `edgezero::boot` is a logical target, not a
Fastly endpoint name. Initialize logging before application configuration.

Standard and custom app-aware runners install the same managed backend before application
assembly or the custom callback. Log lines contain timestamp, level, target and message.
Repeated identical setup succeeds without reinstalling. A changed endpoint, level or stdout
policy returns `ManagedLoggerError::ConfigurationChanged` without changing the installed filters.
Foreign loggers return `AlreadyInstalled`; use `owns_logging = true` to own installation.

If managed setup fails before a `serve_custom` or `run_custom` callback, EdgeZero
attempts one canonical, redacted JSON 500 through its app-free assembly-error egress
path. HEAD transmits no payload. The response uses the finite default write budget,
not application hooks or synthesized headers, and the callback does not run.
The original `ManagedLoggerError` still terminates serving, including if delivery
fails. Secondary delivery failure or degraded fallback is reported with bounded,
category-only stderr diagnostics that do not depend on the failed logger.
This does not turn synchronous host calls into interruptible operations.

### Runtime Level Overrides And Local Debugging

The manifest level applies unless a Config Store linked as `edgezero_logging` contains
`EDGEZERO__LOGGING__LEVEL`. Values are case-insensitive `off`, `error`, `warn`, `info`,
`debug` or `trace`. An absent store/key preserves the manifest default; invalid or oversized
values select Info, matching the shared resolver. One bounded host lookup accepts at most
16 bytes, snapshotted once per instance without growing SDK buffers or chunk reassembly.
Reused callbacks do not repeat this host lookup. Unexpected host failures return
`ManagedLoggerError::ConfigurationUnavailable`. The override changes neither endpoint nor
stdout policy, and it is not a general runtime selector store.

To debug the **same production wasm** locally, put this in a separate local Fastly/Viceroy
configuration file, alongside the other local resource declarations:

```toml
[local_server.config_stores.edgezero_logging]
format = "inline-toml"
[local_server.config_stores.edgezero_logging.contents]
EDGEZERO__LOGGING__LEVEL = "debug"
```

```sh
viceroy --config fastly.local.toml bin/main.wasm
```

`fastly compute serve` uses the same `local_server` Config Store declaration from its selected
Fastly configuration file. This is runtime configuration, not a change to `edgezero.toml` or
the wasm. Restart the local instance after changing it: managed settings are immutable within
an instance; override changes affect new instances only. Explicit initialization with changed
endpoint/level/stdout settings is rejected. Do not infer Debug from a hostname.
On deployed Fastly, leave the optional resource alias unlinked to keep the manifest level,
or explicitly link a logging Config Store with the override. Local evidence does not qualify
hosted log delivery.

To initialize logging manually, call `init_logger` with a provisioned endpoint:

```rust
use edgezero_adapter_fastly::init_logger;
use log::LevelFilter;

fn main() {
    init_logger("edgezero-logs", LevelFilter::Info, true).expect("init logger");
}
```

::: tip Logging status
Fastly logging is wired when you call `init_logger`, or when a standard/custom app-aware runner finds an `endpoint` in the baked `[adapters.fastly.logging]` table and `owns_logging()` is `false`; otherwise no logger is installed or override read.
:::

## Store selection and deployment

Fastly Compute applications open Config, KV, and Secret Stores by resource-link
name. EdgeZero bakes the logical IDs declared in `edgezero.toml` into the package.
A managed deployment resolves these optional deployment selectors:

```text
EDGEZERO__STORES__CONFIG__<ID>__NAME
EDGEZERO__STORES__KV__<ID>__NAME
EDGEZERO__STORES__SECRETS__<ID>__NAME
```

Each selected physical store is linked to the unpublished target version under
the stable logical `<ID>` alias. An absent `__NAME` defaults to `<ID>`; a present
blank or invalid value fails before provider mutation. The same logical ID can be
used independently by Config, KV, and Secret Stores because link identity is the
pair `(resource kind, logical ID)`.

Config keys are deterministic on Fastly: production, staging, and local Viceroy
all read `<ID>`. The selected Environment chooses the physical store through
`__NAME`; the same name shares config and different names isolate it. A
conflicting `__KEY` or `--key` fails before a write. Logging is resolved from
`[adapters.fastly.logging]` when the package is built.

Before publication, EdgeZero:

1. verifies the immutable release package and manifests;
2. resolves complete Config, KV, and Secret Store inventories;
3. selects the exact active, staged, or initialized-draft source;
4. uploads the verified package to an unreachable draft;
5. replaces declared links whose selected physical resource changed and creates
   missing declared links under their logical aliases;
6. preserves links not declared by the application;
7. re-reads the exact links, source state, draft state, and provider-visible
   package identity; and
8. stages or activates the prepared version without another EdgeZero mutation.

Production and staging can select different physical resources while deploying
identical package bytes. Secret Stores remain optional. Links the application
does not declare are preserved.

### Declaring and using stores

Declare portable logical IDs in `edgezero.toml`:

```toml
[stores.config]
ids = ["app_config"]

[stores.kv]
ids = ["cache"]

# Optional: omit this table when the app uses no Secret Store.
[stores.secrets]
ids = ["credentials"]
```

For local Viceroy tests, expose the Config Store under its logical ID and
write the production key under that store. Local Viceroy uses the production
key because it has no Fastly staging publication state:

```toml
[local_server.config_stores.app_config]
format = "inline-toml"

[local_server.config_stores.app_config.contents]
greeting = "hello from config store"
```

Handlers read values through the `Config` extractor or
`ctx.config_store(id)`:

```rust
async fn handler(config: Config) -> Result<Response, EdgeError> {
    let store = config
        .named("app_config")
        .ok_or_else(|| EdgeError::service_unavailable("no `app_config`"))?;
    let greeting = store.get("greeting").await?.unwrap_or_default();
    // …
}
```

If a configured store link is missing, the adapter logs a one-time warning
and retains a typed failing declared binding, rather than reporting intentional absence.
Raw values are shared `ConfigValue` UTF-8 payloads; use `as_str()` to borrow them.
Migrating from `name`/`adapters.*`?
See [the migration guide](../manifest-store-migration.md).
See [the GitHub Actions guide](../deploy-github-actions.md) for the immutable-release workflow.

## Context Access

Access Fastly-specific APIs via the request context extensions:

```rust
use edgezero_core::context::RequestContext;
use edgezero_core::http::Response;
use edgezero_core::{action, Body, EdgeError};
use edgezero_adapter_fastly::context::FastlyRequestContext;

#[action]
async fn handler(ctx: RequestContext) -> Result<Response, EdgeError> {
    let client_ip = ctx.extensions()
        .get::<FastlyRequestContext>()
        .and_then(|fastly_ctx| fastly_ctx.client_ip);
    let body = client_ip.map_or_else(|| "unavailable".to_owned(), |ip| ip.to_string());
    Ok(Response::new(Body::from(body)))
}
```

The same address is available without a Fastly import through
[`ctx.client_info()`](../handlers.md#client-metadata). Fastly captures it from the original
downstream request before any raw-request hook runs:

| Field            | Source                                           | Unavailable                                             |
| ---------------- | ------------------------------------------------ | ------------------------------------------------------- |
| Direct peer      | Not exposed; the SDK reports no peer port        | Always `NotExposed`                                     |
| Effective client | `get_client_ip_addr()`, source `Fastly`          | `Missing` on non-client requests                        |
| TLS version      | `get_tls_protocol()`, for example `TLSv1.3`      | `Missing` over plain HTTP; `Rejected` for invalid UTF-8 |
| TLS cipher       | `get_tls_cipher_openssl_name()`, an OpenSSL name | `Missing` over plain HTTP; `Rejected` for invalid UTF-8 |

Viceroy serves plain HTTP, so local TLS fields are always `Missing`. The address is the client
that connected to Fastly. If another Fastly service or a proxy forwards to this one, it is that
hop's address. No header replaces it.

The Fastly adapter does not trust-check forwarded hosts. `ForwardedHost` returns the raw
`X-Forwarded-Host` header when the request carries one, otherwise `Host`, so any client can
choose the value. Only the managed Axum host checks it against trusted proxies.

## Geographic context

Managed dispatch (`run_app`, `serve_app`, their `_with_hooks` variants, `run_app_with_config`,
`FastlyService`, and `send_request_with_registries_and_hooks`) automatically exposes Fastly's
geolocation for the client address through `ctx.geo()`. No geo setting or store is required.
For `GeoOutcome::Selected` with `GeoStatus::Located`, read `location.country().as_str()` and
`location.subdivision().map(|code| code.as_str())` using the types in `edgezero_core::geo`.
The provider is `fastly`, source is `GeoSource::Fastly`, and trust basis is
`GeoTrustBasis::PlatformMetadata`.

Country comes from the SDK's `Geo::country_code()`; subdivision comes from `Geo::region()`,
which is already the code without its country prefix (`CA`, not `US-CA`). In countries with
several levels of subdivision, `Geo::region()` is the more specific one: a visitor in Brighton
and Hove is `GB` and `BNH`, not `ENG` (England) as on CloudFront and Cloudflare. See
[Subdivision level](../native-geo.md#subdivision-level). A valid country with an absent or
unusable subdivision stays country-only. A missing client address, an address without
geolocation data, or an unusable country yields selected `GeoUnavailableReason::MissingMetadata`.
Public request extensions cannot replace the framework-owned outcome, and each request is
looked up again, including on a retained application.

Geography is an estimate, not proof of residence, identity, or consent. Local Viceroy tests use
Viceroy's own geolocation data. They verify adapter wiring, not Fastly's live IP geolocation
accuracy or an application's permission policy.

## Streaming

Fastly provides `stream_to_client`, but that API is incompatible with the standard
response-returning SDK entrypoint. Generated applications use EdgeZero's undecorated, send-owning
entrypoint instead. EdgeZero commits the response head through the raw Fastly ABI, writes each
portable body chunk to the streaming body handle with short-write accounting, and closes or
abandons that handle exactly once. A blocked synchronous source poll or hostcall cannot be
preempted, and a failed consuming `finish` call leaves no handle to abandon; those limits keep the
response-egress capabilities at BestEffort.

See the [Streaming guide](/guide/streaming) and
[capability matrix](/guide/capabilities#outbound-matrix) for the exact boundary.

## After-Response Tasks

`ctx.after_response(budget, task)` queues the task for the current request. After the response attempt
ends and before the request callback returns, the adapter drives queued tasks in the same outbound
scope, so outbound requests and timers work. Each budget starts when the attempt ends and is checked
before every poll of the task; a running poll or a blocked hostcall cannot be preempted. A request
may register at most 64 tasks, each with a budget of at most 30 s. Tasks delay the next request on
a reused `serve_app` instance. When delivery did not commit and the caller may send its own native
response, the tasks have already run by the time the lifecycle returns. Requests converted with the
public `into_core_request` outside a lifecycle get no scheduler, so registration returns `501`.
A handle retained from an earlier request is rejected rather than queued into a later one.

## Testing

Run contract tests for the Fastly adapter:

```bash
cargo install viceroy --version 0.22.0 --locked
export CARGO_TARGET_WASM32_WASIP1_RUNNER="viceroy run"

# Run tests
cargo test -p edgezero-adapter-fastly --features fastly --target wasm32-wasip1 --test contract
```

This installs the stock reference runtime. The bounded-readiness, subsequent-read and native
backend timeout setter/getter readback legs instead
require the explicitly selected, hash-verified [tracked Viceroy repair](https://github.com/IABTechLab/edgezero/blob/main/patches/viceroy/README.md).
Select that binary through `CARGO_TARGET_WASM32_WASIP1_RUNNER` and the harness's `VICEROY_BIN`;
do not cite stock 0.22.0 as bounded-read or timeout-readback evidence. The SDK readback assertions
are intentional: the tracked repair implements those hostcalls, while stock 0.22.0 does not.
The shared version string alone cannot identify the repaired binary. This local selection does not change installed
runtime pins or establish hosted Fastly guarantees.

Fastly SDK-linked Wasm binaries require Viceroy for execution; plain Wasmtime
does not provide the `fastly_*` host imports needed by the adapter tests.

::: tip Local Execution
If Viceroy reports native certificate or keychain errors on macOS, use `--no-run`
locally and rely on Linux CI for execution.
:::

## Manifest Configuration

Configure the Fastly adapter in `edgezero.toml`. See [Configuration](/guide/configuration) for the full manifest reference.

## Reusing a sandbox and retaining an app

Opt in with an ordinary `main` in place of the single-request `run_app` call:

```rust
use edgezero_adapter_fastly::{Serve, serve_app};
use std::time::Duration;

fn main() -> Result<(), fastly::Error> {
    serve_app::<MyApp>(
        Serve::new()
            .with_max_requests(10)
            .with_timeout(Duration::from_millis(500)),
    ).into_result()
}
```

`serve_app_with_hooks` additionally accepts a preparation hook
`FnMut(&mut fastly::Request, &mut Extensions)` and a finalization hook
`FnMut(&mut edgezero_core::http::Response) -> State`. Preparation runs before admission;
an inserted `HttpClient` follows the shared [client-selection precedence](/guide/proxying#client-selection)
and is overridden by a router-state client when both are present.
Finalization runs only for routed responses, before egress policy and framing.
Detached admission responses skip finalization. The retained helper discards the
finalizer's state after delivery; use the request-level send helper in a custom
callback when post-send work needs that state.

The first request initializes logging and attempts to build the app through
`App::build::<MyApp>(FASTLY_PLATFORM) -> Result<App, EdgeError>`. Each request constructs
fresh store registries using deployed logical aliases. Successful app construction
and `configure` execute once per sandbox; explicit work elsewhere still executes
whenever the application calls it. Both hooks and their captures are retained for
the whole serving loop; the supplied native request, extensions, and response are
request-local. Create request-specific mutable data inside the preparation hook
or store it in those extensions.

Failed route/state or configuration attempts leave the retained slot empty. `serve_app` and
`serve_app_with_hooks` deliver the same detached error response as the single-request helpers;
successful failure-response delivery keeps serving, and the next request retries assembly.
They never retain an error-response router. A custom `serve_custom` callback can use
`request::send_assembly_error(req, error, request_start, clock)` without an App and inspect its
owned `FastlyRequestDelivery::Detached` report. Capture the start with that clock before assembly.
The helper never invokes preparation/finalization, configured rendering, headers, policy or an
app observer. A terminal delivery failure retains the ordinary stop/error behavior; it does
not authorize an automatic native resend.

Logging uses immutable managed settings resolved from the manifest and optional logging-only
override, unless the app owns logging. Standard and custom lifecycles share setup and never
reconfigure filters on later callbacks. Use `setup_once` for other application-owned setup,
not a second managed logger. Store-open diagnostics use the bounded
boot channel after logger setup; an absent warning is not proof of a healthy binding.

SDK 0.13.3 exposes `with_max_requests`, `with_timeout`, `with_max_lifetime`, and
`with_max_memory`. A value of zero disables the request-count or memory limit;
it does not request zero callbacks or zero memory use. The lifetime limit is
measured from `Serve` construction, including time before the first callback.
`with_timeout` bounds only the idle wait for the next request; it does not bound
handler or backend time. If your service is billed by memory × wall-clock time,
idle waiting is billed too. Limits do not guarantee reuse; any request may start a
fresh sandbox. The fixtures pin standalone Viceroy 0.22.0; any observed per-guest
request ceiling belongs to that runtime and run, not to the SDK request limit.
`edgezero serve` runs `fastly compute serve`, whose bundled Viceroy can differ.
Record the executable and observed reuse; recheck local ceilings when pins
change. Neither local runtime establishes deployed behavior.
Lifetime and memory checks occur between callbacks and cannot interrupt
blocked application work. Before using a local memory limit, verify that the
guest's memory-snapshot call succeeds: an unsupported snapshot conservatively
ends the SDK loop. CPU clock observations are not reliable cross-run benchmarks.

`ServeSummary::requests()` counts attempted callbacks, including a failed one;
a crash can prevent a final summary. Handler `EdgeError`s render as responses
and serving continues when adapter delivery succeeds. A returned setup, required-store,
admission-abort, or terminal-delivery error ends the loop and remains in its summary.
The lifecycle wrapper records the callback result without asking the SDK to send a
synthetic 500, including when a response was already committed. Ingress and egress
policies may produce their own error responses; an escaping error is not proof that
any response was sent. Constructor panics remain sandbox failures.

### Custom dispatch and streaming

The standard helpers preserve core response streams without whole-body collection.
For custom initialization or post-send work, use `lifecycle::serve_custom` with a
configured `Serve` builder and a callback
`FnMut(fastly::Request, &mut lifecycle::Sandbox<T>) -> Result<(), E>`. EdgeZero owns
the retained slot and successful-only initialization; your callback chooses the
application-owned `T`. Initialize lazily so health checks can bypass expensive
construction.

For an EdgeZero response, call `request::send_request_with_registries_and_hooks`
with the app, store metadata, received request, preparation hook,
and finalization hook. It runs canonical admission, injects three fresh registries backing
the four `Kv`, `Config`, `Secrets`, and `AppConfig` extractors, then owns framing, streaming, deadlines, and
terminal delivery. Preparation borrows a mutable native request and extension bag;
finalization borrows a mutable routed core response. Neither hook returns a
response for the callback to send separately. The hard-cut result is
`delivery::FastlyRequestDelivery<State>`; inspect its disposition and commitment
before deciding whether to send a native response or perform post-send work.
The same result is returned by `send_with_registries_and_hooks` and
`FastlyService::send_request_with_hooks`. Standard `run_app_with_hooks`,
`serve_app_with_hooks`, and `FastlyService::send` keep their existing result and
stop-on-error policy; successful fallback delivery remains successful there.

- `NoAttempt(failure)`: no egress attempt, completion, observer or host send occurred.
  `failure.reason()` distinguishes typed required-store failures from request-head
  conversion (`InvalidUri` or `RequestBuilder`). Public messages and Debug output
  contain no request, store or provider text. Standard serving privately retains
  its original error and source.
- `Aborted`: application policy intentionally selected no response. Never replace it.
- `Detached(delivery)`: an attempted framework/admission response skipped finalization.
- `Routed { state, delivery }`: retains finalizer state even when framing, fallback,
  source or transport delivery fails. Terminal delivery is not necessarily successful.

`FastlyResponseDelivery::report()` is the exact terminal `ResponseEgressReport`
already supplied to completion and any applicable observer. Its body kind, source
and framing observations, outcome, and fallback disposition describe the attempt.
`error()` separately identifies the last delivery failure: a successful fallback
can retain the original conversion/deadline cause in the report without a delivery
error. `commitment()` describes the **last selected body**, not confirmed client
delivery: `NotCommitted` means its head never reached the host send; `Unknown`
means the host rejected the send; `Committed` means the host accepted the head.

`may_send_native_response()` permits a replacement only for `NoAttempt` or confirmed
`NotCommitted`, never policy abort, unknown commitment or committed failure. For an
attempted response, its terminal notification has already happened; any native
replacement is outside EdgeZero accounting. Pre-admission rejections and refusals
exclude the global observer; an admitted source-error response also reports
`Detached` but retains the application's observer. These reports do not strengthen
provider capabilities.

The manual response lifetime remains adapter-owned: append every header value,
commit the head once through the raw Fastly ABI, account accepted body bytes, and finish or
abandon the body handle exactly once. A native response constructed directly by
your callback, such as a health reply, must instead be explicitly sent there;
manual native streams must be pumped, flushed, and finished before returning.
Once the callback starts, the lifecycle wrapper never supplies an extra response.
Returning `Err` terminates serving without a synthetic send, even after commitment
and even when the callback returns a `ManagedLoggerError`. Only managed logging
failure before callback entry uses the bounded rejection described above. Return `Ok(())` only when
your policy permits continued serving after cleanup. Complete pending backend and
post-send operations before returning. Do not cache native store handles with the app.

Use `Request::get_client_request_id()` for request correlation. `FASTLY_TRACE_ID`
describes the sandbox and must not be treated as a unique request ID. If a native
ID is unavailable, generate a request-local fallback and label its source. Do
not retain correlation fields in app state or global logger configuration.

### Custom lifecycle contract

The custom path uses public APIs: `lifecycle::{Sandbox, serve_custom, run_custom}`
and `request::send_request_with_registries_and_hooks`. EdgeZero owns the
successful-only retained slot and delegates request reception and limits to the
SDK. The callback owns delivery: it either explicitly sends a native response or
calls the adapter's closed send helper. The serving wrapper passes only the
terminal `Result<(), E>` to the SDK without a synthetic response. Applications
own setup, state, refresh policy, hooks, and post-send work. There is no
response-returning conversion or whole-body compatibility path.
Managed logging failure before callback entry is the framework-owned exception:
the wrapper attempts the canonical 500 and returns the original setup error.

Follow this order inside a callback:

1. Explicitly send lightweight health responses before expensive initialization.
2. Logging has already been initialized by `serve_custom::<MyApp, _, _, _>` unless
   the app owns logging. Do not initialize or reconstruct the managed settings in
   the callback. The closed send helper installs fresh,
   request-local logical KV bindings after logger setup, without opening unused stores.
   First use opens once per request; failed declarations retain a typed handle rather than
   failing KV-free routes. Explicit `FastlyService::require_kv()` remains fail-before-dispatch.
3. Call `sandbox.initialize` with `App::build::<MyApp>(FASTLY_PLATFORM)` for a core
   app, mapping its typed error at the adapter boundary. Success fills the slot;
   failure leaves it empty and returns the error unchanged. Read the value
   with `state()`. A handled failure may send a 503 and return `Ok(())` to permit
   a later callback to retry. Propagating it with `?` ends the loop without a synthetic send.
4. Pass the received request to `send_request_with_registries_and_hooks`. Its
   `FnOnce` preparation hook may mutate the native request and portable extensions
   before admission; its `FnOnce` finalizer may inspect response extensions and
   mutate a routed response before egress. Keep bodies, extensions, registries,
   and native handles request-local. Registered app state still overwrites
   extensions of the same type.
5. Inspect the owned terminal result before using finalizer state or starting post-send
   work. Detached responses skip finalization; routed state survives delivery failure.
   Schedule application follow-up only for an application-body result selected by your
   policy, not a delivered fallback. A committed application failure can still carry
   the request-local client needed for follow-up; complete that work before returning.
   Never send the core response again. A delivery error alone does not authorize replacement.
6. Complete pending backend and post-send work before returning. Constructors
   and callbacks that panic remain sandbox failures.

For example, after health checks, this policy permits an in-sandbox setup retry:

```rust
if let Err(error) = sandbox.setup_once(|| initialize_application_resource()) {
    eprintln!("application setup failed: {error}");
    fastly::Response::from_status(503).send_to_client();
    return Ok(());
}
sandbox.initialize(|| App::build::<MyApp>(FASTLY_PLATFORM).map_err(fastly::Error::from))?;
// Read sandbox.state() and call the closed send helper; do not send its response again.
// The ? above deliberately terminates this sandbox if application construction fails.
```

A complete callback looks like this. `serve_custom` returns a `ServeSummary`
that you inspect or convert with `into_result()`. `App::build` is fallible and
installs `FASTLY_PLATFORM` before application configuration:

```rust
use edgezero_adapter_fastly::lifecycle::{self, Sandbox};
use edgezero_adapter_fastly::delivery::{FastlyRequestDelivery, FastlyResponseCommitState};
use edgezero_adapter_fastly::{
    FASTLY_PLATFORM, Serve, request,
};
use edgezero_core::app::{App, Hooks};
use my_app_core::App as MyApp;

fn main() -> Result<(), fastly::Error> {
    lifecycle::serve_custom::<MyApp, _, _, _>(Serve::new().with_max_requests(10), handle).into_result()
}

fn handle(req: fastly::Request, sandbox: &mut Sandbox<App>) -> Result<(), fastly::Error> {
    if req.get_path() == "/health" {
        fastly::Response::from_status(200).send_to_client();
        return Ok(());
    }
    let stores = MyApp::stores();
    sandbox.initialize(|| App::build::<MyApp>(FASTLY_PLATFORM).map_err(fastly::Error::from))?;
    let app = sandbox.state().expect("initialized above");
    let result = request::send_request_with_registries_and_hooks(
        app,
        stores,
        req,
        |_raw, _extensions| {},
        |response| response.status(),
    );
    // Custom reuse policy: keep serving after a committed failure, without replacement.
    match result {
        FastlyRequestDelivery::NoAttempt(failure) => {
            // Permitted native replacement: no EdgeZero response was attempted.
            fastly::Response::from_status(503).send_to_client();
            Err(fastly::Error::msg(failure.message()))
        }
        FastlyRequestDelivery::Aborted => Err(fastly::Error::msg("admission aborted")),
        FastlyRequestDelivery::Detached(delivery)
        | FastlyRequestDelivery::Routed { delivery, .. } => {
            if let Some(error) = delivery.error() {
                log::error!("{}", error.message());
                if delivery.commitment() == FastlyResponseCommitState::Committed {
                    return Ok(());
                }
                // Never replace Unknown or Committed, including a failed body stream.
                if delivery.commitment() == FastlyResponseCommitState::NotCommitted {
                    fastly::Response::from_status(503).send_to_client();
                }
                return Err(fastly::Error::msg(error.message()));
            }
            Ok(())
        }
        _ => Err(fastly::Error::msg("unsupported delivery disposition")),
    }
}
```

The fixture's [`custom_dispatch`](https://github.com/IABTechLab/edgezero/blob/main/crates/edgezero-test-harness/fixtures/reusable-app/crates/fixture-fastly/src/lib.rs)
is a fuller reference covering logger setup, handled initialization failure,
response finalization, adapter-owned progressive streaming and post-send work.
It verifies retained-client follow-up after a committed application-source failure
and suppresses application follow-up when a framing rejection selects fallback.
The `test-utils` module `delivery::testing` can supply synthetic dispatch/delivery
outcomes to the shared hook finisher; it does not simulate SDK head conversion,
host commitment or transport. Runtime fixtures establish those separate boundaries.

`Sandbox::requests()` counts attempted callbacks, including early health responses
and failed ones. `initialization_attempts()` counts only actual builder calls.
These counters describe this sandbox and are part of the public lifecycle API.
They do not establish client completion or provider reuse.

For the single-request branch, initialize the ABI before evaluating the request argument:

```rust,ignore
fastly::init();
lifecycle::run_custom::<MyApp, _, _, _>(fastly::Request::from_client(), callback)
```

This fragment assumes an application-provided `callback`. `run_custom` cannot initialize the
ABI before Rust evaluates its arguments. It creates
fresh state without entering `Serve` and returns the callback's `Result<(), E>`
directly, without asking the SDK to render an error. Use an ordinary `fn main`;
the response-returning SDK entrypoint attribute does not own this delivery lifecycle.

Keep adapter, core and SDK versions aligned with the pinned checkout. Run the
lifecycle fixtures against the checkout being adopted:

```sh
./scripts/test_integration.sh --adapter fastly --suite smoke
```

See the [fixture README](https://github.com/IABTechLab/edgezero/tree/main/crates/edgezero-test-harness/fixtures/reusable-app)
for assertions, runtime requirements and evidence files. An unavailable runtime
or missing reuse is unverified and exits 2. Local fixtures do not guarantee
provider reuse, deployed resource lifetimes or application workload gains.
Applications still own refresh, key rotation and bounded caches.

Warning caches persist too. Their bounded recent-name sets can evict entries,
so warnings can recur; the number of warnings logged is not a failure count.
Dynamic-backend capacity is service-wide, and registrations may wait for capacity
(see Fastly's [dynamic-backend limit behavior](https://www.fastly.com/documentation/reference/compute/errors)).
A sandbox request limit alone does not bound origin diversity or request fan-out.

Fastly's current [registration and same-name rules](https://www.fastly.com/documentation/guides/integrations/non-fastly-services/developer-guide-backends/#the-same-name-rule)
describe successful re-registration when the name and all properties match, and failure when
properties conflict. EdgeZero derives stable names from the complete backend configuration;
an actual `NameInUse` error remains fail-closed rather than adopting unverified settings from
another registration. This documented contract is not hosted proof of cross-sandbox reuse.

The local fixtures are in `crates/edgezero-test-harness/fixtures/reusable-app`. Local reuse and streaming
results do not establish deployed eviction frequency, endpoint-handle validity,
resource accounting, or performance. Named endpoint delivery must be verified
separately from echoed stdout. Roll back by restoring the original single-request
entry point and removing retained state, not merely setting a request limit of one.

## Early ingress snapshots

Call `request::capture_request_ingress(&req)` immediately after acquiring the
native request and before URL-based shortcuts or native mutation. It borrows
the same request without round-tripping handles. With Fastly SDK 0.13.3,
safe raw-target acquisition is unavailable: the snapshot records `NotExposed`
first, then uses the SDK runtime URL only to recover the canonical origin.
This URL access can normalize the path; it never establishes original-target
preservation. Client requests need one valid Host consistent with the runtime
authority, including equivalent default ports. Origin provenance is
`RuntimeUri`; absent TLS metadata does not establish an HTTP scheme. Synthetic
requests and missing, duplicate, invalid or inconsistent Host have no origin.

The canonical send-owning path captures ingress before its raw-request
preparation closure. Use `run_app_with_hooks` or
`request::send_request_with_registries_and_hooks` for native preparation without
losing that earlier snapshot. The latter preserves manifest store IDs through
logical resource-link aliases and uses each logical config store ID as its
entry key. Scratch extensions cannot replace the captured ingress metadata.
A standalone snapshot does not add a response-returning dispatch API or
independently establish the provenance of caller-supplied metadata.

The historical Viceroy observations imported from main `87456c70` retain tested
ordinary repeated fields and FF header octets. Rerun the ingress fixture on the
merged candidate before treating these observations as current-run evidence.
Identical repeated Content-Length fields fold into one; conflicting lengths are
rejected with 400 before application dispatch. These parser observations do not
establish preservation for every incoming request. The probes also
demonstrate that a normalized native shortcut can receive
`/reserved/../native` as `/native`. The router hook cannot intercept a shortcut
taken earlier. Original-target support and safe shortcut exclusion remain
blocked on the SDK accessor; client/TLS preservation must be proved on the
appropriate ingress. See [the capability matrix](./overview#inbound-request-fidelity).

Fastly exposes `get_original_header_names()` and `get_original_header_count()`.
These provide original-name ordering and a total count, but cannot associate
original fields with converted values. Local Viceroy can lowercase and deduplicate
names, so global order is `Unknown`, pending production verification. Aggregate
count equality cannot prove per-header multiplicity; no per-header guarantees
are inferred from it.

## Next Steps

- Learn about [Cloudflare Workers](/guide/adapters/cloudflare) as an alternative deployment target
- Explore [Configuration](/guide/configuration) for manifest details
