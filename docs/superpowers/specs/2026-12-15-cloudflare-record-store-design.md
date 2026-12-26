# Cloudflare native record store over sharded SQLite Durable Objects

Issue: #479 (DEC-8: native Cloudflare record store).
Revised 2026-12-17: one backend for all Cloudflare application KV.
Depends on: [Portable KV record contract](2026-11-13-kv-record-contract-design.md), [Stock celld record contract](2026-11-16-stock-celld-record-contract-design.md).

## Goal and scope

Enable EdgeZero's `KvStore` record contract (`RecordHandle`: generation-bearing lookup, atomic `Add` / `IfGenerationMatch` / `Overwrite`, authoritative exact existence, and strongly consistent partition listing) natively on Cloudflare Workers using **SQLite-backed Durable Objects** (`new_sqlite_classes`).

- Route every `[stores.kv]` ID through the same sharded SQLite implementation. Workers KV remains only for `[stores.config]`. No application data migration or compatibility adapter is required.
- Reuse the proven SQLite row/generation storage model from `services/celld-store`, adapted for direct in-Worker Durable Object bindings and horizontal partition sharding.
- Keep Spin's record store status unchanged (separate DEC-8 track, #484).
- Out of scope: Workers KV migration tools, hosted Cloudflare production capacity/load certification, multi-region active-active replication, Trusted Server integration (#1588/#1596), and Spin records.

## Architecture decision: sharding and storage backend

Workers KV cannot implement atomic conditional writes. Maintaining a second application backend would duplicate provisioning and failure handling before any external Cloudflare adoption. Ordinary KV accepts arbitrary valid keys and hashes the whole key; a record declaration changes placement to the application partition, not the backend. Both use the same 1 MiB body limit and cursor walk.

For a native Cloudflare record store, the following designs were evaluated against EdgeZero's record contract (specifically R3 ordinary/record coherence, R4 atomic Add/CAS, R8 strong partition listing, and R13 ordinary empty-prefix `list_keys_page("", ...)` verified by `assert_record_contract`) and Trusted Server's `EcRecordLayout` (millions of tiny partitions keyed by 64-hex IP hashes and per-EC withdrawal marker prefixes):

| Option | Write throughput & storage | Strong `list_partition` | Ordinary `list_keys_page("")` | Verdict |
| --- | --- | --- | --- | --- |
| **1 SQLite DO per store** | One object's throughput and storage limit | 1 DO hop | 1 DO hop | Simple, but every partition contends for the same writer |
| **1 SQLite DO per partition** | Scales per partition | 1 DO hop | Needs a separate partition directory | Coordinating that index adds another failure mode to writes |
| **Cloudflare D1** | One database processes queries serially | Single SQL query | Single SQL query | Conditional SQL is viable, but scaling writes requires routing across databases and separate cleanup scheduling |
| **Cloudflare R2** | Strong, conditional object writes | Strong prefix listing | Native listing | Object ETags do not supply non-reusable generations after identical rewrites or deletion/recreation; would need additional version and expiry management |
| **Fixed-bucket SQLite DOs (`N = 64`)** | Independent writers per shard, subject to skew and plan quotas | 1 DO hop | Cursor steps across all shards | **Selected**: no shared directory or cross-shard transaction |

### Why fixed-bucket sharding (`SHARD_COUNT = 64`) works cleanly

Every record operation already resolves a key's partition via the application-declared `RecordKeyLayout`. Hashing the partition prefix deterministically into a fixed bucket count (`SHARD_COUNT = 64`) separates concurrent writers across 64 independent Durable Objects without any coordinator:

```mermaid
flowchart TD
    Req["Worker request<br/>(KvHandle / RecordHandle)"] --> Mode{"Operation"}
    Mode -->|"Point op or list_partition"| Layout["Use full key or declared partition prefix"]
    Layout --> Hash["shard = u64_be(SHA-256(partition)[..8]) % 64"]
    Hash --> Stub["Single DO stub:<br/>edgezero-record/v1/{store}/{layout_id}/v{ver}/s64/{shard:02}"]
    Stub --> Txn["1 synchronous SQLite transaction<br/>(edgezero_meta + edgezero_rows)"]

    Mode -->|"Ordinary list_keys_page(prefix)"| Scan["Decode cursor: (shard_idx, inner_cursor)"]
    Scan --> ShardScan["Query shard_idx DO"]
    ShardScan --> Next{"More keys in shard?"}
    Next -->|"Yes"| Ret1["Return page + cursor(shard_idx, next_key)"]
    Next -->|"No, shard_idx + 1 < 64"| Ret2["Return page + cursor(shard_idx + 1, None)"]
    Next -->|"No, shard_idx == 63"| Ret3["Return final page + cursor: None"]
```

- **Single-hop hot path**: `lookup`, `insert` (`Add` / `IfGenerationMatch` / `Overwrite`), `exists_strong`, `delete`, `list_partition`, and all ordinary point operations (`get_bytes`, `put_bytes`, `put_bytes_with_ttl`, `delete`, `exists`) hit **exactly one** Durable Object.
- **No partition directory**: Ordinary `list_keys_page(prefix, cursor, limit)` (including empty `""` and cross-partition prefixes) steps sequentially from shard `0` to `63`. Returning a short or empty page while advancing `shard_idx` is explicitly permitted by EdgeZero's pagination contract.
- **Lazy shard creation**: Read-only operations (`lookup`, `exists_strong`, `list_partition`, `list_keys_page`) on a shard DO that has never received a write return miss / empty page **without creating tables or persisting SQLite state**, so scanning empty shards stays cheap.
- **Format stability and pre-freeze sizing**: `SHARD_COUNT = 64` is the initial baseline for `cf-rows-v1` (chosen as a minimum floor to scale to high RPS and large row counts). Keep `SHARD_COUNT` as a single named power-of-two constant embedded in both the Durable Object name (`s{SHARD_COUNT}`, e.g. `s64`) and every cursor, so hosted benchmarking can test higher counts (such as `128` or `256`) and adjust the constant before `cf-rows-v1` is frozen for production data. Once live data exists, shard count is never mutated in place; changing layout ID, layout version, or shard count requires an explicit store/format cutover, preventing silent split-brain routing.

## Durable Object packaging and binding model

### One shared Durable Object class

`edgezero-adapter-cloudflare` exports one Rust SQLite Durable Object class, `EdgeZeroRecordShard`, through `wasm_bindgen`. It uses the object’s `storage.sql` and `storage.transaction` APIs.

- One Durable Object namespace binding (default name `EDGEZERO_RECORD_SHARDS`, class `EdgeZeroRecordShard`) serves **all** logical KV stores in a Worker.
- Store isolation comes from the deterministic DO instance name:
  `edgezero-record/v1/<store_name>/<layout_id>/v<layout_version>/s64/<shard:02>`
  where `<store_name>` is resolved via the existing `env_config.store_name("kv", id)` (`EDGEZERO__STORES__KV__<ID>__NAME`), preserving environment overrides and aliasing semantics.
- The Worker build exports the class through the generated wasm-bindgen shim. The Worker template needs no Rust re-export.

### Routing and construction invariants

1. Both dispatch paths reject record requirements for undeclared KV IDs. No record ID list is duplicated in the manifest.
2. Each declared KV store opens the same namespace. By default the full key determines placement, even for keys that are prefixes of each other. This is not an enumerable record partition; only an explicit `app.require_record_store` exposes records. Ordinary and declared layouts have disjoint object names. Changing layout requires a cutover.
3. **Aliasing safety**: If two logical KV IDs resolve to the same `<store_name>`:
   - Both must either be ordinary-only, or both must declare the exact same `(layout_id, layout_version)`.
   - An ordinary alias sharing a backing `<store_name>` with a record-required ID fails construction loudly (`KvError::Validation`), matching `docs/guide/kv-records.md`.
4. **Probe-free binding validation (R11)**: A declared ordinary store opens on first use and caches the result only for this request. Record requirements open during assembly. Opening `CloudflareRecordStore` validates that the DO namespace binding exists on `env` and exposes callable `idFromName` and `get` methods, without issuing a mutating probe or instantiating a DO. A missing binding or a Workers KV namespace bound in its place fails with `KvError::OpenFailed` (never downgraded to Workers KV).
5. Manual `with_kv(binding)` opens a Durable Object namespace for the literal ordinary store `default`, independent of manifest selectors and layouts. It respects required vs optional binding errors.

## Storage schema and shard behavior (`cf-rows-v1`)

Modeled directly on `services/celld-store`'s `rows-v1` schema, with two `celld`-specific pieces removed:
- **No external HTTP auth/policy layer**: Calls stay inside the Worker runtime via direct DO stub invocation (`stub.fetch(...)`).
- **No `edgezero_mutations` retry ledger or `apply-before` header**: Stock `celld` required a ledger because its peer-tunnel transport automatically replays buffered DO requests. Cloudflare DO stub calls do not auto-replay mutations across peers, and EdgeZero's record contract specifies `KvError::MutationUncertain` without client replay.

### SQLite tables (per shard DO)

```sql
CREATE TABLE edgezero_meta (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  schema_version INTEGER NOT NULL,
  instance TEXT NOT NULL,
  allocator TEXT NOT NULL
);

CREATE TABLE edgezero_rows (
  key TEXT PRIMARY KEY,
  body BLOB NOT NULL,
  metadata TEXT,
  generation TEXT NOT NULL,
  expires_at_ms INTEGER
);

CREATE INDEX edgezero_rows_expiry
  ON edgezero_rows (expires_at_ms)
  WHERE expires_at_ms IS NOT NULL;
```

### Invariants

- **Generation allocator**: `allocator` is stored as a decimal-encoded `u64` string (avoiding SQLite signed `i64` / JS 53-bit precision limits). Every mutation (`Add`, `IfGenerationMatch`, `Overwrite`, ordinary `put_bytes`, `put_bytes_with_ttl`) increments `allocator` by 1 and stores the new value as `generation`. `delete` and TTL sweeps **never** reset `allocator`. Overflow at `u64::MAX` returns an internal error rather than wrapping.
- **Corruption guard**: If `edgezero_rows` exists without a valid `edgezero_meta` singleton row (or with an unsupported `schema_version`), every operation fails with an internal error instead of reinitializing `allocator` to `0`.
- **Lazy initialization**: Read-only operations check `sqlite_master` for `edgezero_meta`; if neither table exists, they return `None` / `false` / empty page without creating tables. Mutations create both tables and seed `edgezero_meta` (`schema_version = 1`, random hex `instance`, `allocator = "0"`) inside the mutation transaction.
- **Transactions**: `storage.transaction` encloses the SQL precondition, generation allocation and row mutation, plus any required `txn.setAlarm` call. Rejecting the callback rolls back both SQL and alarm state. Only a resolved outer transaction acknowledges a commit.
- **Ordinary vs. record coherence (R3)**:
  - Ordinary `get_bytes` / `exists` / `put_bytes` / `put_bytes_with_ttl` / `delete` on a record store resolve the key through `RecordLayout::resolve` first; keys outside the declared layout are rejected with `KvError::Validation`. Without a layout the shard input is the entire key, with the empty layout ID and version 0 reserved for that placement.
  - Ordinary `put_bytes` / `put_bytes_with_ttl` act as unconditional `Overwrite` with `metadata = NULL` and a fresh generation. No-TTL `put_bytes` sets `expires_at_ms = NULL`, clearing any prior expiry.
- **TTL and physical existence (R10)**:
  - `record_lookup`, `get_bytes`, `exists`, `record_list_partition`, and `list_keys_page` filter expired rows (`expires_at_ms IS NULL OR expires_at_ms > now_ms`).
  - `record_exists_strong`, `Add`, and `IfGenerationMatch` check physical row presence/generation until the alarm sweep removes expired rows (matching `celld-store`).
  - TTL inputs follow portable bounds (minimum 60s on ordinary `put_bytes_with_ttl`, positive ms rounded up through max 1 year on record writes; `None` stores `NULL`).
- **Alarm-based TTL sweep**:
  - An insert checks the earliest expiry in its transaction, even after a precondition conflict. A first fetch after activation or alarm failure also repairs missing alarms, without creating tables on empty shards.
  - Each alarm removes at most 256 expired rows and schedules its successor in the same transaction. Overdue work continues immediately. Future deadlines are coalesced to at least 60 seconds from now, without postponing an existing earlier alarm.
- **Limits** (reported via `RecordBinding`):
  - Key max: 512 bytes (portable `KvHandle` ceiling).
  - Metadata max: 1024 UTF-8 bytes (empty and absent metadata both normalize to `None`).
  - Body max: 1 MiB (well within Cloudflare SQLite DO single-row 2 MiB ceiling and internal request payload limits).

## Internal shard RPC protocol

Worker-to-DO calls use internal `stub.fetch(...)` over a fixed synthetic origin (`https://edgezero-record.internal/...`) with binary/JSON payloads (no base64 overhead needed for raw body on read/write, or compact JSON framing matching `celld-store`'s error categories):

| Endpoint | Purpose | Response |
| --- | --- | --- |
| `POST /v1/lookup` | Logical read (`key`) | `200` body + headers (`x-ez-gen`, optional `x-ez-meta`) or `404` |
| `POST /v1/exists-strong` | Physical exact presence (`key`) | `200` or `404` |
| `POST /v1/insert` | Conditional/unconditional write (`key`, `mode`, optional `gen`, optional `meta`, optional `ttl_ms`, raw body) | `204` written, `412` `PreconditionFailed`, `400` validation |
| `POST /v1/delete` | Delete value row (`key`), preserve allocator | `204` |
| `POST /v1/list` | Keyset pagination (`prefix`, optional `after_key`, `limit`) | `200` JSON `{ keys, next_after_key, instance }` |

Using raw HTTP body bytes with headers/JSON envelope for small control fields avoids base64 memory expansion inside Cloudflare Workers' 128 MB isolate memory ceiling.

Every reply carries `x-ez-record-protocol: cf-rows-v1`. The client checks this before interpreting status codes: an unrelated Durable Object’s generic 404 is not authoritative absence, and a bare 204 is not a write acknowledgement. The marker identifies the protocol, not the intended dataset.

### Error classification and uncertain mutations (R9)

- **Definitive pre-execution errors** (layout/key/TTL/cursor validation, missing DO binding): return `KvError::Validation` or `KvError::OpenFailed`.
- **Definitive precondition rejection** (`412`): return `Ok(RecordWriteOutcome::PreconditionFailed)`.
- **Ambiguous post-dispatch mutation failure** (`insert`, `delete`, `put_bytes`, `put_bytes_with_ttl` failing due to `stub.fetch` transport error, DO `overloaded` / `broken` / reset error, or truncated/unparseable response): return `KvError::MutationUncertain` and **never** retry automatically.
- **Read/list transport errors**: return `KvError::Unavailable` or `KvError::Internal`.

## Cursors and pagination

- **Partition listing (`record_list_partition`)**:
  - Validates complete partition via `RecordPartition` and routes to `shard(partition)`.
  - Uses SQLite keyset pagination on the primary key index (`WHERE key >= ? AND key < ? AND (expires_at_ms IS NULL OR expires_at_ms > ?) AND key > ? ORDER BY key ASC LIMIT ? + 1`), fetching `limit + 1` rows to determine exact continuation without extra round trips.
  - Opaque cursor encodes `{ v: 1, mode: "partition", store, layout_id, layout_ver, shard_count: 64, prefix, shard, instance, after_key }`.
  - Any mismatch in store, layout, shard count, mode, prefix, shard, or DO `instance` returns `KvError::Validation`.
- **Ordinary listing (`list_keys_page`)**:
  - Accepts arbitrary or empty `prefix`.
  - Opaque cursor encodes `{ v: 1, mode: "ordinary", store, layout_id, layout_ver, shard_count: 64, prefix, shard, instance, after_key }`.
  - Starts at `shard = 0`, `after_key = None`. When shard `s` finishes (`next_after_key = None`), returns the keys collected from `s` with cursor pointing to `(shard = s + 1, after_key = None)` if `s + 1 < 64`, or `cursor = None` when `s == 63`.
  - Every returned key must route back to the shard that returned it, using the same full-key or partition hash as point operations.
  - Partition cursors and ordinary cursors are never interchangeable (`mode` is checked strictly).

## Manifest, CLI, and Wrangler provisioning

Provisioning reads only the existing `[stores.kv]` declaration. Local and cloud modes reserve `EDGEZERO_RECORD_SHARDS` when at least one application KV ID exists. No selector, extra CLI trait or per-ID namespace is required. Only configuration stores use `wrangler kv namespace create`, `[[kv_namespaces]]` and tracked namespace IDs.

### Implementation sequence

1. Remove the selector and the Workers KV application adapter. Use the same store implementation for manual and registry dispatch; data sharing requires the same namespace, resolved store name and layout.
2. Provision the following binding and migration once when application KV is declared. Check collisions before creating configuration namespaces.

   ```toml
   [[durable_objects.bindings]]
   name = "EDGEZERO_RECORD_SHARDS"
   class_name = "EdgeZeroRecordShard"

   [[migrations]]
   tag = "edgezero-records-v1"
   new_sqlite_classes = ["EdgeZeroRecordShard"]
   ```
3. Exercise full-key and partition routing in the same Worker, including lazy ordinary opens, namespace failures, one-winner conditional writes and cursor traversal.

Existing operator migrations are preserved. If a rename involves the local shard class, or a transfer targets it, preflight stops before provisioning. The operator must verify the class history manually rather than risk a duplicate creation or a new empty store.
- Missing namespaces or Workers KV in place of a DO binding fail record assembly or the first ordinary operation; a foreign DO protocol fails the operation.
- SQLite Durable Objects are available on [Workers Free and Paid](https://developers.cloudflare.com/durable-objects/platform/limits/). Plan quotas and per-object limits apply.

## Acceptance criteria and verification plan

### Shared contract & unit tests

| Layer | What it proves |
| --- | --- |
| **Pure host unit tests** (`edgezero-adapter-cloudflare`) | Deterministic `SHA-256(partition) % 64` shard routing, DO name formatting, cursor encode/decode/tamper/mode/instance/layout rejection, aliasing conflict rejection, ordinary and record placement |
| **CLI provisioning tests** (`provision_local` / `provision_cloud`) | All application IDs skip Workers KV creation; `[[durable_objects.bindings]]` and `[[migrations]]` (`new_sqlite_classes`) upsert idempotently without disturbing config `[[kv_namespaces]]` or existing migrations |
| **Local `workerd` / Wrangler acceptance suite** (real Worker + real SQLite DO) | Runs `edgezero_core::record_store::contract::assert_record_contract` end-to-end against `EdgeZeroRecordShard` in local `wrangler dev` / Miniflare: `Add`, `IfGenerationMatch`, `Overwrite`, generation non-reuse after delete, ordinary/record coherence, Unicode keys & UTF-8 metadata, strong `exists_strong`, complete `list_partition` pagination, and complete cross-shard ordinary `list_keys_page("")` |
| **Provider-specific `workerd` tests** | Concurrent competing `Add` / CAS requests against the same key inside one shard DO (verifying exactly one winner and `PreconditionFailed` for losers), expiry hiding on lookup/list vs. physical presence on `exists_strong`/Add/CAS before sweep, alarm sweep cleanup preserving generation allocator, empty-shard ordinary scan without creating tables, missing/wrong DO binding failing loudly without mutating probe, ordinary KV round trips on the same DO namespace without exposing record operations |

### Evidence boundaries

- Host unit tests prove routing, cursor framing, manifest parsing, and CLI writeback—not SQLite DO transaction atomicity.
- Run the [Cloudflare record suite](../../../crates/edgezero-test-harness/SUITES.md#cloudflare-record-store) for local `workerd` evidence on the shared contract, competing writers, transaction rollback and real alarm delivery.
- Hosted Cloudflare account deployment, shard-count benchmarking (measuring sustained RPS, p95/p99 point-op latency, storage growth, and empty-prefix scan cost at `SHARD_COUNT = 64` vs. higher powers of two such as `128` / `256` before freezing `cf-rows-v1` for production), and Trusted Server identity integration (#1588/#1596) remain separate follow-up qualification work.
