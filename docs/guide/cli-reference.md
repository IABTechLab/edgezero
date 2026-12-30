# CLI Reference

The `edgezero` CLI provides commands for scaffolding, development, building, and deployment.

## Installation

Follow the [Getting Started](/guide/getting-started) guide to install the CLI.

## Commands

### edgezero new

Scaffold a new EdgeZero project:

```bash
edgezero new <name> [options]
```

**Arguments:**

- `<name>` - Project name (used for directory and crate names)

**Options:**

- `--dir <path>` - Directory to create the project in (default: current directory)

**Examples:**

```bash
# Create project with all registered adapters
edgezero new my-app

# Create in a specific directory
edgezero new my-app --dir /path/to/projects
```

**Generated structure:**

```
my-app/
├── Cargo.toml
├── edgezero.toml
├── my-app.toml          # typed app config read by `config validate` / `push` / `diff`
├── crates/
│   ├── my-app-core/
│   ├── my-app-cli/
│   ├── my-app-adapter-fastly/
│   ├── my-app-adapter-cloudflare/
│   ├── my-app-adapter-axum/
│   └── my-app-adapter-spin/
```

The scaffolder includes all adapters registered at CLI build time, plus a
`my-app-cli` crate — your project's own CLI binary built on the `edgezero-cli`
library.

### edgezero demo

Run the bundled `app-demo` example locally on the axum dev server. This is a
**contributor-only** command — it depends on the in-repo `examples/app-demo`
crate and is compiled only under the `demo-example` feature, so it is not part
of an installed `edgezero` binary:

```bash
cargo run -p edgezero-cli --features demo-example -- demo
# Server starts at http://127.0.0.1:8787
```

`edgezero demo` always runs the built-in example — it does not read your
project's `edgezero.toml` or delegate to its adapters. To run **your project's**
axum adapter, use `edgezero serve --adapter axum` (which runs
`[adapters.axum.commands].serve` from `edgezero.toml`). The bundled `demo` command
uses local development startup and rejects `EDGEZERO__STORE_BINDINGS_FILE`. The
standalone `app-demo-adapter-axum` package can opt into bindings like any
[generated Axum app](./native-aws-stores).

> The subcommand is named `demo` — the name `dev` is reserved for a future
> dev-workflow command.

### edgezero build

Build for a specific adapter:

```bash
edgezero build --adapter <name>
```

**Arguments:**

- `--adapter <name>` - Target adapter (`fastly`, `cloudflare`, `spin`, `axum`)
- `--format <text|json>` - output format (default `text`). `json` writes one [JSON envelope](#machine-readable-output) to stdout and moves all other output to stderr. Must come before any passthrough argument.

**Examples:**

```bash
# Build for Fastly
edgezero build --adapter fastly

# Build for Cloudflare
edgezero build --adapter cloudflare

# Build for Spin
edgezero build --adapter spin

# Build native binary
edgezero build --adapter axum
```

The command executes the `build` command from `[adapters.<name>.commands]` in `edgezero.toml`, or falls back to the built-in adapter helper.

Generated and built-in Axum `build` and `serve` commands use
`[adapters.axum.build].features`. Custom Axum commands need their own explicit
Cargo `--features` flags. The CLI warns when it ignores the manifest feature list
for a custom command. See [native AWS stores](./native-aws-stores#build-the-providers-you-use).

Any arguments after `--` are forwarded to the adapter command, except
`--format`, which is rejected there (see [`build`](#results) under Results):

```bash
edgezero build --adapter fastly -- --flag value
```

### edgezero serve

Run the provider-specific local server:

```bash
edgezero serve --adapter <name>
```

**Arguments:**

- `--adapter <name>` - Target adapter (`fastly`, `cloudflare`, `spin`, `axum`)

**Examples:**

```bash
# Run Fastly's Viceroy
edgezero serve --adapter fastly

# Run Wrangler dev server
edgezero serve --adapter cloudflare

# Run Spin dev server
edgezero serve --adapter spin

# Run native Axum server
edgezero serve --adapter axum
```

**Provider behavior:** a scaffolded project's `[adapters.<name>.commands].serve`
wins; these are the built-in fallbacks used when that table is absent.

- **Fastly**: `fastly compute serve` (run from the `fastly.toml` directory).
  Scaffolded manifests declare `fastly compute serve -C <adapter-crate-dir>`.
- **Cloudflare**: `wrangler dev --config <wrangler.toml>`
- **Spin**: `spin up`
- **Axum**: `cargo run --manifest-path <adapter-crate-dir>/Cargo.toml`.
  Scaffolded manifests declare `cargo run -p <adapter-crate>`.

### edgezero deploy

Deploy to production:

```bash
edgezero deploy --adapter <name>
```

**Arguments:**

- `--adapter <name>` - Target adapter (`fastly`, `cloudflare`, `spin`)
- `--format <text|json>` - output format (default `text`). `json` writes one [JSON envelope](#machine-readable-output) to stdout and moves all other output to stderr.
- `--service-id <id>` - Platform service id the deploy targets (Fastly). Passed
  through to the provider; adapters that don't need one ignore it.
- `--application-release <path>` - Extracted application release root. The
  loaded `edgezero.toml` must be inside this root, so set `EDGEZERO_MANIFEST` to
  that member. The Fastly adapter verifies internal member digests, path
  confinement, lifecycle identity, and package metadata. Adapters without an
  immutable-release implementation reject this flag.
- `--staging` - Deploy to a **staged** draft version instead of activating
  production (Fastly staging lifecycle). Non-Fastly adapters reject it. This is the
  same `--staging` verb `healthcheck`/`rollback`/`config push` use.
- `-- <passthrough...>` - Adapter arguments after `--`. A hyphenated token before
  `--` is rejected.

**Examples:**

```bash
# Deploy a verified Fastly application release
EDGEZERO_MANIFEST="$RELEASE_ROOT/edgezero.toml" \
edgezero deploy --adapter fastly \
  --service-id "$FASTLY_SERVICE_ID" \
  --application-release "$RELEASE_ROOT"

# Stage the same release (no production activation)
EDGEZERO_MANIFEST="$RELEASE_ROOT/edgezero.toml" \
edgezero deploy --adapter fastly \
  --service-id "$FASTLY_SERVICE_ID" \
  --application-release "$RELEASE_ROOT" \
  --staging

# Deploy to Cloudflare
edgezero deploy --adapter cloudflare

# Deploy to a Spin runtime
edgezero deploy --adapter spin
```

**Provider behavior:**

- **Fastly**: Claims adapter-managed deployment whenever an application release
  is supplied, `--staging` is selected, or the application declares a Config,
  KV, or Secret Store. Every managed deployment requires the verified release.
  Only a direct, store-free production call without a release retains the
  manifest command for compatibility.
- **Cloudflare**: Runs `wrangler deploy`
- **Spin**: Runs `spin deploy --from <manifest>`, which uses the plugin named by `SPIN_DEPLOY_PLUGIN` (default `cloud`, Fermyon Cloud)

Deployment ownership is resolved through the adapter registry. This is
provider-neutral deployment ownership: the generic CLI has no Fastly branch or
hidden provider flag. Registered adapters can claim a deployment; unregistered
adapters keep their manifest command.

### Managed Fastly argument contract

The managed lifecycle owns service targeting, source version, cloning, package,
credential, and publication decisions. These passthrough flags are reserved and
rejected in detached, attached, or `=` forms where applicable:

```text
--service-id  -s  --service-name  --version  --autoclone  --token  -t
--package/-p
```

The complete allowlist is a single `--comment VALUE` or `--comment=VALUE`, plus
Fastly's non-targeting global booleans `--accept-defaults` / `-d`, `--auto-yes` /
`-y`, `--debug-mode`, `--non-interactive` / `-i`, `--quiet` / `-q`, and
`--verbose` / `-v`. Boolean `=value` forms, duplicates, other options, and
positional arguments fail before provider mutation.

Fastly service IDs follow the same validation in deploy, healthcheck, and
rollback: ASCII letters and digits only. The release verifier checks strict
`release.json` metadata, confined normalized member paths, regular non-symlink
files, exact membership, file digests, and the selected Fastly manifest reference
in `edgezero.toml` before Fastly receives a mutation.

Managed deployment uploads only the recorded package, prepares exact logical
resource links, verifies the links and package, and then stages or activates.
The adapter emits `package-sha256=<SHA256>` for the verified package and
`version=<N>` as soon as a recoverable target draft exists, so a caller can
recover that version when later preparation fails. The `deploy-fastly` action
maps `package-sha256` to its public `package-digest` output.

::: warning
The `axum` adapter doesn't support `deploy` - use standard container/binary deployment instead.
The scaffold emits a placeholder `# configure deployment for Axum` rather than a command.
:::

### edgezero active-version

Resolve and print the currently-active service version as `version=<N>`
(Fastly staging lifecycle). Used to capture a production rollback target
**before** a deploy supersedes it, since Fastly exposes no metadata to
infer it afterward. The `deploy-fastly` recovery snippets in the
[GitHub Actions guide](/guide/deploy-github-actions) invoke it directly.

```bash
edgezero active-version --adapter <name> --service-id <id> [--format <text|json>]
```

**Arguments:**

- `--adapter <name>` — target adapter (required). Fastly implements it; other adapters have no active-version concept.
- `--service-id <id>` — platform service id whose active version to resolve (required).
- `--format <text|json>` — output format (default `text`). `json` writes one [JSON envelope](#machine-readable-output) to stdout and moves all other output to stderr.

Reads the Fastly API token from `FASTLY_API_TOKEN` in the environment. Emits
`version=<N>` on stdout, or an empty `version=` when the service has no active
version yet (a first-ever deploy). Exits non-zero with a one-line diagnostic on
error.

### edgezero healthcheck

Probe a deployed (or staged) version's health, retrying until it responds
or the attempts are exhausted (Fastly staging lifecycle). **Exits non-zero
when the deployment is not provably healthy** — that non-zero exit is what
gates a rollback.

```bash
edgezero healthcheck --adapter <name> --service-id <id> --version <n> --domain <domain> [--path </>] [--staging] [--retry <n>] [--retry-delay <secs>] [--timeout <secs>] [--format <text|json>]
```

**Arguments:**

- `--adapter <name>` — target adapter (required).
- `--service-id <id>` — platform service id to probe (required).
- `--version <n>` — service version to probe (required; thread it from a prior deploy/stage).
- `--domain <domain>` — public domain to probe, e.g. `www.example.com` (required).
- `--path <path>` — URL path to probe; must begin with `/`. Applies to production and staging alike (staging reroutes the same URL to the resolved staging IP). Default: `/`.
- `--staging` — probe the staged version via its resolved staging IP rather than the live production endpoint. The same `--staging` verb `deploy`/`rollback`/`config push` use.
- `--retry <n>` — total number of attempts before declaring the probe unhealthy. Default: `3`.
- `--retry-delay <secs>` — seconds to wait between attempts. Default: `5`.
- `--timeout <secs>` — per-attempt connect/read timeout in seconds. Default: `10`.
- `--format <text|json>` — output format (default `text`). `json` writes one [JSON envelope](#machine-readable-output) to stdout and moves all other output to stderr.

Only a **staging** probe needs `FASTLY_API_TOKEN` (to resolve the staging IP). A
production probe curls the domain; with the token present it also verifies that
`--version` is the active version before and after probing, and without it the
probe degrades to a service-level check that does not confirm which version
answered. Emits `healthy=<bool>`, plus `status-code=<code>` whenever an HTTP status
was received (a transport failure such as DNS or a timeout emits `healthy=false`
alone). Exits `0` only when the probe succeeds.

### edgezero rollback

Roll a service back to a previous version, or deactivate a staged version
(Fastly staging lifecycle).

```bash
edgezero rollback --adapter <name> --service-id <id> --version <n> [--rollback-to <n>] [--staging] [--format <text|json>]
```

**Arguments:**

- `--adapter <name>` — target adapter (required).
- `--service-id <id>` — platform service id to roll back (required).
- `--version <n>` — the current (bad) version to roll back **from** (required; staging deactivates it).
- `--rollback-to <n>` — **production only:** the version to re-activate. Fastly cannot tell a previously-live version from a staged draft, so the target **cannot be inferred** — capture it before the superseding deploy (run [`active-version`](#edgezero-active-version), or use `deploy-fastly`'s `previous-version` output) and pass it here. Required for a production rollback; ignored for staging.
- `--staging` — deactivate the staged version instead of activating `--rollback-to`.
- `--format <text|json>` — output format (default `text`). `json` writes one [JSON envelope](#machine-readable-output) to stdout and moves all other output to stderr.

Reads the Fastly API token from `FASTLY_API_TOKEN` in the environment. A
production rollback emits `rolled-back-to=<N>` (the version it activated). Exits
non-zero with a one-line diagnostic on error.

### edgezero config validate

`config validate` checks every adapter declared in the manifest and compiled
into this CLI. With `--strict`, it checks that adapter set's capability limits.
Spin secret-reference validation reports fields and rules without printing values.

Validate `edgezero.toml` together with the typed `<name>.toml` app
config (see [Application config](/guide/configuration#application-config)).

```bash
edgezero config validate [--manifest <path>] [--app-config <path>] [--strict] [--no-env] [--format <text|json>]
```

**Arguments:**

- `--manifest <path>` — manifest path (default: `edgezero.toml`).
- `--app-config <path>` — typed application configuration payload, supported by all four adapters (default: `<app_name>.toml` next to the manifest).
- `--strict` — additionally check capability-aware completeness for the declared adapter set (spec §6.6) and well-formed Rust handler paths.
- `--no-env` — skip the `<APP_NAME>__…__<KEY>` env-var overlay when loading the app config. By default the validator reads the overlay so it sees the same values the runtime would.
- `--format <text|json>` — output format (default `text`). `json` writes one [JSON envelope](#machine-readable-output) to stdout and moves all other output to stderr.

**Two flavours:**

- The default `edgezero` binary runs the **raw** validator — manifest + app-config TOML/schema + the two Spin checks that don't need the typed struct (key syntax, component discovery).
- A downstream CLI built on `edgezero-cli` that owns its app-config struct (e.g. `app-demo-cli`) runs the **typed** validator: everything the raw flow does, plus the typed deserialise, `validator` rules, the `#[secret]` / `#[secret(store_ref)]` checks, and the Spin config / secret namespace collision check.

The app that owns a downstream CLI can add its own checks to the typed validate, push, and diff commands. See [Application validation hooks](/guide/configuration#application-validation-hooks).

**Examples:**

```bash
# Raw flow on the default binary — manifest + Spin key syntax.
edgezero config validate

# Strict mode on a downstream CLI — typed deserialise + secrets +
# capability completeness for the declared adapter set.
app-demo-cli config validate --strict
```

#### Validate explicit native bindings

```bash
edgezero config validate --adapter axum --store-bindings /absolute/path/to/native-stores.toml
```

This separate mode checks the absolute bindings file against the selected manifest.
It verifies the schema, declared store IDs, limits, and that at most one secret ID
would use the implicit local environment namespace. It does not read typed app config,
`EDGEZERO__STORE_BINDINGS_FILE`, environment overlays, or credentials. It makes no provider
requests and does not run Cargo. Provider availability is unknown until startup checks the
compiled binary. Both `--adapter axum` and `--store-bindings` are required. This mode rejects
`--app-config`, `--strict`, and `--no-env`. Without a bindings file, ordinary validation
keeps its existing checks.

**Exit codes:** `0` on success, non-zero with a one-line diagnostic on the first failure (the loader / validator returns early at the first mismatch).

### edgezero config push

Push the resolved `<name>.toml` app-config into the target adapter's
config store (spec §13). Same dispatch shape as the other commands:
each adapter crate owns its own implementation, the CLI is a thin
delegate.

The flags below belong to your app's typed CLI (`<your-app>-cli`). On the
bundled `edgezero` binary `config push` is a hidden stub that absorbs any
flags and exits `2` with a pointer to the typed CLI — it cannot push (see
**Two flavours** below).

```bash
<your-app>-cli config push --adapter <name> [--manifest <path>] [--app-config <path>] [--store <id>] [--key <key>] [--staging] [--no-env] [--local] [--runtime-config <path>] [--store-bindings <absolute-path>] [--no-diff] [--yes] [--dry-run]
```

**Arguments:**

- `--adapter <name>` — target adapter (`axum`, `cloudflare`, `fastly`, `spin`),
  matched case-insensitively. Adapter-specific checks run only for `<name>`:
  app-config key syntax, adapter-manifest validation, merged store-id
  collisions, `#[secret]` reference rules, and the `--strict` capability checks
  (push always runs in strict mode). Shared schema, secret-presence and strict handler-path checks still apply. A
  passing push does not prove portability; run `config validate --strict` in CI
  for that.
- `--manifest <path>` — manifest path (default: `edgezero.toml`).
- `--app-config <path>` — typed application configuration payload, supported by all four adapters (default: `<app_name>.toml` next to the manifest).
- `--store <id>` — logical config-store id to push to. Defaults to `[stores.config].default` (or the only declared id when `[stores.config].ids` has length 1).
- `--store-bindings <absolute-path>` is an Axum-only guard on typed push. If the
  selected ID is bound to AWS by this file, push stops before reading back, diffing,
  prompting, or writing. The CLI never consults the ambient `EDGEZERO__STORE_BINDINGS_FILE`
  for push. With or without the guard, Axum push only writes a local config snapshot.
- `--key <key>` — override the config-store key the blob is written under (spec §5.4). Fastly accepts only the logical store ID for every target.
- `--staging` — target the staging publication flow. It does not change the
  config entry key. The selected environment's `__NAME` chooses the physical
  store, so production and staging may share or isolate config. The flag remains
  mutually exclusive with `--key`; other adapters retain explicit key selection (see
  [the blob migration guide](./blob-app-config-migration.md#per-environment-key-override)).
- `--no-env` — skip the `<APP_NAME>__…__<KEY>` env-var overlay when loading the app config. By default the loader reads the overlay so the push sends the same values the runtime would.
- `--local` — push into the adapter's local-emulator state instead of the live platform. Fastly edits `[local_server.config_stores]` in `fastly.toml` (Viceroy reads it on startup); Cloudflare runs `wrangler kv bulk put --local` so writes land in `.wrangler/state`; Spin forces SQLite-direct against `<spin.toml dir>/.spin/sqlite_key_value.db` even when the manifest's deploy command targets Fermyon Cloud (the runtime-config `[key_value_store.<label>].type` is also ignored for SQLite path resolution); Axum is local-only already so it's a no-op there.
- `--runtime-config <path>` — Spin only. Selects Spin's host-side key-value backend settings; it is not application configuration to publish. Other adapters reject this option before runtime-file access or provider activity. Spin reads `[key_value_store.<label>]` stanzas to dispatch per-backend (`type = "spin"` → SQLite-direct, `redis` / `azure_cosmos` / other → error pointing at the native backend CLI). Default: `runtime-config.toml` next to the adapter manifest. Ignored by the Fermyon Cloud branch — cloud pushes consult only `spin.toml`'s `[application].name`.
- `--no-diff` — skip the inline diff render of local-vs-remote before writing. By default the push reads back the current remote blob and shows what would change.
- `--yes` / `-y` — skip the confirmation prompt and write unconditionally (for non-interactive/CI use). Without it, an interactive push prompts before overwriting a differing remote blob — but with **no TTY** (a CI runner, a piped shell) there is no prompt to answer, so a push **without `--yes` fails closed** with `non-interactive run requires --yes`. Always pass `--yes` when invoking `config push` yourself in CI. The `config-push-fastly` action appends `--yes --no-diff` for you, so a push run through the action needs neither flag.
- `--dry-run` — print the would-be operations without performing them. It makes **no WRITE and no delete** — but it is NOT fully offline: because dry-run's contract is to show the diff, it does a **read-only** remote read-back (a shell-out on Fastly/Cloudflare). That read is **one logical read** but may be **several provider calls** for a chunked Fastly value (describe the root pointer, then describe each referenced chunk to reassemble it). It errors against **Spin Cloud** (whose read-back is unsupported); use `--local` for the on-disk SQLite write, or drop `--dry-run` and write unconditionally with `--yes`.

**Two flavours (same split as `config validate`):**

- The default `edgezero` binary **does not push** — `config push` on the bundled binary is a hidden stub that absorbs whatever flags you pass and exits `2` with a pointer to the typed downstream CLI. The blob app-config model needs the app's typed `AppConfig<C>` (for validation and canonical serialisation), which the bundled binary doesn't embed.
- A downstream CLI built on `edgezero-cli` that owns its app-config struct (e.g. `app-demo-cli`) runs the **typed** push: strict pre-flight validation (`validator::Validate`, secret presence, store-ref membership, adapter checks), then serialises the struct into a single [`BlobEnvelope`](./blob-app-config-migration.md) — one JSON `{ version, generated_at, sha256, data }` value written under one config-store key. `data` carries **every field VERBATIM, including `#[secret]` / `#[secret(store_ref)]` fields**: their value at rest is the operator-supplied key NAME (e.g. `"demo_api_token"`), which the runtime `AppConfig<C>` extractor swaps for the resolved secret at request time. Nothing is flattened or stripped, and the blob never contains resolved secret bytes.

**Per-adapter behaviour:** every adapter writes the **single blob envelope** as one `(key, envelope_json)` config-store entry — with one exception: on Fastly, an oversized envelope is split into multiple content-addressed chunk entries plus a root pointer, all under the one logical key. Fastly's documented per-entry cap is 8,000 **characters**; EdgeZero splits at 8,000 **bytes**, a deliberately conservative v1 threshold (bytes are always ≥ characters, so it never over-stores) that is fixed so previously stored values stay readable.

Reclaiming the superseded chunks differs by target: a **`--local`** re-push prunes the prior generation as part of the same file rewrite, whereas a **cloud** push only ever writes — it never deletes. Cloud orphans are reclaimed by running [`config gc`](#edgezero-config-gc) explicitly.

The store-resolution and shell mechanics below are unchanged; see [the blob migration guide](./blob-app-config-migration.md#per-adapter-mechanics) for the authoritative per-adapter blob details, including Fastly's oversized-envelope chunking.

| `--adapter`  | Behaviour                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| ------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `axum`       | Writes the envelope JSON to `.edgezero/local-config-<id>.json` (the file `AxumConfigStore` reads back). Creates `.edgezero/` on first use. No shell-out.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `cloudflare` | Reads the namespace id from `wrangler.toml` (matched by `binding = <platform-name>`, where `<platform-name>` resolves from `EDGEZERO__STORES__CONFIG__<ID>__NAME` or falls back to the logical `<id>`), writes the single-entry bulk file (`[{"key": "<key>", "value": "<envelope_json>"}]`), and runs `wrangler kv bulk put <tempfile> --namespace-id=<id>` (`--remote` live, `--binding <platform-name> --local` against `.wrangler/state`). Errors with "did you run `provision`?" if the binding is absent.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `fastly`     | Resolves the platform config-store id on demand via `fastly config-store list --json` (matched by `name = <platform-name>`, where `<platform-name>` resolves from `EDGEZERO__STORES__CONFIG__<ID>__NAME` or falls back to the logical `<id>`), then upserts the envelope with `fastly config-store-entry update --store-id=<id> --key=<key> --upsert --stdin`. `--upsert` makes re-runs idempotent. Errors with "did you run `provision`?" if the store name isn't found. Oversized envelopes are auto-chunked (see [the blob migration guide](./blob-app-config-migration.md#fastly)).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `spin`       | Reads `runtime-config.toml` (default: next to `spin.toml`, override with `--runtime-config <path>`) to dispatch per-backend. **`--local` forces SQLite-direct** writes into `<spin.toml dir>/.spin/sqlite_key_value.db` (Spin's local KV file) regardless of manifest deploy config; non-`default` labels still require a `[key_value_store.<label>]` stanza or the dispatcher refuses to write a file Spin can't read. Otherwise, if `[adapters.spin.adapter].cloud = true` (the SOLE Fermyon Cloud selector — no deploy-command heuristic), push writes the single envelope entry via `spin cloud key-value set --app <APP> --label <LABEL> <KEY>=<envelope_json>`. `<APP>` from `[application].name` in spin.toml; `<LABEL>` is the env-resolved platform label that must be pre-linked to a cloud KV store (`spin cloud link key-value`); auth via `spin cloud login`. Otherwise dispatches on `runtime-config.toml`'s `[key_value_store.<label>].type`: `type = "spin"` → SQLite-direct (still requires the stanza for non-`default` labels); `type = "redis"` / `azure_cosmos` / unknown → error pointing at the backend's native CLI. SQLite writer uses Spin's vendored `spin_key_value(store, key, value)` schema (drift-tested at build time). |

**Examples:**

```bash
# The bundled binary cannot push — this errors with a pointer to the
# downstream CLI (the blob model needs the typed AppConfig<C>).
edgezero config push --adapter axum

# Typed push from a downstream CLI — runs strict validation, then writes
# one blob envelope (every field verbatim, incl. #[secret] key names).
app-demo-cli config push --adapter axum --dry-run
```

**Exit codes:** `0` on success, non-zero with a one-line diagnostic on the first failure.
A successful non-dry-run push also emits `pushed-key=<key>` and
`pushed-store=<logical-store-id>` for wrappers to capture.

### edgezero config diff

Show what `config push` _would_ change: builds the local blob envelope
from your typed `<name>.toml` and compares it against the remote (or
local-emulator) config-store entry, without writing anything. Like
`config push`, this is **typed-only** — the bundled `edgezero` binary
errors with a pointer to the downstream CLI, since the diff needs the
app's typed `AppConfig<C>`.

Like `config push`, the flags below belong to your app's typed CLI
(`<your-app>-cli`); on the bundled `edgezero` binary `config diff` is a hidden
stub that absorbs its flags and exits `2` with a pointer to the typed CLI.

```bash
<your-app>-cli config diff --adapter <name> [--manifest <path>] [--app-config <path>] [--store <id>] [--key <key>] [--staging] [--no-env] [--local] [--runtime-config <path>] [--format <fmt>] [--exit-code]
```

**Arguments:**

- `--adapter <name>` — target adapter (`axum`, `cloudflare`, `fastly`, `spin`),
  matched case-insensitively. Adapter-specific checks run only for `<name>`:
  app-config key syntax, adapter-manifest validation, merged store-id
  collisions, and `#[secret]` reference rules. Shared schema and secret-presence
  checks still apply. `diff` runs no `--strict` capability checks; a clean diff
  does not prove portability. Run `config validate --strict` in CI for that.
- `--manifest <path>` — manifest path (default: `edgezero.toml`).
- `--app-config <path>` — typed application configuration payload, supported by all four adapters (default: `<app_name>.toml` next to the manifest).
- `--store <id>` — logical config-store id to diff against. Defaults to `[stores.config].default` (or the only declared id when `[stores.config].ids` has length 1).
- `--key <key>` — override the config-store key to diff against (spec §5.4). Defaults to the logical store id; matches `config push --key`.
- `--staging` — diff against the physical Config Store selected by the staging
  environment. The entry key remains the logical store ID, matching
  `config push --staging`, and the flag remains mutually exclusive with `--key`.
- `--no-env` — skip the `<APP_NAME>__…__<KEY>` env-var overlay when loading the app config.
- `--local` — diff against the adapter's local-emulator state instead of the live platform (same resolution as `config push --local`).
- `--runtime-config <path>` — Spin only. Selects host-side key-value backend settings, not the app-config payload (same semantics as `config push`). Other adapters reject this option before runtime-file access or provider activity.
- `--format <fmt>` — output format: `unified` (default, POSIX unified-diff text), `json` (`{ local_sha256, remote_sha256, added, removed, changed }`), or `structured` (key/old/new triples).
- `--exit-code` — exit `1` when the local and remote blobs differ, for CI gating (like `git diff --exit-code`). Without it, a completed diff exits `0` whether or not there are changes. Either way, if the adapter cannot read back the remote (an **`Unsupported`** outcome — e.g. Spin Cloud), the diff is structurally impossible and exits `2` regardless of `--exit-code`.

**Examples:**

```bash
# Human-readable diff of local app-config vs the live remote blob.
app-demo-cli config diff --adapter fastly

# CI gate: fail the job if the deployed config is stale.
app-demo-cli config diff --adapter fastly --exit-code --format json
```

**Exit codes:** `0` on success (or when there are no changes); with `--exit-code`, `0` when local and remote match and `1` when they differ. An `Unsupported` outcome (the adapter cannot read back the remote, e.g. Spin Cloud) exits `2` regardless of `--exit-code`. Errors return non-zero (≥ 2) with a one-line diagnostic.

### edgezero config gc

Reclaim orphaned **chunk entries** from a config store. Only Fastly needs
this: its Config Store caps a value at 8 000 characters, so an oversized
app-config envelope is split into content-addressed chunks plus a root
pointer. Because the chunk keys are content-addressed, changing the config
produces an entirely new set — and a cloud `config push` **deletes
nothing**, so the previous generation is left orphaned (inert, but it
accumulates). `config gc` is how you reclaim it.

Unlike `push`/`validate`/`diff`, `config gc` is **untyped**: it inspects the
store's physical entries, not your `AppConfig<C>`. The bundled `edgezero`
binary can run it.

Local (`fastly.toml`) pushes prune their own prior chunks eagerly and never
need `gc`.

```bash
edgezero config gc --adapter fastly [--manifest <path>] [--store <id>] [--older-than <dur>] [--no-env] [--dry-run] [--yes] [--format <text|json>]
```

**Arguments:**

- `--adapter <name>` — target adapter. Only `fastly` implements reclamation; others error.
- `--manifest <path>` — manifest path (default: `edgezero.toml`).
- `--store <id>` — logical config-store id to reclaim. Defaults to `[stores.config].default` (or the only declared id when `[stores.config].ids` has length 1).
- `--older-than <dur>` — **your safety assertion** (see below). Accepts `7d`, `24h`, `90m`, `30s`, or a bare number of seconds.
- `--no-env` — ignore `EDGEZERO__STORES__CONFIG__<ID>__NAME`, so the logical store id `<ID>` is used as the physical store name. This is **not** the app-config overlay that `validate`/`push`/`diff` mean by `--no-env` — `gc` never loads your typed app config. Because that variable is normally what maps a logical id onto the real store, `--no-env` **changes which store is swept**, and this command deletes. Check the store id `gc` reports before passing `--yes`.
- `--dry-run` — preview only: name every key and age it would delete, and delete nothing. This is already the **default** (a run without `--yes` never deletes); the flag just states that intent explicitly to double-check a sweep. It **conflicts with `--yes`** — a single run cannot both preview and delete.
- `--yes` — actually delete. **Without it, `config gc` is a dry run** that names every key and age it would delete and deletes nothing.
- `--format <text|json>` — output format (default `text`). `json` writes one [JSON envelope](#machine-readable-output) to stdout and moves all other output to stderr.

**`--older-than` is an assertion only you can make, and it covers the whole
store.** Fastly's config store is eventually consistent and offers no
compare-and-swap, so nothing in the API records _when a pointer stopped being
served by every POP_ — which is the one fact needed to delete a chunk safely.
You know it.

`config gc` sweeps **every root in the selected physical store**, so
`--older-than <dur>` asserts: _"no root in this store changed within this
window, and no writer is targeting it."_ Not merely the one config you have in
mind — a sibling root you re-pushed minutes ago is enough to make a wide window
unsafe. So:

- it is **required** for `--yes`, and **`--older-than 0` is rejected** there — a zero window asserts nothing;
- pick a window that is **at least Fastly's propagation time** (so POPs have stopped serving the superseded pointer) and **no longer than the time since _any_ root in this store last changed** (so it's a window you actually observed);
- **do not run `config gc` alongside a `config push`** to the same store;
- dry-run first on a store with many roots — it lists every orphan with its age.

`config gc` fails closed: an unreadable, paginated, or duplicate-keyed
listing; a root it cannot classify; a pointer whose chunk list is internally
inconsistent or that does not reconstruct the envelope it claims; an unreadable
timestamp; or a live pointer referencing a key absent from the listing — all
abort with **nothing deleted**. It never deletes a chunk a live pointer
references, however old, and never deletes a root.

It also **only deletes entries that are byte-identical to what `config push`
itself would have written** for the bytes they contain — same split boundaries,
same content-addressed keys, same count. Anything else in the chunk namespace
(plain text, another tool's data, a half-written generation) is **left untouched
and reported**, not deleted and not fatal — one foreign entry does not block
reclaiming the rest of the store. Note this is a format check, not a proof of
authorship: another writer that reproduced `config push`'s exact output under the
`.__edgezero_chunks.` namespace would be indistinguishable, and would be
reclaimed. Do not store unrelated data under that reserved namespace.

```bash
# Dry run FIRST — previews every orphan and its age, deletes nothing.
edgezero config gc --adapter fastly

# Reclaim generations superseded more than 7 days ago.
edgezero config gc --adapter fastly --older-than 7d --yes
```

**Exit codes:** `0` on success. Non-zero on any fail-closed refusal (nothing
deleted) and non-zero if any delete failed, so automation detects a partial pass.

Deletion works one generation at a time and **stops a generation at its first
failure**. A failed remote delete has an _unknown_ outcome — Fastly may commit
it before returning an error — so `gc` does not promise a clean retry. A failure
with no confirmed prior sibling delete leaves the generation **uncertain**: a
re-run may reclaim it if it is still whole, or report it as an unprovable
fragment if the delete did commit. A failure _part-way_ through a generation (a
sibling already confirmed deleted) strands the survivors: they are an incomplete
generation `gc` can no longer verify, so **re-running will not reclaim them**. In
both cases the command names the affected keys and prints the
`fastly config-store-entry delete` commands (shell-escaped) to remove them by
hand. They are inert in the meantime: no pointer references them.

### edgezero provision

Create the platform resources backing the `[stores.<kind>].ids` the
manifest declares — KV namespaces, config stores, secret stores
(spec §12). Same dispatch shape as the other commands: each adapter
crate owns its own implementation, the CLI is a thin delegate.

```bash
edgezero provision --adapter <name> [--manifest <path>] [--local] [--dry-run] [--format <text|json>]
```

**Arguments:**

- `--adapter <name>` — target adapter (`axum`, `cloudflare`, `fastly`, `spin`). Case-insensitive.
- `--manifest <path>` — manifest path (default: `edgezero.toml`).
- `--local` — synthesise/refresh the adapter's local manifest
  (Axum `axum.toml`, Cloudflare `wrangler.toml`, Fastly `fastly.toml`,
  Spin `spin.toml` + `runtime-config.toml`) plus its companion `.env` /
  `.dev.vars` / `.edgezero/.env` files, merging per-store bindings
  from `edgezero.toml`. **No cloud shell-outs.** Safe to re-run:
  bindings are upserted, existing operator edits are preserved.
  `edgezero new` runs this for every selected adapter as part of
  scaffolding, so fresh clones only need `provision --local` (not
  the cloud-touching form) to get back to a runnable local state.
- `--dry-run` — print what each adapter _would_ do without
  performing it. Combines with `--local`: `provision --local
--dry-run` stages every write into a tempdir and prints a diff
  report; the worktree stays byte-identical. No file writes, no
  shell-outs. Adapter-declared sensitive TOML previews redact scalar values
  and omit comments; env-file previews redact assignment values. Changes hidden
  by redaction still produce a change notice.
- `--format <text|json>` — output format (default `text`). `json` writes one [JSON envelope](#machine-readable-output) to stdout and moves all other output to stderr, including the `--local --dry-run` preview report.

All adapter manifests (`axum.toml`, `wrangler.toml`, `fastly.toml`,
`spin.toml`, `runtime-config.toml`) are gitignored, so teammates
regenerate them via `<app>-cli provision --adapter <name> --local`
after cloning. The scaffold-time provision loop writes each on
`edgezero new`, and the single source of truth for each generated
file is the adapter's `synthesise_baseline_manifest` (no scaffold
`.hbs` template for the manifest itself).

**Per-adapter behaviour (cloud form — no `--local`):**

| `--adapter`  | Behaviour                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| ------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `axum`       | Local-only — prints one note per declared store id and exits 0 (KV persists in `.edgezero/kv-<slug>-<hash>.redb`; config in `.edgezero/local-config-<id>.json`; secrets read env vars).                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `cloudflare` | For application KV, upserts one SQLite Durable Object binding and migration. For each config id: shells out to `wrangler kv namespace create <platform-name>` (where `<platform-name>` resolves from `EDGEZERO__STORES__<KIND>__<ID>__NAME` or falls back to the logical `<id>`), parses the namespace id from stdout, appends `[[kv_namespaces]] binding = "<platform-name>", id = "<extracted>"` to `wrangler.toml` (idempotent on the binding name; preserves existing entries and comments). Secrets are runtime-managed via `wrangler secret put` — no-op.                                                                    |
| `fastly`     | Creates the selected physical KV / Config / Secret Store. When physical and logical names match, it appends `[setup.<kind>_stores.<logical-id>]`. A different physical name requires an existing service because Fastly setup cannot express a physical-to-logical mapping; provision then leaves `fastly.toml` unchanged and prints the audited `service resource-link create` command with the physical resource id and logical alias. Provision writes no local-server data; `config push --local` writes local Config Store data. Managed deploy resolves physical stores and reconciles logical resource links automatically. |
| `spin`       | Pure `spin.toml` editing — no shell-out (Spin KV stores are runtime-resolved). For each declared KV id AND each declared `[stores.config]` id (both KV-backed at runtime), appends the platform-resolved label to the resolved `[component.<component>].key_value_stores = [...]` array (idempotent on the label). Secret variables are still manual: `[stores.secrets]` ids get a `nothing to do here` status line and the operator declares `[variables].<name> = { required = true, secret = true }` + the per-component binding by hand.                                                                                       |

**`--local` per-adapter behaviour:**

`provision --local` has TWO layers, and this table splits them so
operators know which entry point emits which side effects:

- **Base (bundled `edgezero provision --local`)** synthesises
  adapter manifests when missing, merges per-store bindings, and
  writes the runtime env-label lines (`EDGEZERO__STORES__<KIND>__<ID>__NAME`
  values) that the runtime needs to resolve stores. It does NOT
  emit `#[secret]` / `[variables]` / `SPIN_VARIABLE_*` placeholders
  — the bundled binary has no downstream typed app-config to walk.
- **Typed (downstream `<app>-cli provision --local`, which routes
  through `run_provision_typed::<AppConfig>`)** runs base first,
  then additionally emits per-secret placeholder lines derived
  from your typed `AppConfig`'s `#[secret]` / `#[secret(store_ref)]`
  fields. The generated CLI dispatches this because it owns the
  concrete `AppConfig` type; the bundled `edgezero` binary
  intentionally does not.

| `--adapter`  | Base `provision --local`                                                                                                                                                                                                                                                          | Typed additions (via `<app>-cli`)                                                                                                                                                      |
| ------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `axum`       | Synthesises `axum.toml` if missing (`crate` / `crate_dir` / `host` / `port` defaults) and writes `.edgezero/.env` with the `__NAME` env-label lines per declared store id so `run_serve` can source them. Merge path is a no-op on existing `axum.toml` (operator edits survive). | Appends `EDGEZERO__SECRETS__<KEY_UPPER>=` placeholder lines to `.edgezero/.env` — one per `#[secret]` field on `AppConfig`.                                                            |
| `cloudflare` | Synthesises `wrangler.toml` if missing and adds one SQLite Durable Object binding and migration for application KV and one `[[kv_namespaces]]` binding per config ID.                                                                                                             | Writes `.dev.vars` with `<key_value>=""` placeholders — one per `#[secret]` field (the file `wrangler dev` reads for secret variables).                                                |
| `fastly`     | Synthesises `fastly.toml` if missing and merges `[local_server.kv_stores.*]` + `[local_server.config_stores.*]` tables per declared id (Viceroy state — `[setup.*]` belongs to cloud provision).                                                                                  | Appends `[[local_server.secret_stores.<store_id>]]` entries — one per `#[secret]` field — so Viceroy resolves them locally.                                                            |
| `spin`       | Synthesises `spin.toml` + `runtime-config.toml` if missing and merges `key_value_stores` labels into the resolved `[component.<id>]`.                                                                                                                                             | Appends lowercased `[variables]` + `[component.<id>.variables]` entries in `spin.toml` and `SPIN_VARIABLE_<NAME>` placeholder lines in `<spin_crate>/.env`. Operator edits stay local. |

**`--dry-run`** works with either form: without `--local` it does
not invoke any native CLI and does not edit the adapter manifest;
with `--local` every write is staged into a tempdir and a diff
report is printed instead of applied. The worktree stays
byte-identical either way.

The `cloudflare` flow requires `wrangler` on `PATH` and
`[adapters.cloudflare.adapter].manifest` pointing at the project's
`wrangler.toml`. Re-running after a successful provision is safe:
existing `binding`s are detected and skipped.

The `fastly` flow requires `fastly` on `PATH` and
`[adapters.fastly.adapter].manifest` pointing at the project's
`fastly.toml`. Re-running a default logical/physical mapping is safe: provision
skips an id whose `[setup.<kind>_stores.<id>]` block already exists. A selected
physical name that differs from the logical id requires `service_id` in
`fastly.toml` or `FASTLY_SERVICE_ID`; without a selected service, provision fails
before creating anything. With a service, Fastly's idempotent store create is
followed by a manual resource-link instruction because `[setup]` cannot represent
the mapping. Managed deploy resolves the same selection and reconciles the link
under the stable logical alias on an unreachable draft. Production and staging
therefore choose store names without baking them into the Wasm package.

The `spin` flow needs no native CLI but does require
`[adapters.spin.adapter].manifest` pointing at the project's
`spin.toml`. If `spin.toml` declares more than one `[component.*]`,
`[adapters.spin.adapter].component = "<id>"` selects which one
receives the KV labels (single-component manifests resolve
implicitly).

### edgezero auth

Sign in, sign out, or check session against the adapter's native
auth surface. `EdgeZero` stores no credentials of its own — `auth`
delegates to the adapter, which decides whether to shell out to the
platform CLI, hit an HTTP API, or no-op (spec §11).

```bash
edgezero auth login  --adapter <name>
edgezero auth logout --adapter <name>
edgezero auth status --adapter <name> [--format <text|json>]
```

`auth status` accepts `--format <text|json>` (default `text`); `json` writes
one [JSON envelope](#machine-readable-output) to stdout. `login` and `logout`
have no machine-readable mode.

Dispatch follows the same path as `build` / `deploy` / `serve`:
the CLI looks up `[adapters.<name>.commands].auth-login` (or
`auth-logout` / `auth-status`) in `edgezero.toml` first; if absent,
it delegates to the adapter crate's built-in implementation.

**Adapter built-ins:**

| `--adapter`  | `login`                 | `logout`                | `status`                 |
| ------------ | ----------------------- | ----------------------- | ------------------------ |
| `axum`       | no-op (no remote auth)  | no-op                   | no-op                    |
| `cloudflare` | `wrangler login`        | `wrangler logout`       | `wrangler whoami --json` |
| `fastly`     | `fastly profile create` | `fastly profile delete` | `fastly profile list`    |
| `spin`       | `spin cloud login`      | `spin cloud logout`     | `spin cloud info`        |

**Per-project override** — pin to a script or a different binary in
`edgezero.toml` (same precedence as `build` / `deploy` / `serve`
overrides):

```toml
[adapters.cloudflare.commands]
auth-login  = "./scripts/cf-login.sh"
auth-status = "wrangler whoami --json"
```

The native CLI must be on `PATH`; a missing binary surfaces with an
install hint. A non-zero exit propagates with its stderr verbatim, except for
Cloudflare's built-in `auth status`, which captures `wrangler whoami --json`
(see [Machine-readable output](#machine-readable-output)).

::: tip Axum is local-only
`auth --adapter axum` is intentionally a no-op — the native dev
server reads secrets from process env vars (`EDGEZERO__SECRETS__<KEY>`),
not from a remote auth provider.
:::

## Machine-readable output

Nine commands accept `--format json` so that scripts and CI can gate on
structured results instead of parsing log lines: `active-version`,
`auth status`, `build`, `config gc`, `config validate`, `deploy`,
`healthcheck`, `provision`, and `rollback`. `--format text` is the default and
leaves each command's output exactly as it was, with two exceptions: `build`
rejects a `--format` among its passthrough arguments, and Cloudflare's built-in
`auth status` changed as described under `auth status` below.

```bash
edgezero healthcheck --adapter fastly --service-id "$SID" --version 7 \
  --domain www.example.com --format json | jq -e '.ok'
```

`config diff` keeps its own `--format <unified|json|structured>` and its own
JSON shape (`{ local_sha256, remote_sha256, added, removed, changed }`). It is
not wrapped in the envelope described here.

### Streams

With `--format json`:

- **stdout** holds exactly one JSON document, the envelope. It is
  pretty-printed, ends with a newline, and is written once when the command
  finishes.
- **stderr** gets everything else: the human-readable output the command
  prints in `text` mode (including `key=value` lines such as `version=<N>`),
  progress and warnings, the output of child processes (`cargo`, `fastly`,
  `wrangler`, `spin`, and manifest `[adapters.<name>.commands]`), and the final
  error line.

An **empty stdout** with a non-zero exit means no envelope was produced. That
happens on command-line usage errors (clap reports them before `--format` is
read), on the bundled binary's `config push` / `config diff` stubs, on a
`build` that rejects a `--format` among its passthrough arguments (a non-zero
exit, see [`build`](#results)), and on a crash. Treat it as a failure.

`--help` is handled by clap before `--format` is read: it prints clap's text to
stdout and exits `0`, with no envelope.

With stdout closed (`>&-`), writes to it are silently dropped, so a command
that succeeds still exits `0` with no envelope. Keep stdout open when you
need the result.

The routing relies on the EdgeZero logger (`edgezero_cli::init_cli_logger()`).
A downstream CLI that installs a different logger, such as `simple_logger`,
which writes every level to stdout, will put log lines on stdout and break the
one-document rule.

### The envelope

```json
{
  "command": "healthcheck",
  "error": null,
  "ok": true,
  "result": { "adapter": "fastly", "healthy": true, "status_code": 200 },
  "schema_version": 1
}
```

The `result` above is shortened; the full shape of each command's result is
listed under [Results](#results).

| Key              | Type           | Meaning                                                                                                                                                                                                                                                                                                                                      |
| ---------------- | -------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `schema_version` | integer        | Version of the JSON surface. Currently `1`.                                                                                                                                                                                                                                                                                                  |
| `command`        | string         | The command, spelled as typed: `active-version`, `auth status`, `build`, `config gc`, `config validate`, `deploy`, `healthcheck`, `provision`, `rollback`.                                                                                                                                                                                   |
| `ok`             | boolean        | `true` exactly when the process exits `0`.                                                                                                                                                                                                                                                                                                   |
| `result`         | object or null | Never null when `ok` is `true`. When `ok` is `false` it holds the partial result if the command still measured something (an unhealthy healthcheck, a partly failed `config gc`, an unauthenticated `auth status`, a `deploy` that failed after a version existed, a `provision` that failed after some steps ran), and is `null` otherwise. |
| `error`          | object or null | `null` exactly when `ok` is `true`; otherwise `{ "message": string }`, the same message printed to stderr.                                                                                                                                                                                                                                   |

Every key listed for a result is always present: an unknown value is `null`,
never a missing key, and an empty list is `[]`. Durations are whole seconds in
keys ending `_secs`. Enum-like values are lowercase `snake_case` strings. Key
order is not part of the contract.

**Exit codes** are the same in both formats: `0` on success, and non-zero on
failure (`1` for the bundled `edgezero` binary, `2` for a CLI generated from the
template). Branch on `ok` rather than on the specific non-zero code. In a
generated CLI, `2` also means a usage error or an unsupported `config diff`;
only the envelope tells them apart, and an empty stdout means there is none.
In the bundled binary, a `1` with an empty stdout usually means a `build` that
rejected a late `--format`.

### Compatibility

`schema_version` covers the envelope and every command's result.

- **Not breaking, no version bump:** adding a key, adding `error.code`, making
  a nullable key always non-null, adding a value to a string enum.
- **Breaking, version bump:** removing or renaming a key, changing a key's type
  or meaning, making a non-null key nullable, removing a value from a string
  enum, or changing what `ok` / `result` mean.

Consumers should ignore unknown keys, handle unknown enum values, and check
`schema_version`.

### Results

Each table lists every key of a command's `result`. **Nullable** says whether
the key can be `null` under schema version `1`; a key marked "no" never is.
Every result except `config validate`'s also has a non-null `adapter` string.

**`active-version`**

| Key          | Type    | Nullable | Meaning                                             |
| ------------ | ------- | -------- | --------------------------------------------------- |
| `service_id` | string  | no       | The service queried.                                |
| `version`    | integer | yes      | The active version; `null` when none is active yet. |

**`auth status`**

| Key     | Type   | Nullable | Meaning                                                         |
| ------- | ------ | -------- | --------------------------------------------------------------- |
| `state` | string | no       | `authenticated`, `unauthenticated`, or `not_applicable` (axum). |

For Cloudflare, `state` is the `loggedIn` field of `wrangler whoami --json`;
output without that field (for example from a Wrangler too old for `--json`),
and `loggedIn: true` from a `wrangler` that exited non-zero, give
`result: null`. This changes the text mode of the built-in probe too:

- `auth status` exits non-zero (`1` for the bundled binary, `2` for a
  generated CLI) when logged out, even though plain `wrangler whoami` exits `0`
  there. Output without `loggedIn` also exits non-zero.
- wrangler's output is captured, not echoed. A logged-in run prints
  `[edgezero] wrangler is logged in as <email>` when wrangler reports an
  `email`, and prints nothing otherwise (for example with API-token auth).
- A logged-out result's error is a fixed message telling you to run
  `wrangler login`. A failed probe's error quotes wrangler's exit status,
  stdout and stderr, each cut to its first 400 characters. When stdout parsed
  as the whoami JSON it is omitted, because it carries account details.

For the other adapters, and for a manifest `auth-status` override (which keeps
the old behaviour), `state` reflects the probe command's exit status only (the
probes are listed under [Adapter built-ins](#edgezero-auth)): `authenticated` means the
probe exited `0`, not that a token was checked, and `fastly profile list` only
lists saved profiles. `unauthenticated` gives `ok: false` with the result
present. A missing native CLI gives `result: null`.

**`build`**

| Key        | Type   | Nullable | Meaning                                                                                                              |
| ---------- | ------ | -------- | -------------------------------------------------------------------------------------------------------------------- |
| `artifact` | string | yes      | The built file's path; `null` when a manifest `commands.build` override ran or the adapter does not track it (axum). |

`--format` must come before the first passthrough argument. A `--format` (or
`--format=…`) among the passthrough arguments is rejected with a non-zero exit
(see **Exit codes** above) rather than forwarded to the build command; stdout
is empty unless `--format json` also came before the passthrough arguments.
This includes `build --adapter <name> -- --format json`: `build` cannot forward
a `--format`.

**`deploy`**

| Key              | Type    | Nullable | Meaning                                                                                                                  |
| ---------------- | ------- | -------- | ------------------------------------------------------------------------------------------------------------------------ |
| `service_id`     | string  | yes      | The service the deploy targeted (see below), else `--service-id` as passed, else `null`.                                 |
| `staging`        | boolean | no       | Whether `--staging` was passed.                                                                                          |
| `version`        | integer | yes      | The version the deploy created, staged or activated (see below); `null` when none is known.                              |
| `version_state`  | string  | yes      | `published`, `draft` or `unknown` (see below). `null` exactly when `version` is.                                         |
| `package_sha256` | string  | yes      | The verified package's SHA-256 for a managed Fastly deploy (the text output's `package-sha256=` line); `null` otherwise. |

A Fastly deploy takes one of two paths:

- **Managed** (any `--staging`, any `--application-release`, or an app that
  declares stores): `service_id` is the id the deploy used: `--service-id`,
  else the release's `fastly.toml` `service_id`, else `FASTLY_SERVICE_ID`.
  `version` is the staged or activated version.
- **Legacy** (a store-free production deploy without `--application-release`,
  run by a manifest `deploy` command or the built-in `fastly compute deploy`):
  only `--service-id` is read, so a deploy that relies on `FASTLY_SERVICE_ID`
  reports `service_id: null` and `version: null`. With `--service-id`,
  `version` is the activated version.

`--application-release` is not echoed in the result.

`version_state` means:

- `published`: the version is live on the deploy's target. It is the active
  version for a production deploy, or the active staging version for
  `--staging`.
- `draft`: the deploy's target draft, which Fastly still shows as unlocked,
  inactive and not staged.
- `unknown`: EdgeZero could not confirm whether the version is published.
  Either staging or activation was attempted, or the readback found the
  version locked, published only to the other target, or missing from the list,
  or the read failed. A legacy reported version that could not be verified
  active is also `unknown`.

A deploy that fails can still have changed the service, so check `result`, not
only `ok`, before assuming nothing was deployed:

- A managed deploy that fails after creating its draft gives `ok: false` with
  the result present: `version` is that draft. If staging or activation was
  attempted, `version_state` is `unknown` (the request may have committed
  before failing). Otherwise EdgeZero reads the version back from Fastly and
  reports it as defined above. `published` here means another actor published
  it to this deploy's target. The readback runs only under `--format json`,
  so text mode makes no extra provider call.
- A legacy deploy that went live but whose version could not be resolved gives
  `ok: false` with the result present and `version: null`. When the deploy
  command reported a version that could not be verified active, `version` is
  that version with `version_state: unknown`.
- `result: null` means EdgeZero has no version to report. A deploy command
  that failed, or a clone request whose response could not be read, may still
  have changed the service.

**`healthcheck`**

| Key                | Type    | Nullable | Meaning                                                                                                                                             |
| ------------------ | ------- | -------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| `service_id`       | string  | no       | The service probed.                                                                                                                                 |
| `domain`           | string  | no       | The probed domain.                                                                                                                                  |
| `path`             | string  | no       | The probed path.                                                                                                                                    |
| `version`          | integer | no       | The version under test.                                                                                                                             |
| `staging`          | boolean | no       | Whether the staging IP was probed.                                                                                                                  |
| `staging_ip`       | string  | yes      | The resolved staging IP; `null` for a production probe.                                                                                             |
| `healthy`          | boolean | no       | Whether the probe passed.                                                                                                                           |
| `status_code`      | integer | yes      | The last HTTP status any probe received; `null` if none did, or if the last parsed status was curl's `000`.                                         |
| `attempts`         | integer | no       | The number of probes actually made.                                                                                                                 |
| `version_verified` | boolean | no       | `true` when the version was confirmed active before and after the probe: a healthy production probe with `FASTLY_API_TOKEN` set. Otherwise `false`. |

An unhealthy probe gives `ok: false` with the result present. A failure that
leaves no probe result gives `result: null`: a version check before the probe,
or the after-probe version check of a healthy production probe (another version
went active during the probe).

A transport failure (curl exiting non-zero) does not reset `status_code`: `503`
then a connection error reports `503`. curl's `000` does, giving `null`; the
text output prints that as `status-code=0`, as before.

A missing `curl` is a transport failure on every attempt, not a missing
result: the probe reports `healthy: false`, `status_code: null` and the
attempts it made, and `error.message` says `curl` was not found.

**`rollback`**

| Key              | Type    | Nullable | Meaning                                                          |
| ---------------- | ------- | -------- | ---------------------------------------------------------------- |
| `service_id`     | string  | no       | The service rolled back.                                         |
| `staging`        | boolean | no       | Whether a staged version was deactivated.                        |
| `version`        | integer | no       | The version rolled back from, or the staged version deactivated. |
| `rolled_back_to` | integer | yes      | The re-activated version; `null` for `--staging`.                |

**`provision`**

| Key       | Type    | Nullable | Meaning                                                                                 |
| --------- | ------- | -------- | --------------------------------------------------------------------------------------- |
| `dry_run` | boolean | no       | Whether `--dry-run` was passed.                                                         |
| `local`   | boolean | no       | Whether `--local` was passed: the entries describe local files, not platform resources. |
| `entries` | array   | no       | One entry per step, in order.                                                           |

Each entry:

| Key              | Type   | Nullable | Meaning                                                                                                                                                                                                  |
| ---------------- | ------ | -------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `action`         | string | no       | `created`, `already_present`, `would_create`, `not_applicable`, or `note`. `not_applicable`: provision has nothing to do for the store (the platform manages it, or the message describes manual setup). |
| `store`          | object | yes      | `{ kind, logical, platform }`; `null` for an adapter-level note.                                                                                                                                         |
| `store.kind`     | string | no       | `config`, `kv`, or `secrets`.                                                                                                                                                                            |
| `store.logical`  | string | no       | The manifest id.                                                                                                                                                                                         |
| `store.platform` | string | no       | The platform name the runtime resolves.                                                                                                                                                                  |
| `message`        | string | no       | The line `text` mode prints. It may span several lines and is meant for people, not parsing.                                                                                                             |

A dry run's `would_create` pairs with a real run's `created` or
`already_present`. The Spin dry run reports the plan without checking the
current state, so a label that is already present still shows `would_create`.
Cloudflare reports a namespace restored from the tracked
`[adapters.cloudflare.deployed]` id, or a local id it will not promote, as
`already_present`: no namespace is created. Its application KV stores share one
Durable Object binding and migration in `wrangler.toml`, so every `kv` entry in a run
has the same action. `created` and `already_present` describe that file: Cloudflare
creates the Durable Object class when you deploy.

With `--local`, every entry is a `note` with `store: null`, one per step line
the text output prints. For `--local --dry-run` those are the preview's
"would …" step lines; the per-file diff that follows them stays in the
preview, which goes to stderr under `--format json`.

A provision keeps the entries that ran when it fails after them, with
`ok: false`, in two cases: the adapter reported a partial failure (Cloudflare
cloud provision, after it created or restored a namespace), or the
`edgezero.toml` writeback failed. Identifiers already created are written to
`edgezero.toml` before the error is reported. Other adapter failures give
`result: null`, as text mode prints no step lines for them.

**`config gc`**

| Key                 | Type    | Nullable | Meaning                                                                                                                               |
| ------------------- | ------- | -------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| `store`             | object  | no       | `{ logical, platform, id }`. `id`, the platform's store id, is nullable.                                                              |
| `dry_run`           | boolean | no       | `true` unless `--yes` was passed.                                                                                                     |
| `older_than_secs`   | integer | yes      | The `--older-than` window; `null` without `--older-than`.                                                                             |
| `summary`           | object  | no       | The counts `entries`, `roots`, `referenced_chunks`, `orphans_planned`, `generations_planned`, `orphans_too_recent`, and `unprovable`. |
| `kept_roots`        | array   | no       | The retained root keys.                                                                                                               |
| `planned_deletions` | array   | no       | `{ key, age_secs }` for each planned delete.                                                                                          |
| `deleted`           | integer | yes      | Entries deleted; `null` on a dry run, and `0` for a real run with nothing to reclaim.                                                 |
| `failed`            | array   | no       | Keys whose delete failed.                                                                                                             |
| `stranded`          | array   | no       | Keys left in a generation that lost a sibling to a confirmed delete. Remove these by hand.                                            |
| `uncertain`         | array   | no       | Keys whose delete outcome is unknown; a re-run may reclaim them.                                                                      |
| `warnings`          | array   | no       | Warnings about the store's contents.                                                                                                  |

If any delete failed, the command gives `ok: false` with the result present,
and `error.message` carries the recovery commands. A key whose delete failed
is listed in `failed` and also in `stranded` or `uncertain`, with the rest of
its generation: the arrays overlap.

**`config validate`**

| Key              | Type    | Nullable | Meaning                                                                                                     |
| ---------------- | ------- | -------- | ----------------------------------------------------------------------------------------------------------- |
| `mode`           | string  | no       | `raw` for the bundled binary, `typed` for a generated CLI, `bindings` for `--adapter` / `--store-bindings`. |
| `manifest`       | string  | no       | The validated manifest.                                                                                     |
| `app_config`     | string  | yes      | The app-config file `raw` and `typed` read and require; `null` for `bindings`.                              |
| `app_name`       | string  | yes      | The app name from the manifest; `null` for `bindings`.                                                      |
| `store_bindings` | string  | yes      | The validated native store bindings file; `null` unless `bindings`.                                         |
| `strict`         | boolean | no       | Whether `--strict` was passed (always `false` for `bindings`, which rejects it).                            |

A validation failure gives `ok: false` and `result: null`, with the first
failing check in `error.message`.

### Schema changelog

- **1**: initial version. Before its first release, v1 was narrowed:
  `provision.entries[].action` lost `updated` / `would_update`, and
  `store.logical` became non-null. It also gained `provision.local` and the
  `config validate` `bindings` mode (`store_bindings`, with `app_config` and
  `app_name` nullable).

## Environment Variables

The CLI respects these environment variables:

| Variable            | Description                                                                                                                                                                                                                                                                                     |
| ------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `EDGEZERO_MANIFEST` | Explicit manifest path. Without it, `build`, `deploy`, and `serve` use the discovery rules below; `auth` has a separate discovery path and no `--manifest` flag. `provision` and the `config` subcommands take `--manifest` instead; `active-version`, `healthcheck`, and `rollback` ignore it. |
| `FASTLY_API_TOKEN`  | Fastly API token. Required by the Fastly lifecycle commands (`deploy`, `active-version`, `rollback`, and a **staging** `healthcheck`); they fail closed without it.                                                                                                                             |
| `FASTLY_SERVICE_ID` | Default Fastly service id, used when `--service-id` is not passed. Only `deploy` makes the flag optional; `active-version`, `healthcheck`, and `rollback` require it.                                                                                                                           |

## Working Directory

For `build`, `deploy`, and `serve`, an explicit `EDGEZERO_MANIFEST` selects the contract.
Without it, discovery checks ancestors and then application candidates under the workspace;
a unique sibling application can therefore be selected. Use an explicit manifest when working
in a multi-application workspace rather than assuming a local handwritten platform manifest
wins. The selected contract and execution target stay paired, and ambiguous or escaping
selections fail before launch. Genuine manifestless targets can use built-in adapters.
`auth` retains its separate discovery path. `provision` and the `config` subcommands require
their own manifest selection. `active-version`, `healthcheck`, and `rollback` load no manifest
and can run from any directory.

Spin's native serve/deploy invocation receives the exact selected file through `--from`.
Fastly serve supports `fastly.toml` and `fastly.<environment>.toml`, selecting the latter with
native `--env`; other filenames fail before launch instead of silently using a sibling file.
Pinned invocations reject native source/directory/environment overrides and combined short
options that could hide such an override. Pass other short options separately or use their
long spellings. Declared application shell commands retain their selected manifest root.

## Adapter Discovery

Adapters register themselves via the `edgezero-adapter` registry at build time. There is currently
no `edgezero --list-adapters` command; the scaffolder includes all adapters that were compiled in.

Built-in adapters (default CLI build):

- `fastly` - Fastly Compute@Edge
- `cloudflare` - Cloudflare Workers
- `spin` - Fermyon Spin
- `axum` - Native Axum/Tokio

## Troubleshooting

### Missing Wasm Target

```
error: target may not be installed
```

Install the required target:

```bash
rustup target add wasm32-wasip1            # For Fastly
rustup target add wasm32-wasip2            # For Spin
rustup target add wasm32-unknown-unknown   # For Cloudflare
```

### Manifest Not Found

If you rely on manifest-driven commands, ensure `edgezero.toml` exists or set `EDGEZERO_MANIFEST`.
When no manifest is present, the CLI falls back to built-in adapter implementations (if compiled
in) instead of using manifest commands.

### Provider CLI Not Found

```
error: fastly: command not found
```

Install the provider CLI:

- Fastly: https://developer.fastly.com/learning/compute/
- Cloudflare: `npm install -g wrangler`
- Spin: https://spinframework.dev/

## Building Your Own CLI

`edgezero-cli` ships a library as well as a binary. Every downstream command is
exposed as a `(*Args, run_*)` pair — `BuildArgs` / `run_build`, `DeployArgs` /
`run_deploy` (with `--staging` and `--service-id`), the Fastly staging-lifecycle
trio `HealthcheckArgs` / `run_healthcheck`, `RollbackArgs` / `run_rollback`, and
`ActiveVersionArgs` / `run_active_version`, plus `NewArgs` / `run_new` and
`ServeArgs` / `run_serve` — so a downstream project can build its own CLI binary
that reuses any subset of the built-ins and adds its own subcommands.

The crate is not on crates.io — EdgeZero crates are `publish = false` until the
first registry release — so depend on it by Git (or by path, in a local
checkout):

```toml
[dependencies]
# The `args` types and `run_*` handlers live behind the `cli` feature, and you
# need at least one adapter to deploy — so enable them explicitly. (Omitting
# `default-features = false` also works: the defaults are `cli` plus all four
# adapters.)
edgezero-cli = { git = "https://github.com/IABTechLab/edgezero.git", default-features = false, features = [
  "cli",
  "edgezero-adapter-fastly",
] }
```

```rust
use clap::{Parser, Subcommand};
use edgezero_cli::args::{BuildArgs, DeployArgs};

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    Build(BuildArgs),       // reuse the built-in
    Deploy(DeployArgs),     // reuse the built-in
    Migrate,                // your own subcommand
}

fn main() {
    edgezero_cli::init_cli_logger();
    let result = match Args::parse().cmd {
        Cmd::Build(args) => edgezero_cli::run_build(&args),
        Cmd::Deploy(args) => edgezero_cli::run_deploy(&args),
        Cmd::Migrate => run_migrate(),
    };
    // ...
}
```

`edgezero new <name>` scaffolds exactly this pattern into a `crates/<name>-cli`
crate, and `examples/app-demo/crates/app-demo-cli` is the in-tree reference.

## Next Steps

- Configure your project with [edgezero.toml](/guide/configuration)
- Deploy to [Fastly](/guide/adapters/fastly) or [Cloudflare](/guide/adapters/cloudflare)
