# Migrating to the portable store schema

Stage 2 of the CLI-extensions work rewrites `edgezero.toml`'s
`[stores.*]` sections to a portable, non-adapter-specific shape and
moves all adapter-specific runtime knobs to `EDGEZERO__*` environment
variables. This page is referenced by the loader's hard-error message
when it encounters a pre-rewrite manifest; follow it to bring an old
manifest forward.

## TL;DR

```toml
# Before (any of these is now a hard load error)
[stores.kv]
name = "EDGEZERO_KV"            # ← removed
[stores.kv.adapters.spin]       # ← removed (whole subtable)
name = "EDGEZERO_KV"
[stores.config.defaults]        # ← removed
greeting = "hello"

# After
[stores.kv]
ids     = ["sessions", "cache"]
default = "sessions"            # required when ids.len() > 1
[stores.config]
ids     = ["app_config"]        # default optional with a single id
[stores.secrets]
ids     = ["default"]
```

Platform names, tuning, bind host/port, and logging level are read at
runtime from `EDGEZERO__*` environment variables. An adapter binary
runs with **zero env vars set** — each logical id is used as its own
platform name.

## What changed and why

`edgezero.toml` is now portable: it declares what the app _is_, not
how any particular platform runs it. The old per-adapter STORE tables
(`[stores.*.adapters.*]`) coupled the manifest to a specific deployment
shape; keeping them required the manifest to be recompiled every time you
moved between environments, so they were removed.

`[adapters.<name>.adapter]` still exists, and axum still accepts a
`host` / `port` bind hint there — but only as a **default**. The
authoritative per-environment values come from the environment overlay
(`EDGEZERO__ADAPTER__HOST` / `EDGEZERO__ADAPTER__PORT`, which win over the
manifest hint), so the same file works across environments.

The new shape lets one manifest cover dev, staging, and production for
the same workload. Per-environment differences (which Cloudflare KV
namespace ID maps to the `sessions` store, what host axum binds to,
what log level the worker uses) live in the environment overlay, with the
manifest carrying only the portable defaults.

## Field-by-field

### `[stores.<kind>]`

| Old                                       | New                                                                                       |
| ----------------------------------------- | ----------------------------------------------------------------------------------------- |
| `name = "EDGEZERO_KV"`                    | `ids = ["edgezero_kv"]` (or whatever logical id your code uses)                           |
| `enabled = true`                          | (gone — the kind is enabled by being declared at all)                                     |
| `[stores.<kind>.adapters.<adapter>] name` | `EDGEZERO__STORES__<KIND>__<ID>__NAME` env var at run time (`<ID>` is the upper-case id)  |
| `[stores.config.defaults]`                | (gone — the local axum config store now reads `.edgezero/local-config-<id>.json` instead) |

The portable manifest accepts only `ids` (non-empty) and `default`
(required when `ids.len() > 1`; with a single id it resolves to that
id automatically). Both are validated at load time.

### Capability matrix

Each (adapter, kind) pair is one of two capabilities (full table in
the spec, §6.6):

| Adapter    | KV               | Config               | Secrets                 |
| ---------- | ---------------- | -------------------- | ----------------------- |
| axum       | Multi (local)    | Multi (local files)  | Single (env vars)       |
| cloudflare | Multi (KV ns)    | Multi (KV ns)        | Single (worker secrets) |
| fastly     | Multi (KV store) | Multi (config store) | Multi (secret store)    |
| spin       | Multi (KV label) | Multi (KV label)     | Single (flat variables) |

- **Multi**: each logical id resolves to its own platform store.
- **Single**: every logical id maps to the same flat store; per-id
  `NAME` variables are ignored. Declaring more than one id for a
  `Single` (adapter, kind) pair is caught by `config validate` (§10).

### Runtime environment variables

`__` (double underscore) separates segments. Resolution uses this exact
precedence: parent value > manifest variable default > logical default. A parent
environment or GitHub Environment value wins; otherwise a default declared for
the manifest variable is used; otherwise a store selector resolves to its logical
ID. Fastly resolves physical names during deployment and attaches them under
logical aliases; it does not add a service ID to any canonical variable name.

| Variable                                   | Role                                                                                                                                                       | Default                            |
| ------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------- |
| `EDGEZERO__STORES__<KIND>__<ID>__NAME`     | platform name for logical store `<id>`                                                                                                                     | the logical id                     |
| `EDGEZERO__STORES__CONFIG__<ID>__KEY`      | config-store key for adapters that support runtime key selection; Fastly rejects this selector                                                             | the logical id                     |
| `EDGEZERO__STORES__<KIND>__<ID>__<SUFFIX>` | free-form per-adapter tuning (e.g. spin's `MAX_LIST_KEYS`)                                                                                                 | —                                  |
| `EDGEZERO__ADAPTER__HOST`                  | bind host (axum)                                                                                                                                           | `127.0.0.1`                        |
| `EDGEZERO__ADAPTER__PORT`                  | bind port (axum)                                                                                                                                           | `8787`                             |
| `EDGEZERO__LOGGING__LEVEL`                 | runtime log level: Axum process env, Cloudflare Worker binding, Spin component env; Fastly reads it only from the optional `edgezero_logging` Config Store | `info`; Fastly: the manifest level |

`<KIND>` ∈ `KV` / `CONFIG` / `SECRETS`; `<ID>` is the upper-case logical
id. On adapters that support runtime key selection, the config-only `__KEY`
selector swaps which blob the `AppConfig<C>` extractor loads (see
[the blob migration guide](./blob-app-config-migration.md#per-environment-key-override)).
Fastly always uses the logical ID as the Config Store key and rejects `__KEY`.

For example, an application can declare all three store kinds while keeping the
Secret Store optional:

```toml
[stores.config]
ids = ["app_config"]

[stores.kv]
ids = ["cache"]

[stores.secrets]
ids = ["credentials"]
```

```text
EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=config-prod
EDGEZERO__STORES__KV__CACHE__NAME=cache-prod
EDGEZERO__STORES__SECRETS__CREDENTIALS__NAME=credentials-prod
```

The Secret selector names a physical store. Secret values never belong in these
variables. Fastly resolves the selected physical resources at deployment and
links them to the target version under the manifest's logical IDs. The package
contains no service ID or deployment-specific store name. Fastly fixes Config
Store keys to the logical ID (`app_config`) for every target; omit `__KEY` for
Fastly. See the
[Fastly adapter guide](./adapters/fastly.md#store-selection-and-deployment).

## What this means for handler code

`Hooks::config_store()` is gone; the `app!` macro now bakes the
portable store registry into `Hooks::stores()` for all three kinds.

The `Kv` / `Secrets` / `Config` extractors are id-keyed:

```rust
#[action]
pub async fn handler(kv: Kv, secrets: Secrets) -> Result<Response, EdgeError> {
    let sessions = kv.named("sessions")
        .ok_or_else(|| EdgeError::service_unavailable("no `sessions` kv"))?;
    let default_secrets = secrets.default()
        .ok_or_else(|| EdgeError::service_unavailable("no default secrets"))?;
    // …
}
```

`RequestContext` mirrors the same shape:
`ctx.kv_store(id)` / `ctx.kv_store_default()` (and the same for
`config_store` / `secret_store`). The pre-rewrite no-arg accessors
(`ctx.kv_handle()`, `ctx.config_handle()`, `ctx.secret_handle()`)
are **gone** — Stage 10.1 enforced the spec's "no backward
compatibility with the pre-rewrite runtime store API" promise.
Migrating handler code is mechanical: replace each
`ctx.kv_handle()` with `ctx.kv_store_default()`,
`ctx.config_handle()` with `ctx.config_store_default()`, and
`ctx.secret_handle()` with `ctx.secret_store_default()` (the
last one returns a `BoundSecretStore` whose `get_bytes(key)` is
single-arg — the platform store name is bound by the
dispatcher, not passed at the call site).

Adapter setup code still has `with_*_handle` convenience
constructors that take a single bare handle. Internally each
dispatcher synthesises a one-id `KvRegistry` / `ConfigRegistry` / `SecretRegistry`
under the conventional `"default"` id from that handle before
the request reaches the router — so the registry-aware
accessors and the `Kv` / `Config` / `Secrets` extractors
resolve uniformly regardless of which constructor wired the
store. Fastly additionally exposes a public
`request::send_with_registries_and_hooks` and
`request::send_request_with_registries_and_hooks` for custom entry points.
Both retain `StoresMetadata` and the closed `FastlyRequestDelivery` outcome;
handle the delivery result rather than sending a second response.

## What about local config-store seeding?

The pre-rewrite `[stores.config.defaults]` table seeded the axum
config store from the manifest. That table is gone. The axum config
store now reads `.edgezero/local-config-<id>.json` (one file per
declared config id). Use the `<your-cli> config push --adapter axum`
command (spec §13, [CLI reference](./cli-reference#edgezero-config-push))
to write that file from your typed `<name>.toml` app-config — the typed
push runs from your downstream app CLI (the bundled `edgezero config
push` errors, pointing at it) — or hand-edit the JSON directly when you
just need a quick fixture for local testing.

## Cloudflare config store: `[vars]` → KV namespace

The Cloudflare config store used to read one `[vars]` string binding
containing a JSON object. It now reads from a **KV namespace** binding
asynchronously. To migrate, replace each `[vars] app_config = '{ … }'`
entry in your local copy of `wrangler.toml` with a KV namespace binding:

```toml
# your local copy of wrangler.toml — before
[vars]
app_config = '{"greeting":"hello","feature.new_checkout":"false"}'

# your local copy of wrangler.toml — after
[[kv_namespaces]]
binding = "app_config"
id      = "abc123…"
```

`<app>-cli provision --adapter cloudflare` writes the `[[kv_namespaces]]`
binding for you. Populate the namespace via `wrangler kv key put`. The
binding name becomes the platform name resolved by
`EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME` (with the default being
the literal id `app_config`).

::: tip Adapter manifests are gitignored
Your local copy of `axum.toml`, `wrangler.toml`, `fastly.toml`,
`spin.toml`, and `runtime-config.toml` is not tracked — regenerate
each with `cargo run -p <app>-cli -- provision --adapter <name> --local`
(the project CLI isn't installed on a fresh clone, so build-and-run it
from source) and re-apply any operator edits after cloning. All five
adapter manifests follow the same gitignored-generated model, so the
source of truth is `edgezero.toml` (which stays tracked).
:::

## Preserve provider settings before untracking or pulling

Back up existing provider manifests and custom settings before creating their
removal commit or asking teammates to pull it. Complete the following tracked
settings first; regeneration cannot recover them from a deleted manifest.

### Spin outbound HTTPS permissions

Older scaffolded `spin.toml` files allowed outbound HTTPS, commonly with
`allowed_outbound_hosts = ["https://*:*"]`. Regeneration now reads that setting
from the tracked application manifest. Without it, outbound HTTP becomes
deny-all, including an older scaffold's `/proxy` route.

Copy the hosts your app requires from the old component into `edgezero.toml`
and commit the change **before** removing manifests or asking teammates to pull:

```toml
[adapters.spin.adapter]
# Preserve the existing manifest/crate/component settings in this table.
allowed_outbound_hosts = ["https://*:*"]
```

Use the existing app's host list if it is narrower or otherwise customized.
Fresh scaffolds already declare their HTTPS proxy permission here.

### Existing Cloudflare namespace IDs

Cloud provisioning skips automatic promotion of IDs held only in a local,
gitignored `wrangler.toml`; it reports the skipped promotion and can still
return success. Before the removal commit or any teammate pulls, back up that
configuration and verify its primary and preview namespaces in the intended
Cloudflare account. `wrangler whoami` helps identify the account;
`wrangler kv namespace list` lists namespace IDs and titles, **not bindings**.
Recover each binding-to-ID mapping from the existing Wrangler configuration or
the deployed Worker's binding settings, then map it to the corresponding
logical store ID in `edgezero.toml`.

Record verified primary IDs in
`[adapters.cloudflare.deployed.kv_namespaces]` and preview IDs separately in
`[adapters.cloudflare.deployed.preview_kv_namespaces]`, keyed by logical store
ID. Commit this tracked state **before** teammates pull the manifest removal,
then run local provision to restore the IDs into generated Wrangler config.
See [the Cloudflare migration procedure](/guide/adapters/cloudflare#migrating-existing-namespace-ids)
for an example and the verification steps. If this step is skipped, a clean
clone has neither ID and cloud provisioning can create duplicate namespaces.

## Un-tracking manifests already committed to your repo

::: warning Back up before the removal is pulled
`git rm --cached` keeps the working copy only for the person running it.
When teammates pull the committed deletion, Git removes their clean tracked
copies. Before anyone pulls, back up all custom adapter settings and filled
secret files outside the repository. Do not rely on a local modification to
protect a file from deletion or a checkout conflict.

Provisioning recreates supported defaults and declared bindings; it cannot
recover custom provider sections, backends, routes, or outbound permissions from
a deleted manifest. Move supported settings into tracked `edgezero.toml`;
maintain reviewed shared templates for other non-secret settings. Transfer
credentials separately. After regeneration, restore the required local
customizations from the backup.
:::

If your project committed these manifests before the cutover, add them
to `.gitignore` and then untrack them **without deleting your working
copy** (`--cached`), so provision can own them going forward. Match the
five adapter manifests plus the Cloudflare `.dev.vars` secrets file and `.env` / `.dev.vars` environment variants at the
repo root **and** any subdirectory (a `**/name.toml` pathspec silently
skips files at the repo root), and guard the removal so it's a no-op when
nothing is tracked:

```bash
# `(^|/)` anchors each name to a path segment, so both `wrangler.toml`
# and `adapters/wrangler.toml` match. `.dev.vars` (Cloudflare) and `.env`
# (Spin's `<crate>/.env`, Axum's `.edgezero/.env`) are secret-bearing and
# must be untracked too.
matcher='(^|/)(axum|wrangler|fastly|spin|runtime-config)\.toml$|(^|/)\.(dev\.vars|env)(\..*)?$'
example='(^|/)\.env\.example$'

# Untrack matching files without touching your working copy. NUL-delimited
# end-to-end (`-z` / `-0`) so paths with spaces or newlines survive; the
# `grep -q` pre-check keeps `git rm` from running on an empty list.
if git ls-files -z | grep -zE "$matcher" | grep -qzEv "$example"; then
  git ls-files -z | grep -zE "$matcher" | grep -zEv "$example" | xargs -0 git rm --cached --
fi

# Verify none remain tracked (expect no output):
git ls-files -z | grep -zE "$matcher" | grep -zEv "$example" | tr '\0' '\n'
```

Commit the `.gitignore` change plus the `git rm --cached` removals
together after coordinating backups. The author retains local files; teammates
regenerate theirs with `provision --local` after pulling and restore custom
settings from their backups.

## Axum runtime data and unset secrets

Stop Axum before migrating its KV data. Back up the old launch directory's
`.edgezero/`, then copy the existing database filenames into the application
project root's `.edgezero/`. Keep the backup until the restarted runtime has
verified the data.

Fresh typed secret hints are inactive until filled. Uncomment and populate
Axum's `# EDGEZERO__SECRETS__<KEY>=` or Cloudflare's `# <key>=""` hint, or export
the corresponding variable. Spin writes `# SPIN_VARIABLE_<NAME>=` and a secret
variable with `required = true` and `secret = true`, without a default, so supply
a value before starting Spin. Existing values are preserved: comment out old
empty assignments if they represent an unset credential. For old generated Spin
variables, replace `default = ""` with `required = true`; if no default is present,
add `required = true`. Spin requires one of those two declarations.
