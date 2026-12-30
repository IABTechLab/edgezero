# Native celld stores

The native `celld-kv` provider gives an Axum application live KV backed by [celld](https://celld.dev). It talks over HTTP to the EdgeZero store service, a small Worker and Durable Object application in [`services/celld-store`](https://github.com/IABTechLab/edgezero/tree/main/services/celld-store) that the official celld release runs unmodified.

This page targets celld v0.6.3. Local tests do not establish fleet capacity, production bucket durability or deployment security.

```mermaid
flowchart TD
    App[Native app with celld-kv] --> Net[Private network, or a TLS proxy for authenticated mode]
    Net --> Listener[celld public listener]
    Listener --> Worker[Store Worker: token, grant, alias]
    Worker --> Object[One Durable Object per namespace]
    Object --> Gate[Reply held until the write is durable]
    Gate --> Bucket[Fleet followers and the S3-compatible bucket]
```

There is no celld config provider. Load application config through another provider and use celld for live KV.

## Build only the provider you use

Generated Axum targets forward the default-off feature:

```toml
[adapters.axum.build]
features = ["celld-kv"]
```

The provider crate's `kv` feature holds the HTTP client. Its settings compile without live transport dependencies, and applications never depend on celld or V8. AWS features and the `aws-stores` alias keep their membership. A deployment file cannot enable a provider the binary was built without; startup checks compiled capabilities first.

## Conditional records

Build with `celld-records` and select `provider = "celld-records"` for a declared
logical KV ID. Declare its layout through `App::require_record_store` before
provider preparation. The initializer acquires the existing prepared record
view; it does not reopen a provider.

The service in this revision supports record API version 1 over the same
`rows-v1` table as ordinary KV. Preparation reads its capability and instance.
Every operation on a record handle carries the expected instance, which the
service checks before effects. Ordinary replacements clear metadata and issue
a fresh generation. No-TTL replacements remove prior expiry.

The namespace allocator survives value deletion and sweeping. Conditional
writes and `records.exists_strong` use the retained row until physical cleanup.
Lookup, listing and ordinary `kv.exists` hide expired rows. On a record
binding, ordinary `kv.exists` uses the instance-checked value lookup, so it
fetches the value when present. Native celld retries are answered from the
mutation ledger, including the original precondition rejection; the Rust
client never retries automatically. Same-instance snapshot rollback is still
not detected.

See [conditional KV records](./kv-records) for the shared API, limits and
pagination contract. The generated feature is `celld-records`; the provider
crate feature is `records`. No celld config provider is added.

## Bind a logical store

The application declares logical IDs in `edgezero.toml`:

```toml
[stores.kv]
ids = ["state"]
default = "state"
```

A native deployment file selects the provider:

```toml
version = 1

[kv.state]
provider = "celld-kv"
endpoint = "http://celld-store.internal:8080"
store = "checkout-state"

[kv.state.access]
mode = "trusted-network"
allow_remote_http = true
```

`store` is an alias from the service policy, never a physical namespace. The schema rejects unknown fields, malformed endpoints, undeclared IDs and conflicting sources. Endpoints are HTTP or HTTPS origins without userinfo, query, fragment or path. Keys and aliases keep their exact case and UTF-8 bytes.

Select the absolute file path with `EDGEZERO__STORE_BINDINGS_FILE`. Different IDs can select celld, AWS, local providers or supplied handles. Celld-only bindings need no AWS credentials or local roots.

### Access modes

**Trusted network.** Every caller that reaches the service gets the policy's grants. Literal loopback HTTP needs no opt-in; remote HTTP needs `allow_remote_http = true`. That flag permits plaintext. It does not create network isolation. Restrict which workloads reach celld's public listener with your network policy.

**Authenticated.** The binding names a token variable:

```toml
[kv.state]
provider = "celld-kv"
endpoint = "https://celld-store.internal"
store = "checkout-state"

[kv.state.access]
mode = "authenticated"
token_env = "CHECKOUT_STORE_TOKEN"
```

Authenticated bindings require HTTPS. celld does not terminate TLS, so put a TLS proxy, ingress or service mesh in front of its public listener. The client verifies the certificate and disables redirects, ambient proxies, retries and decompression. HTTPS uses platform trust, such as the Linux system CA bundle or the macOS Keychain. Install a private CA in the platform trust store, or on Linux point `SSL_CERT_FILE` or `SSL_CERT_DIR` at the trusted roots. A trusted-network HTTP binding does not need a CA bundle.

Tokens are 32 to 512 header-safe ASCII graphic bytes. Generate random tokens and inject them through deployment secret management, never TOML or URLs. The environment runner captures each named token once at startup.

## Deploy the store service

Give the service its own celld fleet and bucket. celld runs one application per fleet.

1. Copy `services/celld-store/wrangler.template.jsonc` to `wrangler.jsonc` beside `src/`.
2. Write the policy into `vars.EDGEZERO_STORE_POLICY` as a JSON string.
3. Run `celld deploy <dir> --bucket s3://<fleet-bucket>`. Nodes adopt the new version within `CELLD_DEPLOY_POLL_S` (default 30 seconds) without restarting.

Keep the template's `name`, binding and class name. celld derives each Durable Object's identity from the script and class names, so a rename reaches new, empty storage. The client notices the changed store instance and fails rather than mixing old and new data; see [store resets](#store-resets).

The policy lists aliases and grants:

```json
{
  "version": 1,
  "stores": [
    { "alias": "checkout-state", "namespace": "production-checkout-state" }
  ],
  "access": {
    "mode": "authenticated",
    "tokens": [
      {
        "id": "checkout",
        "sha256": "<lowercase SHA-256 of the application token>",
        "grants": [
          {
            "store": "checkout-state",
            "operations": ["read", "write", "delete", "list"]
          }
        ]
      }
    ]
  }
}
```

For trusted-network mode, replace `tokens` with a `grants` list. The policy holds verifiers only, because celld `vars` live in the fleet bucket with the deployment. Unknown fields, duplicate aliases or token IDs, and unknown grant targets make every request fail with `unavailable` until a valid policy is deployed.

Replace a token by deploying a policy with both the old and new token IDs, rolling the application, then deploying without the old one. Revocation takes effect when nodes adopt the deployment.

### Deploy automatically

Run the deploy step from your manifests so operators have nothing to do by hand. A Kubernetes Job using the official image:

```yaml
apiVersion: batch/v1
kind: Job
metadata:
  name: edgezero-store-deploy
spec:
  backoffLimit: 3
  template:
    spec:
      restartPolicy: Never
      containers:
        - name: deploy
          image: ghcr.io/denoland/celld:0.6.3
          args:
            [
              'deploy',
              '/service',
              '--bucket',
              's3://celld-fleet',
              '--endpoint',
              'http://bucket.storage:9000',
            ]
          envFrom:
            - secretRef:
                name: celld-bucket-credentials
          volumeMounts:
            - { name: service, mountPath: /service, readOnly: true }
      volumes:
        - name: service
          configMap:
            name: edgezero-store-service
            items:
              - { key: wrangler.jsonc, path: wrangler.jsonc }
              - { key: index.js, path: src/index.js }
```

Create the ConfigMap from the pinned EdgeZero release. ConfigMap keys cannot contain `/`, so the `items` above put `index.js` back under `src/`:

```sh
kubectl create configmap edgezero-store-service \
  --from-file=wrangler.jsonc=./wrangler.jsonc \
  --from-file=index.js=services/celld-store/src/index.js
```

Use the same bucket credentials your celld nodes use, in celld's namespace, never in the application's. Re-running the Job with unchanged content redeploys the same code and keeps all stored data. The bucket names and endpoint are examples. Pin the celld image and EdgeZero release you tested.

The bucket must pass `celld diagnose`. celld's qualified stores are Amazon S3, Cloudflare R2, Tigris, Google Cloud Storage and Azure Blob Storage; test any other S3-compatible store before relying on it. Run at least two celld nodes, or every write waits for a bucket round trip.

Keep celld's internal listener unreachable from application workloads.

## Live KV behavior

KV preparation builds a handle without contacting the service. Startup success does not prove connectivity or grants. Each call has its own deadline.

| `[limits.celld]` key     | Default                    |
| ------------------------ | -------------------------- |
| `max_value_bytes`        | 1 MiB, the service ceiling |
| `max_remote_values`      | 1,024 logical bindings     |
| `max_metadata_bytes`     | 1 MiB                      |
| `max_page_bytes`         | 2 MiB, the service ceiling |
| `preparation_timeout_ms` | 30,000                     |
| `operation_timeout_ms`   | 5,000                      |
| `connect_timeout_ms`     | 1,000                      |

Set the celld policy either in `[limits.celld]` or with `with_celld_preparation_limits`. Setting both, or calling the method twice, fails startup. AWS limits are independent. Startup also fails if it needs more than 128 distinct clients. Client reuse requires the same endpoint, access settings and credential.

Keys are nonempty UTF-8, at most 512 bytes, with no control characters. Store aliases are at most 64 ASCII letters, digits, underscores or hyphens. Pages contain at most 1,000 keys. Service and provider cursors are capped at 2 KiB and 8 KiB respectively. A write above the configured value limit fails validation without contacting the service.

Binary and empty values stay distinct from missing keys. Missing delete succeeds. TTL is between 60 and 31,536,000 seconds; fractional durations round up and unsupported ones fail. TTL overwrite renews expiry. Plain put removes it. Reads, existence checks and listings hide a key from the moment it expires.

Listing returns one page in byte order, at most the requested size. Keep following the cursor until it is `null`; a short page can still continue. Pages are not a snapshot. Cursors bind the endpoint, alias, prefix and store instance, but never confer authorization.

Each namespace uses one Durable Object. Its owner handles all traffic for that namespace and serializes writes, which wait for durability. If the owner fails, the namespace pauses until takeover. Use separate namespaces for independent write-heavy data. Splitting an existing namespace across objects would change the storage format.

### Failed writes

The client sends each mutation once with a fresh `x-edgezero-mutation-id` and its remaining time budget, in milliseconds, in `x-edgezero-apply-before`. It never resends. A failed or timed-out mutation may have applied. A record binding reports that as `KvError::MutationUncertain`. The ordinary `celld-kv` provider returns `KvError::Unavailable`, which does not mention a possible commit.

Inside the fleet, celld can deliver one call twice when a peer connection fails after the owner ran it. Proxies can retry too. The service records each mutation ID in the same transaction as the write and answers a repeat with the first outcome for at least 10 minutes. A celld resend keeps the deadline stamped when the Worker first received the call. A proxy retry is a new receipt with a new deadline, so only the ledger stops it from applying: it can still apply if no earlier copy was recorded, or if the ledger entry has been swept. A mutation that reaches its object after the client's budget has passed, counted from when the Worker received it, is rejected without applying. The Worker never allows more than 10 seconds, which is also the limit for a request without a budget. Both times come from celld node clocks, so keep them synchronized well within `operation_timeout_ms`: if the node that owns a namespace runs ahead of the node that received a write by more than the budget, the write fails with a deadline error.

A failed write can therefore still land after the client reported the error, and after a later write to the same key. The client's timeout runs from when it sends the request, but the budget runs from the Worker's receipt. Delays before that point, such as a slow network or a proxy that buffers or retries the request, let it land later, as do clock differences between celld nodes. The ordinary KV provider still does not promise exactly-once operations from the caller's point of view, CAS or transactions.

::: warning Waiting and reading back is not enough
No finite wait or read proves that a timed-out ordinary write or delete cannot still commit. Reading the old value tells you neither whether the mutation already applied nor whether it can still arrive and overwrite your next write. Do not rely on waiting or reading back where a stale overwrite would be incorrect.
:::

For correctness-sensitive updates, use one of these instead:

- **[Conditional records](#conditional-records).** Write with `IfGenerationMatch`, or `Add` for a missing key. After `KvError::MutationUncertain`, look the record up and write the replacement with a condition based on that lookup. If both writes are conditional on the same state, whichever arrives second is rejected.
- **Application fencing.** Take an increasing token for each update from a strongly ordered source; record generations are not ordered, so they cannot serve as tokens. Each consumer keeps the highest token it has accepted, outside this value, and rejects lower ones. Ordinary KV stores a token but never compares it, so a late write still replaces the newer value. Fencing stops only consumers that have already accepted the newer token from acting on the stale value; any other consumer still accepts it. It does not restore the lost value.

Conditional records have limits:

- An unchanged generation does not prove that the earlier write is dead. It can still commit until another write changes the record.
- Every writer of the key must use a condition. `Overwrite`, `delete` and ordinary KV operations check no generation, so a late one can still replace or remove a newer record. There is no conditional delete.
- A late `Add` can recreate a key that was deleted, or that expired and was swept. A late `IfGenerationMatch` can revive an expired record that has not been swept. Where that matters, conditionally write a tombstone value without a TTL instead of deleting the key or letting it expire.
- `PreconditionFailed` on the replacement does not say whether your earlier write or another writer changed the record. Store an operation ID in the record to help tell them apart: finding your ID proves that your write committed, but not finding it proves nothing, because a later write may have replaced it.
- Restoring an older snapshot of the same instance can bring old generations back, and is not detected.

Provider errors and Debug output redact credentials and omit remote payloads, URLs and source chains.

### Store resets

Each namespace's storage holds a random store instance ID, created when that storage starts empty. A new or wiped bucket, a renamed script or class, or an alias pointed at another namespace all reach a different instance. Each KV handle pins the instance from its first response and fails with `KvError::Unavailable` when a later response comes from another one.

The pin never resets. After a reset, every call on a handle that saw the old instance fails until the application restarts, so restart the application after any reset. Ordinary KV requests carry no expected instance, so the service applies a write on the new instance and the client only learns of the change from the reply: a write that failed this way may already have committed.

## Validation and proofs

Offline validation is structural:

```sh
edgezero config validate --adapter axum \
  --store-bindings /etc/my-app/native-stores.toml
```

It does not resolve features, read tokens, contact endpoints or check grants.

CI runs deterministic loopback client, public-runner and generated-consumer tests. The Linux CLI suite also verifies the official celld v0.6.3 archive's checksum and release attestation, then runs the generated TLS consumer proof below.

The service unit tests run against real SQLite:

```sh
node --test services/celld-store/test/service.test.mjs
```

To run the TLS proof locally, use Linux, the official celld v0.6.3 binary, Node.js and OpenSSL. The proof trusts a temporary CA through `SSL_CERT_FILE`. It exercises `celld dev` behind a local TLS proxy, including binary and escaped keys, pagination, TTL expiry, restart and rejection of an invalid token:

```sh
CELLD_BIN=/absolute/path/to/official/celld \
EDGEZERO_GENERATED_TEST_TARGET_DIR=/absolute/path/to/disposable-build-cache \
node scripts/run_native_celld_integration.mjs
```

The fleet proof needs the binary, Docker and curl. It starts a disposable bucket container and two nodes, and drops one reply between them after the owning node has run the write. It holds celld's resend of that call until a later write to the same key commits, then checks that the client gets the first outcome and that the resend does not overwrite the later write. It then kills the owning node and checks that every acknowledged write survives takeover:

```sh
CELLD_BIN=/absolute/path/to/official/celld node scripts/run_celld_store_fleet_proof.mjs
```

The local fleet proof does not establish production capacity or uptime. Before production adoption, qualify the target bucket, network isolation, rolling upgrades and takeover under the expected sustained load. If one namespace cannot meet the workload's throughput or recovery needs, revisit the layout before storing production data.
