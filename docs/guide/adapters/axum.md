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

The Axum entrypoint wires the adapter:

```rust
use edgezero_adapter_axum::dev_server::run_app;
use my_app_core::App;

fn main() -> anyhow::Result<()> {
    run_app::<App>()
}
```

`run_app` installs `simple_logger` (unless `owns_logging = true`), builds the app, and reads bind /
store / logging config at runtime from `EDGEZERO__*` environment
variables (see [the migration guide](../manifest-store-migration.md)).
The portable store metadata baked into `App` by the `app!` macro
drives which logical stores are exposed; no `edgezero.toml` needs to
be loaded by the runtime.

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

## Proxy Client

The Axum adapter provides a native HTTP client for proxying:

```rust
use edgezero_adapter_axum::proxy::AxumProxyClient;
use edgezero_core::proxy::ProxyService;

let client = AxumProxyClient::try_new()?;
let response = ProxyService::new(client).forward(request).await?;
```

This uses `reqwest` under the hood for outbound HTTP requests. `try_new` is
fallible because it builds a `reqwest::Client`; it returns a `reqwest::Error` if
the TLS backend cannot be initialised on the host.

## Logging

The Axum adapter's `run_app` helper installs `simple_logger` at the level read from
`EDGEZERO__LOGGING__LEVEL`, falling back to `info` when the variable is unset or
unparseable. It does not read `edgezero.toml`, and `echo_stdout` has no effect on
the runtime. To install a different logger, set `owns_logging = true` on your `app!`
declaration so `run_app` skips its own logger, then install yours in `main`. Wiring
`App::build_app()` and `AxumDevServer` by hand remains the fallback if you also need
to control the bind address or store setup.

::: tip Logging status
`run_app` wires logging automatically; custom entrypoints should install a logger explicitly.
:::

## Testing

The Axum adapter enables standard Rust testing:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use edgezero_core::app::Hooks;
    use edgezero_core::http::{Request, Method};

    #[tokio::test]
    async fn test_handler() {
        let app = App::build_app();
        let router = app.router();

        let request = Request::builder()
            .method(Method::GET)
            .uri("/hello")
            .body(Body::empty())
            .unwrap();

        let response = router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200);
    }
}
```

Run tests:

```bash
cargo test -p my-app-core
cargo test -p my-app-adapter-axum
```

## KV Storage

Each declared `[stores.kv]` id resolves to a `redb`-backed store on disk under
`.edgezero/`, so values persist across dev-server restarts. The file name is
derived from the platform store name, which comes from
`EDGEZERO__STORES__KV__<ID>__NAME` or defaults to the logical id:

```
.edgezero/kv-<slug>-<hash>.redb
```

The database file grows over time and does not shrink after deletions. To reclaim
space, delete the file in `.edgezero/`; the data is lost. See [KV Storage](/guide/kv)
for the portable API.

## Secret Store

A declared `[stores.secrets]` id resolves to an `EnvSecretStore`, which reads
secret key `api_key` from the environment variable `EDGEZERO__SECRETS__API_KEY`,
which is the `EDGEZERO__SECRETS__` prefix plus the key in uppercase. Keys may contain only
ASCII letters, digits, and `_`. `config validate` rejects other keys, and two keys
that differ only in case. Axum lists `secrets` in its `single_store_kinds`, so
only one secrets id may be declared:

```bash
EDGEZERO__SECRETS__API_KEY=mysecret edgezero serve --adapter axum
```

## Config Store

For local development, each declared `[stores.config]` id resolves to a
local-file config store backed by `.edgezero/local-config-<id>.json`.
The portable manifest carries no inline defaults — the
pre-rewrite `[stores.config.defaults]` table is gone (see
[the migration guide](../manifest-store-migration.md)).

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

Seed the per-id files with `<your-cli> config push --adapter axum` (the typed
flow — the bundled `edgezero config push` errors), which writes the same
`.edgezero/local-config-<id>.json` files the runtime reads — no shell-out, no
server to authenticate against.

## Container Deployment

Build and deploy as a standard container:

```dockerfile
FROM rust:1.75 as builder
WORKDIR /app
COPY . .
RUN cargo build -p my-app-adapter-axum --release

FROM debian:bookworm-slim
COPY --from=builder /app/target/release/my-app-adapter-axum /usr/local/bin/
EXPOSE 8787
CMD ["my-app-adapter-axum"]
```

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

## Development Workflow

A typical development workflow:

1. **Run locally**: `edgezero serve --adapter axum`
2. **Make changes** to handlers in `my-app-core`
3. **Test locally** with curl or browser
4. **Run tests**: `cargo test`
5. **Build for edge**: `edgezero build --adapter fastly`
6. **Deploy**: `edgezero deploy --adapter fastly`

## Differences from Edge Adapters

| Aspect      | Axum           | Fastly/Cloudflare |
| ----------- | -------------- | ----------------- |
| Compilation | Native         | Wasm              |
| Cold start  | ~0ms           | ~0ms (Wasm)       |
| Memory      | Unlimited      | 128MB typical     |
| Filesystem  | Full access    | Sandboxed         |
| Network     | Direct         | Backend/fetch     |
| Concurrency | Multi-threaded | Single-threaded   |

::: tip Development Parity
While Axum provides a convenient development environment, always test on actual edge platforms before deploying. Provider-specific behaviour such as store backends and request context differs on the real targets.
:::

## Application lifetime

`dev_server::run_app` already constructs one app per server startup and serves
clones of its router. No additional reuse option is needed. Retained application
state must support concurrent requests; each request gets its own metadata,
extensions, and body. Restarting the server creates a fresh app. Native Axum
measurements are a useful ownership reference but do not establish WASM runtime
performance or resource lifetimes.

## Ingress provenance

Conversion captures runtime URI parts and retains the original HeaderMap and
extensions. JSON buffering and non-JSON streaming are unchanged. The standard
plain HTTP listener supplies a private transport marker. Origin is available
only with that marker and one valid Host consistent with any URI authority and
scheme; forwarded headers do not supply a scheme. Generic conversion without
the marker leaves origin unavailable.

Raw TCP tests retain extension methods, tested path spelling, same-name
duplicates and FF values. Hyper folds identical Content-Length values and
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

Both variables must be set together. Entries are CIDRs or bare IPs; startup
fails on an invalid entry, an empty list or a `/0` network. IPv4-mapped IPv6
peers and entries match as IPv4, so `::ffff:192.0.2.7` trusts the same peer as
`192.0.2.7`; an IPv6 entry covering every mapped address, such as
`::ffff:0:0/96` or `::/64`, is rejected like `/0`.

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
they like, so its requests pass the peer check. CloudFront needs the
protected-CloudFront check from
[#439](https://github.com/IABTechLab/edgezero/pull/439), which this setting
does not provide.
:::

In code, build the setting with `TrustedJa4Header::parse(header, cidrs)` and
pass it to `AxumDevServer::with_trusted_ja4_header`.

## Next Steps

- Deploy to [Fastly Compute](/guide/adapters/fastly) for production
- Deploy to [Cloudflare Workers](/guide/adapters/cloudflare) as an alternative
- Explore [Configuration](/guide/configuration) for manifest options
