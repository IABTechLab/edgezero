# Configuration

The `edgezero.toml` manifest describes an EdgeZero application, providing a single source of truth for routing, middleware, adapters, and environment configuration.

## Overview

New workspaces scaffolded with `edgezero new` include this manifest by default. The manifest drives both runtime routing and CLI commands.

### Where does each setting live?

`edgezero.toml` (plus the typed `<name>.toml` app-config sitting next to
it) is the durable, portable, **tracked** source of truth — durable
settings such as adapter selection, store declarations, routes, and
middleware belong here. Everything else is generated:

- `edgezero.toml` and `<name>.toml` — tracked. The portable manifest and
  the typed app-config the runtime reads.
- `axum.toml` / `wrangler.toml` / `fastly.toml` / `spin.toml` /
  `runtime-config.toml` / `.dev.vars` — **operator-modifiable but
  gitignored**. Each is synthesised by
  `<app>-cli provision --adapter <name> --local` (which the scaffolder
  runs for you on `edgezero new`) and merged with per-store bindings
  drawn from `edgezero.toml`. Teammates regenerate them after cloning;
  hand-edits stay local until you hand-share.
- `.edgezero/.env` (Axum) and `<spin_crate>/.env` (Spin) — gitignored.
  These files carry two layers of content, both sourced by
  `run_serve` on startup:
  - **Base**: bundled `edgezero provision --local` writes the
    runtime env-label lines
    (`EDGEZERO__STORES__<KIND>__<ID>__NAME=<value>`) the runtime
    needs to resolve stores at startup.
  - **Typed**: your generated `<app>-cli provision --local`
    additionally appends per-secret placeholder lines derived
    from `AppConfig`'s `#[secret]` / `#[secret(store_ref)]`
    fields (Axum gets `<key_value>=` lines here; Spin gets
    `SPIN_VARIABLE_<NAME>=` lines plus matching `[variables]`
    stanzas inside `spin.toml`). The bundled `edgezero` binary
    intentionally does not — it has no downstream `AppConfig`
    type to walk — so operators depending on secret placeholders
    must invoke their generated CLI.

```toml
[app]
name = "my-app"
entry = "crates/my-app-core"
middleware = ["edgezero_core::middleware::RequestLogger"]

[[triggers.http]]
id = "root"
path = "/"
methods = ["GET"]
handler = "my_app_core::handlers::root"

[adapters.fastly]
# Fastly-specific configuration

[adapters.cloudflare]
# Cloudflare-specific configuration
```

## App Section

The `[app]` section defines application metadata:

```toml
[app]
name = "demo"
entry = "crates/demo-core"
middleware = ["edgezero_core::middleware::RequestLogger"]
```

| Field        | Required | Description                                                          |
| ------------ | -------- | -------------------------------------------------------------------- |
| `name`       | No       | Display name for the application (defaults to "EdgeZero App")        |
| `entry`      | No       | Path to the core crate containing handlers (recommended for tooling) |
| `version`    | No       | Reserved for future compatibility; currently ignored                 |
| `kind`       | No       | Reserved for future compatibility; currently ignored                 |
| `middleware` | No       | List of middleware to apply globally                                 |

### Middleware

Routes are matched first. Middleware then run in registration order for a matched route;
unmatched 404/405 requests bypass the middleware chain.

```toml
[app]
middleware = [
  "edgezero_core::middleware::RequestLogger",
  "my_app_core::cors::Cors"
]
```

Each item must be:

- A publicly accessible path
- A value such as a unit struct or named const, not a constructor call
- Implementing `edgezero_core::middleware::Middleware`

## Capabilities Section

Use `[capabilities]` to declare portable runtime behavior that the application requires or
explicitly treats as optional:

```toml
[capabilities]
required = ["outbound-cache-bypass"]
optional = ["outbound-deadlines", "outbound-http"]

[capabilities.outbound]
hosts = ["https://api.example.com", "https://*.example.net:*"]
```

Required capabilities accept `Native` or `BoundedCooperative` support and fail before adapter
execution for `BestEffort` or `Unsupported`. Optional capabilities log degradation and proceed.
Unknown names, duplicates, and required/optional overlap are validation errors.

Outbound hosts configure adapter plumbing rather than application authorization. Omitting
`hosts` defaults to `https://*:*`; `hosts = ["*"]` is an explicit grant for both HTTP and HTTPS.
See [Capabilities](/guide/capabilities) for the exact grammar, support matrix, and platform
limitations.

### Client identities

`[capabilities.outbound.client-identities.<name>]` declares a TLS client identity that outbound
requests can select:

```toml
[capabilities.outbound.client-identities.prebid-server]
config-store = "app_config"   # optional; defaults to the [stores.config] default
secret-store = "default"      # optional; defaults to the [stores.secrets] default
```

Names are 1 to 64 characters of `[a-z0-9-]` and cannot start or end with `-`. A named store must
be declared in `[stores.config]` or `[stores.secrets]`. The manifest requires neither kind of
store, but adapters that read the binding from stores, such as Fastly, reject an identity whose
stores cannot resolve. Hosts, certificates and keys are runtime bindings, not manifest fields.
See [Client Certificates (mTLS)](/guide/proxying#client-certificates-mtls).

## HTTP Triggers

The `[[triggers.http]]` array defines routes:

```toml
[[triggers.http]]
id = "root"
path = "/"
methods = ["GET"]
handler = "my_app_core::handlers::root"

[[triggers.http]]
id = "echo"
class = "interactive"
path = "/echo/{name}"
methods = ["GET", "POST"]
handler = "my_app_core::handlers::echo"
adapters = ["fastly", "cloudflare"]
body-mode = "buffered"
```

| Field         | Required | Description                                                  |
| ------------- | -------- | ------------------------------------------------------------ |
| `id`          | No       | Stable identifier for tooling                                |
| `path`        | Yes      | URI template (`{param}` for params, `{*rest}` for catch-all) |
| `methods`     | No       | Allowed HTTP methods (defaults to `GET`)                     |
| `handler`     | No       | Path to handler function (required for `app!` route wiring)  |
| `adapters`    | No       | Intended adapter filter (metadata; `app!` currently ignores) |
| `description` | No       | Human-readable description for docs or tooling               |
| `body-mode`   | No       | `buffered` or `stream`                                       |
| `class`       | No       | Opaque route class exposed to ingress admission policy       |

`class` is application-defined metadata. It is available on matched and
method-not-allowed route metadata, but it is not interpreted by EdgeZero and does not change the
route's stable method-plus-pattern identity.

::: tip Adapter filters
The `adapters` field is currently metadata for tooling; `app!` wires all triggers regardless of adapter.
:::

## Environment Section

Declare environment variables and secrets:

```toml
[environment]

[[environment.variables]]
name = "API_BASE_URL"
env = "API_BASE_URL"
value = "https://example.com/api"

[[environment.secrets]]
name = "API_TOKEN"
adapters = ["fastly", "cloudflare"]
env = "API_TOKEN"
```

### Variables

| Field         | Required | Description                          |
| ------------- | -------- | ------------------------------------ |
| `name`        | Yes      | Variable name in application         |
| `description` | No       | Human-readable description           |
| `env`         | No       | Environment key (defaults to `name`) |
| `value`       | No       | Default value                        |
| `adapters`    | No       | Limit to specific adapters           |

Variables with a default `value` are injected when running CLI commands.

### Secrets

| Field         | Required | Description                          |
| ------------- | -------- | ------------------------------------ |
| `name`        | Yes      | Secret name in application           |
| `description` | No       | Human-readable description           |
| `env`         | No       | Environment key (defaults to `name`) |
| `adapters`    | No       | Limit to specific adapters           |

Secrets must be present in the environment; missing secrets abort CLI commands with an error.

These declarations are for CLI and deployment workflows. To expose a runtime
secret store to request handlers, configure `[stores.secrets]`.

## Runtime Secret Stores

Use `[stores.secrets]` when your application reads secrets at request time via
the `Secrets` extractor. This is separate from `[[environment.secrets]]`:

- `[[environment.secrets]]` declares required environment variables for CLI commands
- `[stores.secrets]` enables runtime secret lookup during request handling

```toml
[stores.secrets]
ids     = ["default"]            # one id per logical secret store
# default = "default"            # required when ids.len() > 1
```

The portable `[stores.<kind>]` schema declares **logical ids only**.
Platform names are resolved at runtime from
`EDGEZERO__STORES__SECRETS__<ID>__NAME` (defaulting to the logical id
when unset). Migrating from the pre-rewrite `name` /
`[stores.secrets.adapters.*]` form? See
[the migration guide](./manifest-store-migration.md).

### Adapter Behavior

| Adapter    | Capability                       | Notes                                                                            |
| ---------- | -------------------------------- | -------------------------------------------------------------------------------- |
| axum       | Single (env vars)                | Every declared id maps to the same env-backed store                              |
| cloudflare | Single (Worker Secrets)          | Per-id `NAME` variables are ignored                                              |
| fastly     | Multi (Fastly Secret Store)      | Each id opens its own platform store via `EDGEZERO__STORES__SECRETS__<ID>__NAME` |
| spin       | Single (flat Spin `[variables]`) | Per-id `NAME` variables are ignored                                              |

If `[stores.secrets]` is omitted, the `Secrets` extractor is not attached and
the runtime `secret_store` accessors on `RequestContext` return `None`.

## Stores Section

Use `[stores.config]` for small read-only runtime configuration such as feature flags, JWKS metadata,
or service settings:

```toml
[stores.config]
ids     = ["app_config"]         # one id per logical config store
# default = "app_config"         # required when ids.len() > 1
```

The portable schema is symmetric across `[stores.kv]`, `[stores.config]`,
and `[stores.secrets]`: declare logical `ids` only; resolve platform
names at runtime via `EDGEZERO__STORES__<KIND>__<ID>__NAME`. Config
stores additionally honour `EDGEZERO__STORES__CONFIG__<ID>__KEY` to
select which pushed blob the runtime reads (the staging/canary selector
that pairs with `config push --key`; defaults to the logical id). The
pre-rewrite `name`, `enabled`, `[stores.config.defaults]`, and
`[stores.config.adapters.*]` fields are a hard load error — see
[the migration guide](./manifest-store-migration.md).

Runtime behavior by adapter:

- Fastly reads from a Fastly Config Store resource link, one per id.
- Cloudflare reads from a KV namespace, one per id, asynchronously.
- Axum reads from `.edgezero/local-config-<id>.json` per logical id
  (one file per declared config id). Seed entries with
  `config push --adapter axum`, which writes the same file the
  runtime reads (creates `.edgezero/` on first use). No shell-out;
  the file is human-editable for ad-hoc tweaks.
- Spin reads a `spin_sdk::key_value::Store` per id, one label per
  declared `[stores.config]` id (multi-store). Labels must be declared
  in `spin.toml`'s `[component.<id>].key_value_stores` — `provision`
  writes them automatically. Seed entries via `config push --adapter
spin`, which dispatches per-backend by reading `runtime-config.toml`:
  `type = "spin"` → direct write into the local `.spin/sqlite_key_value.db`;
  Fermyon Cloud deploys → shell `spin cloud key-value set`; other
  backend types (redis, azure_cosmos) print an actionable error
  pointing at the backend's native CLI. See
  [Spin adapter](/guide/adapters/spin#seeding-the-store) for the
  full resolution order.

When `[stores.config]` is present, the `app!` macro bakes the portable
store registry into `Hooks::stores()`. Adapter `run_app` helpers build
a per-request `ConfigRegistry` and inject it into request extensions so
handlers can call `ctx.config_store("app_config")` (or
`ctx.config_store_default()`).

Treat config-store keys like API surface: validate or allowlist any user-controlled lookup before
calling `ctx.config_store_default()?.get(...)`.

Raw `ConfigStore::get` and `get_bounded` return shared `ConfigValue` UTF-8 payloads,
not `String`. Cloning shares one value's allocation; borrow with `as_str()` or
`as_ref()`, or explicitly allocate with `to_string()` at an ownership boundary.
`Debug` output is redacted. Typed `AppConfig<C>` fields are unchanged. Axum loads
[bounded immutable snapshots](/guide/adapters/axum#snapshot-allocation-limits)
before listener bind; push updated local config before startup or restart afterward.

## Application config

`edgezero.toml` describes the _shape_ of the app — routes, adapters,
stores. A separate `<name>.toml` file (e.g. `my-app.toml`, sitting
alongside `edgezero.toml`) carries the _typed values_ the app reads at
request time: feature flags, timeouts, the keys it uses to look up
secrets. `edgezero new` generates both, plus a `<Name>Config` struct
in `crates/<name>-core/src/config.rs` that the file deserialises into.

```rust
// crates/my-app-core/src/config.rs
use serde::{Deserialize, Serialize};
use validator::Validate;

#[derive(Debug, Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
#[serde(deny_unknown_fields)]
pub struct MyAppConfig {
    pub greeting: String,
    pub service: ServiceConfig,

    #[secret]
    pub api_token: String,
}

#[derive(Debug, Deserialize, Serialize, Validate)]
#[serde(deny_unknown_fields)]
pub struct ServiceConfig {
    #[validate(range(min = 100, max = 60_000))]
    pub timeout_ms: u32,
}
```

```toml
# my-app.toml — loaded into MyAppConfig
greeting = "hello from my-app"
api_token = "demo_api_token"   # key into the default secret store

[service]
timeout_ms = 1500
```

The file's top-level table maps 1:1 to the struct — no `[config]`
wrapper. `deny_unknown_fields` makes typos in the TOML a hard load
error rather than a silent drop.

### Loading the config

```rust
use edgezero_core::app_config::load_app_config;

let cfg: MyAppConfig =
    load_app_config(std::path::Path::new("my-app.toml"), "my-app")?;
```

The function deserialises, runs the `validator` rules (e.g.
`#[validate(range(...))]`), and returns the typed struct.

### Safe operator validation diagnostics

Runtime extraction and typed CLI `config validate`, `config push`, and `config diff`
never print validator messages or parameter maps. By default they report a generic
failure and redact validator field names, since a custom validator may use a
stored map key as a field name. Even a borrowed (`Cow::Borrowed`) name can
come from runtime data held in static storage; its lifetime does not establish
that it belongs to the schema. Public validator-failure responses omit `field_path`
entirely, including nesting depth and list positions. Approved operator diagnostics
can include numeric list positions. The CLI adds a registration hint when no
matching approved diagnostic is available.
To restore an operator location such as `service.timeout_ms`, register that exact
path and its validator code (for example, `range`) with a fixed explanation.

To approve an operator explanation, register a fixed structural path, code, and
explanation on the **root** config type:

```rust
use edgezero_core::config_diagnostics::{ApprovedDiagnostic, ValidationPathSegment};
use serde::{Deserialize, Serialize};
use validator::{Validate, ValidationError};

const DIAGNOSTICS: &[ApprovedDiagnostic] = &[ApprovedDiagnostic {
    path: &[ValidationPathSegment::Field("implementation")],
    code: "implementation_unavailable",
    explanation: "Enable Cargo feature bidder-x and rebuild both CLI and serving guest.",
}];

#[derive(Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
#[app_config(diagnostics = DIAGNOSTICS)]
struct Policy {
    #[validate(custom(function = "implementation_available"))]
    implementation: String,
}

fn implementation_available(value: &str) -> Result<(), ValidationError> {
    if value == "bidder-x" && !cfg!(feature = "bidder-x") {
        return Err(ValidationError::new("implementation_unavailable"));
    }
    Ok(())
}
```

The feature in this example belongs to the consuming application. Registry strings
must be reviewed, compiled declarations: never construct them from configuration,
secrets, rejected URLs, or validator parameters. Matching requires the exact code
and complete path; a matching code elsewhere does not approve a diagnostic.
Use `ValidationPathSegment::Each` for a numeric list position, for example
`[Field("bidders"), Each, Field("implementation")]`. Wildcards never match string
map keys. Nested diagnostics must be registered with their full path at the root.
Registries on nested types are not inherited.
Handwritten `AppConfigMeta` implementations can override `validation_diagnostics()`;
its default is an empty registry.

The shared sanitizer inspects the existing validation result without another store
read, policy parse, or validation call. Runtime validates **resolved secrets**; CLI
commands still skip secret-field rules while those fields contain key names. CLI
success cannot certify a guest built with different Cargo features. A missing
implementation requires rebuilding both binaries with matching features; pushing
configuration again cannot add code to the guest.

Approved failures use `EdgeError::ConfigValidation`; unapproved failures remain
`StoreExtraction` with `StoreExtractionReason::Validation`. Both report
`err.store_extraction_reason() == Some(StoreExtractionReason::Validation)`, and
`err.is_config_out_of_date()` matches every failure with the `config_out_of_date`
kind. Use
`err.validation_diagnostics()` or `err.operator_message()` for operator output.
`RequestLogger` uses the operator view through `tracing`. To receive these events,
configure a tracing subscriber, or enable tracing's `log` feature and initialize a
`log` logger. Adapter logger initialization alone does not guarantee that tracing
events reach a log sink. Alternatively, log `err.operator_message()` explicitly
through your application's configured logger.

`message()`, `Display`, and the HTTP response stay coarse: status 503, kind
`config_out_of_date`, and `Retry-After: 60`, without
approved codes or explanations. `Debug` includes the safe report, never the raw
validation error. This policy concerns typed validation failures; it does not make
arbitrary application errors or local loader errors safe to log.

| Diagnostic limit                                         | Maximum |
| -------------------------------------------------------- | ------: |
| Registry entries                                         |      64 |
| Approved diagnostics per failure                         |       8 |
| Code bytes (ASCII letters, digits, underscore)           |      64 |
| Single-line explanation bytes                            |     512 |
| Rendered path bytes                                      |     256 |
| Path depth                                               |      32 |
| Visited validation containers, entries, and field errors |   1,024 |

Field declarations accept ASCII letters, digits, underscores, and hyphens. Invalid
or oversized entries are ignored; a registry exceeding 64 entries is ignored in
full. Oversized raw keys are omitted. Diagnostic collection stops at its traversal
or count limit. Every such case remains a validation **failure**, with generic
reporting where no approved diagnostic is retained. Explanations are never
truncated. Existing extraction byte/depth/node limits and deadlines are unchanged.

### Application validation hooks

Your app's typed CLI can add its own checks to `config validate`, `config push`, and
`config diff`. Implement `edgezero_cli::TypedConfigHooks` for the config type. Each
method accepts the config by default. Projects from `edgezero new` deny
`clippy::missing_trait_methods`, so there you write both methods or add an `#[expect]`.

```rust
use edgezero_cli::{TypedConfigCommandContext, TypedConfigHooks, TypedConfigSourceContext};

struct DeployRules;

impl TypedConfigHooks<MyAppConfig> for DeployRules {
    fn validate_command(
        &self,
        context: &TypedConfigCommandContext<'_, MyAppConfig>,
    ) -> Result<(), String> {
        let on_fastly = context.source.adapters.iter().any(|name| name == "fastly");
        if on_fastly && context.config.service.timeout_ms > 15_000 {
            return Err("service.timeout_ms must not exceed 15000 on Fastly".to_owned());
        }
        Ok(())
    }

    fn validate_source(&self, source: &TypedConfigSourceContext<'_>) -> Result<(), String> {
        if source.raw_bytes.len() > 64 * 1024 {
            return Err("the app config must not exceed 64 KiB".to_owned());
        }
        Ok(())
    }
}
```

Pass the hooks to the matching entry point in place of the plain typed one:

```rust
edgezero_cli::run_config_validate_typed_with_hooks(&args, &[], &DeployRules)
edgezero_cli::run_config_push_typed_with_hooks(&args, &DeployRules, None)
edgezero_cli::run_config_diff_typed_with_hooks(&args, &DeployRules)
```

| Hook               | Runs                                                                          | Receives                                       |
| ------------------ | ----------------------------------------------------------------------------- | ---------------------------------------------- |
| `validate_source`  | After the file is read, before UTF-8 decoding, TOML parsing, and env overlays | The exact bytes, path, and command settings    |
| `validate_command` | After the built-in validation, before any config store is read or written     | The same settings, plus the typed config value |

Each command reads the app config once. The value `validate_command` accepts is the value
that is diffed or pushed, even if the file changes in the meantime.

- **Keep secrets out of hook errors.** The CLI prints the returned text as is, after
  `application source validation failed:` or `application command validation failed:`. With
  `config validate --format json` it is also the envelope's error message. The redaction
  described above does not apply to it, so never include source text, config values, or
  secret key names.
- `#[secret]` fields still hold key names. Hooks must not resolve secrets, reopen the
  file, or write anything. Don't print to stdout either: `config validate --format json`
  writes its envelope there, and `config diff` writes the diff.
- For validate, `adapters` is the list your CLI passes in, and may be empty. EdgeZero still
  checks every declared adapter that is compiled into the CLI. For push and diff, it is the
  one selected adapter by its registered name, such as `fastly`, whatever case the operator
  typed.
- `config validate --adapter axum --store-bindings <path>` does not read the app config, so
  it runs neither hook.
- The last argument of the push function is the optional
  [event endpoint check](/guide/application-events#verify-before-publishing). `None` skips
  that check, so pass your projection if the app publishes events from Fastly. The
  projection runs after both hooks, on the value they accepted.

### Secret annotations

| Attribute              | Meaning                                                                                        |
| ---------------------- | ---------------------------------------------------------------------------------------------- |
| `#[secret]`            | The field's value is a **key inside the default secret store** declared by `[stores.secrets]`. |
| `#[secret(store_ref)]` | The field's value is a **logical store id** that must appear in `[stores.secrets].ids`.        |

`#[secret]` fields must be `String` or `Option<String>` (an absent
optional secret is skipped at runtime — see
[Nested and array secrets](#nested-and-array-secrets)); combining the
annotation with `#[serde(alias)]`, `#[serde(flatten)]`, `#[serde(rename)]`,
or `#[serde(skip)]` is a compile error, and so is putting any of them on an
`#[app_config(nested)]` field. Secrets are looked up by the Rust field
name only. If a `#[secret]` value were stored under an alias, an optional
secret would keep the store key name and a required one would fail
extraction. If an `#[app_config(nested)]` parent were stored under an alias,
extraction would fail even when every secret inside it is optional.
`#[serde(rename_all = ...)]` is
rejected on any struct that carries a `#[secret]` field or an
`#[app_config(nested)]` child, because `secret_fields()` emits Rust field
names verbatim and a container rename would desync `config validate` from
runtime deserialisation. A `#[secret(store_ref)]` field may not be
`Option<String>`; a store id is structural and must always be present. The
`config validate` command (see [CLI reference](/guide/cli-reference))
checks that every `#[secret(store_ref)]` value matches a declared id.

Resolve secrets at request time from the secret store:

```rust
// #[secret] field — key in the default store
let token = ctx
    .secret_store_default()
    .ok_or_else(|| EdgeError::service_unavailable("no default secret store"))?
    .require_str(&cfg.api_token)
    .await?;

// #[secret(store_ref)] field — value names the store itself
let value = ctx
    .secret_store(&cfg.vault)
    .ok_or_else(|| EdgeError::service_unavailable("unknown secret store"))?
    .require_str("active")
    .await?;
```

### Nested and array secrets

`#[secret]` fields don't have to live at the config root. They can sit
inside nested structs and inside `Vec<_>` elements, resolved at runtime
by their **field path** instead of a single top-level name.

To recurse into a nested type, mark the field with `#[app_config(nested)]`
(it mirrors `#[validate(nested)]`, which you'll usually want alongside it),
and make the nested type itself derive `AppConfig`:

```rust
#[derive(Debug, Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[app_config(nested)]
    #[validate(nested)]
    pub integrations: Integrations,

    #[app_config(nested)]
    #[validate(nested)]
    pub partners: Vec<Partner>,
}

#[derive(Debug, Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
#[serde(deny_unknown_fields)]
pub struct Integrations {
    #[app_config(nested)]
    #[validate(nested)]
    pub datadome: DataDome,
}

#[derive(Debug, Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
#[serde(deny_unknown_fields)]
pub struct DataDome {
    #[secret]
    pub server_side_key: String,

    // A named-store secret: `token` is a key in the store named by its
    // `vault` sibling. The `store_ref` sibling is resolved within the
    // innermost object that contains the secret leaf.
    #[secret(store_ref = "vault")]
    pub token: String,
    #[secret(store_ref)]
    pub vault: String,
}

#[derive(Debug, Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
#[serde(deny_unknown_fields)]
pub struct Partner {
    #[secret]
    pub api_key: String,

    // An optional secret: absent (or `null`) at runtime -> skipped, not an error.
    #[secret]
    pub webhook_key: Option<String>,
}
```

At request time the extractor walks each secret path and swaps the stored
**key name** for the resolved value:

- Object nesting resolves the leaf at its full path
  (`integrations.datadome.server_side_key`).
- `Vec<_>` arrays resolve the annotated field on **every** element
  (`partners[*].api_key`).
- A `#[secret]` on `Option<String>` is skipped when the value is absent
  or `null`; a present value is resolved like any other secret.
- `#[secret(store_ref = "…")]` resolves against the store named by its
  **sibling** field — the one in the same innermost object as the secret
  leaf, not a root-level field.

The nested type must derive `AppConfig`; marking a field
`#[app_config(nested)]` whose type does not is a compile error. Runtime
resolution failures name the offending leaf by its dotted path, with
concrete array indices — e.g. `integrations.datadome.server_side_key` or
`partners[3].api_key` — so a bad key name points straight at the field.

**Limitations of `#[app_config(nested)]`:**

- **Shape:** opt-in supports a direct field (`T`) or `Vec<T>` only.
  Wrapper-nested forms like `Option<Inner>` or `Box<Inner>` are not
  supported — restructure to a direct or `Vec<T>` field. (Only the
  **leaf** may be optional, via `#[secret] field: Option<String>`.)
- **Required intermediates:** only the leaf's own `Option<String>` is
  skippable. A missing or `null` intermediate object/array in the stored
  blob (e.g. the whole `partners` array) is a `config_out_of_date` error, not
  a silent skip — both `config validate` and the runtime reject it.
- **Hand-written optional paths:** the derive does not emit optional
  intermediates, but a hand-written `AppConfigMeta` implementation can mark
  one with `SecretPathSegment::OptionalField`. An absent or `null` optional
  intermediate skips the rest of that secret path in `config validate`,
  `config push`, and the runtime extractor. When present, it must still have
  the expected object shape.
- **No cyclic nesting:** a type that directly nests itself by name
  (`#[app_config(nested)] x: Vec<Config>`) is a compile error. A cycle the
  derive can't see one-type-at-a-time — a _mutual_ cycle (`A` nests `B`,
  `B` nests `A`) or a path-qualified self-reference (`Vec<crate::Config>`)
  — is caught at runtime instead: `secret_fields()` panics with a clear
  message rather than overflowing the stack. Cyclic config is pathological
  (infinite data); don't do it.

### Environment-variable overlay

Every key in `<name>.toml` can be overridden at runtime by an env
var named `<APP_NAME>__<SECTION>__…__<KEY>` (uppercase, with `-` in
the app name replaced by `_`, segments joined by a double-underscore).
The overlay only applies to keys **already present in the file** —
it can't introduce new ones — and the existing TOML value's type
drives how the env string is coerced (`"true"` / `"false"` for
`bool`, parsed integers for numeric fields, etc.).

```sh
# Override the nested service.timeout_ms key:
MY_APP__SERVICE__TIMEOUT_MS=2500 \
    cargo run -p my-app-adapter-axum
```

The env-segment translation is uppercase-only — it does **not**
substitute `-` for `_`, so dashed and underscored TOML keys remain
distinct env segments. The only way two siblings collapse is when
they differ only in letter case (e.g. `greeting_a` and `GREETING_A`,
both uppercasing to `GREETING_A`). That case is rejected as an
`EnvOverlay` error before any override is applied, so a
misconfiguration leaves the file values intact.

## Adapters Section

Each adapter has its own configuration block:

```toml
[adapters.fastly.adapter]
crate = "crates/demo-adapter-fastly"
manifest = "crates/demo-adapter-fastly/fastly.toml"

[adapters.fastly.build]
target = "wasm32-wasip1"
profile = "release"

[adapters.fastly.commands]
build = "cargo build --release --target wasm32-wasip1 -p demo-adapter-fastly"
serve = "fastly compute serve -C crates/demo-adapter-fastly"
deploy = "fastly compute deploy -C crates/demo-adapter-fastly"

[adapters.fastly.logging]
endpoint = "demo_log"
level = "info"
echo_stdout = true
```

### Adapter Metadata

| Field                    | Description                                                                                                                                                                                               |
| ------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `allowed_outbound_hosts` | Spin-only generated platform allow-list. Its HTTP hosts must match `[capabilities.outbound].hosts`; non-HTTP Spin hosts may also be included. When absent, provisioning uses the application HTTP policy. |
| `cloud`                  | Spin-only config `push`/`diff` target: `true` selects Fermyon Cloud; absent/`false` selects local storage. `--local` explicitly selects local storage.                                                    |
| `component`              | Spin component id, when the adapter manifest declares more than one                                                                                                                                       |
| `crate`                  | Path to adapter crate                                                                                                                                                                                     |
| `host`                   | Bind address for the adapter server (e.g. `127.0.0.1`)                                                                                                                                                    |
| `manifest`               | Path to provider manifest (`fastly.toml`, `wrangler.toml`)                                                                                                                                                |
| `port`                   | Port for the adapter server                                                                                                                                                                               |

Only Spin accepts `allowed_outbound_hosts` and `cloud`. Other built-in adapters reject either option even when its value is `[]` or `false`.

### Build Configuration

| Field      | Description                      |
| ---------- | -------------------------------- |
| `target`   | Rust compilation target          |
| `profile`  | Build profile (`release`, `dev`) |
| `features` | Cargo features to enable         |

### Commands

| Field         | Description                                         |
| ------------- | --------------------------------------------------- |
| `build`       | Command for `edgezero build --adapter <name>`       |
| `serve`       | Command for `edgezero serve --adapter <name>`       |
| `deploy`      | Command for `edgezero deploy --adapter <name>`      |
| `auth-login`  | Command for `edgezero auth login --adapter <name>`  |
| `auth-logout` | Command for `edgezero auth logout --adapter <name>` |
| `auth-status` | Command for `edgezero auth status --adapter <name>` |

When commands are omitted, the CLI falls back to built-in adapter helpers.

### Logging

Logging can be configured per adapter under `[adapters.<name>.logging]` or via a top-level
`[logging.<name>]` block. If both are present, the adapter-specific block takes precedence.

| Field         | Adapters | Description                                                 |
| ------------- | -------- | ----------------------------------------------------------- |
| `endpoint`    | Fastly   | Log endpoint name                                           |
| `level`       | All      | Log level: `trace`, `debug`, `info`, `warn`, `error`, `off` |
| `echo_stdout` | Fastly   | Mirror logs to stdout. The Axum runner ignores it           |

Manifest logging settings and runtime `EDGEZERO__LOGGING__*` overrides are separate; consult
the adapter guide for which source its runner consumes. Cloudflare resolves the runtime level
from Worker bindings; Spin reads the runtime environment, not the manifest logging table.
Fastly keeps the manifest endpoint/stdout settings and default level; its optional
`edgezero_logging` Config Store overrides only `EDGEZERO__LOGGING__LEVEL`, including in
Viceroy without rebuilding the wasm. See the Fastly guide for the bounded lookup and
instance-immutable policy. No general runtime-selector store is involved.
`owns_logging = true` transfers installation **and filter configuration**
to the application, before entering the runner. The pure
`edgezero_core::resolve_logging_level(&EnvConfig)` helper resolves runtime levels without
implicitly applying manifest defaults or changing global state.

All managed adapter loggers retain `edgezero::boot` errors and warnings at `Warn` even when
ordinary runtime logging is `Off`. See [Logging Initialisation](/guide/adapters/overview#logging-initialisation).

### Geo (Axum only)

`[adapters.axum.geo]` selects native geo so `RequestContext::geo()` works without application
code. Fastly always reports its platform's geo, Cloudflare does with
[direct ingress](#client-info-cloudflare-and-spin) declared, and other adapters reject the
table.

The development runner (`run_app`, and the scaffold's `run_generated_app` without
`EDGEZERO__STORE_BINDINGS_FILE`) ignores the table and selects geo only from the
`EDGEZERO__ADAPTER__GEO__*` settings. `run_production_app` and the runners that take
`AxumRunOptions` apply it.

```toml
[adapters.axum.geo]
provider = "cloudfront"
origin_credential_header_name = "x-origin-verify-randomsuffix"
# alb_peer_cidrs usually comes from EDGEZERO__ADAPTER__GEO__ALB_PEER_CIDRS at deploy time
```

| Field                           | Runtime override                                        | Description                                                                                        |
| ------------------------------- | ------------------------------------------------------- | -------------------------------------------------------------------------------------------------- |
| `provider`                      | `EDGEZERO__ADAPTER__GEO__PROVIDER`                      | `off`, `cloudfront` with `geo-cloudfront`, or `kv` with `geo-kv`                                   |
| `alb_peer_cidrs`                | `EDGEZERO__ADAPTER__GEO__ALB_PEER_CIDRS` (comma list)   | CloudFront: ALB peer networks admitted as the source                                               |
| `origin_credential_header_name` | `EDGEZERO__ADAPTER__GEO__ORIGIN_CREDENTIAL_HEADER_NAME` | CloudFront: header the ALB checks; EdgeZero removes it while geo is selected; never the credential |
| `store_id`                      | `EDGEZERO__ADAPTER__GEO__STORE_ID`                      | KV: declared logical store ID                                                                      |
| `pin`                           | `EDGEZERO__ADAPTER__GEO__PIN`                           | KV: `<generation>@<manifest-sha256>`                                                               |
| `reader_ip`                     | `EDGEZERO__ADAPTER__GEO__READER_IP`                     | KV: `direct-peer` or `forwarded-required`                                                          |
| `lookup_timeout_ms`             | `EDGEZERO__ADAPTER__GEO__LOOKUP_TIMEOUT_MS`             | KV: positive per-lookup deadline in milliseconds                                                   |
| `max_in_flight`                 | `EDGEZERO__ADAPTER__GEO__MAX_IN_FLIGHT`                 | KV: positive limit on concurrent lookups per instance                                              |

Each runtime setting overrides its manifest key. See the native Geo guide for
[precedence and validation](./native-geo.md#select-from-the-manifest-and-settings) and
[KV serving requirements](./native-geo.md#serve-a-csv-backed-kv-index).

### Client info (Cloudflare and Spin)

`[adapters.cloudflare.client_info]` and `[adapters.spin.client_info]` declare direct ingress
for [`ctx.client_info()`](./handlers.md#client-metadata). Other adapters reject the table.

```toml
[adapters.cloudflare.client_info]
direct_ingress = true
```

| Field            | Default | Description                                                                                                      |
| ---------------- | ------- | ---------------------------------------------------------------------------------------------------------------- |
| `direct_ingress` | `false` | Visitors reach the entrypoint directly. Cloudflare: client IP, viewer TLS, geo and JA4. Spin: `spin-client-addr` |

The setting is read from the baked manifest and has no runtime override. On Spin it cannot be
combined with an authenticated-header Geo selection. See the
[Cloudflare](./adapters/cloudflare.md#client-info) and [Spin](./adapters/spin.md#client-info)
pages for what each declaration means.

### JA4 (Axum only)

`[adapters.axum.ja4]` selects protected CloudFront JA4. Without it, Axum keeps the
`EDGEZERO__ADAPTER__JA4_*` trusted proxy settings.

```toml
[adapters.axum.ja4]
source = "protected-cloudfront"
```

| Field    | Values                 | Description                                                                        |
| -------- | ---------------------- | ---------------------------------------------------------------------------------- |
| `source` | `protected-cloudfront` | Read `CloudFront-Viewer-JA4-Fingerprint` from peers the CloudFront Geo path admits |

It requires a CloudFront or supplied `[adapters.axum.geo]` selection and cannot be combined
with `EDGEZERO__ADAPTER__JA4_*`. See
[JA4 from protected CloudFront](./adapters/axum.md#ja4-from-protected-cloudfront).

## Full Example

```toml
[app]
name = "my-app"
entry = "crates/my-app-core"
middleware = [
  "edgezero_core::middleware::RequestLogger",
  "my_app_core::middleware::Cors"
]

[capabilities]
optional = ["outbound-http"]

[capabilities.outbound]
hosts = ["https://api.example.com"]

[[triggers.http]]
id = "root"
path = "/"
methods = ["GET"]
handler = "my_app_core::handlers::root"

[[triggers.http]]
id = "echo"
path = "/echo/{name}"
methods = ["GET"]
handler = "my_app_core::handlers::echo"

[[triggers.http]]
id = "api"
path = "/api/{*rest}"
methods = ["GET", "POST", "PUT", "DELETE"]
handler = "my_app_core::handlers::api_proxy"
body-mode = "stream"

[environment]

[[environment.variables]]
name = "API_URL"
value = "https://api.example.com"

[[environment.secrets]]
name = "API_KEY"

[stores.secrets]
ids = ["default"]

[adapters.fastly.adapter]
crate = "crates/my-app-adapter-fastly"
manifest = "crates/my-app-adapter-fastly/fastly.toml"

[adapters.fastly.build]
target = "wasm32-wasip1"
profile = "release"

[adapters.fastly.commands]
build = "fastly build -C crates/my-app-adapter-fastly"
deploy = "fastly compute deploy -C crates/my-app-adapter-fastly"
serve = "fastly compute serve -C crates/my-app-adapter-fastly"

[adapters.fastly.logging]
endpoint = "my_app_log"
level = "info"
echo_stdout = true

[adapters.cloudflare.adapter]
crate = "crates/my-app-adapter-cloudflare"
manifest = "crates/my-app-adapter-cloudflare/wrangler.toml"

[adapters.cloudflare.build]
target = "wasm32-unknown-unknown"
profile = "release"

[adapters.cloudflare.commands]
build = "wrangler build --cwd crates/my-app-adapter-cloudflare"
deploy = "wrangler deploy --cwd crates/my-app-adapter-cloudflare"
serve = "wrangler dev --cwd crates/my-app-adapter-cloudflare"

[adapters.cloudflare.logging]
level = "info"

[adapters.axum.adapter]
crate = "crates/my-app-adapter-axum"
manifest = "crates/my-app-adapter-axum/axum.toml"
host = "127.0.0.1"
port = 8787

[adapters.axum.commands]
build = "cargo build --release -p my-app-adapter-axum"
serve = "cargo run -p my-app-adapter-axum"
```

Axum bind-address precedence is:

1. `EDGEZERO__ADAPTER__HOST` / `EDGEZERO__ADAPTER__PORT` (canonical;
   read directly by the runtime). The pre-rewrite
   `EDGEZERO_HOST` / `EDGEZERO_PORT` shim is gone — rename any CI
   scripts or local overrides to the canonical double-underscore
   form.
2. `edgezero.toml` `[adapters.axum.adapter]` `host` / `port` (the CLI
   translates these into `EDGEZERO__ADAPTER__HOST` / `EDGEZERO__ADAPTER__PORT`
   when spawning the subprocess; if a canonical env var is already set,
   it wins)
3. `axum.toml` `[adapter]` `host` / `port` when launching through the
   Axum adapter CLI wrapper
4. default `127.0.0.1:8787`

Example override:

```sh
EDGEZERO__ADAPTER__HOST=0.0.0.0 EDGEZERO__ADAPTER__PORT=3000 \
    cargo run -p my-app-adapter-axum
```

## Using the Manifest

### app! Macro

Generate router wiring from the manifest:

```rust
// In your core crate's lib.rs
mod handlers;

edgezero_core::app!("../../edgezero.toml");
```

The macro:

- Parses HTTP triggers
- Generates route registration
- Wires middleware from the manifest
- Bakes portable store metadata (`Hooks::stores()`) from `[stores.kv]`, `[stores.config]`, and `[stores.secrets]` when present
- Creates the application hook struct consumed by the fallible, core-owned
  `edgezero_core::app::App::build::<YourApp>(platform)` constructor

Arguments:

| Argument       | Form                    | Meaning                                                                                                               |
| -------------- | ----------------------- | --------------------------------------------------------------------------------------------------------------------- |
| manifest path  | positional (required)   | Path to `edgezero.toml`, resolved against the invoking crate's `CARGO_MANIFEST_DIR`                                   |
| App identifier | positional (optional)   | Name for the generated struct instead of `App`; must come immediately after the path, before any keyword argument     |
| `owns_logging` | `owns_logging = <bool>` | Sets `Hooks::owns_logging()`. Defaults to `false`                                                                     |
| `state`        | `state = <expr>`        | Registers the expression's state value. Use `state = load_state()?` to propagate a typed failure before configuration |
| `configure`    | `configure = <expr>`    | Fallible `Hooks::configure` callback, invoked after routes and state are assembled                                    |

```rust
edgezero_core::app!(
    "../../edgezero.toml",
    MyApp,
    owns_logging = true,
    state = crate::app_state()
);
```

The `state` expression is emitted inside the generated `build_router()`, which
runs once per request on the default Fastly, Cloudflare and Spin entry points, so
keep it cheap. Build the heavy value once and hand out clones.
Both `build_router()` and the generated `Hooks::routes()` now return
`Result<RouterService, EdgeError>`. Pass a successfully built manual router to
`App::from_router::<YourApp>(router, platform)` to apply the same configuration
as hook-based assembly. `App::state::<T>()` reads its existing registration during
configuration or from entrypoint code; it does not initialize state again.

See [Sharing app state](/guide/handlers#sharing-app-state) for how handlers
read `state`, and [Owning your own logging](/guide/adapters/fastly#owning-your-own-logging)
for when to set `owns_logging`.

### ManifestLoader

Load the manifest programmatically:

```rust
use edgezero_core::manifest::ManifestLoader;
use std::path::Path;

let manifest = ManifestLoader::from_path(Path::new("edgezero.toml"))?;
let app_name = manifest
    .manifest()
    .app
    .name
    .as_deref()
    .unwrap_or("EdgeZero App");
println!("App name: {}", app_name);
```

## Validation

`ManifestLoader` validates:

- Non-empty string fields when present (names, paths, commands)
- Supported HTTP methods and `body-mode` values
- Well-formed logging levels and adapter logging config

Errors are surfaced at startup or during macro expansion.

## Next Steps

- Learn about [CLI commands](/guide/cli-reference)
- Explore [adapter-specific configuration](/guide/adapters/overview)
