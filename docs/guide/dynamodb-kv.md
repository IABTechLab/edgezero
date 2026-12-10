# Native DynamoDB KV

This page describes the ordinary `aws-dynamodb` format. For native conditional
records, partitioned storage and global Scan, see [conditional KV records](./kv-records).
The two modes are explicit and do not migrate each other's rows.

DynamoDB is an optional live KV provider for native Axum apps. It uses the existing
`Kv` extractor, `KvHandle` and per-ID registry. Config and Secrets Manager stores
remain independent startup snapshots. DynamoDB calls happen during KV operations,
not only at startup.

## Select a store

Enable `aws-dynamodb` on the generated Axum package, for example in
`edgezero.toml`:

```toml
[adapters.axum.build]
features = ["aws-dynamodb"]
```

`aws-stores` enables AppConfig Agent and Secrets Manager only.
Use `aws-stores,aws-dynamodb` to enable all three. DynamoDB is off by default and
its SDK is absent from settings-only, ordinary CLI/Axum, Agent-only and WASM
normal dependency graphs.

Declare a portable KV ID in the application as usual, then select its native
provider in an absolute bindings file:

```toml
version = 1

[kv.state]
provider = "aws-dynamodb"
region = "us-east-1"
table = "edgezero-kv-prod"
namespace = "checkout-prod/state"
```

Set `EDGEZERO__STORE_BINDINGS_FILE` to that file. Selection is explicit. A missing
feature, invalid binding or unavailable table fails before the listener opens.
There is no fallback to redb or another provider. A deployment with no local KV
IDs does not need `DATA_DIR`. Existing supplied/ready/deferred KV handles still
work and must not conflict with a binding for the same ID.

The SDK uses its supported operator-owned credential chain, including workload
roles and configured developer profiles. Do not put credentials in bindings,
images or application config. Region/table/namespace are explicit, and the
binding schema has no endpoint field. SDK profile and environment endpoint settings remain operator-owned. Set
`AWS_IGNORE_CONFIGURED_ENDPOINT_URLS=true` to ignore configured endpoint overrides.
See [credentials and permissions](./native-aws-stores#credentials-and-permissions)
for endpoint settings and SDK pins. Structural CLI validation makes no AWS request
and reports provider availability as unknown.

## Operator-owned table

Create the table outside EdgeZero, in the selected region. Startup accepts
`ACTIVE` and `UPDATING` tables only if they pass the same checks: the table name
matches, the table has no secondary or vector indexes, replicas, or global-table
metadata, and the primary key consists of exactly `pk` and `sk`, both String.
The provider uses these attributes:

| Attribute       | Role                                                       |
| --------------- | ---------------------------------------------------------- |
| `pk`            | Partition key, the configured physical namespace           |
| `sk`            | Sort key, the exact portable UTF-8 key                     |
| `v`             | Non-key Binary value, including empty values               |
| `expires_at_ms` | Optional Number, logical Unix epoch millisecond expiration |
| `ttl_epoch_s`   | Optional Number, background cleanup timestamp              |

Enable DynamoDB TTL on `ttl_epoch_s` for garbage collection. The provider does not
create or mutate the table or its TTL setting. Disabled cleanup retains expired
records and storage costs, although reads/listings still treat them as missing.

Grant the runtime role only `dynamodb:DescribeTable`, `dynamodb:GetItem`,
`dynamodb:PutItem`, `dynamodb:DeleteItem` and `dynamodb:Query` on the reviewed table
ARN. Restrict `dynamodb:LeadingKeys` to approved namespaces where appropriate.
Table creation, schema/TTL configuration and other publication permissions belong
to the operator role, not the application. The bounded startup DescribeTable
checks shape/status, not write permissions, workload capacity or deployed IAM
correctness.

Physical namespaces must be nonempty, control-free and at most 512 UTF-8 bytes.
Different namespaces isolate data in a shared table. Two bindings to the same
region/table/namespace deliberately share data. Choose an app/environment-specific
namespace rather than a bare common logical ID. One namespace can become a hot
partition; this provider does not shard or certify throughput.

## Semantics and limits

- Keys retain their exact UTF-8 bytes and portable 512-byte limit. No normalization
  or case folding occurs. Prefix listing uses Query, never a whole-table Scan.
- Writes default to a **384 KiB** payload cap and also check DynamoDB's **400 KiB**
  whole-item ceiling before I/O. The portable 25 MiB ceiling does not override
  these limits. Lowering `max_value_bytes` restricts new writes only. Get and
  Exists can still read values up to the fixed 384 KiB provider ceiling; a
  larger returned value is `Unavailable`, not a miss. There is no chunking,
  S3 fallback or truncation.
- Put replaces the whole item. Put without TTL removes prior expiration metadata.
  TTL uses millisecond logical expiry and rounded-up seconds for service cleanup.
  Get/Exists/List check logical expiry after the response. Reads do not delete an
  expired item, avoiding a race with renewal. Synchronize application host clocks.
- Get and Query request strong consistency in the configured region. Pages are
  not snapshots across calls. Concurrent mutations can affect later pages, and
  `KvHandle::read_modify_write` remains non-atomic. There is no CAS, lock, atomic
  counter or distributed identity-graph guarantee.
- Each list call makes one Query with an evaluated-item limit. DynamoDB's 1 MiB
  evaluated-data boundary and expired rows can produce short or empty pages with
  a cursor. Continue until `cursor` is absent, not until `keys` is empty. Cursors
  are bounded to 16 KiB and carry the physical region, table, namespace, prefix,
  and last evaluated sort key. Treat them as opaque continuation values, not
  authenticated tokens. Do not log cursors.
- One SDK attempt is made per operation, with no application retry loop. A timeout
  or error can follow a committed Put/Delete. Retrying from application code can
  overwrite or delete a concurrent writer's newer state. No exactly-once claim is
  made. Missing/expired items alone are successful misses; provider failures are
  errors, never misses.
- Default budgets are 5 seconds per operation, 1 second connect and 2 seconds per
  attempt. A binding's `[kv.state.limits]` table can lower `max_value_bytes` and
  set positive `connect_timeout_ms <= attempt_timeout_ms <= operation_timeout_ms`.
  Runtime calls receive fresh deadlines;
  the startup deadline is not reused after readiness. Dropping a future does not
  guarantee termination of credential subprocesses, DNS or socket work.

```mermaid
flowchart TD
    Binding[Validate every source and compiled capability] --> Setup[Bounded client and table setup]
    Setup --> Registry[Complete registry and application initializer]
    Registry --> Listener[Open listener]
    Listener --> KV[Handler uses portable KvHandle]
    KV --> SDK[One bounded live DynamoDB operation]
```

## Diagnostics and verification scope

At runtime, SDK failures such as access denial, throttling and timeout all return
`KvError::Unavailable`. EdgeZero does not log each failure or pass through SDK error
chains. Its diagnostics do not retain raw keys, values, credentials or cursors.

**SDK DEBUG/TRACE can expose stored data.** DynamoDB SDK request, response and model Debug
output can expose item keys and values, including binary bytes, without Secrets Manager's
sensitive-output protections. The managed Axum logger caps AWS SDK log targets at `INFO`, so
`EDGEZERO__LOGGING__LEVEL=trace` does not emit those records. The provider itself installs no
logger and does not change global logging. With `owns_logging = true` the application owns
these filters; review them before enabling SDK diagnostics. Do not assume
`LOG_SENSITIVE_BODIES=false` redacts DynamoDB model Debug.

Default verification uses deterministic fixtures and the actual SDK wire path
with explicit dummy credentials and literal-loopback endpoints. The advisory CI job
runs the [independent local-service suite](./native-aws-stores#account-free-integration-tests)
against DynamoDB Local, including base-table Query pagination across the 1 MiB
evaluation boundary. Neither suite proves AWS IAM, capacity, deployed service
behavior or global-table correctness. Real AWS acceptance requires separate
authorization and disposable-resource ownership.

See [native AWS stores](./native-aws-stores) for captured bootstrap and startup
composition.
