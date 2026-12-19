# Key-Value Store

EdgeZero provides a unified interface for Key-Value (KV) storage, abstracting differences between Axum local storage, Fastly KV Store, Cloudflare Workers KV, and Spin KV.

## End-to-End Example

This example implements a simple visit counter. It retrieves the current count, increments it, and returns the new value.

```rust
use edgezero_core::action;
use edgezero_core::error::EdgeError;
use edgezero_core::extractor::Kv;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Default)]
struct VisitData {
    count: u64,
}

#[action]
async fn visit_counter(kv: Kv) -> Result<String, EdgeError> {
    let store = kv
        .default()
        .ok_or_else(|| EdgeError::service_unavailable("no default kv configured"))?;

    // Read-modify-write helper (Note: not atomic!)
    let data = store
        .read_modify_write("visits", VisitData::default(), |mut d| {
            d.count += 1;
            d
        })
        .await?;

    Ok(format!("Visit #{}", data.count))
}
```

## Usage

### 1. Declare logical KV store ids

In your `edgezero.toml` — declare one or more logical ids (the portable
fact "this app uses a KV store called `sessions`"). Platform names are
resolved at runtime from `EDGEZERO__STORES__KV__<ID>__NAME`; with the
variable unset, the platform name defaults to the logical id.

```toml
[stores.kv]
ids     = ["sessions", "cache"]
default = "sessions"            # required when ids.len() > 1
```

For a single-store app the `default` field is optional and resolves to
`ids[0]`. Migrating from the pre-rewrite `name` / `[stores.kv.adapters.*]`
form? See [the migration guide](./manifest-store-migration.md).

### 2. Access the Store

Use the id-keyed `Kv` extractor (recommended) or `RequestContext` accessors.

**Using the extractor — pick a store by id at the call site:**

```rust
async fn handler(kv: Kv) -> Result<Response, EdgeError> {
    let sessions = kv
        .named("sessions")
        .ok_or_else(|| EdgeError::service_unavailable("no `sessions` kv"))?;
    // — or, for the single-store common case —
    let default = kv
        .default()
        .ok_or_else(|| EdgeError::service_unavailable("no default kv"))?;
    // …
}
```

**Using context:**

```rust
async fn handler(ctx: RequestContext) {
    let store = ctx.kv_store("sessions").expect("kv `sessions` configured");
    // or: ctx.kv_store_default()
}
```

### 3. Operations

The `KvHandle` provides typed helpers that automatically serialize/deserialize JSON:

- `get<T>(key)`: Returns `Option<T>`.
- `get_or(key, default)`: Returns the value or a fallback.
- `put<T>(key, value)`: Stores a value.
- `put_with_ttl(key, value, ttl)`: Stores a value that expires after `ttl` on adapters that support TTL.
- `delete(key)`: Removes a value.
- `exists(key)`: Checks if a key is present.
- `list_keys_page(prefix, cursor, limit)`: Lists keys in a bounded page. Pass the returned cursor back unchanged with the same prefix to fetch the next page.
- `read_modify_write(key, default, f)`: Read-modify-write (**not atomic** — see warning below).

It also supports raw bytes via `get_bytes`, `put_bytes`, etc.

::: warning Non-atomic read-modify-write
`read_modify_write` performs a read and a write as **two separate backend calls**.
Concurrent calls on the same key from different requests can interleave, causing
lost writes. For example, two requests that both read `counter = 5` and write `6`
will end with `counter = 6` instead of `7`.

Use it only when approximate values are acceptable (e.g. visit counters, feature flags).
For atomic Add/CAS on supported bindings, use [conditional records](./kv-records).
The read/merge/conflict policy remains application-owned.
:::

Key listing is paginated by design. This avoids buffering an unbounded number of keys in memory and matches the underlying provider APIs. The Spin adapter materialises `Store::get_keys()` and pages client-side; a `max_list_keys` cap (configurable via `EDGEZERO__STORES__KV__<ID>__MAX_LIST_KEYS`, default `1000`) guards against runaway lists and yields `KvError::LimitExceeded` when exceeded.

## Conditional records

[Record-capable bindings](./kv-records) add generation lookup, atomic conditional
replacement, exact authoritative existence and strong partition pages. Declare the
application's key layout before provider preparation. Ordinary and record methods
then access the same value rows; `require_records()` cannot upgrade an already
prepared ordinary-only provider.

## Declared Store Failures

Fastly, Cloudflare and Spin install every declared logical KV ID without opening its
provider binding. Named/default lookups remain present even if the provider store is
missing; an undeclared ID remains absent. KV-free routes do not open these stores.

The first operation opens the binding and retains its result only for that request.
Concurrent Spin operations share initialization, but do not hold the initialization lock
during the operation. Cancelling a pending open leaves initialization retryable. A new
request always gets fresh initialization, so provider availability is never cached globally.

Opening failures return `KvError::OpenFailed { reason: KvStoreOpenFailure }` from
`edgezero_core::key_value_store`. `MissingBinding` and `InvalidConfiguration` become
HTTP 500; `Unavailable` becomes 503. Reasons retain no provider payload or resolved
binding name. Spin maps a disallowed label to invalid configuration, not missing data.
Its TTL operation still returns `Unsupported` after a successful open, without writing.

Warnings use `edgezero::boot` and contain only the compiled logical ID and fixed reason.
Each ID warns at most once per sandbox; the deduplication set is bounded by compiled
declarations and never evicts IDs or retains handles/errors. Explicit low-level eager
opening remains fallible. Fastly/Cloudflare `require_kv()` still fails before dispatch;
Axum's startup-time store opening is unchanged. This is not a KV allocation or deadline
guarantee; config-store extraction has its own independent bounds.

## Operation Timing / Observability

`KvHandle` emits debug-level timing logs for backend KV operations across all adapters. Logs include safe metadata such as operation name, elapsed milliseconds, success/error status, key or prefix length, hit/miss, byte counts, TTL seconds, and list page counts.

Timing logs are limited to derived metadata such as lengths, counts, booleans, and TTLs rather than raw keys, prefixes, cursors, or values. On Cloudflare Workers, `elapsed_ms` should be treated as approximate because the runtime uses a reduced-resolution monotonic clock. Typed helper timings measure only the backend call after validation/serialization and before JSON deserialization. `read_modify_write` performs separate read and write calls, so it emits separate operation logs.

## Platform Specifics

### Local Development

::: tip Adapter manifests are gitignored
`axum.toml`, `wrangler.toml`, `fastly.toml`, `spin.toml`, and
`runtime-config.toml` are all excluded by the workspace
`.gitignore`. Regenerate each after cloning — and after adding a
new store id — by re-running `<app-cli> provision --adapter <name>
--local`; the local provisioner upserts new `[[kv_namespaces]]`
/ `[local_server.kv_stores.*]` / `key_value_stores` entries and
leaves your operator edits in place.
:::

- **Axum**: Uses a persistent `redb` embedded database under `.edgezero/`. Each distinct resolved store name gets its own file, `.edgezero/kv-<slug>-<hash>.redb`; ids that resolve to the same platform name share it. Data persists across restarts (add `.edgezero/` to your `.gitignore`).
- **Fastly (Viceroy)**: Requires a `[[local_server.kv_stores]]` entry per declared KV id for local development. `<app-cli> provision --adapter fastly --local` writes it into your local `fastly.toml`. The cloud-mode counterpart (`provision --adapter fastly`, no `--local`) writes the `[setup.kv_stores.<name>]` block that `fastly compute deploy` consumes on first deploy — split responsibilities so operators can iterate locally without touching setup metadata.

  ```toml
  [local_server.kv_stores]
  sessions = []

  [setup.kv_stores.sessions]
  description = "Application KV store"
  ```

  Select a different physical store per environment with
  `EDGEZERO__STORES__KV__SESSIONS__NAME=<other-name>`. Fastly setup cannot map
  that resource to the logical `sessions` alias, so provision requires an
  existing service and prints an explicit resource-link command instead of
  writing a setup block. Managed deploy performs that link reconciliation on
  its unpublished target version.

- **Cloudflare (Workerd)**: `<app-cli> provision --adapter cloudflare` creates the namespace and appends the `[[kv_namespaces]]` binding to your local `wrangler.toml` using the env-resolved platform name (`EDGEZERO__STORES__KV__<ID>__NAME` or the logical id by default). The example below shows what provision writes for a `sessions` id with no override:

  ```toml
  [[kv_namespaces]]
  binding = "sessions"
  id = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"       # filled by provision
  ```

  The `binding` name MUST match what the runtime opens — by default the logical id, otherwise the env override. `<app-cli> provision --adapter cloudflare --local` skips the `wrangler` shell-out and writes a placeholder `id`, which is enough for a local `wrangler dev` bootstrap; the cloud form fills the real namespace id in.

- **Spin**: Requires a `key_value_stores` label in `spin.toml`.

  ```toml
  [component.my-app]
  key_value_stores = ["default"]
  ```

  The label MUST match what `EDGEZERO__STORES__KV__<ID>__NAME` resolves to (or the logical id when the variable is unset). Spin's local runtime auto-provisions the `"default"` label; custom labels require a Spin runtime config or cloud link. `<app-cli> provision --adapter spin --local` writes both the `key_value_stores` entry into your local `spin.toml` and the matching `[key_value_store.<label>]` stanza into `runtime-config.toml`. Example:

  ```toml
  [stores.kv]
  ids     = ["sessions"]
  # No platform name in the manifest — set EDGEZERO__STORES__KV__SESSIONS__NAME=default
  # at run time (or leave unset to bind the label "sessions").
  ```

  `edgezero_adapter_spin::run_app` reads baked `[stores.*]` metadata + `EDGEZERO__*` env vars and opens the resolved Spin label per id. Low-level manual dispatch helpers (`dispatch`, `dispatch_with_kv_label`) bypass the env-config path.

### Re-running provision after adding a store id

`provision --local` is safe to re-run — bindings are upserted per
label. To add a new logical store id to an existing project:

```toml
# edgezero.toml — add the new id
[stores.kv]
ids     = ["sessions", "cache", "rate_limits"]  # ← new id
default = "sessions"
```

```bash
# One command per adapter you target — provision only touches its own
# local manifest + env file:
my-app-cli provision --adapter cloudflare --local
my-app-cli provision --adapter fastly     --local
my-app-cli provision --adapter spin       --local
my-app-cli provision --adapter axum       --local
```

Each re-run appends a fresh `[[kv_namespaces]] binding = "rate_limits"`
/ `[local_server.kv_stores.rate_limits]` / `key_value_stores +=
["rate_limits"]` entry and leaves everything else in place. Pair
with `--dry-run` if you want to preview the diff before writing:

```bash
my-app-cli provision --adapter cloudflare --local --dry-run
```

### Consistency

Ordinary Fastly and Cloudflare value lookups are **eventually consistent**.
[Record operations](./kv-records) make separate, explicit promises for authoritative
existence and partition pages on supported bindings.

- A value written at one edge location may not be immediately visible at another.
- `read_modify_write()` is **not atomic**. Concurrent updates to the same key may result in lost writes.
- **TTL**: `put_with_ttl` and `put_bytes_with_ttl` enforce a minimum of **60 seconds** and a maximum of **365 days**, inclusive, before delegating to an adapter. Spin KV does not support TTL, so the Spin adapter returns `KvError::Unsupported { operation: "put_bytes_with_ttl" }` for requests passing handle validation, without writing the value.

## Limits & Validation

`KvHandle` enforces the following portable policy limits before calling a
backend. These limits do not describe each provider's maximum capabilities;
backends can impose additional restrictions or reject unsupported operations,
such as DynamoDB's 384 KiB payload budget. Record metadata limits are listed in
[conditional records](./kv-records).

| Rule          | Limit                                |
| ------------- | ------------------------------------ |
| Key size      | Max **512 bytes** (Cloudflare limit) |
| Value size    | Max **25 MiB**                       |
| TTL minimum   | **60 seconds**                       |
| TTL maximum   | **365 days**                         |
| List page max | **1000 keys**                        |
| Empty keys    | Rejected                             |
| Reserved keys | `.` and `..` rejected                |
| Control chars | Rejected in keys                     |

Exceeding the TTL maximum returns
`KvError::TtlLimitExceeded { requested, maximum }`, with both fields expressed
as `Duration`. Other violations, including a TTL below the minimum, return
`KvError::Validation`. Both errors map to `400 Bad Request`.
Callers that previously matched excessive TTLs as `KvError::Validation` should
handle the new `TtlLimitExceeded` variant explicitly.

### Retention longer than one year

The 365-day TTL cap is a fixed `KvHandle` policy, including handles resolved
through `KvRegistry::named` or `KvRegistry::default`. Multi-year retention and
configurable caps are not currently supported. Excessive TTLs, including
`Duration::MAX`, are rejected before any backend write or expiry arithmetic.

Applications that previously warned and clamped every retention window to
`KvHandle::MAX_TTL` can instead attempt the configured TTL and explicitly
handle `TtlLimitExceeded`. For example, this application reports that the
requested retention cannot be honored:

```rust
use std::time::Duration;
use edgezero_core::error::EdgeError;
use edgezero_core::key_value_store::{KvError, KvHandle};

async fn persist_event(store: &KvHandle, retention: Duration) -> Result<(), EdgeError> {
    match store.put_with_ttl("event", &"example", retention).await {
        Ok(()) => Ok(()),
        Err(KvError::TtlLimitExceeded { requested, maximum }) => {
            Err(EdgeError::bad_request(format!(
                "Requested retention {requested:?} exceeds the supported cap {maximum:?}"
            )))
        }
        Err(error) => Err(EdgeError::from(error)),
    }
}
```

Alternatively, an application can deliberately select an allowed retention
window and retry, if its retention policy permits shortening it. Removing the
clamp alone still rejects multi-year writes; callers must handle that failure.
Applications requiring the full multi-year window need a future provider-aware
extension or a different storage path. TTL writes remain unsupported on Spin;
handling the cap error does not make that backend support expiry.

## Next Steps

- Check out the [demo app](https://github.com/IABTechLab/edgezero/tree/main/examples/app-demo) for a full working example.
