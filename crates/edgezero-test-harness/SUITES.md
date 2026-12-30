# Integration Suite Reference

Start with [the integration guide](README.md) for the per-adapter CI/local commands and
ownership map. This reference retains detailed assertions and historical observations;
older implementation checkpoints below are not current completion or qualification claims.

This standalone Cargo workspace tests provider HTTP behavior without changing
normal generated entry points. Run from the repository root:

```sh
cargo test --locked --manifest-path crates/edgezero-test-harness/Cargo.toml
cargo test --locked --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml -p fixture-core
./scripts/test_integration.sh --adapter fastly --suite smoke
./scripts/test_integration.sh --adapter cloudflare --suite smoke
./scripts/test_integration.sh --adapter spin --suite smoke
./scripts/test_integration.sh --adapter axum --suite smoke
```

The driver is the standalone native Rust `edgezero-test-harness` crate under `crates/`.
It has its own workspace and lockfile, separate from the runtime and fixture applications.
Its HTTP clients, controlled
loopback backend, process management, and evidence checks run outside the WASM
applications. The launcher uses `EDGEZERO_TEST_HARNESS_BIN` when supplied, otherwise Cargo.

### App-demo smoke

`scripts/test_integration.sh --adapter axum --suite demo-smoke` exercises the
actual demo CLI and HTTP routes, not the reusable app tested by `--suite smoke`.
Select `--smoke-kind kv`, `config`, `secrets` or `config_key_override` to
isolate a group. The adapter's CI suite runs all four. Fetch the app-demo
lockfile before offline builds. For Fastly use repaired Viceroy; Cloudflare
needs request-fidelity's npm install, worker-build and lock-matched wasm-bindgen.
Spin Cloud dispatch uses a recording executable rather than credentials.
Generated manifests, local store state and test secrets belong to a disposable
fixture, not the checkout.

### Fixture readiness

The runner now treats TCP readiness as provisional and requires responder identity on
the first prescribed response, with bounded startup and capture. See the
[startup contract](README.md#bounded-startup).
The Fastly assembly fixture explicitly enables `assembly-attestation`: bounded test-only
diagnostic metadata is added at the existing commit boundary, so the original canonical failure
can attest without a successful app or failed-app callbacks. The first prescribed response
still must match; missing/conflicting identity remains unverified/no-credit. Standard entrypoints,
canonical-response assertions and cleanup are unchanged; production and hosted guarantees are
not promoted by this instrumented-fixture evidence.

### Cloudflare record store

The Cloudflare CI suite builds and runs this fixture after ingress. To run
it alone from the repository root with Node and worker-build 0.9.0 on PATH,
use the request-fidelity fixture's pinned Wrangler 4.172.1:

```sh
fixtures="$PWD/crates/edgezero-test-harness/fixtures"
npm ci --prefix "$fixtures/request-fidelity"
cd "$fixtures/reusable-app/crates/fixture-cloudflare"
worker-build --dev . -- --locked --features records
node records.test.mjs "$fixtures/request-fidelity/node_modules/.bin/wrangler"
```

The runner uses Wrangler's local `unstable_dev` API with persistence disabled.
No Cloudflare account or deployed service is needed. The two intentional
undeclared record requirements log assembly errors and must return HTTP 500.

The unwrapped SQLite Durable Object runs ordinary full-key CRUD and pagination, the shared record contract, binary
and metadata round trips, cross-shard listing and concurrent Add/CAS. Separate
fixture namespaces exercise foreign responses, rollback, lost alarms, backlog
draining and allocator boundaries. This does not measure hosted latency or
capacity.

### Cloudflare Native Module Loading

The existing `serve.cjs` designates one native user-worker socket through the selected
Wrangler/Miniflare installation. The SDK's separate entry/control listener remains on a distinct
ephemeral loopback port and receives no harness traffic. Rust supplies a mandatory, sorted inventory of owned staged files,
bounded to 128 total file/directory entries, 64 MiB aggregate file bytes and eight directory
levels below the root. Empty/missing trees, symlinks, non-files and non-UTF-8 paths fail before
SDK materialization. These are fixture staging bounds, not provider memory guarantees or
protection against concurrent hostile filesystem mutation.

The launcher confines canonical file paths, uses the SDK's rule compiler/matcher, moves the
ESModule entrypoint first and converts explicit module definitions through the official SDK
converter. It does not discard module rules or retain a legacy constructor fallback. Module
contents stay out of process arguments. KV namespace IDs remain unchanged, with native
`resourcePersistencePath` rooted at `persist/v3` to match Wrangler's seed layout. Existing
startup attestation, sanitized diagnostics and memoized disposal remain required.

Earlier module-loading verification used Wrangler 4.131.0, Miniflare 5.20260910.0-alpha and workerd 2026-09-10,
with compatibility date `2026-04-22` and `enable_request_signal`. Both smoke modes pass,
including seeded config visibility and the declared-KV matrix. A separate diagnostic writes
namespace `...02`, stops the runtime and reads it in a fresh process before another write;
this is not an additional CI phase or hosted evidence. The complete lifetime suite still
fails its cold first case in two local runs, although each passes the other nine cases and
the complete SDK pending-body witness case. Keep these strict timing failures and qualification
gates open; loading a valid native manifest does not establish a timing or capability guarantee.

The direct request-fidelity routing probe retains its exact inputs, native log and process
identity under `cloudflare-routing` in the existing run directory, even on failure. The opt-in
`fidelity::tests::cloudflare_native_idle_versus_requests_term_diagnostic` compares an idle real
fixture with the original routing requests and retains both outcomes. It adds no CI phase or
qualification credit. Intermittent native TERM shutdown remains unresolved; the unchanged
five-second grace still fails when SIGKILL is needed.

## Outbound Cutover Gates

### Qualification Scope Amendment (2026-11-08)

AG approved HTTP/3 qualification per selected adapter/deployment and strict Fastly bodiless
suppression instead of bodiless SDK parity. The current inventory has 255 criteria / 514 legs:
all 511 original identities plus three HTTP/3 legs. All four HTTP/3 dispositions remain required
while unresolved; only an evidenced single-leg requirement-change may approve unsupported N/A.
Unknown support, disabled configuration or missing clients cannot waive a leg. See the
[runbook](acceptance/ts-outbound-qualification-runbook.md#per-adapter-http3-receive-qualification).
The framing suite separates six buffered parity comparisons from twelve bodiless reference
observations. Historical counts, hashes and failed captures below retain their original meaning;
neither this scope amendment nor a passing regression qualifies hosted behavior.

### Dispatch-Slack Retirement (2026-10-27)

The requester authorized removing the fixed 25 ms dispatch-slack guard and its test injection
helper. This supersedes the older slack-unchanged and slack-pending statements below, not their
historical measurements or failed observations. Original absolute deadlines, timeout attribution,
late-result rejection, B31 backend/timer policy and resource limits remain in force. Synchronous
SDK host calls remain non-preemptible; no capability level, blocking horizon or qualification is
promoted. EZ-3 inventory legs remain planned until real commands and sentinels exercise their full
assertions. Criterion text, source digests and historical evidence are unchanged.

### Scoped Timing and Integration Override (2026-10-24)

The requester's [scoped approval](../../docs/audits/2026-10-18-outbound-api-approval.md#scoped-timing-and-native-integration-amendment)
permits the [D1d Send-first checkpoint](../../docs/superpowers/plans/2026-10-18-trusted-server-outbound-03-drivers.md#send-first-checkpoint-2026-10-24),
not a qualification pass. The +5 ms diagnostic windows/tests remain measured qualification
targets, not hard scheduler guarantees. Keep every late/error observation and historical exit
unchanged; timing-only G2 failure no longer prohibits this scoped implementation. The optimizer
synchronous blocking horizon is explicitly **UNKNOWN** until provider evidence, not inferred from
timers or a Viceroy rejection. Hosted/performance qualification stays blocked.

The checkpoint uses the current trait and existing `execute`/`process_response`, leaving the
ordinary SDK send branch unchanged. Full EZ-1 settlement, Follow, engine and atomic trait migration
remain open. The later [scoped B31 approval](../../docs/audits/2026-10-18-outbound-api-approval.md#scoped-b31-implementation-approval)
implements only the existing aggregate backend identity/timer policy; slack, readiness and resource gates remain open;
typed body-error preservation and fresh-readiness/subsequent-read safety remain requirements.
This override governs older implementation-stop wording below without changing diagnostic
acceptance tests, 255 criteria/511 legs, IDs, statuses, applicability or comparison requirements.

### Focused Assembly Checks

```sh
scripts/test_integration.sh --adapter fastly --suite assembly
scripts/test_integration.sh --adapter cloudflare --suite assembly
scripts/test_integration.sh --adapter spin --suite assembly
```

The Cloudflare/Spin assembly suite also checks managed logging through actual `wrangler dev`
and `spin up` stderr: absent/invalid/mixed-case levels, all six filters, boot Warn/Error under
ordinary Off, immutable repeated initialization and the application-owned negative control.
It compares records before/after rejected configuration changes. Cloudflare starts the Off case
with an assembly failure; Spin records the failure without assuming instance reuse. Spin first
attests its general assembly guest with a healthy request because canonical detached failures
intentionally have no application headers. No startup-identity gate is bypassed.

Fastly's assembly build also checks standard, custom-retained and custom-single managed
logging. It stages one production-Info wasm and changes only local Config Stores for
absent/missing-key/Info/Debug/mixed/Off/invalid/oversized/owned controls. Bounded named-endpoint
receipts must preserve record targets and boot filtering. Reused cases require the same
instance; explicit reinitialization checks level, endpoint and stdout conflicts without
changing filters. The negative benchmark now deliberately changes settings, because identical
managed initialization is idempotent. These are local runtime observations, not hosted evidence.

This local-only suite exercises the standard entrypoints and the same app-free canonical
error delivery used by custom retention recipes. It checks typed JSON/status/retry headers,
HEAD suppression, internal redaction and one full boot log per failed attempt. Retained
503-to-200-to-200 cases require two builds, shared instance identity and persistent successful
state. Fastly additionally checks configure-failure state release and detached commitment
reports. Instance turnover never counts as a retry pass. Axum's distinct
fail-before-bind behavior and boot diagnostics are covered by its native startup tests.

Use the explicit Cloudflare tool overrides documented below. Runtime processes, compiled
artifacts and JSONL evidence are scoped to the run directory. Results are working-tree
characterization, not hosted qualification; this suite neither changes capability levels
nor closes the separate Fastly readiness/scheduling gate.

Persisted CI artifacts are capped at 4 MiB. The shared JSONL reader also rejects
more than 512 records for general CI evidence, or 1,024 for the expanded wire
inventory. It rejects an excess record before deserializing it and never truncates
an artifact to obtain a passing result. Framing receipts are serialized together
with their newline before writing; this does not assert provider-level atomic I/O.

### Qualification Inventory

Start with the implementation plan's
[current delivery dashboard](../../docs/superpowers/plans/2026-10-18-trusted-server-outbound-implementation.md#current-delivery-dashboard-2026-10-27)
for shipped checkpoints, unfinished implementation and blockers. Its requirement table tracks
task-level progress; this inventory tracks criterion/environment execution readiness and the
qualification checker validates separate evidence. These are not interchangeable completion claims.

The acceptance inventory is `acceptance/outbound-cutover-cases.json`. It records acceptance criteria,
including the unnumbered lists and consumer end-to-end prose checks, expanded into individual
environment legs. Source and criterion SHA-256 digests require explicit review when the
requirements change. A split criterion retains its source ID and adds a letter to its case ID;
cache parity and fresh-execution pooling are separate cases, not one passing result.
The checker's reviewed leg-set digest also rejects deleted environment/split legs. Supplemental
template/demo checks cite normative EZ-24.12 directly rather than reusing a consumer assertion.

```sh
cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml evidence::cutover
scripts/test_integration.sh acceptance --manifest
scripts/test_integration.sh acceptance --help
```

Run these commands from the repository root. Manifest validation accepts pending decisions and
planned commands; it is not qualification. Per-case sentinels and `outbound-cutover` commands are
implementation targets, not existing passing tests. `consumer-runbook` and `hosted-runbook` denote
external execution recipes whose owners must replace them with exact runnable commands before
setting a leg to `ready`. No staging deployment or approval is inferred from this inventory.

Acceptance policy, sentinel selection, draft assembly, frozen export and report/release validation
have one owner: `src/evidence/cutover/`. The former JavaScript checker and tests are removed; there
is no old-command wrapper. `scripts/test_integration.sh acceptance` is the normal Cargo launcher.
Every mode uses the same explicit `--inventory FILE` override; positional inventory arguments
are removed rather than retained as a second spelling.
CI builds the native harness once and shares `EDGEZERO_TEST_HARNESS_BIN` with inventory guards;
guards never invoke Cargo to obtain sentinels. Explicit-sentinel guards do not need that variable.

The colocated tests retain the migration's 223 captured parser/policy/selection scenarios and
140 original test titles in `reviewed_cases.json.gz` (bounded to 8 MiB when expanded). This is
immutable regression data, not an executable second validator or qualification evidence. Its
source/inventory hashes intentionally require review when the inventory changes. Native tests
separately exercise assembly, release mutations, safe integers, file limits, FIFO/symlink
rejection, authenticated bytes, dirty/hidden-index sources and exclusive output. Parsed Rust
ASTs and YAML bind executable selectors, paired guard arguments and canonical CI owners;
reviewed definition fingerprints include signatures, registration attributes and enclosing
owners, not comment text. Changes to those fingerprints require explicit review, not automatic
regeneration. The existing supervised Rust subprocess helper covers the public command without
provider tools or fixture initialization. No acceptance identity, pending approval or hosted gate
is promoted by this tooling migration.

Specifically, `implementation: planned | ready` means the declared leg's command/sentinel is
planned or implemented and executable with its full assertions. It does not mean the corresponding
feature is absent or qualified. EZ-23 local criteria 01-12 bind guarded Cargo tests and the
existing Axum CI job. EZ-9 core criteria 01-15 bind all 51 redirect tests, and EZ-6 core criterion
22 binds five mixed-observation/receipt-recovery tests through the same inventory guard.
EZ-6 core criteria 13/15/17 bind facade upload rules, cutoff-equality and recorded-undelivered
cancellation. EZ-7 core criteria 01/02/03 bind marker limits, same-handle inheritance and
upstream-marker preservation. EZ-4 core criterion 01 binds connect-setting carriage; EZ-5 core
criteria 01/02/03/10/11 bind original coding, encoded/final limits, exact partial ranges, identity
limits and shared-head normalization/body disposition. EZ-1 core criterion 07 binds forwarding
with empty chunks, expired budgets, dispatch-lazy POST, buffered/taken and failed-read controls.
EZ-3 core criterion 04 binds the literal two-slot completion/input-order clause, not Fastly's
known-origin registration SHOULD. EZ-9 runtime criteria 16/17 bind the complete four-adapter wire
matrix. EZ-1 Axum HTTP/1 criteria 01/04/08 bind actual forwarding, five-byte rejection with
pipeline safety, and certified-empty forwarding after the inbound deadline. Each adapter's
EZ-5 unit criteria 09/10/11 bind native head/source bodyless, independent-cap and normalization
matrices. Spin combines its adapter-visible shared-head boundary with SDK disposal and real-wire controls.
Axum EZ-1 criteria 09/10/11/12/14 bind actual ingress through Send, Begin, Follow and batches:
exact POST bytes and framing, bodyless OPTIONS/DELETE, dispatch before collection, one streamed
inbound settlement across redirects, cached-empty batching and unread unsupported-option refusal.
The inventory is authoritative for current planned/ready totals. EZ-6 criterion 22's four
adapter legs require both
the six-case native batch-recovery matrix and `EZ-6/acceptance/22@unit/core` as a same-candidate
companion. Core retains the five private identity/duplicate/conflict tests; no receipt constructor
or identity mutator is added for testing. The release checker rejects missing, failed,
wrong-candidate or corrupted companion evidence, as well as deleted/substituted bindings.
The runtime marker ends in `_runtime` and is not a standalone whole-criterion proof.
EZ-23 criterion 13 remains planned for consumer-owned gaps. G1/Q3 must reconcile other bindings.
A `ready` leg also needs applicable, passing exact-candidate evidence before release credit;
do not promote it solely from a checkpoint test count or green CI.

The ordinary Axum ready legs share one full correctness suite command:

```sh
scripts/run_test_nonzero.sh --inventory axum/native-tcp,unit/axum,axum/http1,axum cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features axum,test-utils --all-targets
```

The pending-upload correctness test keeps original deadlines, typed 408/504 results,
no-early terminal/client ordering, no-origin/Pending witnesses and exactly-once cleanup,
with finite 50 ms scheduling headroom. It cannot certify the +5 ms timing target.
`EZ-1/acceptance/06@axum/http1-chunked` remains bound only to the original strict sentinel:

```sh
scripts/run_test_nonzero.sh --include-ignored --inventory axum/http1-chunked cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features axum,test-utils --lib connection::tests::
```

Run that explicit qualification command with `EDGEZERO_TEST_HARNESS_BIN` set to the built
harness and retain `outbound/redirect/axum/qualification-tests.log`. It still requires 205/105 ms.
Ordinary CI leaves strict timing unverified; a missed +5 ms window remains a failure. A passed
correctness-only log, ignored strict test or missing strict pass is rejected as qualification.

The guard selects the exact declared command as well as the environment. This keeps Rust test
names separate from wire-report markers sharing an environment. A missing command/group match
fails before execution; no additional CI test-name list is maintained.

### Mixed Batch Recovery

The native wire runner requires one explicit adapter and includes six batch cases:
mixed check/next/collect and fresh collection, each
with Completed, Cutoff and exact typed progress failure. Three gated native HTTP requests per
case preserve the first two original receipts and elapsed values. Failed insert/merge attempts
restore the owned outcomes from both equal-sized batches. Foreign probes fail preflight, so
the bounded origin sees exactly 32 requests, independently of the existing redirect inventory.
Successful evidence has one `batch-recovery-inventory` and six `batch-recovery-case` records;
readback rejects omissions, duplication, altered states/bytes/observations and any failure record.

Axum, Fastly and Spin run it within their existing CI wire phase. Cloudflare's focused command
is recorded in the inventory and requires the local workerd, Wrangler and matching guest build
tools described below. Its modern fixture date uses default weak references; dates before
2025-05-05 need explicit `enable_weak_ref`. No runtime pin or provider support claim changes.
Cloudflare batch and redirect evidence share the same full wire command and artifact; the
temporary batch-only selector is removed. The initial inspector-enabled full run aborted
workerd on malformed gzip. A controlled inspector-only toggle reproduced that failure, while
the same Rust guest/origin passed without network inspection. That checkpoint used the public
Wrangler API with `dev.inspector: false`, retaining config, bindings, KV persistence and
the original 68/84 redirect plus six/32 batch inventories. The inspector defect remains open;
this is not a provider repair or hosted qualification. The first Spin rerun also failed startup
identity checking before an isolated unchanged-code pass. Failed attempts remain negative evidence.

### Cloudflare Runtime Launch

The Rust controller resolves Node and the selected `WRANGLER_BIN` npm executable and invokes
the small `fixture-cloudflare/serve.cjs` bootstrap. Wrangler must resolve from that exact
installation; shell/version-manager wrappers cannot silently fall back to another package.
The bootstrap now uses public `unstable_getMiniflareWorkerOptions` and Wrangler's selected
Miniflare dependency to start the designated HTTP socket directly at the user worker's default
entrypoint (`unsafeDirectSockets`, `proxy:false`). `unsafeGetDirectURL` must identify that exact
loopback address; there is no fallback to Miniflare's entry URL. The entry/control listener remains
on a distinct ephemeral loopback port, not another application transport. Previous captures that
used `worker.ready` traversed Miniflare's entry worker, whose flags differ from the guest's; they
do not establish an end-to-end request-abort signal chain. The previous dev-proxy launcher
is removed, not retained as an alternate path. Compatibility date/flags, module rules, staged
module root, variable overrides and KV namespace IDs are preserved; `<persist>/v3` matches the
existing CLI seed. Unsupported defines, external workers, remote bindings and service/proxy
configuration fail closed. Inspection, live reload, telemetry and remote metadata lookup are off.
An emitted `rootPath` must equal the directory of the owned absolute config path; foreign and
relative roots are rejected before construction. Omission retains the SDK default. The local
Wrangler 4.131.0/Miniflare 5.20260910.0-alpha pair additionally requires a manifest/module migration:
the old constructor is rejected and the official converter refuses `modulesRules`. Its failed
lifetime runs remain unverified; passing SDK-reader unit tests do not qualify that runtime boundary.
Readiness must report the configured loopback address. Runtime errors use a sanitized logger,
while guest console telemetry remains separate. Startup/signal/error paths share exactly-once
`dispose`; readiness alone is not a runtime-lifetime guarantee. Rust owns
startup deadlines, HTTP assertions, process-group cancellation, escalation and cleanup checks.
Console/lifecycle telemetry and seeded KV bindings remain covered by the same smoke suite.
No SDK/runtime pin changes or extra CI job accompany this launcher change.

The dev proxy withheld a pending-upload 400 after EdgeZero had returned it with zero body polls;
disabling Wrangler's unused-body middleware alone did not repair that behavior. The identical
request and guest pass through the native listener without completing or draining the upload.
This test-launcher replacement does not change `edgezero serve`, build/deploy commands or hosted
support declarations, and it does not repair the separate Wrangler dev-proxy behavior.

### Real-Ingress Forwarding

The existing wire phase also runs one shared forwarding handler through real adapter ingress:
17 Fastly cases and 18 each on Cloudflare and Spin. GET/HEAD cover absent framing, explicit CL=0
and terminating-only chunks. Other cases cover five-byte GET rejection, POST/PUT/PATCH `abc`,
lengthless OPTIONS/DELETE, Begin before collection, streamed-Begin refusal, cached-empty batch,
one-settlement 307 following and a pending unsupported request with zero reads. Cloudflare and
Spin add expired-inbound-deadline controls; Cloudflare records original body presence and keeps
the unknown-body outcome conditional, while Spin uses its explicit CL=0 exception.

Token-bound origin receipts retain method, port, raw framing, encoded bytes and decoded payload.
An origin barrier proves Begin dispatch before collection. Passive guest counters preserve the
original buffered/streamed representation and errors; Fastly also records backend/configuration
counts, requiring zero setup for rejected requests. Each group reuses the bounded origin and
existing capture/deadline limits, joins cleanup, then reopens its persisted evidence before
printing acceptance sentinels. Parent validation requires the group; mutations reject omission,
duplication, reassociation, impossible source reports, unframed/trailing bytes and cleanup failure.

Spin additionally forwards separately bounded 4096-byte declared/unknown streams. The origin
requires exactly CL=4096 without TE, or unknown-length chunking respectively; raw-byte replay,
both records and exactly two cleaned-up origin exchanges are required in saved artifacts.
The original eight-byte controls and validators retain their bounds. Five active-P3 pump probes
gate a second chunk on first-prefix receipt and check short EOF, overrun before its chunk is
written, simultaneous cap/length overflow, typed source error and reader abandonment. Short/long
keep the completion peer live but unpolled until local failure; they cannot pass by awaiting
abort acknowledgment. Post-error source polls trap. The runtime forbids intra-component reads
of the resource-bearing completion future, so these local probes do not read that future or
claim full HTTP completion; the two real origin exchanges establish the actual HTTP boundary.
All new records remain local supporting evidence with `qualification:false`.
Chunk boundaries are not prescribed. Existing redirect, batch, marker and normalization counts
stay unchanged. The separate co-located Axum pending-body TCP proof covers criterion 06's
unchanged 200/205 ms and 100/105 ms windows, including 20 ms of work before forwarding under
the original ingress deadline. Its actual Pending witness has a ready-error negative control.
The existing grouped native phase requires both tests and retains `native-tests.log`; passing
libtest output proves the assertions, while focused `--nocapture` runs retain numeric samples.
These measurements use complete framed responses, not later connection cleanup. Hosted and
consumer criteria and the unrelated strict lifetime probes remain separate gates.

The paired origin serves one exchange per connection and explicitly advertises `Connection: close`.
The shared reply model also supplies this field to header accounting; it is not a renderer-only
addition. Normalization controls append `close` without losing their named-hop nominations or
adding a duplicate Connection field. Exact marker-count and byte boundaries use adapter-visible
fields, including the close field where exposed. Spin hides Connection in its WASI response, so
its original five-field count boundary remains unchanged. Marker-off must fit exactly and adding
the synthetic marker must still overflow; no field is exempt from actual adapter accounting.
This fixes the test origin's connection lifetime, not production pooling/retry policy or provider
raw-header fidelity. Retain failed CI artifacts and both visibility controls.

The pinned inspector's [network preview](https://github.com/cloudflare/workerd/blob/v1.20260415.1/src/workerd/io/worker.c%2B%2B#L4389)
decompresses bodies independently of the application's manual-fetch policy. Enabling only CDP
`Network.enable` reproduces its fatal malformed-gzip error. Keep inspection disabled for these
runtime acceptance runs; do not reinterpret the retained inspector-on failure as passing.

### Encoding Runtime Proofs

The existing wire phase also owns 9 encoding cases per adapter and two extra Cloudflare relay
cases, totalling 38 cases/42 origin requests. It reuses the shared coding/relay action and one
canonical request builder/reporter; the old 24-case coding/relay groups remain unchanged.
Eight singles vary decoding, buffering and absent/exact `gzip, br` negotiation. A real two-slot
batch mixes Original and Decode. A separate bounded origin cohort records actual negotiation
and echoes token/slot identities; Original uses a one-byte decoded cap and zero decoder allowance.
Both Cloudflare relay modes verify binary downstream payloads and surviving representation fields.
Observed downstream length is recorded, not prescribed beyond matching any emitted length.

The origin joins collectors/workers and rejects unframed bytes within its bounded trailing check.
Persisted readback and parent validators require every case and successful cleanup before credit.
Negative controls cover missing/duplicate/reassociated evidence, impossible metadata, duplicate
header values, malformed/partial clients, partial receipt failures and corrupted relays. Fastly
04/05/06, workerd 04/05/07, and Axum/Spin 04/05 sentinels name only these local proofs. No new
suite, job or selector is added; frozen-candidate, consumer and hosted qualification stay separate.

### Core Guard

The core legs discover their bound primary/additional sentinels before running one outbound suite:

```sh
scripts/run_test_nonzero.sh --inventory unit/core cargo test --offline --locked -p edgezero-core --features test-utils --lib
```

The core policy bindings cover actual facade calls, not only validation helpers. A one-second
connect setting retains its full aggregate budget through parts rebuilding and redirect hops.
Upload controls observe rejected Begin source polls and exact transport payloads; the private
recorder's 64-byte drain is only a fixture bound. The off-configured marker handle is exercised
through Send, Begin and exactly two inherited batch slots. Coding bundles preserve exact range
headers and independently exercise encoded, decoded and final caps. These bindings do not close
their provider legs or authorize pending scripted-client or representation-metadata changes.

Shared-head controls inject provider-inexpressible fields before normalization; they do not
certify provider raw-header fidelity. Both decoding choices and response modes retain normalization
precedence, opaque coding passthrough and identity decoded caps. HEAD/304/204 and both 205
dispositions preserve suppression and release source/owner resources before collection. Conditional
metadata criteria 11b/12 remain planned, independently of the core criterion 11 binding.

The native adapter matrices use the production head conversion and SDK body reader, under both
decoding choices and response modes. Spin binds the bodyless matrix through the eager component
and independent-cap criterion 10 through the real host-wire matrix. A generous reporting collector cannot manufacture the
tested final-buffer overflow. Fastly's test-only lease witnesses prove release of EdgeZero's
encoded stream, not host-side interruption or delivery. Provider-inexpressible fields are injected
only at the explicitly labelled shared-head boundary; they do not establish raw-header fidelity.
Axum's existing `--suite ci` also builds and stages its executor-ownership binary with
`-C panic=abort`. It requires live scheduling without an ambient LocalSet, rejects foreign
and dropped owners in Send/Begin/Batch before body polling, and checks upload release.
It reuses the existing supervised process runner and does not create another transport.

Cloudflare and Fastly use one inventory-guarded library suite each. Spin has one local/CI entrypoint:

```sh
scripts/test_integration.sh --adapter spin --suite ci
```

The suite runs the feature matrix, native tests, synchronous WASI SDK contracts,
async CLI component, actual HTTP wire matrix and ingress probes as distinct phases.
The CLI and HTTP components live in `crates/fixture-spin-async` and
`crates/fixture-spin-wire` in this workspace; unit/SDK tests remain in the adapter crate.
Pinned Wasmtime and Spin must already be installed (`WASMTIME_BIN`/`SPIN_BIN` may select them).
The Rust runner checks every ready runtime-owned `unit/spin` marker in its owning phase and
reopens the persisted JSONL to validate complete wire, policy and representation inventories.
The wire component also projects injected SDK TLS-alert, unknown DNS-rcode and internal-error
payloads through the real adapter mapper inside Spin 4.1. It checks retained numeric values and
text-free diagnostics/wire output. This is runtime projection evidence, not a real DNS/TLS outage.
The capability-metadata row is separately owned by the existing exact CLI command in Unit Settings;
it cannot use an SDK log as a substitute.
Criterion 11 requires both native shared-head tests, the CLI component's native SDK bodyless/205
proof, and eight real-wire 200/206 representation controls. Pending source polls are distinct from
delivered items; the 205 producer join is deadline-bounded. Readback rejects missing proof phases,
foreign origin receipts, altered effective request settings and HTTP response/report disagreement.
Per-phase logs and artifacts are retained under `outbound/redirect/spin/`,
with wire records in `wire/events.jsonl`. The synthetic
full-body probe hit Wasmtime 48.0.2's unsupported intra-component non-numeric future boundary;
its unqualified failure log is `/private/tmp/edgezero-spin-policy-intra-component-failure.log`.
The unusable probe is removed. Criterion 10 now uses 26 serialized actual-client wire cases:
identity with decoded cap 10 and encoded/final caps 20 under both decoding choices and modes,
declared and observed 10/11-byte bodies, plus original gzip with zero decoder budget and independent
23/22-byte transport/final boundaries. A test-only probe requires actual native-head attachment,
counts source polls and witnesses local source release without retaining the SDK reader. Declared
rejection must occur during send with zero polls; observed streamed overflow occurs during body
collection. The reporter's 1024-byte bound cannot manufacture the expected cap failures.
The marker is emitted only after all 26 distinct cases, their exact origin receipts and runtime/origin
cleanup pass. Criterion 11 still requires extending the existing real host-wire fixture,
not bypassing trailer or completion acknowledgement. A host library test is not a
substitute for that SDK execution. Grouped inventory selection requires at least one
ready sentinel in every selected environment and deduplicates names before the one suite run.
This binds local execution only, without adopting optional metadata or qualifying hosted behavior.

### Unit Settings

Twelve additional blocking legs reuse existing owners: EZ-4/02 (zero connect timeout) and
EZ-4/04 (capability metadata) on every adapter, plus EZ-8/03 (optimizer readback or unsupported
modes) in core and on Axum, Cloudflare and Spin. That checkpoint starts at 147 ready/364 planned;
Provider Boundary below adds four more. No CI job, phase or per-test YAML list is added.

The zero-timeout helper uses actual native clients through Send, Begin, Follow and Batch;
counted pending GET sources, timer tripwires and expired positive-setting controls establish
preflight precedence. Batch retains its required buffered-empty body shape. Core readback
compares all populated optimizer options with the original across parts rebuilding and both
recorded prepared Follow hops. Non-Fastly adapters reuse their four-mode unsupported checks.

Core uses the guard above. Axum uses its existing grouped native suite; Fastly and Cloudflare
use their inventory-guarded WASM libraries. Spin's synchronous SDK phase owns its zero-timeout
and unsupported-option tests; missing, ignored and wrong-phase markers fail readback. Capability
metadata is separately owned by the existing CLI-only guard, once per adapter:

```sh
scripts/run_test_nonzero.sh adapter_capability_matrix_matches_contracts cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features cli --lib adapter_capability_matrix_matches_contracts
scripts/run_test_nonzero.sh adapter_capability_matrix_matches_contracts cargo test --offline --locked -p edgezero-adapter-cloudflare --no-default-features --features cli --lib adapter_capability_matrix_matches_contracts
scripts/run_test_nonzero.sh adapter_capability_matrix_matches_contracts cargo test --offline --locked -p edgezero-adapter-fastly --no-default-features --features cli --lib adapter_capability_matrix_matches_contracts
scripts/run_test_nonzero.sh adapter_capability_matrix_matches_contracts cargo test --offline --locked -p edgezero-adapter-spin --no-default-features --features cli --lib adapter_capability_matrix_matches_contracts
```

Raw capability logs bind `outbound/unit/{adapter}/capabilities.log`; the other unit owners bind
their existing raw logs, with Spin SDK output under `outbound/redirect/spin/sdk-tests.log`.
Exact commands and sentinels are in the acceptance inventory. Fastly timeout-setter observation
and hosted optimizer performance remain planned; nearby helper tests do not substitute for those
assertions. The separate focus compiler owner is described below.

### Provider Boundary

EZ-4/01 on Axum, Cloudflare and Spin and EZ-8/03 on Fastly reuse their existing unit owners,
bringing that checkpoint to 151 ready/360 planned, unqualified. Each requires its same-candidate
core companion for request readback, rebuilding and prepared-hop carriage. The checker rejects
deleted/substituted companions and grants no credit without matching passing evidence.

Axum proves acceptance with both 1 ms and 1 s settings on one pooled connection, plus governing
deadline attribution. Cloudflare uses its real client and existing SDK fetch probe with a paired
clock/timer; an accepted connect setting cannot introduce an early timeout, and aggregate expiry
aborts once. Spin's SDK phase calls production `request_options` and reads actual host getters,
not an injected setter recorder. Missing or wrong-phase Spin markers fail persisted readback.

Fastly's existing private capture fixture now supports scripted heads without changing its
default pending-capture behavior. Send and both prepared Follow hops invoke the production SDK
mapper and compare all fields with independently constructed SDK options. Serialization is
test-only, not another production representation. Separate native mapping and Begin/Batch
preflight sentinels remain mandatory. This is recording-boundary proof, not submitted host-claim
readback, successful hosted transforms or performance.

Fastly EZ-4/01 stays planned: pinned Viceroy's timeout getters return Unsupported, and its
registration path discards the connect value. The failed SDK-getter probe is retained at
`/private/tmp/pr275-provider-settings-fastly.log`, not converted into a helper-value pass.
No SDK/runtime pin, transport, capability or hosted qualification is changed by these bindings.

### Focus Compiler Owner

EZ-8/01 binds the existing workspace command; compiler readiness remains distinct from qualification:

```sh
CARGO_NET_OFFLINE=true scripts/test_integration.sh check
```

For focused local iteration use `scripts/test_integration.sh check image-optimizer`. Both paths
require all three existing numeric tests, then compile the actual three focus examples plus one
valid-variant control. Missing, duplicate, changed, ignored or weakened examples fail before
credit. Individually identified discovery and successful execution must agree; an unrelated
compiler failure cannot satisfy a negative proof.

The Rust checks share the existing bounded process and compiler-artifact plumbing. Numeric and
compiler output, four normalized compiler markers and the aggregate sentinel are retained at
`target/outbound/unit/core/image-optimizer.log`, relative to `CARGO_TARGET_DIR` when overridden.
The check clears stale success before starting, validates the complete proof set and reads the
file back before publishing success. Evidence packaging binds `outbound/unit/core/image-optimizer.log`
to the candidate/build through the existing exporter; a local log is not qualification.

The other 33 core rows and their 90 library sentinels remain on the unchanged `--lib` command.
That library owner still does not execute Rustdoc. No new CI job, step or per-test YAML list is
added, and the approved numeric-error/type-invariant wording and source digests are unchanged.

### Fastly Dispatch Guard

EZ-3/01 uses the existing guarded Fastly library command:

```sh
scripts/run_test_nonzero.sh --inventory unit/fastly cargo test --offline --locked -p edgezero-adapter-fastly --no-default-features --features fastly,test-utils --target wasm32-wasip1 --lib
```

The production Send-path proof keeps its original 500 ms budget through a 26 ms GET/HEAD
settlement, reaches SDK `send_async`, observes a pending lease and verifies its release.
Live-budget/equality-expiry and backwards-clock controls are mandatory additional sentinels.
The checker rejects helper-only substitution, omitted controls, another command or another raw
artifact. These tests already run in the existing CI owner; there is no additional invocation.

The shared nonzero-test guard handles a known timestamped Viceroy backend diagnostic either
interrupting a named result, immediately following its completed `ok`, or both together. A split
completion still requires the pending exact name and a recognized interruption; another test,
unknown output or a summary clears that association. It does not accept
arbitrary `ok...` suffixes. Exact inventory names, every required sentinel, a positive zero-failure
summary, and command/stream exit checks remain mandatory; log interleaving cannot waive a failure.

The raw path is `outbound/unit/fastly/raw.log`. Current inventory is 153 ready/358 planned,
still unqualified. SDK dispatch is not proof of origin receipt, a successful completed response,
host cancellation, batch-registration behavior or hosted latency. Keep those separate acceptance
legs and all failed lifecycle observations open. Local execution continues to use the explicitly
tracked readiness repair, without changing a production SDK/runtime pin.

### Batch Recovery

Core criterion 22 uses exactly three slots under Completed, Cutoff and an original typed driver
failure, with both fresh collection and check/next/collect. Terminal production is held until
both mixed receipts transfer. Assertions distinguish `AlreadyDelivered` from unresolved, merge
the original receipts without consuming bodies, preserve error identity and release each body
owner once. Companion tests cover foreign/missing receipts and duplicate/conflicting inputs.
The shared raw Cargo output path is `outbound/unit/core/raw.log`; old redirect-only logs are not
relabelled as evidence for this broadened command. Readiness is not exact-candidate qualification.

The focused `--suite outbound-wire` remains available for wire-only iteration and writes
JSONL to its selected output directory. The full Spin CI suite owns that phase in `wire/`.
Each adapter must complete 68 exchanges and
84 ordered origin receipts. Spin additionally records a separate `spin-policy-inventory` with
26 policy exchanges and 26 correlated receipts, plus a `spin-normalization-inventory` with eight
200/206 representation exchanges and eight correlated receipts, without changing redirect counters or connection
limits. Idle-body policy remains an unadopted conditional leg; these bindings
do not qualify that policy, native optimizer transformation or consumer/hosted behavior.
Axum, Fastly and Spin execute these bindings in their existing CI jobs. Workerd's command is
locally executable; automatic CI runtime activation remains pending explicit setup of its
matching build tools and selected runtime. Green CI alone does not cover that workerd leg.

The existing guard asks the evidence checker for every ready sentinel in that environment and
requires exact discovery of all twelve names before executing the suite once. Criterion 10's
`additional_sentinels` binds its factory test alongside its primary TCP test; no separate CI list
or invocation is needed. Missing tests or an empty ready selection fail before execution; test
failures retain their exit status. Their inventory `.log` paths are future raw Cargo output artifacts,
not JSON result exports. At the frozen candidate, capture stdout and stderr, retain the guarded
exit status and bind the source/build identities through Q3's record assembly. Current local/CI
runs are not a qualification record, and executable follow-ups are not automatically promoted or
confirmed present. Other `outbound-cutover` placeholders remain implementation targets.

The [TS qualification runbook source template](acceptance/ts-outbound-qualification-runbook.md) separates
implemented preparation/egress commands from missing full-outbound execution/export bindings.
It is unaccepted and unqualified. Q3 must freeze the candidate before Q4a fills an external copy;
actual TS ownership acknowledgement, staging authorization and package acceptance remain open.

Release validation is a different, fail-closed command:

```sh
scripts/test_integration.sh acceptance --release \
  --candidate <40-character-source-SHA> --record RECORD.json --artifacts EVIDENCE_DIRECTORY
```

The record must contain the same candidate SHA in every required result, exact command/sentinel/
source digest/artifact path, positive sample counts, passing assertions and numeric measurement
bounds. Each artifact is checked against its SHA-256 under the evidence directory. An explicit
applicability entry is required for every leg. Deferred follow-ups name the unmet condition or an
attributed, leg-scoped approval; a sibling approval never adopts an entire requirement range.
Blocking work cannot be skipped because it is unimplemented or lacks an entitlement.

The record also names the pinned toolchain, workerd revision, runner image and baseline/candidate
comparison identities where required. Retention must be a non-expiring repository or release asset
for the lifetime of the pin, not a CI artifact. This validator checks recorded facts and hashes;
it does not authenticate telemetry, approvers, deployment identities or continued remote retention.
Independent owner review remains necessary.

#### Mandatory Forwarding Example Doctest

Blocking EZ-1.14 has a supplementary compile-only prerequisite owned by Q1 (checker) and
Q2 (workspace CI). Run from the repository root:

```sh
scripts/test_integration.sh check forwarding
cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml checks::forwarding::
```

The checker extracts the actual `Forward An Inbound Request` fence in `docs/guide/proxying.md`,
builds core offline/locked and requires exactly one listed and passed non-ignored rustdoc test.
It compiles item definitions with an empty entrypoint; the network handler is never invoked.
Missing/duplicate fences, weakening annotations, zero tests and compile failures fail the gate.
Regression tests include the missing `into_request()?` mutation and embedded-fence bypasses
through real compilation.

The workspace CI runs the prebuilt harness with `CARGO_NET_OFFLINE=true` and `check` once,
combining this example with the focus compiler owner and Brotli, flate and no-CLI JSON-map audits. Both decoder
contracts share one locked/offline all-features metadata snapshot per root, demo and reusable
workspace; the no-CLI feature query stays separate. Existing JSON contracts retain independent
audited expectations. Static checks bypass runtime initialization and fixture-run creation.
Their Rust tests replace the removed JavaScript checkers and forwarding tests; the existing
full harness test command owns the regression coverage. Evidence tooling migration is separate.

This CI prerequisite is outside the reviewed 514 environment legs. It grants no runtime
forwarding acceptance and does not adopt optional EZ-25.42's broader guide checker. P2's real
GET/HEAD/POST behavior tests and provider/consumer qualification remain separate requirements.

### Pre-Freeze Evidence Assembly

Q3 preparation uses the existing checker rather than a second exporter:

```sh
scripts/test_integration.sh acceptance --assemble \
  --candidate SOURCE_SHA --input OBSERVATIONS.json --artifacts EVIDENCE_DIRECTORY \
  --output NEW_DRAFT.json
scripts/test_integration.sh acceptance --report \
  --candidate SOURCE_SHA --record NEW_DRAFT.json --artifacts EVIDENCE_DIRECTORY
scripts/run_test_nonzero.sh outbound_evidence_assembly_retains_case_counts_and_hashes cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml outbound_evidence_assembly_retains_case_counts_and_hashes
```

Both assembly and report exit nonzero while release gates are blocked. Successful draft creation
is identified by `record_output` in the report and a new output file; malformed input or an
existing output path produces an error instead. Assembly never overwrites evidence.

Inputs use schema 1 with an explicit `candidate_sha`, `source_state` (`clean` or `working-tree`),
nonempty `builds` and nonempty `results`. Each build supplies its candidate SHA, relative
`artifact_path` and `build_id`, the SHA-256 of that file. Each result supplies its exact inventory
case/environment, candidate SHA, linked `build_id`, source digest, command, sentinel, artifact
path, status (`passed`, `failed` or `pending`), sample count, assertions and measurements.
The tool verifies build hashes and computes raw artifact hashes; supplied hashes must agree.
It preserves observation statuses and sample counts, including failed or pending observations,
without filling absent results, changing applicability or approving a deferred part.

Drafts always have `stage: "pre-freeze"` and `qualified: false`. Runner, toolchain, retention,
comparison and applicability metadata is copied only if supplied; missing fields remain gates.
Working-tree records and explicit `qualification: false` cannot pass release validation.
Release records require `stage: "frozen-candidate"`, `source_state: "clean"` and linked build
identities. These are declared provenance, not proof that a binary was built from the claimed
SHA. Candidate freeze, runtime mapping, approvals and independent evidence review remain required.
Changing a draft's label does not perform those steps.

For a leg marked `comparison: true`, release/report validation requires comparison build
identities and a nonempty valid measurement list. The hosted Image Optimizer leg is marked this
way. This is a basic evidence-presence check, not proof that the required controls, groups,
sampling or acceptance rules were approved or completely exercised. Those still require the
paired native-path record and independent review; arbitrary measurement names do not certify parity.

`--report` lists independently evaluable blockers by leg/rule using the same checks as
`--release`, which still fails closed. Invalid or ambiguous entries receive no acceptance credit
without hiding unrelated observations. Assembly does not interpret generic smoke JSONL as
qualification results or substitute FNV fingerprints for SHA-256. All 514 reviewed inventory
legs retain their existing state. No source freeze or hosted qualification is performed here.

Use stable artifact snapshots: the tool rejects absolute/traversing paths, symlink escapes,
directories and nonregular files. Artifacts are capped at 256 MiB and hashed with a 64 KiB buffer;
JSON inputs/outputs are capped at 16 MiB. It is not a defense against concurrently mutating a
filesystem, and neither verifies telemetry authenticity nor publishes artifacts.

### Fastly Client Progress

```sh
VICEROY_BIN=/absolute/path/to/repaired/viceroy scripts/test_integration.sh --adapter fastly --suite outbound-client-progress
```

This functional CI suite exercises the actual `FastlyOutboundClient` through `HttpClient`, using
the same guest, bounded origins and validators as the full diagnostic below. Four cases run
three times: pending-head/ready-body, pending-body/delayed-head, and buffered/streamed multi-buffer
truncation. Require twelve probes and eighteen correlated origin requests, exact payload bytes
and checksums, preserved typed source errors, and the ready sibling observed before its cutoff.
Preflight failures cannot count as exercised receive paths.

The same suite also requires a separate P5 inventory: twenty-three redirect probes and
forty-three correlated origin requests. Plain Send stays unfollowed; Follow reaches the second
origin. Buffered and streamed no-redirect controls compare identity, decoded gzip and unsupported-
token passthrough under normal decoding, including exact-cap, overflow and declared-length cases.
A gated pending oversized compressed redirect progresses without origin body data; stopping at
that head applies the ordinary typed cap. Native optimizer Send, initial Follow and a policy-
supplied later hop reach Viceroy's typed unavailable boundary. These are compositional dispatch
controls, not successful optimized-first-hop redirect, transformation or performance evidence.

Both receive suites require `--adapter fastly` and the pinned runtime version. Select the
[tracked Viceroy repair](../../patches/viceroy/README.md) explicitly; an installed stock binary
is not silently replaced. CI requires exactly exit 2, both passing complete client/P5 inventories,
an explicit unverified disposition and no failure records. Exit 0 or an unavailable runtime
does not satisfy that gate. The suite deliberately excludes SDK timing probes and timer controls.
It does not establish callback-wide progress, host cancellation, memory bounds or qualification.

### Fastly Readiness Diagnostic

```sh
scripts/test_integration.sh --adapter fastly --suite outbound-readiness
```

The SDK portion of this opt-in suite uses direct pinned SDK/ABI calls in the diagnostic fixture. Eleven cases
cover silent heads, pending/trickled bodies, sibling readiness, exhausted bodies, ordinary/empty
EOF, truncation, malformed heads/chunks and connection closure before a response. Each runs with
buffered and pull-streamed consumption, read capacities 1 and 16384, and three repetitions.
Three additional finite direct-read truncation controls produce 135 probes and 147 origin requests.
Those capacities are diagnostic variations, not an approved production read maximum.

The full command also runs the twelve actual-client cases above. In total, its HTTP inventory
contains 165 probes and 195 origin requests; the SDK baseline and supplementary probes remain
separately validated. Ordinary CI gates only the explicit functional suite. The full diagnostic
retains its strict timing assertions and exit behavior; timing misses remain failures, not a
passing SDK result. It remains required evidence for applicable qualification work.

The same command appends 18 supplementary probes and 30 origin requests, separately validated
from the unchanged historical matrix. `mixed-head-body` completes a ready body while a sibling
never returns a head; `mixed-body-head` observes a delayed head while another body is pending.
`full-body-error` closes after 32769 of 32770 declared bytes. Both consumers run three repetitions
at capacity 16384. Checks require actual mixed selection domains, at least one full-capacity read,
exact payload checksums and a fresh matching selection for every read, including terminal errors.
This tests the candidate capacity with a multi-buffer payload, not general fairness when several
sources remain continuously ready or approval of a production maximum. Baseline and supplementary
failures are both collected before the run's result; known stock errors cannot skip the new cases.

Before the HTTP matrix, timer-only controls run eight repetitions at 1/100/500 ms using
native thread sleep, guest WASI sleep and empty-handle timed ABI select: 72 observations.
Three one-millisecond warm-ups are recorded separately and excluded from those counts.
These controls send no outbound HTTP requests. Lateness flags are derived from measured
elapsed time and retained even when false; they do not change the 135-probe acceptance rules.
Timer-only measurements end at primitive return, before status formatting. Declared ABI
endpoints must agree with that timestamp and cannot report less than the positive timeout.
The two guest controls share Viceroy's asynchronous execution/timer machinery; native sleep
does not exercise its reactor. Differences narrow hypotheses, not prove a scheduling cause.

Raw ABI entry/return timestamps are captured immediately around select, before status formatting.
The outer operation and whole-exchange intervals still include guest overhead and enforce the
same deadline. Paired raw timestamps must lie within their enclosing operation. Earlier retained
traces do not contain this additional instrumentation and are not rewritten.

Every head is selected with a positive remaining timeout, then nonblocking-polled. Every selected
body read requires fresh same-slot readiness. One original 500 ms absolute deadline survives the
stream handoff; trickle never resets it. Traces must finish within +5 ms, retain exact EOF/error
outcomes, and cover the complete inventory with unique correlated origin receipts. Streamed
consumption discards each pulled chunk; buffered consumption retains it under a finite byte cap.
The direct control alone bypasses body readiness against a source that closes after 50 ms;
it is never a production fallback. Backend phase timers are fixed at two seconds, outside the
measured exchange window; backend registration is not timed by this proof.

Each origin owns at most two socket workers, a 4096-byte request-head cap and a three-second
watchdog. Finish/Drop wakes, closes and joins its workers, retaining errors and cleanup reasons.
Harness-forced cleanup is not SDK cancellation evidence. A stuck guest is contained by the
12-second client timeout and runtime process-group cleanup, not counted as successful cancellation.

Stock Viceroy 0.23.0 keeps readiness errors but lets empty compressed frames hold a readiness
poll, so it fails validation. The suite
is separate from normal smoke/unit gates. Even a complete primitive matrix exits 2: migrated
production paths, exact-version review, backend policy and hosted qualification remain separate.
Working-tree characterization is labelled as such, never as exact-commit release evidence.
See the [feasibility report](../../docs/audits/2026-10-18-outbound-feasibility.md).

PR #275 also carries an [exact-version local Viceroy repair](../../patches/viceroy/README.md).
Select its built executable explicitly with `VICEROY_BIN`; the default installed runtime and
version pins are not changed. The separate repair record retains three failing stock controls
and three repaired comparisons preserving UnexpectedEof with identical guest bytes. A repaired
run still exits 2 because full G2/hosted proof is pending; do not treat it as a full gate pass.

### Scheduling and Empty-Body Characterization

```sh
scripts/test_integration.sh --adapter all --suite outbound-progress
scripts/test_integration.sh --adapter all --suite smoke
```

### Buffered Response Framing

```sh
scripts/test_integration.sh --adapter all --suite response-framing
```

This separate suite reuses the progress artifacts and production entrypoints without changing
the outbound scheduling/coding case counts. It requires curl; Fastly additionally requires an
HTTP/2-enabled build for prior-knowledge h2c. Bounded captures record protocol, headers and body
artifacts for literal buffered, empty, explicit-length, stream, suppressed and fallback sources.
Fastly requires six content-bearing buffered framing comparisons against a direct pinned-SDK
Automatic reference over HTTP/1.1 and HTTP/2. Twelve bodiless controls are reference observations,
not SDK-parity acceptance. The expired case uses a response-owned absolute deadline.
Each case is attempted independently; a failed case does not hide later observations.
The curl HEAD captures are header-only and report payload observation as unavailable, not a
measured empty body. Two additional HTTP/1 HEAD/explicit-HEAD cases reuse the bounded wire
capture and require clean EOF with zero actual post-header octets. HTTP/2 header-only captures
do not prove zero DATA bytes; that hosted proof remains open. Failed curl requests retain
bounded diagnostics and partial capture artifacts. Short sources
require a terminal HTTP/1 partial-transfer/empty-reply or HTTP/2 stream-error witness; a client
timeout is not a passing abort. Both transfers must succeed before an SDK parity case can pass.

The pinned local SDK's bodiless controls include nine recorded differences: known HEAD bodies
break HTTP/2, forbidden-status payloads are not consistently suppressed, and framing differs
from strict suppression. The approved 2026-11-08 amendment makes all twelve bodiless controls
reference-only; exact known differences and the three matching controls are still checked, and
unexpected changes fail. The summary counts six parity comparisons separately from twelve
reference observations and their nine differences. Historical failed runs/captures are unchanged;
a passing current regression does not relabel them or qualify hosted suppression/compression.

These are working-tree local characterization runs. They do not qualify hosted Fastly compression,
deployed Workers header delivery, consumer response parity, or Fastly outbound G2/P1. Hosted
compression still needs encoded wire counts, coding and decompressed source hashes for buffered
and declared-stream sources on both HTTP versions; Viceroy does not supply that transformation.

### Bounded Synthesized Headers

```sh
scripts/test_integration.sh --adapter all --suite synthesized-headers
```

This independent suite uses the same production progress entrypoints with suite-only application
configuration. It delivers an entire 32-value/4096-byte configured set: one fixture marker and
31 distinct `Set-Cookie` values, verified in order without comma splitting. GET/HEAD fallbacks
retain the canonical 500 body/suppression behavior. Canonical 404/405 responses are decorated;
matched successes/errors and actual admission refusals are not. The 405 retains its single `Allow`.

Viceroy additionally receives an absolute target over 9 KiB and about 72 KiB of headers in 60 added
lines, below its parser boundaries but above EdgeZero's normalized limits. A correlated detached
decision and exactly one terminal completion prove guest-side 414/431 generation, with no
admission, handler or finalize invocation. Fastly preparation controls replace/clear the app set
or reject a 4097-byte dynamic set without losing the valid app policy. Final logs are rechecked
after runtime teardown; fallback reports must identify conversion failure, the fallback body,
completed disposition and exact GET/HEAD byte counts.

Raw HTTP/1 captures require a complete head and clean EOF, not a timeout or reset. HEAD checks
all post-header octets, including bytes sent with the head or in a later write. The client uses
one absolute five-second exchange deadline and a 16 KiB head/4 KiB body capture envelope.
Cloudflare's local frontend requires a client write-half-close to end this controlled exchange;
the other three use `Connection: close` without an early FIN, which their parsers treat as
cancellation. The selected close mode is recorded. No production transport setting is changed.
Capture/artifact failures are recorded without skipping later cases.

The [local record](../../docs/audits/evidence/2026-10-23-synthesized-response-headers.json)
contains fingerprints for the passing matrix and retained failed diagnostic runs.
These are local HTTP/1 working-tree observations, not hosted/HTTP2/HTTP3 or frozen-candidate
qualification. The separate `assembly` suite installs policy before deliberate failure and checks
GET/HEAD exclusion, successful recovered-policy 404 delivery and correlated lifecycle evidence.
Axum instead proves its canonical pre-listener startup failure, without constructing a response.
The [assembly record](../../docs/audits/evidence/2026-10-23-assembly-response-headers.json)
includes the repeated header matrix and final request-correlated assembly evidence.
Consumer-owned header integration remains open. Neither suite reruns nor waives the failed
Fastly SDK parity controls or G2, and does not establish Cloudflare overflow recovery.

The default-off `progress` feature selects fixture-only SDK probes. Fastly's `qualification`
feature includes these probes in its single-request package; its existing `outbound-wire` and
`outbound-lifetimes` suites launch that qualification binary. Other adapters retain their
separate progress builds. See the [qualification runbook](acceptance/ts-outbound-qualification-runbook.md)
for controlled-origin profiles and SDK-only controls. Smoke also builds and runs progress probes after its existing cases;
their artifacts are staged separately. Eager single/batch SDK starts are compared with the
existing lazy public single/batch APIs during a measured 100 ms unrelated wait. Origin-local
receipt timestamps and consumer poll counts are checked without comparing guest/host clock
epochs. A response-owned stream must reach the client before the gated origin can complete.
Fastly's synchronous SDK dispatch and guest sleep are not a background guest executor proof.

The Spin progress suite also runs `/progress/sdk-source-diagnostics`: eight SDK source-race
cases check EOF, pre-expiry, ready errors with/without provider detail and deadline equality.
It awaits the production I/O helper inside the existing async HTTP export; the synchronous WASI
test export cannot wait on SDK timers. The probe creates no downstream writer and does not qualify
hosted delivery or change capability claims. Its test utilities are enabled only by `progress`.

`/progress/sdk-connect-fallback` uses that same async export for five Connect setter outcomes
and four aggregate budget sources. Its 60 checks cover ready success, a non-self-waking operation
released by the real SDK timer, and expired-entry rejection without polling. The captured guest
owner is released on timeout; no refusal detail becomes the later timeout's cause. The injected
timestamp stays frozen during the positive-remaining test, so a clock jump cannot supply progress.
This is guest-race evidence, not independently configured connect enforcement or host teardown.

Each progress target also runs `/progress/framing-trailers` through its ordinary App/converter.
The client must receive the unchanged 500 fallback with no sentinel leakage in headers or body.
On Viceroy the harness additionally requires one `UnsupportedTrailers` terminal report and the
matching error-level fixed-rule log, rejecting leaked sentinel text anywhere in captured logs.
This is local framing-diagnostic evidence, not hosted response-lifetime qualification.

Five raw HTTP/1 inputs exercise absent framing, explicit zero length, terminating chunks, and
nonempty fixed/chunked controls. Host snapshots do not consume or replace body data. Native raw
signals are unavailable at the existing entrypoint; Spin hints are explicitly not raw framing
evidence. HTTP/2/3, hosted behavior and provider scheduler-context rejection remain unverified.

The empty probe transfers the Initial context body with `into_request()` before bounded
collection and reports `body_is_stream` separately from context state. Cloudflare must preserve
the original pre-conversion null-body snapshot as buffered empty for absent/zero-length framing,
and preserve every present source as streamed for chunked-empty and nonempty controls. The
validator rejects missing, mistyped or contradictory storage evidence; byte counts alone cannot
prove this property. First-`body_bytes` deadline precedence has separate adapter regressions.

The initial local run passed on native/Viceroy but exposed a Spin response-owned egress defect.
Separate ready/timer-only adapter streams and SDK-native controls isolated early successful
host observation being mistaken for transport failure. After the internal fix, Spin passes
all five progress, five framing and four comparison cases. Token-correlated SDK terminal evidence
is required from canonical component stderr; missing, duplicated, failed or foreign completions
and guest panic records fail the check. It is revalidated after the finite pre-shutdown hold.
Host worker-panic text before controlled shutdown fails; post-shutdown observations are recorded
separately and are not proof of panic-free teardown. The original failed evidence remains retained;
these local cases do not qualify hosted Spin or weaken G2. A subsequent Cloudflare run with the
exact matching wasm-bindgen CLI passed 24 coding, 46 marker, five scheduling and five framing
checks on local workerd 2026-09-10. The framing checks require a pre-conversion boolean body
signal, not just matching byte counts. Coding/marker failures do not skip the independent progress
group; any failed group still fails the run. Compilation is not runtime proof. See the
[feasibility report](../../docs/audits/2026-10-18-outbound-feasibility.md) for exact versions,
source identities, retained evidence and remaining hosted/relay limitations.

The two existing Spin SDK controls explicitly sample the same pinned response-result future
before response EOF, while the stream writer remains owned and the body result is unsent.
This diagnostic changes polling order; it is not passive instrumentation. It adds no write,
timer, route, suite or executor, and retains the original ready/timer-only pause measurement.
The ready control samples once. The timer control samples before its existing 100 ms wait and,
only if initially Pending, once after that wait. It adds no third pre-EOF poll. `polls` counts
only these bounded samples, not all lifetime polls. A Ready value is cached without repolling;
Pending retains the original future for its existing post-EOF await. Native
errors cannot become successful coordinator terminals. Response metadata and the correlated
component terminal must agree; missing, mismatched, repolled or post-EOF evidence is rejected.
All three sampled states are representable: Pending is inconclusive, and early Ok establishes
neither client delivery nor cancellation. This SDK-level observation does not replace the
ordinary-close/reset lifecycle cases or earn additional acceptance credit.

Cloudflare builds require explicit absolute `WASM_BINDGEN_BIN`, `ESBUILD_BIN` and `WASM_OPT_BIN`
executable overrides. The wasm-bindgen version must match the locked crate. Preflight refuses
implicit tool downloads or dependency repins; missing tools produce unverified exit 2, not pass.
Actual failed cases produce exit 1, including when another adapter also has unavailable tooling.
The retained local run uses `WRANGLER_LOG_PATH` in its temporary tool directory and
`WRANGLER_SEND_METRICS=false`; Wrangler runs `dev --local` with loopback-only listening and local
fixture bindings. It neither deploys a Worker nor accesses production bindings.

### Encoded Downstream Relay

The same `outbound-progress` suite now adds 24 `relay-*` cases per adapter. They share the coding
probe's validated loopback target and outbound caps, disable only synthetic marker insertion on
the cloned client, and return `OutboundResponse::into_response()` directly. No body collection or
JSON report substitutes for downstream transmission. The TCP reader captures binary payloads
without UTF-8 conversion or content decoding, with a 256-byte capture cap. Tests cover exact-cap
and overflow for fixed, chunked and close-delimited payloads, plus fixed/chunked truncation.

The matrix crosses gzip/deflate/Brotli, buffered/streamed output, Original/200, Original/206,
Decode/206 and Decode/200. The 18 raw cases retain original bytes and surviving representation
fields, including range metadata; six decode controls verify plain bytes. Wire framing cannot
contain conflicting Content-Length/Transfer-Encoding. Host chunking is allowed, and any observed
Content-Length must match the delivered bytes.

Each runtime now runs 104 base checks and asserts 113 base origin receipts. Spin additionally runs
two SDK header controls and four response-stream comparison controls, producing 110 client
completions. Relay coverage retains its exact 24 ordered origin receipts. All 16 group-failure
combinations preserve independent execution and overall failure. A reader error remains fatal and
group-labelled, but may precede a per-case relay record. These local cases do not prove inbound
GET/HEAD forwarding, new eager/head-first APIs, hosted qualification or Fastly readiness.

### Request Overflow Characterization

```sh
scripts/test_integration.sh --adapter all --suite outbound-overflow
```

This separate opt-in suite reuses the `progress` artifacts and standard entrypoints. Each target
attempts eleven cases: chunked ingress at 1023/1024/1025 bytes under a 1024-byte read cap,
buffered and streamed uploads at 7/8/9 bytes under an 8-byte cap, an ordinary upstream 413,
then the exact 2048-byte chunked ingress case required by EZ-10. The original ten-case order is
unchanged, including the overflow-to-next-upload recovery check; earlier failures do not skip
the appended case.
Uploads use the injected production client, not the scheduling probes' direct SDK requests.
Only response heads are observed; bodies are dropped unpolled. This neither enters Fastly's
failed readiness path nor qualifies downstream relay or hosted behavior.

Generated overflow must return the fixed 413 JSON category without Retry-After; an ordinary
upstream 413 must retain its status and `Retry-After: 120` in the head report. Buffered overflow
must not contact the origin on any adapter; streamed overflow must not contact it on Axum or
Cloudflare. Fastly/Spin may instead close an incomplete upload. An explicitly observed zero-byte,
pre-head EOF/reset is also recorded as TCP contact, not "no contact"; a missing receipt or partial
head is not equivalent. Complete request framing, malformed fields, timeout, duplicate contact
or over-cap bytes cannot pass as an abort.

The dedicated origin has one joined worker, two retained connection receipts plus one overflow
witness, a 256-byte body capture plus one witness, 16 KiB combined head/chunk/trailer metadata
and 100 head fields. Each accepted socket has a two-second absolute read/write budget.
Collection observes a further 100 ms before stopping new accepts and joining the worker; up to
two already accepted socket budgets may remain. This is a finite observation, not proof that
provider work can never resume. Client captures are bounded to 4 KiB and reads to six seconds.
First-byte timing is explicitly unmeasured; header/completion times use the client clock.

The earlier canonical local matrix passes all eleven cases on each of Axum, repaired Viceroy,
Spin and Miniflare's entry listener. The unchanged Cloudflare sequence recovers immediately
from ingress overflow to the following valid upload, without retries, recovery sleeps or drains.
Runtime cleanup is checked explicitly. After settlement, the bounded persisted JSONL reader
revalidates all eleven ordered cases, unique request tokens, response bytes/status/headers,
origin completion/abort evidence, matching client captures and owned startup identity before
emitting acceptance sentinels. A generated 413 may omit its identity header only after the
initial successful response attests the launch; a present conflicting identity always fails.
Missing/duplicate cases, corrupt facts, collection errors, panic or failed cleanup cannot pass
through a hard-coded coverage count. This binds EZ-10 criteria 05/06 on all four local runtimes
and criterion 03 on Viceroy/workerd/Spin. The overflow suite alone does not prove Axum's separate
pipelining clause; its complete criterion 03 binds the existing grouped native TCP command.
No hosted, raw-fidelity or whole-resource claim is added.

Six additional local legs use their existing owners rather than another suite. EZ-10 criteria
01/02 bind the complete core-library guard above: preserve the original boundaries, add exact
9-byte/cap-8 readers and a real capped extractor, count physical source polls including EOF,
and require sticky 413 replay without rereading. A zero-read declared-length rejection remains
recoverable at the larger cap, while an expired inbound deadline wins with sticky 408.
All 30 earlier core bindings share that same broadened command; the settings checkpoint brings
the total to 33 ready core legs requiring all 90 contributing sentinels before one library
execution. No per-test CI list is added.

Axum criteria 03/07 use its existing `--suite ci` native-test phase. Actual chunked overflow must
close or produce exactly the correct healthy pipelined response. The test-only framed guard uses
the existing pinned `httparse`, accepting one complete rejection or exactly a following 200
with body `healthy` and no remainder. Its 32-field/4 KiB-head/1 KiB-body bounds and malformed,
ambiguous, truncated, wrong-body and extra-response controls apply to these buffered test replies,
not the server's ingress settings. The extractor/custom renderer must
retain typed 413 and its custom body while removing the deliberately supplied `Retry-After`.
Criterion 08 binds the existing `generated_workspace_compiles` and
`demo_fallbacks_enforce_body_cap_over_tcp` guards. Despite the first test's historical name, it
builds and launches the freshly generated Axum entrypoint and executes the shared 16-observation
fallback TCP matrix; the demo guard launches the actual bundled application. Each checks both
fallback routes with fixed/chunked boundary bodies, pending timeout, deferred unread tail and
healthy recovery. These owning-test logs are local assertion evidence, not a hosted package or
an independently recorded raw-wire trace.

The earlier Wrangler front-proxy matrix remains failed historical evidence: ingress overflow
returns 413, but the following valid POST returns a
proxy-generated 500 before fixture entry. A JavaScript-only body-cancellation control reproduces
the follow-on failure without EdgeZero; the native connection-pool mechanism remains unproven.
Those failed runs are not relabelled by the canonical pass or promoted to qualification.
See [the original evidence](../../docs/audits/evidence/2026-10-21-outbound-overflow.json)
and [the boundary/recovery checkpoint](../../docs/audits/evidence/2026-10-21-overflow-boundaries.json).
Omitting `Connection: close` does not eliminate the failure. Diagnostic requests sent directly
to Wrangler's own user-worker listener recover for both the JavaScript control and the actual
EdgeZero artifact. This narrows the failing boundary to the front-proxy path, not a proven native
connection-pool mechanism. That diagnostic topology is not a replacement acceptance entrypoint.
The collector's Drop test gates worker exit and mutation-checks that Drop waits for its join;
it does not certify provider cancellation after the finite observation window.
The shared canonical native launcher subsequently replaces the front-proxy launcher for all
Cloudflare fixture suites, not only this diagnostic. Local recovery now passes through that
entrypoint; the historical diagnostic alone did not supply acceptance. Hosted HTTP/2 and
end-to-end qualification remain open. The separate
[generated-app/demo TCP proof](../../docs/audits/evidence/2026-10-21-generated-fallback.json)
passes through their unchanged Axum entrypoints: fixed/chunked 4 KiB boundaries on both fallback
routes, exact 413/no-retry output, 405 Allow, the five-second pending-read 408, and a request-looking
body tail sent only after receiving the 413, followed by genuine health/recovery requests.
Its bounded buffered-response reader uses `httparse`; malformed, ambiguous or incomplete framing
cannot pass as connection-close recovery. These are local HTTP/1 observations, not hosted lifecycle
or full resource certification. The existing generated-workspace and bundled-demo CI steps run them.

## Opt-in Hosted Response Qualification

The default-off `qualification` feature selects a synthetic application through the standard
entrypoints. Use only a designated isolated nonproduction service with complete unsampled logging
at `Info` or above, including the `edgezero_qualification` target. No production stores, traffic,
credentials or log exports should be reused. Without this feature, normal fixture applications
remain selected; smoke separately builds the `progress` probes described above.

Compile from a clean committed checkout with recorded build identity:

```sh
export EDGEZERO_QUALIFICATION_REVISION="$(git rev-parse HEAD)"
export EDGEZERO_QUALIFICATION_ARTIFACT="$(shasum -a 256 crates/edgezero-test-harness/fixtures/reusable-app/Cargo.lock | awk '{print $1}')"
cargo build --locked --release --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml \
  -p fixture-cloudflare --features qualification --target wasm32-unknown-unknown
cargo build --locked --release --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml \
  -p fixture-fastly --features qualification --bin fixture-fastly-qualification --target wasm32-wasip1
cargo build --locked --release --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml \
  -p fixture-spin --features qualification --target wasm32-wasip2
cargo build --locked --release --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml \
  -p fixture-axum --features qualification
```

Deploy the selected artifact through the platform's normal isolated-service path. Record the
actual binary SHA-256 and deployment identity after build. `artifact` below is the compiled
lockfile/build-input digest, not the binary hash: a binary cannot embed its own hash. Record an
unavailable runtime revision as a reasoned unknown, not an invented version.

Prepare a target JSON object using actual recorded identities:

```json
{
  "origin": "https://isolated-qualification.example.com",
  "allowed_origin": "https://isolated-qualification.example.com",
  "isolated_nonproduction": true,
  "run": "qualification-1",
  "adapter": "cloudflare",
  "revision": "<40-character committed source SHA>",
  "artifact": "<64-character compiled build-input SHA-256>",
  "binary_sha256": "<64-character deployed artifact SHA-256>",
  "sdk": "worker 0.9.0",
  "runtime": { "unknown": "provider-unpublished" },
  "compatibility": {
    "date": "<actual deployed date>",
    "flags": ["enable_request_signal", "enable_weak_ref"]
  },
  "deployment": "<independently recorded isolated deployment identity>",
  "max_probe_ms": 2000
}
```

Other adapters use their actual SDK name/version and a compatibility object with a `flags`
array. Fastly additionally requires `execution_ceiling_ms` (1..60000), enforced independently by
the host: guest checks cannot wake a permanently pending synchronous source. The runner waits
for that ceiling before recovery where necessary. The server response budget is 500 ms; the
client budget must be 1000..10000 ms. Thirteen scenarios plus a healthy request after each run
sequentially, without redirects/retries, with a 64 MiB observed-transfer cap (plus one Node stream
chunk on crossing). No outbound backend is contacted.

```sh
node scripts/qualify_response_egress.mjs --execute-hosted TARGET.json CLIENTS.json
scripts/test_integration.sh response-egress --validate CLIENTS.json EVENTS.json
```

Client collection intentionally exits 2: it is not qualification by itself. Export the complete
unsampled events as a JSON array in `EVENTS.json`, preserving all records/sequences and excluding
other runs; independently confirm completeness before setting the recorded manifest's
`telemetry_complete` to true. The Rust validator requires the canonical 26 client observations
and 104 lifecycle events, including every recovery probe; a coherently trimmed bundle cannot
qualify. It is the sole evidence-validation owner. Missing/duplicate/conflicting records remain unverified. Evidence
files are capped at 4 MiB and output uses private file permissions. The validator does not
authenticate fabricated telemetry or prove the supplied deployment identity.

Each probe emits source-drop, terminal, resource-drop and final counters for one late-bound
completion resource. `HostHandoff` remains distinct from delivery. Success qualifies ownership
only for the scheduled probes, not full Q4: instance identity is `unobserved`, so a healthy next
request does not prove same-isolate capacity recovery. Actual transport failures, host teardown,
raw parser behavior and provider memory need separate evidence. No capability is promoted by
these tools, local tests or successful compilation. The response-egress specification maintains
the per-target evidence matrix and limitations.

## Understand the change in five minutes

The opt-in `outbound-progress` suite also runs 24 controlled-origin coding checks per target:
gzip, deflate and Brotli; buffered and streamed responses; Original/200, Original/206, Decode/206
and Decode/200 controls. It compares exact delivered bytes and surviving coding/length metadata
through each actual adapter client. Original and 206 use decoder budget zero and decoded cap one.
These JSON-report probes characterize outbound delivery, not encoded downstream relay framing or
hosted qualification. Cloudflare still requires the exact explicitly supplied build tools.

It also runs 46 marker-policy checks: inherited-off/explicit-off/explicit-on crossed with absent,
upstream and Connection-nominated markers on GET/200, GET/204, HEAD/200, GET/304 and GET/302, plus
a mixed-policy batch. Returned fields must agree with the client inspector. Spin adds two direct
SDK header snapshots before EdgeZero conversion. If the host hides Connection while retaining the
nominated marker, the record labels the affected cases `provider_hidden_nomination`; those passes
characterize adapter-visible fields, not raw-header fidelity. No provider workaround reconstructs
missing fields, and these cases do not qualify header allocation or hosted cancellation bounds.

Think of the app as the route table plus any state you attach to it. A request
still brings its own headers, body, extensions, and provider resources.

```text
Existing Fastly entry point:
  request 1 → initialize → build app → dispatch → sandbox ends
  request 2 → initialize → build app → dispatch → sandbox ends

Opt-in retained Fastly app, when the host reuses the sandbox:
  request 1 → initialize → build app → fresh request setup → dispatch
  request 2 →                        fresh request setup → dispatch
  request 3 →                        fresh request setup → dispatch
```

Responses should behave the same. The visible difference is fewer construction
calls, which can reduce latency when initialization is expensive. Reuse is a host
decision: the next request may always need to initialize again.

Start with these entry points in `crates/fixture-fastly/src/bin/`:

| Experiment | Source                   | What survives between callbacks?   |
| ---------- | ------------------------ | ---------------------------------- |
| A          | `single_request.rs`      | Nothing from the previous sandbox  |
| B          | `rebuild_per_request.rs` | Sandbox globals; app is rebuilt    |
| C          | `retained_app.rs`        | Sandbox globals and the app/router |

The `custom_` versions use the same three lifetimes with request preparation,
response finalization, adapter-owned streaming, and post-send work. A/B/C remain
short labels in experiment reports only.

Custom callbacks retain the actual dispatch-selected HTTP client for post-send work, rather
than constructing a second client or overriding request injection in preparation. A request-local
capture is filled before middleware awaits the handler, so routed handler errors still retain
the selected client. State-client precedence is unchanged. Detached/fallback delivery keeps its
existing post-send restrictions; a missing capture never creates a substitute transport.

With the pinned Viceroy installed, run a small synthetic comparison:

```sh
./scripts/test_integration.sh --adapter fastly --suite benchmark \
  --requests 20 --repetitions 1 --construction-rounds 10000
```

The reported evidence directory contains `events.jsonl` and `summary.json`.
For matched probe responses, inspect `guest.instance`, `guest.ordinal`,
`guest.builds`, and `guest.shared`:

- A: a new instance, ordinal 1, and one build on every request.
- B: the same instance can have ordinal 2 and two builds.
- C: the same instance can have ordinal 2 while builds stays at one.

Compare B and C's reused-request latency to see the construction cost being
removed. The extra JSON parsing deliberately makes that cost visible; it is not
a prediction of an application's production performance. Token, path, and body
checks confirm that each request still sees its own data. Shared state equals the
ordinal in retained probe sequences and one in per-request modes.

For production code, read `serve_app` and `serve_app_with_hooks` in the Fastly
adapter: they retain one successfully configured app and perform fresh request
setup inside each SDK callback. Construction uses
`App::build::<A>(FASTLY_PLATFORM) -> Result<App, EdgeError>`, not an infallible hook builder.
Cloudflare and Spin instead expose `dispatch_app` and let the caller retain a
concrete app. Axum already retains its app. Existing entry points keep their
lifecycle defaults until an application explicitly adopts retention.

Builds use `$CARGO` (falling back to `cargo`) and pin `CARGO_TARGET_DIR` to this
workspace's `target/`, regardless of external Cargo target-dir settings. Update
this workspace's lockfile alongside the root and app-demo lockfiles when bumping
shared dependencies, and keep its Fastly SDK requirement aligned with the root.

Select executables with `VICEROY_BIN`, `WORKER_BUILD_BIN`, `WRANGLER_BIN`, and
`SPIN_BIN`. Install tools explicitly; the runner never deploys or installs them.
The PR pins Fastly SDK 0.13.3, Viceroy 0.23.0, `worker` 0.9.0, and registry `spin-sdk` 8.0.0,
using its
`wasip3 0.10.0` / `wit-bindgen 0.63.0` re-export and `spawn_local`. See the
[dependency audit](../../docs/audits/2026-10-27-spin-sdk-eager-progress.md).
The repository pins Spin CLI 4.3.1. Use a worker-build
version compatible with the locked worker/wasm-bindgen graph rather than assuming
an older builder remains compatible. The runner builds
once with the selected `WORKER_BUILD_BIN`, then starts Wrangler with a snapshot
that disables automatic rebuilding. Axum's executable path is read from Cargo's
artifact output, so configured build targets cannot select a stale default binary.

The runner binds loopback servers, uses synthetic values, seeds only local stores,
and creates an ignored `.runs/<unique-id>` directory. An explicit `--output` must
be empty to prevent evidence loss. Generated provider artifacts are ignored. Do
not expose these diagnostic applications publicly. Their synthetic request tokens
are fixture identities, not a production request-ID generation scheme.

Exit 0 means the requested implemented assertions passed; 1 means a build or
assertion failed; 2 means required runtime evidence is unsupported/unverified.
Raw JSONL, runtime logs, and a summary are retained. The summary includes only
matched probe samples, separated into cold/reused cohorts. SDK attempts, guest
completion, and client completion are distinct. Missing final summaries after a
crash are not zero attempted requests.

## Fastly comparisons

The existing custom smoke variants each exercise admission refusal, admission abort and a
normalized-error detached abort. They correlate preparation/admission/delivery/terminal counts,
instance and ordinal, assert finalization is skipped, and reject unused-origin or post-send work.
Refusal commits one empty 403. Abort returns `FastlyRequestDelivery::Aborted`, with no response
report or completion attempt;
Viceroy's served-module path then sends its own empty default 200 when the guest sent nothing
(`src/execute.rs`, downstream sender closure; `empty_ok_response_by_default` runtime test).
The capture labels that response `host_default_after_no_send`, not EdgeZero egress or proof of
transport abort. Closure before a head is separately recorded; timeouts are not accepted. Native
converter panic controls cover GET/HEAD fallback and exactly-once reports on unwind-capable hosts,
not panic containment on aborting WASM targets. No capability or hosted guarantee is promoted.

The provider/application boundary is documented in
[`Custom lifecycle contract`](../../docs/guide/adapters/fastly.md#custom-lifecycle-contract).
This workspace uses path dependencies on the checkout under test. The Fastly
smoke suite additionally runs a fresh custom guest through health, a handled
initialization failure, another health request, successful initialization, and
retained reuse. The sequence must share one guest to establish recovery; early
guest retirement is reported as unverified. Router-produced finalization metadata
carries each request's token, so finalization also checks response-extension
preservation and isolation rather than merely setting a constant header.
Before callbacks two through five, the harness requires the original guest's native reuse
registration and matching handle wait within the original 500 ms window. Response receipt alone
does not grant reuse. Trace logging is enabled only for this child; a bounded, single-use cursor
rejects stale, foreign, partial and late witnesses. The final callback's optional registration
earns no permission, and its normal SDK wait expiry is allowed only after a matching wait.

- A: original single-request helper.
- B: `Serve`, once-only logging, app construction on each callback.
- C: production retained-app helper.
- Custom A/B/C: EdgeZero `lifecycle::run_custom` / `serve_custom` and `Sandbox<App>`
  own the serving boundary and successful-only initialization. Per-request mode uses a fresh
  state slot per callback; C uses the retained slot. Callbacks return `Result<(), E>`
  and own delivery by explicitly sending native replies or invoking
  `send_request_with_registries_and_hooks(app, stores, req, prepare, finalize)`.
  The preparation hook mutates the native request and extensions; the routed-response
  finalizer runs before egress policy and framing. The adapter owns appended headers,
  progressive body writes, and terminal close/abandon without whole-body collection.
  Its owned `FastlyRequestDelivery<State>` distinguishes NoAttempt, policy Aborted,
  Detached and Routed. Routed state survives delivery failure; detached responses
  skip finalization. Attempted results carry the exact completion report and the
  last selected body's NotCommitted/Unknown/Committed state. Only NoAttempt or
  confirmed NotCommitted permit native replacement; completed attempt accounting
  never includes that replacement. Complete
  post-send work before returning. Neither wrapper requests a synthetic SDK send;
  `run_custom` returns the callback result directly.

The custom stream checks retain the finalizer's request-local client and complete
post-send work after a committed application-source failure. A separate framing
rejection delivers the canonical fallback and must not start application follow-up.
Each attempted result must match exactly one correlated egress terminal event;
required-store NoAttempt results must produce none. Host acceptance is not client
delivery, and local Viceroy evidence is not hosted qualification. Synthetic
`delivery::testing` fixtures exercise the shared finisher, not SDK head conversion
or host transport.

App-aware lifecycle wrappers initialize managed logging from baked `Hooks::logging_for("fastly")`
and the bounded logging-only override before the callback. Callbacks reopen stores under
their stable logical aliases per request and must not install a second managed logger.
Deployment selectors choose physical links, not runtime configuration. Native request bodies, extensions, store handles,
and pending work are not retained with the app.

```sh
./scripts/test_integration.sh --adapter fastly --suite benchmark
./scripts/test_integration.sh --adapter fastly --suite benchmark --construction-rounds 10000
```

Defaults are three repetitions of 100 probes per variant, with randomized order
and a recorded seed. `--construction-rounds` adds deterministic JSON parsing
inside app construction; it models expensive initialization without embedding
application business logic. This synthetic workload cannot predict adoption gains.
Initialization events record wall time and supported SDK CPU/heap observations.
SDK CPU phase readings are not valid cross-run benchmarks. Heap snapshots include
host resources and are rounded MiB values; flat readings do not rule out small
leaks. Latency quantiles use nearest rank and retain sample counts.

The smoke checks stable guest identity, increasing ordinals, build counts,
request-local values, named/default binding reads, duplicate cookies, ordinary
rendered errors, idle reinitialization, supported request/lifetime/memory limits,
progressive chunks, interrupted streams, finite distinct loopback origins, and
exclusion of the terminated guest after an injected panic. Logging checks run on
B, C, custom C and the negative control. Custom C installs its logger with
`Sandbox::setup_once`, so they also imply setup runs once per guest across
retained callbacks. They derive service-scoped keys from an observed guest service
ID and distinguish `fixture-logs ::` endpoint records from echoed stdout. The
negative control verifies that naively wrapping `run_app` with an enabled global
logger fails on its second installation.

The retained serverless smoke fixtures also declare an unlinked KV ID alongside the
healthy default. `/declared-kv/free`, two `/declared-kv/missing/read` requests, then
`/declared-kv/free` must produce 200/500/500/200 in one observed instance, with warning
counts 0/1/1/1. A separate linked-store write/read/list/delete sequence checks continuity.
Failed write/delete/list requests follow that unchanged four-request prefix. The linked-store
sequence also reads and lists after delete, requiring `null` and an empty list. All 13 requests
per serverless adapter require exactly one actual egress terminal. Operation handlers emit one
entry and one typed-result receipt derived from the actual `KvError`, not the rendered status;
the KV-free requests must emit neither. Start, entry, result and terminal events must be ordered;
the post-delete read must contain an explicit `kv_outcome: null`, not merely omit that field.
Missing bindings must retain the exact sanitized 500 JSON.
Every token, instance, typed result and terminal count is checked again after runtime shutdown,
including when an earlier smoke check failed. Fastly endpoint receipts are distinguished from stdout echoes;
Cloudflare/Spin use a fixture-owned logger with instance-tagged structured receipts.
Pinned Viceroy 0.21.0 accepts at most five follow-up requests in one guest, so the additional
operations may naturally cross guests. The original four-request prefix still requires one
instance; the extension records every observed instance without restarting or retrying that prefix.
Cloudflare/Spin require one warning per missing-operation instance and none for healthy-only
instances. Fastly's named-endpoint warnings have no instance tag: after each request and shutdown,
their aggregate count must equal the number of observed missing-operation instances. That checks
sequential totals, not independent attribution of late warnings across different instances.
This is local host characterization, not a hosted reuse guarantee.
Fastly reports `Completed`, Cloudflare/Spin `HostHandoff`; neither qualifies peer delivery.
SDK/source-harness tests separately cover all failed operations, typed reasons, and
fresh-request recovery. Linked-store continuity is not a provider outage/restoration proof.

The interrupted-upstream case waits until the client observes its partial body before
releasing the backend abort, proving physical progressive delivery. The immediate
zero-byte source-failure case instead requires exactly one response-scoped terminal
report (`SourceError`, application body, zero accepted bytes, no fallback) and terminal
guest eviction. The host may reset before its head reaches the client; only EOF/reset
with no observed status is accepted, not timeouts, malformed responses, or replacement
error responses. Neither proof upgrades the documented egress capability guarantees.

## Runtime and measurement limits

Raising `--max-requests` does not guarantee a longer guest lifetime. Any observed
Viceroy per-guest ceiling is local evidence, not a deployed guarantee or a promise
that Viceroy 0.21.0 reproduces an older runtime's ceiling. Verify deployed eviction
and long-lived memory behavior separately. The runner checks the Viceroy version against
`.tool-versions` and reports a mismatch as unverified.

Building with `spin-sdk` 8.0.0 emits the SDK's `wasip3` WASI HTTP 0.3.2 interface. A
successful build does not prove the selected Spin CLI 4.3.1 host can execute that
component. Retained dispatch also depends on provider-specific runtime support;
an unavailable host, interface mismatch, or missing HTTP/reuse evidence cannot
count as a passing lifecycle assertion. Do not substitute older SDKs or response
converters to make a provider check appear supported. Build/startup failures remain
failures; tools or runtime evidence the runner explicitly marks unsupported or
unverified remain exit 2.

The adapter's local Spin wire controls run in the existing Rust harness, using the unchanged
guest and pinned Spin. The runner builds and stages that guest; there is no separate host-language
runner or alternate outbound client:

```sh
cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml
./scripts/test_integration.sh --adapter spin --suite outbound-wire
```

These controls preserve raw request framing, scope/handoff checks and 68 redirect exchanges
with 84 correlated origin requests. Spin also runs the separate 26-case independent-cap matrix
described above. They establish local SDK behavior, not hosted qualification.

The same Rust matrix also runs Cloudflare's production client through the standard application
entrypoint and local workerd, without replacing `fetch`:

```sh
./scripts/test_integration.sh --adapter cloudflare --suite outbound-wire
```

Set the explicit absolute Cloudflare build-tool overrides listed above and
`MINIFLARE_WORKERD_PATH` to the local workerd executable. The runner records that executable's
identity and version and the effective compatibility settings; it uses loopback origins,
`dev --local`, synthetic local bindings and disabled metrics. Missing tools are unsupported
exit 2, never a passing inventory. No implicit download, deployment or remote binding is used.
Require all 68 exchanges and 84 ordered origin requests, exact bytes, encoding/cap parity,
unread intermediate-body progress, final stream behavior and stop/hop metadata. Truncated-body
errors must be Cloudflare `Transport` at `ResponseBodyRead`, not Spin's `Protocol` classification.
Both runners share cleanup, including pre-startup failures, and publish success only afterward.
The local workerd run is distinct from Node guest fixtures and from hosted cancellation evidence.

## Begin And Batch Lifetime Probes

```sh
./scripts/test_integration.sh --adapter axum --suite outbound-lifetimes
```

The same suite accepts `fastly`, `cloudflare` or `spin` with the explicit local tooling above.

The current suite also covers batch write expiry, cancellation of both recorded and in-flight
slots, observation during body consumption, and Begin/upload rules. Native response-cleanup
cases exercise normal completion, disconnect, write expiry, source error and cancellation.
They retain four SDK operations under the victim response and one independent survivor, verify
exactly-once release before retained-handle consumption, and require healthy survivor work.
Source release and controller acknowledgements are mandatory causal events, not discarded
diagnostics. SDK ownership is distinct from host cancellation and client delivery.

The optional fixed `entry_timing` report records fixture-handler-body entry and the original
origin-wait entry/return, relative to the same request start. Existing Begin timestamps remain
authoritative for call entry/duration. Captured instants are formatted only at report time;
unreached/pre-epoch samples remain null, and raw ordering is checked before microsecond truncation.
The existing admission policy also records `admission_entered_us` on slow-origin,
timeout-before-cutoff and response-handoff, after selecting their fixed paths. A private grant
binds that sample to the original request epoch; missing, foreign or wrong-epoch grants fail
before outbound work. The policy captures the app clock after clock configuration. Batch-write
and response-cleanup grants/completions are unchanged; other paths report a null admission sample.
Request-start-to-admission includes normalization and route resolution; admission-to-handler
includes the remaining policy and dispatch work. Neither interval isolates conversion or scheduling.
These are broad guest-clock observations, not HTTP conversion, CPU-time or native timer-callback
measurements. Equal samples do not prove zero work. Diagnostic metadata cannot reanchor a late
call or turn a failing timing assertion into a pass. No new request, timer or probe case is added.

The deferred batch-write fixture waits on the existing native time pair's absolute
request-start-plus-34-ms target. First body polling cannot renew that wait. Deterministic route
tests delay the first poll to 7 ms and 40 ms: the former waits until 34 ms, while the latter
dispatches at the actual 40 ms without backdating or another sleep. That late entry still fails
the unchanged strict timing validator. Egress retains its original one-second deadline before
the batch is dispatched; per-call timers and observation cutoffs are unchanged.

Fastly's six-case budget/configuration group belongs to this opt-in suite, not automatic wire
CI. Its five configuration vectors isolate scheme, port, authority and connect settings against
two owned, non-listening loopback endpoints. This configuration-only case uses uniform 500 ms
per-call budgets and a 250 ms connect setting; all other strict budget cases retain their original
durations. A native refusal or an attributed governing timeout records what occurred without
claiming phase enforcement. Zero response heads/sources, actual SDK operations and releases,
and five registrations remain required. The [approved blocking baseline](../../docs/audits/2026-10-18-outbound-api-approval.md#scoped-tls-baseline-clarification)
uses fixed strict TLS with mandatory native SDK readback; configurable TLS verification remains
the unpromoted EZ-12 follow-up. Malformed/missing native evidence and later hard errors still fail.
Historical independent-TLS-unverified records remain unchanged, not silently relabelled as passes.

Response cleanup uses one absolute two-second host-coordination deadline for both TCP captures,
survivor channels and protocol scans. Prefix consumption cannot reset it. Partial header-validated
stages remain diagnostic evidence; only a complete validated native proof advances the cursor.
Intentional disconnect/cancel requires a validated prefix and an explicitly issued controller abort.
Workers deadline/source-error cases may retain the observed clean HTTP ending with exactly the
prefix, but still require their error terminal, original budgets, exactly-once SDK/source release,
stable polling and survivor isolation. Such a wire observation does not prove transport abort.
Pending-source cancellation without a terminal report remains failed/unverified, not model-proven.

After an intentionally issued pending-source cancellation fails strict validation, the controller
continues diagnostic log observation until the same original two-second deadline before releasing
held origins. This prevents the survivor's independent one-second acknowledgment timeout from
ending observation early. The first strict error, validated protocol, cursor and native-proof
credit remain unchanged. Separate uncredited diagnostics retain canonical rows in arrival order,
including foreign and duplicate stages, under the existing row, 2 KiB record and 1 MiB log bounds.
Malformed or oversized rows, incomplete tails, truncation, failed reads and reads finishing after
the deadline have explicit flags. Invalid evidence never becomes a pass or proof of absence.
Successful cases and all source/request budgets are unchanged; no extra request or executor is used.

If that original close/cancellation case fails, the existing runner starts one isolated reset
diagnostic only after the primary runtime stops and its strict log tail is checked. It reuses
the same fixture, pending-source case, origins, SDK client and original budgets in a fresh runtime;
the existing complete empty-body control first establishes startup attestation, before the case
and its coordination deadline begin. An interrupted first response cannot attest its own launch.
Only the victim's intentional prefix rejection requests zero-linger TCP reset. The survivor and
every original gate retain ordinary close. A raw TCP control distinguishes peer-observed reset
from EOF and verifies that successful notification does not arm reset. Socket-option failure is
typed and preserves the partial response instead of being counted as a configured reset.

The diagnostic has its own tokens, cursor, runtime log and `<adapter>-reset-diagnostic/events.jsonl`, including
its post-shutdown tail check. The primary file receives only a separately labelled diagnostic
summary. Neither a successful reset nor its failure changes the original result, case count,
acceptance sentinel or qualification credit. No new suite, CI job, transport or executor is added.
The extra runtime is launched only after the original cancellation gate fails; passing runs incur
no additional runtime startup. Reset configuration is not proof of guest notification or hosted
cancellation, and does not replace the ordinary-close requirement.

Spin's additional silent-connect case requires the [Linux ownership prerequisites](README.md#run-integration-tests).
Other operating systems cannot substitute an immediate refusal for that proof. Use the generated
coverage report for current bindings; executable scenarios and passing execution are separate.

It exercises EZ-6 scenarios 1, 2, 4 and 5 through the injected production client: slow origin,
fast origin with a silent mediator, Begin followed by an unrelated 100 ms timer, and an
unobserved batch during a separate 300 ms send. Two additional probes exercise a waiting
`next()` against the original request-start-relative 200 ms cutoff, requiring `Cutoff` by
205 ms and all three slots unresolved. One origin withholds headers; the other writes a head
declaring one body byte but withholds both that byte and EOF. A seventh case exercises
CPU-stretch scenario 3: the guest consumes A before synchronous work from 520 to 560 ms,
while B is scheduled at 530 ms and C after the original 534 ms cutoff. B is either delivered
with an on-time recorded arrival or remains unresolved; a delivered elapsed time of 500 ms
or more is always rejected. The eighth case extends the slow-origin scenario with a fourth
bidder D whose per-call timeout is 300 ms and whose origin sends no response. Late checks must
return indices 0, 1 and 3 with elapsed 146, 286 and 300 ms, preserving D's typed `PerCallTimeout`
504 before `Cutoff`. C stays unresolved; the other three positions are `AlreadyDelivered`.
The original three-slot slow-origin case remains separate. D's source closes silently at
scenario 1500 ms; this bounded fixture cleanup is not evidence of SDK cancellation.
A ninth case, `caps-while-waiting`, keeps the three-slot 34/534 ms batch. A receives a 128 KiB
decoded gzip response over 300 ms, with a 1 MiB decoded cap, 64 KiB buffered cap and 256 KiB
encoded cap. B/C return one byte after 20/40 ms. Collection must preserve both healthy slots
and A's original `BufferedBody`/502 slot error before the source can complete.
A tenth case, `response-handoff` (EZ-6 criterion 20), applies only to Axum, workerd and Spin.
It starts the original streamed origin and three-slot batch under one provisional response-body
owner, confirms both are pending, and attaches that exact owner to a streamed NDJSON response.
The body collects the same handles; it does not replay requests. Before any origin head, data
or EOF is released, the native client must validate the complete canonical prelude, response
status/media type, token, pending flags, closed callback scope and live body scope. Cloudflare
and Spin also wait for a fixture-only wakeable signal set after EdgeZero dispatch returns;
Axum uses its native handoff and closed callback scope. This names the dispatch boundary, not
literal exported callback return or confirmed hosted client delivery.

The prelude is at most 512 bytes including newline; the final report is at most 16 KiB including
newline, with exactly two records. The existing bounded HTTP reader observes the prefix across
fixed, chunked and close-delimited responses, before awaiting a larger chunk or gated tail.
Ambiguous lengths, CL+TE and unsupported/duplicate transfer codings fail before notification.
Only a validated prelude opens the shared source latch. Four original roles return O/A/B/C;
the source records 22 events, plus the runner's complete-response boundary, within the existing
32-event/eight-active/128-cumulative limits. Successful recorded arrivals must share a batch
epoch after the pending check and strictly before the original cutoff. Later collection does
not invalidate on-time arrivals. Unit tests cover both native and signalled handoff, existing
resource retention, single consumption and exactly-once terminal family release.

Fastly records this criterion as inapplicable and still runs all original nine cases. The suite
does not yet implement the remaining cleanup and reusable-sandbox acceptance scenarios.

Fastly additionally runs `body-read-arrivals` for EZ-6 criterion 6. The original streamed origin
is begun at 2 ms; its head and body chunks are scheduled at 100/100/800 ms. A/B/C retain
180/320/900 ms responses, 34 ms batch start and the absolute 534 ms cutoff. Between origin head
and EOF the guest consumes only that same body: no batch polling, timer or auxiliary Send drives
progress. After EOF, checks recover exactly A/B with arrival elapsed 146/286 ms and C remains
unresolved at Cutoff. Exact operation order, nonoverlapping calls, a successful Begin, streamed
body mode, both bytes, source schedules and terminal framing are validated. Missing B, observation-
stamped elapsed, early checks, changed cutoffs and incomplete EOF evidence fail. The original
sealed clock estimate and +/-5 ms targets remain unchanged; neither this case nor native-wait
witnesses qualify the other's acceptance leg or hosted behavior.
The first local run recovers A/B at 148.972/288.603 ms after EOF at 802.816 ms, but the complete
case fails: head observation/body-read start are 110.546/110.549 ms against 100 ms +/- 5 ms.
The expanded inventory passes 19 of 21 and exits 1, also retaining a slow-origin elapsed miss.
No timing target, inventory binding or qualification status changes.

Two further Fastly-only cases cover EZ-6 criteria 7/8. `trickling-slot` keeps B's head at
100 ms/body at 600 ms while the original origin yields bytes every 50 ms from 100 through
600 ms. One join retains both original operations: body consumption and the bounded batch
Next loop. Each return is recorded immediately in one ordered log. Validation requires actual
application byte receipts during the terminal Next's wait, Cutoff at 534..539 ms, B/C unresolved,
and origin progress after cutoff. Head arrival alone cannot complete B; waiting until its body
at 600 ms fails. A still reports its original 146 ms elapsed, not join/collection time.

The log holds at most 64 completed reads and four Next returns. The body retains at most
64 bytes. Empty reads consume observation budget, split/coalesced reads use one actual timestamp
for every newly returned byte, and missing `result` cannot masquerade as explicit EOF. Source
framing and the independently scheduled writes remain mandatory. B's source may observe a late
peer close instead of completing its body; its head declares the original body schedule, and
only the exact request/head/closed sequence at or after that schedule is accepted in that case.
These are public-stream receipts, not additional raw SDK-Pending witnesses or host-teardown proof.

`send-during-batch` starts the same 34 ms batch before calling Send for the original streamed
origin, never Begin. It preserves the 534 ms cutoff, origin head/chunks at 700/700/900/1300 ms,
checks at 701 ms and A/B arrival elapsed 146/286 ms. C remains unresolved at Cutoff. Request
preparation and ordered operations must demonstrate Send happened after batch creation; the
shared slow-source timeline, header/body policy and resource limits are unchanged.
The first local repaired-Viceroy run passes both cases: the terminal wait returns Cutoff at
534.902 ms while origin receipts continue through EOF at 601.573 ms, and Send preserves A/B
elapsed 146.516/286.371 ms. The complete expanded inventory is still 21/23, exit 1, retaining
slow-origin EOF and fourth-slot B elapsed timing failures. No hosted or candidate qualification
or acceptance-inventory promotion follows from these local passes.

`post-delivery-batch` adds EZ-6 criterion 19 to that same Fastly binary. A bounded buffered
response completes canonical adapter handoff before a callback-owned three-slot batch starts
at 34 ms with cutoff 534 ms and one-second per-call timeouts. The same retained client uses
the existing `batch-progress` origin's 20/40/60 ms receipt-relative replies. Its paired timer
runs through the existing provider-backed scope until 450 ms, without collecting the batch.
Three request-bound native witnesses must show exactly one SDK body release each before
collection, while all original buffered outcomes remain retained. Original elapsed values
must agree with those release times within 5 ms, not with late collection. Causal source-write
durations reject jointly falsified early elapsed/release timestamps without assuming synchronized
host/guest epochs. The callback collects three exact payloads as Completed, then returns.
One canonical record after return confirms the original scope closed and release counts remain
one. It shares cleanup's 2 KiB record cap, 1 MiB total cursor and post-shutdown tail check;
old fixed records retain exact canonical validation through the same parser/wait loop.
This proves SDK body-handle release, not universal provider teardown or confirmed client delivery.
No hosted or acceptance-inventory qualification is promoted by executable coverage alone.
The first expanded repaired-Viceroy run passes all 24 cases and final protocol tails. Handoff
finishes at 0.115 ms, batch entry is 35.198 ms, SDK bodies release by 96.181 ms, and collection
at 451.266 ms preserves elapsed 21.146/40.970/60.992 ms. The cutoff remains 534 ms and each
release count is still one after callback return. Earlier timing failures remain historical
failures, not erased evidence; exact-candidate and hosted qualification are still separate.

Fastly adds three cleanup cases for the local isolation part of EZ-6 criterion 21:
`response-cleanup`, `response-cleanup-source-error`, and `response-cleanup-write-deadline`.
All use the existing cleanup route and helper; a required private `x-fixture-cleanup-mode`
header selects exactly `complete`, `source-error`, or `write-deadline` without a compatibility
default. The current inventory additionally includes native operation, response-isolation and
batch-lifetime cases; obtain its case counts from the recorded per-adapter inventory rather than
the earlier ten-case baseline.
One real client starts a callback-owned begun request before a response-owned Begin and original
three-slot batch. Public handles remain outside the streamed response while canonical egress
completes. A sixth, bounded same-client `ready` Send returns only after the source has observed
all five original requests waiting; it is a causal setup barrier, not an application workaround.
The native client validates the canonical JSON prefix and response head. Failure cases acknowledge
only a separate prefix gate, leaving all original work pending. A bounded same-client `ack` Send
then lets the body produce an intentional source error, or genuinely poll the retained original
batch to Pending under a one-second egress-start-relative write deadline. The original batch
cutoff and per-request timeouts remain three seconds without renewal. The guest requires the
matching typed terminal error/outcome, exact accepted prefix bytes, one report, no framing/fallback
failure, and the intentional source-error or actual pending-poll witness. The deadline case must
finish before the original batch cutoff. ACK failures cannot satisfy the source-error witness.

Normal delivery must complete; failure cases require premature EOF or recognized peer closure
after the exact prefix. Reader timeouts, malformed framing, capture overflow, rejected observations,
missing prefixes and ordinary successful HTTP completion cannot stand in for failed delivery.
Only validated wire termination plus the canonical `cleaned` terminal record opens the original
source gate. The body scope is closed, its retained handles return typed scope errors, and the
callback sibling remains pending. That sibling subsequently returns K, the same client sends
fresh post-delivery work returning P, and callback return closes its scope.

The private fixture protocol uses three ordered, newline-terminated records: `cleaned`,
`continued`, `returned`. Records are at most 2048 bytes, and the native log reader is capped at
1 MiB across all cases, not per case. One cursor retains partial lines and rejects observed log
shrinkage, including truncation above its consumed offset. A bounded final-tail check after runtime
shutdown catches late duplicate/foreign records, fragments and overflow from the last case.
Wrong/reordered records cannot open the source gate. Seven normal-case roles produce 25 events;
the failure cases add the eighth ACK role and its separate acknowledgment for 29 events. Each has
one additional native response/terminal-observation boundary, below the unchanged 32-event,
eight-active and 128-cumulative connection limits. Native
write-start timestamps prove the successful callback and post-delivery replies follow release.
The four body-owned source sockets close by explicit fixture release, not observed host
cancellation. Separately, request-bound native witnesses require actual SDK operation release
before retained handles are consumed, with stable counters after consumption. A genuine native
head-readiness timeout may establish pending ownership without fabricating an SDK future poll.
On wire-validation or protocol failure, the controller still releases held sources before event
collection; that cleanup does not validate partial protocol or advance the success cursor.

A companion actual-route unit keeps four gated resource owners and the response attempt/body
alive across injected terminal outcomes, proving immediate release, receiver cancellation,
frozen producer polls and exactly one report before later wrapper drops. Attempt drop has its
own `TransportError` row. These are core terminal-injection and mock-owner proofs, not evidence
that an adapter detects disconnect or explicit cancellation, or that SDK/host teardown is certified.
The local Fastly source/deadline cases add adapter evidence, not hosted qualification. Required-local
criterion 21 and 23 bindings are ready; complete passing execution, frozen-candidate evidence and
hosted qualification remain separate gates. No production API, executor, transport or runtime pin
changes.

The same `outbound-lifetimes` command also exercises Fastly callback exit through both existing
`custom-single-request` and `custom-rebuild-per-request` entrypoints. Internal build selectors
choose those binaries, not another transport or entrypoint implementation. Each SDK serving loop
is limited to one request: this does not adopt or prove sandbox reuse. One shared guest probe
tests normal post-delivery return, post-delivery error, early error and setup failure in each
wrapper, retaining the original unpolled Send, begun origin and three-slot batch outside the
callback. Four pending source receipts precede readiness. After-delivery cases additionally start
and retain post-delivery work on the same client, then confirm its receipt before callback exit.
The fixture propagates the original callback/setup error from `main` after verifying cleanup;
it must not consume an expected error and accidentally return success.

Before consuming any retained handle, require closed callback scope, one request-data release,
zero unpolled-source polls and release of every registered fixture-wrapped native timer. Original
Begin/Send and optional post-delivery handles return typed Internal; the original batch keeps
three unresolved slots. Counters remain unchanged after those handles are consumed. Request-bound
native witnesses additionally require each original SDK operation to remain pending until scope
closure, release exactly once before handle consumption, and retain stable poll/release counts
afterward. Typed head-readiness timeouts and actual SDK polls remain distinct observations; neither
proves provider-side cancellation or client delivery.
The probe uses three canonical records (`pending`, `returning`, `closed`), the same shared bounded
protocol reader, per-runtime total 1 MiB cursors, and post-shutdown tail checks. Original work is
released on the successful path only after complete wire evidence plus all three records validate.
Failure paths also release sources before event collection without accepting failed protocol.
Early/after-delivery cases have 16/22 source events plus one native boundary, below the existing
limits.

After delivery, require the unchanged complete canonical response. Before delivery, a typed
peer close establishes absence of a response head, but an HTTP 500 alone cannot establish its
origin. Such responses are labelled `UnverifiedHttp500` with
`no_replacement_response_proven: false`, not accepted as proof that the wrapper sent no replacement.
A 500 that carries a content type, the fixture launch header or a JSON `error` body is an
application rendering, not Viceroy's plain-text guest-exit response, and fails the case.
Reader timeouts and malformed replies fail. All eight cases remain local guest-cleanup
characterization, with SDK ownership evidence now required by their executable binding; this does
not qualify hosted teardown or prove the provenance of an otherwise unverified HTTP 500.
Parent diagnostics preserve simultaneous timeline, response-log and callback failures rather
than hiding the later failures behind an earlier timing miss.

Adapter-local terminal matrices complement these runtime cases. Axum retains real pending
origin/batch TCP exchanges through EOF, source failure, connection-deadline signalling and
transport failure. Its unit driver waits on the actual registered connection deadline, not a
safety timeout, and checks the terminal report before body/handle drops. Cloudflare's SDK/JS
matrix consumes a prefix before EOF, source failure, an actual one-second write deadline,
request AbortSignal or readable cancellation when a further write is eligible. It observes three
fetch-abort notifications and typed scope failures before consuming the retained handles, with
stable source/report counts after later drops. This does not prove immediate disconnect
detection while a source read remains pending or hosted transport teardown.

Spin extends its existing mock-committer matrix with an original pending begun request and
three-slot batch, in addition to the retained unpolled Send. Four mock resource guards stay live
through HEAD/EOF until SDK-terminal simulation, or close immediately when fallback is selected.
Completion observes all four releases and both cancellation notifications before public-handle
consumption. Later consumption cannot poll the driver or duplicate releases. Source/deadline/
write/finish failures and coordinator cancellation at each await use the same helper; these are
core revocation/adapter coordinator units, not real Spin SDK-drop or scheduling evidence.
Full criterion 21/23 and exact-candidate qualification remain open.

The caps source uses the pinned native harness encoder, not a new guest dependency. Eight
flushed 16 KiB plaintext pieces produce one gzip member, with a logical encoded size at most
129 KiB. Actual payload remains in the final scheduled write. Counted writes retain partial
progress; only recognized peer-close errors after a prefix decoding beyond 64 KiB may be
classified as expected. Source cadence must meet its unchanged 5 ms ceiling, without early
writes. Unknown errors, insufficient prefixes and inconsistent counts fail. Existing worker,
connection and 32-event limits remain unchanged; the caps case records at most twenty events.
These fixture bounds are not a guest/provider allocation or RSS certificate.

The source's exact stored host anchor also timestamps the complete guest-response return.
The validator requires an observed over-cap prefix and both healthy payloads before that
return. The cap deadline applies to the original slot's terminal observation, not delivery
of the diagnostic HTTP response. Each original request stamp and host receipt bounds the
unknown host-minus-guest offset from above. Original slot elapsed values must permit one common
epoch inside the measured batch invocation, with no arrival after collection. Payload write
starts and native response return constrain that same host epoch for all three slots.
The worst-case cap terminal upper bound must be strictly before the original 300 ms ending;
equality, overlap and contradictory bounds fail. Round outward by one microsecond at invocation
and collection, with the existing additional 1 ms clock guard. Never use a midpoint, assumed
zero transit, a later source closure or a separately convenient offset per slot.

Correlation records publish the bounds and native HTTP timing with `same_rate_assumed: true`
and `clock_sync_proven: false`. Unknown clock origins and transit are allowed; arbitrary unequal
or paused clock rates are not proved by monotonicity. This is conditional local timing evidence,
not hosted qualification. A late diagnostic response stays recorded and does not redefine when
the slot failed. Socket shutdown may follow return. Each
reported item records `slot_error` before bounded report-body consumption, so the reporter's
own limit cannot masquerade as a production slot failure.

Each case records actual guest operation entry/duration, per-slot arrival elapsed, exact
collection states, typed errors, and independently observed host receipts/head/chunk writes.
Batched operation endpoints are captured before report formatting; microsecond offsets retain
the measured endpoint rather than separately truncating the duration. Pending probes capture
the host's complete guest-response return before explicitly releasing origins. Every receipt,
head write and waiting phase must precede that boundary, and closure must follow release.
Equal timestamps do not override the required event-index ordering.

Axum, Cloudflare and Spin's pending-cutoff fixtures additionally attach three request-owned,
`test-utils` native SDK witnesses. Preparation records the actual target, mode, governing
budget and clock. A head counts only after successful native-head construction. Axum observes
the `response.chunk()` future; Cloudflare observes the SDK ByteStream; Spin observes the borrowed
WASI `body_reader.read()` future inside the unchanged deadline race. Cooperative or timer Pending
cannot supply this evidence. The first inner poll result is retained, not replaced by a later Pending.
Source release counts only after the underlying SDK owner drops. No additional read, poll,
timer, wakeup or body copy is introduced, and unattached requests add no observer clock samples.

Snapshots are captured immediately after `next()`, before `collect()`. The controller requires
one witness per original role/token/full URI (including the controller-selected origin) with
Batch/BatchCutoff and the original deadline,
one head and a real SDK read returning Pending before 200 ms, and exactly one source release
between cutoff and return. Early release also fails. Missing, reused, Ready-first, late,
backwards and incomplete evidence fails.
The pending-head case is a zero-head/zero-read control. Only a completely passing Axum/Cloudflare/Spin
case reports `body_phase_evidence: sdk-read-pending`; a failed case gains no phase credit.

Spin's full source owns its reader, trailers and completion writer; the release observation is
after their synchronous guest destruction, not completion of host teardown or any SDK-initiated
background completion notification. Local Spin 4.1.0 passes the complete pending-body case with
all three reads Pending around 38 ms and release before the unchanged 205 ms ceiling. Its broader
lifetime suite retains strict timing failures; this is not a whole-suite or hosted qualification.

Fastly instead reports `body_phase_evidence: sdk-readiness-wait`, only after the complete case
passes. The same request-owned witness records the first actual native wait, first/last successful
timeouts, and saturating selected/error counters, separately from SDK-read fields. Recorders come
only from the active body owners that supply submitted handles; a selected head or sibling is
`OtherReady`, not readiness of every body. One unchanged select call supplies the real entry and
return observations, with no `is_ready` probe, blocking read fallback or outer-stream substitute.

The controller requires `head <= wait-entry < 200 ms <= timeout-return <= next-return <= 205 ms`.
An earlier rounded timeout, Selected/Failed result, missing return or late wait entry cannot pass.
First/last records must describe nonoverlapping calls in order, with enough observed calls for
their distinct records; a conflicting outcome for one call or an underreported count fails.
The same SDK body must drop after that timeout and before `next` returns. The generic test-only
resource owner records release after resource destruction and also backs the existing stream
observer; it does not add a second release count at outer-stream destruction. The initial local
Viceroy run without hooks fails for missing head evidence; two instrumented runs pass the
20-case lifetime/callback inventory on the tracked repair. The final reviewed run passes the
native-wait case and all callback cases, but only 17 of 20 overall: slow/fast origin heads and
CPU batch start miss the unchanged +/-5 ms targets. It exits 1; earlier passes do not override
that failure. This is local characterization, not stock or hosted Viceroy/Fastly qualification
or a capability promotion.
These probes do not close the complete scenario 16 acceptance leg or certify host cancellation.
Release ends the fixture's hold; it is not evidence of provider teardown.
Report-body reads are capped at 64 bytes; the caps slot has the separate limits above.
The existing bounded origin collector/parser and joined worker
ownership are reused; registrations, roles and event counts are finite, and unexpected or late
worker failures prevent a passing inventory. The suite runs every applicable case even when an
earlier case fails, but publishes success only after runtime and origin cleanup succeed.
Drain errors are recorded separately from primary client failures, including interrupted prefix
captures. Shared teardown records client completions and runtime logs even on failure.

Host request-send and guest request-start have different origins, particularly on a cold guest.
The slow/fast timeline cases, including the fourth-slot variant, retain the original cold-origin
receipt estimate and append one sealed scheduling estimate before any response write. The seal
uses the minimum receipt-minus-guest-send offset across the existing `origin/a/b/c` requests,
plus `d` in the fourth-slot case, with an explicit 1 ms rounding guard. All initial receipts must
arrive before the first source target. Later mediator requests cannot change the sealed epoch.
The validator independently recomputes the seal and checks membership and pre-write ordering.
Transit uncertainty remains unknown, equal clock rates remain an assumption, and
`clock_sync_proven` remains false. Scheduled timestamps never replace actual writes or guest
observations. The frozen +/-5 ms timeline targets remain checked; misses return exit 1, not a
qualified pass. The fourth-slot case also records `timeout_contract` with its own status/error,
even when an earlier source-timing check fails. That diagnostic subresult cannot pass the whole
case, close its acceptance leg or prove prompt native timer wakeup.
For quiet-window proofs, a head-write-start/guest-head-observation causal bound
conservatively compares receipts without pretending the clocks are synchronized. The 5 ms
measurement guard makes that proof stricter, and is not an extra deadline allowance.

`batch-progress` measures its 300-305 ms non-observation interval with the existing native
client's paired timer, independently of the unchanged auxiliary HTTP Send's completion.
The same private client factory supplies the client, clock and provider progress scope; no
public context accessor or second executor is introduced. Both operations must finish before
collection. Their actual completion timestamps determine record order, including an HTTP
completion before the timer is polled. The HTTP operation must still span at least 300 ms,
retain its original request budget and complete with the exact empty 200 response. Only its
actual completion calibrates the source-clock bound. Late timers, early or reordered
observations, altered receipts and whole-Send measurements substituted for the timer fail.

Scheduled lifecycle-source writes share one stop-aware condition-variable loop with waits capped
at 1 ms against the original absolute target. This avoids long timeout coalescing without a
busy-spin path, new worker or restarted deadline. It does not guarantee a 5 ms scheduling bound.
The existing eight-active/128-cumulative connection and 32-event limits remain unchanged.
The final origin payload records successful terminating-chunk start/completion through source
close, independently of guest EOF. Framing completes before diagnostic formatting/recording;
missing, failed or inverted terminal evidence fails validation. Late guest observations and
late source writes still fail their original strict checks.

Sealed slow/fast/timeout sources also record `wait_returned_us` immediately after the original
scheduled wait. Validation requires schedule <= wait return <= write start <= write completion,
including late C. Each case's bounded `timing_diagnostics` reports independent `source_timeline`
and `guest_head_body` verdicts, plus wait lateness, post-wait delay and write duration for at most
32 source records. These fields are diagnostic only: the guest phase covers origin head/body,
not bidder elapsed, batch semantics or the whole case. Both phases may pass while a separate
assertion still fails; neither replaces the unchanged whole-case validator or timing targets.
Missing or inverted phase samples fail validation rather than being clamped to zero.
Source timestamps do not establish SDK readiness, peer receipt or cross-clock transport latency.

The CPU case makes exactly one bounded calibration Send through the same injected client after
consuming the origin. It carries the actual origin-head observation and request-send samples,
uses a 64-byte buffered cap, a 1-second timeout and an absolute 520 ms safety deadline, and
expects a bodyless `204`. The source publishes calibration before waiting to send that reply;
A/B/C cannot fall back to the initial cold scheduling anchor. The reply is held to `450 ms + U`,
where `U` is the causal offset upper bound, leaving the existing timer to reach the unchanged
500 ms observation target. A's whole receipt interval must lie inside this EdgeZero Send.
Five fixed roles produce at most 19 events within the existing 32-event bound and owned worker
limits. Missing or contradictory calibration fails; no extra transport or production hook is used.

The CPU case records a causal interval for `host - guest` from the original and calibration
request-send/receipt boundaries and the actual origin-head write/observation. Calibration receipt
cannot precede the origin payload's pre-write sample; a post-flush timestamp cannot safely prove
that ordering. The midpoint is only a source scheduling estimate for A180/B530/C900, not proof.
Its 1 ms clock-rounding guard expands uncertainty, not the
accepted timing targets. The complete actual B write must fit the busy interval and 530 +/-5 ms
for every offset in that interval; choosing a convenient point estimate is not proof. Receipt
arrival still must be strictly before the original 534 ms cutoff. The report explicitly records
the equal-rate assumption and does not claim synchronized clocks. Receipt reconstruction brackets
core's batch epoch by the complete measured invocation, not its pre-call timestamp; every
possible arrival must satisfy the cutoff and delivery boundaries. A cold-connection interval
that is too wide fails the probe, even when B is correctly unresolved.
Same-client calibration does not promise connection reuse or a sufficiently narrow interval.
The shared test origin uses harness-only Mio 1.2.1 readiness rather than a 5 ms accept sleep.
Both listeners and their single [wakers](https://docs.rs/mio/1.2.1/mio/struct.Waker.html) are
registered before either collector starts. Collectors drain accepts through `WouldBlock` and
recheck sticky stop under the accounting mutex before admitting work. Stop releases gates and
wakes both collectors outside that mutex; each collector retains its wake owner until joined.
A 50 ms poll timeout backs up failed/missed stop wakes, not normal socket readiness. It is not
a realtime or whole-shutdown guarantee: workers retain their existing 5-second I/O and 6-second
gate budgets. The 128 cumulative/eight-active connection limits remain global to both listeners,
and shutdown wakes create no TCP requests. These are test-origin bounds, not deployed-app claims.
Source timing and hosted qualification remain open when actual write/receipt bounds do not fit.
The validators also require every head and chunk write to start at or after its original schedule,
finish after its own start, and begin payload only after head completion. Receipt lower bounds
use actual payload production, not head production. `baseline-batch` is eager on all four adapters;
only `lazy-single` is the lazy negative control. These checks retain the original +5 ms boundary.

CPU work is synchronous and bounded by ten million iterations, with rejection on backwards,
frozen or already-expired windows. The iteration cap is a finite work bound, not a wall-clock
guarantee. This is a local runtime probe only: [deployed Workers clocks advance after I/O](https://developers.cloudflare.com/workers/runtime-apis/performance/),
so they must not be used to drive an unbounded CPU loop. No hosted CPU timing is certified.

These are local characterization/acceptance probes, not a hosted evidence package. Until the
complete declared criteria and timing evidence pass, the inventory bindings stay planned.
No candidate freeze, provider capability promotion, deployment, or optional idle-body adoption
is implied. Run artifacts preserve failures as well as successes.

Cloudflare and Spin may select different guests during overlap or recovery tests;
those observations are unverified. A success requires the same instance and the
specific injected failure. Overlap checks use each request's `before.inflight`
observation for the tested pair.

Spin's `/bindings` config check reads a value the same request seeds, so it proves
only that the store label resolves. Cloudflare (`wrangler kv key put --local`) and
Axum (a seeded file) read values written before the request.

Quantiles summarize successful matched probes only. Health replies and injected
errors are excluded. Each cohort includes per-repetition sample counts and
quantiles so changes between repetitions remain visible. Pooled quantiles alone
are not a variance estimate or evidence of production gains. Rounded memory
snapshots over short guest lifetimes cannot establish absence of small leaks.

## Failure and measurement evidence

The smoke suite exercises actual adapter failures with controlled inputs:

These cases describe fixture coverage, not a recorded pass for the current pinned
SDK/runtime graph. Only correlated evidence from a run of this checkout establishes
an assertion; results from older runtimes do not certify the migrated entry points.

- Panic inside `MeasuredApp::configure` during `App::build`, followed by a request
  in another guest.
- A truncated upstream body used as the inbound body, exercising the canonical
  ingress read/error-response path rather than a public conversion helper.
- An erroring core body stream, exercising terminal response-egress failure and
  close/abandon without collecting the whole response first.
- A missing required KV selector terminating the SDK loop, with an attempted
  request summary. A separate custom policy catches that error and proves
  successful bindings and retained app state on the following request.
- Invalid HTTP framing rejected by the host before dispatch, distinguished from
  the observed adapter conversion failure.
- A response with headers and partial body followed by stream interruption and a
  correlated guest error. Connection failure alone cannot satisfy this check.
- Progressive 256-KiB streams, correlated post-send work, repeated and distinct
  loopback origins, and an elapsed lifetime limit during initialization.

`summary.json` groups observations by variant, repetition, and guest. It reports
initialization phases, SDK attempts, recorded client completion, CPU deltas,
and memory change/peak/slope/last-three-sample plateau over actual ordinals.
Missing phase events remain unknown. Historical event labels such as
`conversion_completed` identify only the instrumented resource lifetime; they
are not evidence of whole-body collection, exact response commitment, or complete
cleanup. Custom callbacks additionally record terminal delivery and guest completion
where instrumented. These are different observation points. A standard request-start sample occurs after
initialization, while the custom callback sample occurs before it.

Each run saves its lockfile, configuration, compiler/runtime identity, and binary
fingerprints. Built artifacts are copied into `<run>/artifacts/` right after the
build; runtimes serve and fingerprint those copies. Fingerprints identify artifacts; they are not security checksums.
A larger, still bounded observation run can use:

```sh
./scripts/test_integration.sh --adapter fastly --suite benchmark \
  --requests 300 --repetitions 1 --max-requests 100
```

`--max-requests` defaults to 10 and accepts 1–1000. Host eviction can shorten any
observed guest lifetime. Rounded MiB snapshots and a short plateau cannot prove
absence of small leaks or bounded growth for an arbitrary application.

## Evidence requiring a different environment or API

These are explicitly unverified, not assertions counted as passed:

| Case                                                                                   | Available evidence / limitation                                                                                                                                                                                                         |
| -------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Optional runtime-store open fails, then recovers in the same guest                     | Host tests inject degraded then successful configuration snapshots; required-registry recovery is exercised above. Local runtimes cannot make the fixed optional store fail transiently.                                                |
| Spin WASI HTTP interface or provider runtime unavailable                               | SDK compilation alone does not establish host support or reuse. Preserve build/startup failures and explicitly unsupported/unverified records; no older-component compatibility path is used.                                           |
| `EdgeError` itself fails to render                                                     | The renderer builds fixed valid statuses/headers from JSON values; no public input or injection hook triggers a returned rendering error.                                                                                               |
| Unavailable heap hostcall                                                              | Only the preflight is implemented. Under a memory limit, a failed heap snapshot makes the SDK stop after the first request. Local runtimes supply the hostcall and cannot disable it.                                                   |
| Full standard callback/send/cleanup timing                                             | The public retained helper has no post-send callback; its finalizer runs before delivery and its state is discarded. Instrumented resource observations and SDK summary timing are labeled separately; unavailable phases stay unknown. |
| Deployed eviction, endpoint handles, resource accounting, capacity, and workload gains | Require separately authorized deployment and application telemetry. Local CPU samples are not cross-run CPU benchmarks; finite origin tests do not establish service-wide capacity.                                                     |

No deployment is performed by these fixtures.
