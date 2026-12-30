# CLI Walkthrough

This walkthrough takes a brand-new project from `edgezero new myapp` through every CLI
command you'll use day-to-day: `auth`, `provision`, `config validate`, `config push`,
`build`, `deploy`. It's a companion to the [CLI reference](./cli-reference), which
documents each command exhaustively — this page tells the story of how they fit
together.

The full command surface in your generated `myapp-cli` (on a fresh
checkout the binary isn't installed — invoke it from source with
`cargo run -p myapp-cli -- <command>`, or `cargo install --path
crates/myapp-cli` first):

```bash
myapp-cli build       # cargo build for a target adapter
myapp-cli deploy      # push to production (per-adapter)
myapp-cli serve       # local dev server (per-adapter)
myapp-cli active-version   # print the active service version (Fastly)
myapp-cli healthcheck      # probe a deployed version (Fastly)
myapp-cli rollback         # reactivate a previous version / drop a staged one (Fastly)
myapp-cli new         # scaffold another project
myapp-cli auth        # sign in / out / status against the platform CLI
myapp-cli provision   # create the platform resources backing your stores
myapp-cli config validate  # typed validate of edgezero.toml + myapp.toml
myapp-cli config push      # typed push of myapp.toml to the platform config store
myapp-cli config diff      # preview the push: local vs the remote config store
myapp-cli config gc        # reclaim orphaned chunk entries (Fastly oversized configs)
```

The default `edgezero` binary exposes the same commands but has no typed app-config
struct in scope, so it runs the **raw** `config validate` path and **cannot** run
`config push` at all (the bundled `config push` errors, pointing you at the downstream
CLI — the blob model needs the typed `AppConfig<C>`). Downstream CLIs upgrade to the
typed paths so non-secret `validator` rules, `#[secret]` / `#[secret(store_ref)]`
checks, and Spin's flat-namespace collision check all run. Validators on secret
leaves run at runtime after `AppConfig<C>` resolves the actual secret values.

## 1. Scaffold

```bash
edgezero new myapp
cd myapp
```

You get a Cargo workspace with one core crate, one CLI crate, and one adapter crate per
target (axum, cloudflare, fastly, spin). The CLI crate (`crates/myapp-cli`) wires
`myapp_core::config::MyappConfig` into the typed `config validate` / `config push`
paths — that's the whole reason a downstream CLI exists.

Adapter discovery is link-time. The scaffolder includes every adapter that's compiled
into the `edgezero-cli` binary you ran `new` from.

## 2. Sign in

```bash
myapp-cli auth login --adapter cloudflare    # → wrangler login
myapp-cli auth login --adapter fastly        # → fastly profile create
myapp-cli auth login --adapter spin          # → spin cloud login
myapp-cli auth login --adapter axum          # → no-op (no remote auth)
```

EdgeZero stores no credentials of its own. `auth` delegates to whatever the adapter
declares — typically a shell-out to the platform's native CLI. Per-project overrides
live in `edgezero.toml`:

```toml
[adapters.cloudflare.commands]
auth-login  = "./scripts/cf-login.sh"
auth-status = "wrangler whoami --json"
```

## 3. Provision platform resources

`provision` has two modes:

- **`provision --local`** — synthesises each adapter's baseline
  manifest (Cloudflare `wrangler.toml`, Fastly `fastly.toml`, Spin
  `spin.toml` + `runtime-config.toml`, Axum `axum.toml`) and merges
  Cloudflare Durable Objects for application KV and per-config `[[kv_namespaces]]` / `[local_server.*]` /
  `key_value_stores` bindings + writes line-oriented `.env` /
  `.dev.vars` / `.edgezero/.env` files. **No cloud shell-outs.** The
  scaffolder runs this for every selected adapter as part of
  `edgezero new`, so you rarely invoke it by hand for a first-run
  project.
- **`provision` (no `--local`)** — creates the backing platform
  resources for real: `wrangler kv namespace create` (Cloudflare),
  `fastly <kind>-store create` (Fastly), or the Spin-manifest edits
  described below.

All adapter manifests (`axum.toml`, `wrangler.toml`, `fastly.toml`,
`spin.toml`, `runtime-config.toml`) are gitignored — teammates
regenerate them via `<app>-cli provision --adapter <name> --local`
after cloning. The scaffold-time provision loop writes each on
`edgezero new`, and provision is the single source of truth for
each generated file (no scaffold `.hbs` template for any adapter
manifest).

Once you've declared store ids in `edgezero.toml`:

```toml
[stores.kv]
ids = ["sessions", "cache"]
default = "sessions"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
```

…`provision` creates the backing resources on whichever adapter you target:

```bash
myapp-cli provision --adapter cloudflare --dry-run
myapp-cli provision --adapter cloudflare

# Regenerate the local manifest + env files (no cloud calls) —
# what the scaffolder ran for you on `edgezero new`.
myapp-cli provision --adapter cloudflare --local
```

Per-adapter behaviour:

- **axum** — local-only. Prints one note per declared store id (KV persists in `.edgezero/kv-<slug>-<hash>.redb`; config
  reads `.edgezero/local-config-<id>.json`; secrets read env vars).
- **cloudflare** — adds one shared SQLite Durable Object binding and migration for application KV. For each config ID, shells out to:

  ```bash
  wrangler kv namespace create <platform-name>
  ```

  where `<platform-name>` resolves from `EDGEZERO__STORES__<KIND>__<ID>__NAME`
  and falls back to the logical `<id>`. Parses the namespace id from stdout
  and appends `[[kv_namespaces]] binding = "<platform-name>", id = "<extracted>"`
  to `wrangler.toml`. Idempotent on the binding name. Secrets are runtime-managed
  via `wrangler secret put` — no-op here.

- **fastly** — for each id, shells out to:

  ```bash
  fastly <kind>-store create --name=<platform-name>
  ```

  using the same `<platform-name>` resolution. When that name equals the logical
  id, provision appends `[setup.<kind>_stores.<logical-id>]` to `fastly.toml`.
  A distinct physical name requires an existing service; provision does not
  write an unrepresentable setup block and instead prints the exact resource-link
  command using the logical alias. Without a selected service it fails before
  provider mutation. Provision writes only `[setup.*]`; `config push --local`
  writes local Config Store data.

- **spin** — pure `spin.toml` editing (no shell-out — Spin KV stores are runtime-resolved
  by the Fermyon stack). For each KV id AND each `[stores.config]` id (both KV-backed
  at runtime since the KV-config migration), appends the platform-resolved label to
  the resolved `[component.<component>].key_value_stores = [...]` array. Typed
  `#[secret]` variables are declared by `provision` — see [Spin secret variables](#spin-secret-variables).

If your `spin.toml` declares more than one `[component.*]`, set
`[adapters.spin.adapter].component = "<id>"` in `edgezero.toml` so `provision` knows
which component receives the labels.

## 4. Validate

Before pushing config, validate the manifest + typed app-config against each adapter's
contract:

```bash
myapp-cli config validate --strict
```

This runs:

- TOML / schema checks on `edgezero.toml` and `myapp.toml`.
- Typed deserialise into `MyappConfig` + `validator::Validate::validate()`.
- `#[secret]` field presence + non-empty + `[stores.secrets]` declared.
- `#[secret(store_ref)]` value is one of `[stores.secrets].ids`.
- Spin `[component.*]` discovery + within-`#[secret]` flat-namespace
  collision check — if `spin` is in your declared adapter set. (Spin
  config keys live in KV and accept arbitrary UTF-8; only secret
  values still share the variable namespace.)
- `--strict` adds capability-aware completeness (rejects e.g. multi-id
  `[stores.secrets]` when Spin is targeted, since Spin is
  Single-capable for secrets).

The default `edgezero` binary runs the same checks except the typed ones (it has no
`MyappConfig` to deserialise into). Use the typed flow for the strongest signal.

## 5. Push config

```bash
myapp-cli config push --adapter axum --dry-run
myapp-cli config push --adapter axum
```

Typed push runs the strict pre-flight validation, then serialises `MyappConfig`
into a single [`BlobEnvelope`](./blob-app-config-migration.md) — one JSON
`{ version, generated_at, sha256, data }` value written under one config-store
key. `data` carries **every field VERBATIM, including `#[secret]` /
`#[secret(store_ref)]` fields**: their value at rest is the operator-supplied key
NAME (e.g. `"demo_api_token"`), which the runtime `AppConfig<C>` extractor swaps
for the resolved secret at request time. Nothing is flattened or stripped, and
the blob never contains resolved secret bytes. It pushes per-adapter:

- **axum** — writes the envelope JSON to `.edgezero/local-config-<id>.json` (the
  same file `AxumConfigStore` reads back at runtime).
- **cloudflare** — reads the namespace id from `wrangler.toml` (matched by binding =
  `<platform-name>`, resolved from `EDGEZERO__STORES__CONFIG__<ID>__NAME` or the
  logical `<id>`; errors with "did you run `provision`?" if absent), writes the
  single-entry bulk file (`[{"key": "<key>", "value": "<envelope_json>"}]`), then
  runs:

  ```bash
  wrangler kv bulk put <tempfile> --namespace-id=<id>
  ```

- **fastly** — resolves the platform config-store id on demand via
  `fastly config-store list --json` (matched by `name = <platform-name>`, resolved
  the same way), then upserts the envelope:

  ```bash
  fastly config-store-entry update --store-id=<id> --key=<key> --upsert --stdin
  ```

- **spin** — reads `runtime-config.toml` (next to `spin.toml` by
  default; override with `--runtime-config <path>`) to dispatch
  per-backend. Decision order:
  1. `--local` forces SQLite-direct against
     `<spin.toml dir>/.spin/sqlite_key_value.db`. Non-`default` labels
     still require a `[key_value_store.<label>]` stanza in
     runtime-config.toml — without it, the dispatcher refuses the
     push and tells you the exact stanza to add, since the file you'd
     write would be unreadable from a running `spin up`.
  2. If `[adapters.spin.adapter].cloud = true` and `--local` is absent,
     push writes the single
     envelope entry via `spin cloud key-value set --app <APP>
--label <LABEL> <KEY>=<envelope_json>`. `<APP>`
     comes from `[application].name` in spin.toml; `<LABEL>` is the
     env-resolved platform label per Fermyon's
     [app-scoped label model](https://developer.fermyon.com/cloud/linking-applications-to-resources-using-labels).
     Pre-link the label to a cloud KV store with
     `spin cloud link key-value` (or the dashboard) before the
     first push; authenticate first via `spin cloud login`.
  3. Otherwise dispatch on `runtime-config.toml`'s
     `[key_value_store.<label>].type`: `type = "spin"` → SQLite-direct
     write (stanza required for non-`default` labels); `type =
"redis"` / `azure_cosmos` / unknown → clear error pointing at
     the backend's native CLI (e.g. `redis-cli -u <url>
SET <key> <value>`).
  4. Default: SQLite-direct at Spin's `.spin/sqlite_key_value.db`,
     but ONLY for the `default` label (Spin auto-provides). Other
     labels require a stanza per point 1.

  No internet-facing endpoint is involved on the EdgeZero side: the
  SQLite writer opens the file directly via `rusqlite` (using Spin's
  exact `spin_key_value` schema, vendored from upstream + drift-tested
  at build time), and the cloud writer shells out to the official
  Fermyon plugin.

### Spin secret variables

`provision --adapter spin --local` declares your typed `#[secret]` fields for
you. For each one it adds a lowercased `[variables]` entry plus a
`[component.<id>.variables]` binding to `spin.toml`, and seeds a
`SPIN_VARIABLE_<NAME>=` line in the adapter's `.env`:

```toml
[variables]
api_token = { required = true, secret = true }

[component.myapp.variables]
api_token = "{{ api_token }}"
```

Existing entries are left untouched, so a re-run never clobbers an operator
edit. You do **not** hand-edit `spin.toml` for typed secrets.

`config push` still never writes secret **values** — the blob stores each
`#[secret]` field's key NAME, not its resolved value. Set the value at run time
via `SPIN_VARIABLE_<NAME>=<value>` (or `spin up --variable api_token=<value>`).

The one case the CLI cannot infer is a `#[secret(store_ref)]` field whose runtime
key is code-local (e.g. `ctx.secret_store(&cfg.vault)?.require_str("active")`):
declare that variable + binding in `spin.toml` yourself, since only your code
knows the key.

## 6. Env-var overlay

Every key in `myapp.toml` can be overridden at load time by an
`<APP_NAME>__…__<KEY>` environment variable, where `<APP_NAME>` is the
manifest's `[app].name` uppercased with `-` → `_`. For an app named `myapp`
the prefix is `MYAPP__`; for `my-app` it would be `MY_APP__`. Dotted config
keys are joined with `__`. The overlay applies to both `config validate`
and `config push` so the values you see match the runtime:

```bash
# myapp.toml: service.timeout_ms = 1500
MYAPP__SERVICE__TIMEOUT_MS=5000 myapp-cli config push --adapter axum
# the pushed blob's `data` now has service.timeout_ms: 5000 (nested, numeric),
# and the sha256 changes accordingly
```

Pass `--no-env` to skip the overlay (useful when CI builds want the on-disk
values verbatim). Setting the lowercase / source-form spelling
(`myapp__...`) is silently ignored at runtime — the prefix must be the
normalised form.

## 7. Build + deploy

```bash
myapp-cli build  --adapter cloudflare
myapp-cli deploy --adapter cloudflare
```

`build` runs the compiled `[adapters.<name>.commands].build` (or falls back to the
adapter's built-in builder). `deploy` does the same for the deploy command. Native
`axum` has no remote deploy — use standard container/binary deployment instead.

## 8. The full loop in one go

For a Cloudflare-targeted project:

```bash
edgezero new myapp && cd myapp
myapp-cli auth login --adapter cloudflare
myapp-cli provision --adapter cloudflare
myapp-cli config validate --strict
myapp-cli config push --adapter cloudflare
myapp-cli build --adapter cloudflare
myapp-cli deploy --adapter cloudflare
```

For Spin, set `cloud = true` in the existing `[adapters.spin.adapter]` table
in `edgezero.toml` before pushing cloud config. The deploy command does not
select the config backend; `--local` still explicitly selects SQLite.

```bash
edgezero new myapp && cd myapp
myapp-cli auth login --adapter spin
# provision --local synthesises the gitignored spin.toml AND declares your
# typed #[secret] variables in it. This is the step that writes the secret
# bindings -- the cloud arm no-ops on typed secrets (Fermyon Cloud manages
# variables). Only code-local #[secret(store_ref)] keys need a manual
# declaration (see "Spin secret variables" above).
myapp-cli provision --adapter spin --local
myapp-cli config validate --strict
myapp-cli config push --adapter spin
myapp-cli build --adapter spin
SPIN_VARIABLE_API_TOKEN=<your_token> myapp-cli deploy --adapter spin
```

For local dev (axum), the flow is simpler — no auth, no provision, just push + serve:

```bash
myapp-cli config push --adapter axum
myapp-cli serve --adapter axum
```

## Migrating from the pre-rewrite manifest

If you're upgrading a project from the pre-Stage-2 manifest schema (`[stores.kv] name =
"..."`, `[stores.config.defaults]`, `[adapters.<name>.stores.*]`), see
[the migration guide](./manifest-store-migration). The pre-rewrite fields are now a
hard load error — every project must migrate.

## Next Steps

- [CLI reference](./cli-reference) — every flag, exit code, and per-adapter behaviour.
- [Configuration](./configuration) — `edgezero.toml` schema in detail.
- [Manifest store migration](./manifest-store-migration) — pre- → post-rewrite mapping.
