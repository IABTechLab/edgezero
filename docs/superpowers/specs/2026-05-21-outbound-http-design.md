# EdgeZero Outbound HTTP — Design Spec

> **Status:** Normative baseline for non-superseded contracts. The head-first API supersession below replaces historical implementer and batch-construction sketches without compatibility wrappers. Earlier Phases 1a-7 and owned response-egress integration are implemented on PR 275; the current adoption tracker distinguishes implementation, remaining scope/redirect work and qualification. Response-egress capabilities remain `BestEffort` pending deployed proof. · **Baseline Date:** 2026-09-15
> **Branch:** `docs/outbound-http-spec` · **Audience:** EdgeZero maintainers
> **Driving pattern:** fan-out HTTP workloads — N outbound requests under a shared wall-clock deadline, terminal results observed in completion order while preserving input indices. The spec is written against this pattern as a portable substrate; it deliberately does not name a specific consumer.
> **Historical target baseline:** [`stackpop/edgezero` PR #269](https://github.com/stackpop/edgezero/pull/269) (`feature/extensible-cli`, rev `b4c80e9`) — **now merged into `main`** (squash-merged as `e483723`). Relevant baseline changes were the `edgezero_cli::adapter::execute(..)` shell-or-registry dispatcher, expanded runtime `AdapterAction` variants, the then-current Spin SDK 6 / wasip2 integration, the contributor-only `demo` command replacing `dev`, and the app-demo integration crate. The current implementation pins registry Spin SDK 8.0.0. Non-outbound store/config lifecycle changes remain outside this design.
> **Current checkout (post-#269 and staging-deploy work):** the CLI surface includes `Command::{Build, Serve, Deploy, Auth, Provision, Config, Demo, New}`; `Action` / `AdapterAction` additionally include `DeployStaging`, `EmitVersion`, `Healthcheck`, and `Rollback`; and adapter dispatch has both `execute(..)` and `execute_capture(..)` entry points. `dev` is gone. This outbound spec gates construction/deployment of the current runtime: `build` / `serve` / `deploy` / `deploy --staging` through both dispatch entry points, plus `demo` before Axum starts. Operational auth/version/health/rollback actions and provisioning/config/store lifecycle policy are exempt or belong to their owning specifications (§3.5.3).
> **Where rebase claims live (authoritative surfaces):** §3.5.3 build-enforcement, §3.5.2 `Adapter` trait shape, §5.4 capability tests, and the §7 `edgezero-cli` migration bullet. The §3.5.3 + §7 active text is authoritative.

## 1. Overview

### Independent Connect Supersession (2026-10-30)

The independent `connect_timeout` setting is implemented across prepared Send, Begin, Batch and
Follow requests. It has its own readback and typed `BudgetSource::ConnectTimeout` without
shortening response-head or aggregate budgets. Fastly passes the explicit setting in milliseconds;
it declares `outbound-connect-timeout` and split-free `outbound-flexible-phase-budget` Native.
Axum, Cloudflare and Spin declare connect settings BestEffort. Viceroy does not enforce connect
expiry, so hosted precision and DNS/TLS phase coverage remain unqualified; deadline interruption,
SDK cancellation and resource accounting retain their existing limitations.

This supersedes statements below that independent Connect is unimplemented or that all three
Fastly timers always share one value: an explicit connect setting changes only connect. B31's
31 deadline-only configurations apply per fixed origin/authority/TLS/connect-settings tuple.
Keep that setting a configuration constant to avoid pool fragmentation. Independent idle-body
policy remains separate adoption work; no idle-policy implementation or hosted promotion follows.

### Explicit Redirect Following Supersession (2026-10-27)

The explicit `HttpClient::follow` API and [redirect guide](../../guide/proxying.md#following-redirects)
supersede this document's historical manual `Location` loop guidance for applications opting in.
Plain Send, Begin and Batch remain unfollowed. Each opted-in hop uses the same supplied client,
shared preparation, provider head acquisition and ordinary finalizer, with a required target policy
and a validated 1..=20 limit. Followed heads are discarded without polling or decoding their bodies;
final heads retain all normal response limits, decoding, provenance and ownership.

The initial absolute deadline remains an independent upper bound across replacement requests,
policy execution and final streamed consumption. Per-call timeouts remain per-hop. Method/body,
credential and original Location evidence rules are defined by EZ-9 and the approved Interfaces;
this supersession does not authorize an alternate transport, permissive default policy, compatibility
API or a weaker batch contract. Native Image Optimizer requests retain their direct native path.
Local implementation and tests do not close remaining all-target runtime acceptance, candidate
binding, hosted qualification or the optimizer's unknown synchronous blocking horizon.

### Dispatch-Slack Retirement (2026-10-27)

The requester authorized retirement of the fixed 25 ms dispatch-slack refusal. The
`BATCH_DISPATCH_SLACK_MAX` constant, `inject_dispatch_slack_for_test` helper and injection machinery
are removed without compatibility aliases. All descriptions below of that guard, its injection
test, slack-derived timing bounds and live-budget Internal failures are historical and superseded,
including the older B31 checkpoint's statement that the guard remains.

Preparation or backend registration consuming more than 25 ms does not itself reject a request
whose original absolute deadline remains live. Absolute expiry checks, attributed timeout causes,
strict observation-cutoff equality, late-result rejection, B31 backend identities/provider timers
and resource limits remain unchanged. Budgets are neither restarted nor backdated. Synchronous SDK
host calls remain non-preemptible; retirement establishes no finite blocking horizon, prompt
cancellation, Native capability promotion or hosted qualification. Historical probe hashes,
measurements and failures remain unchanged. EZ-3 acceptance legs stay planned until their real
commands and sentinels are bound and verified.

### Head-First Contract Supersession (2026-10-27)

The approved [head-first hard-cut contract](../plans/2026-10-18-trusted-server-outbound-02-policies.md#interfaces-proposed-hard-cut-contract)
supersedes older implementer `send`/raw-vector batching, public receipt construction, mutable
collection fields, Option slots and adapter-owned response finalization in this original design.
It also adds the independent connect setting and typed ConnectTimeout/IdleTimeout budget causes;
older enum sketches do not narrow the current error taxonomy.
Those API sketches are historical, not compatibility entrypoints. The shared facade captures
invocation time and prepared contexts; adapters return raw heads and observations of eagerly
scheduled work. Original caps, codecs, provenance, typed errors, cutoff semantics and ownership
remain requirements. See the [implementation tracker](../plans/2026-10-18-trusted-server-outbound-implementation.md)
for incomplete lifecycle, redirect, provider and qualification work rather than inferring
completion from these interfaces or from local test results.

### Shared-Finalizer Review Repairs (2026-11-16)

`OutboundHead::with_body_checkpoint` attaches one lazy adapter host-event factory to the
existing finalizer. Cloudflare uses it for decoded-output quotas (64 items, including empty
items), EOF/errors, bodyless/205 settlement, eager payload-policy failures and buffered cap
errors. Raw-input fairness remains before decoding. The shared absolute waiter, clock
high-water mark, governing timeout cause and observed provider detail survive these waits;
terminal cleanup precedes the event and cancellation drops the checkpoint. Discarded heads
do not run it, and streamed handoff transfers it without polling the payload. Other adapters
retain their existing no-hook path. This adds no decoder, executor or alternate transport.

`OutboundResponseContext::exchange_failure()` lazily shares one core `OutboundExchangeFailure`
with provider progress and finalization. Fastly uses it for Send, Begin and batches, replacing
its private receipt. First failure wins, and taking its owned error retains the observation
instant across independent producer progress. Core checks it before timer/source polling and
after source polling, without bypassing scope closure or clock-regression checks. A failure
first observed at or after the effective deadline still selects its governing timeout and
retains provider detail. Providers record in the captured clock domain; future-dated
observations are Internal. No receipt is allocated for adapters that do not request one.
Supported cleanup unwinding releases
each payload before waking its revoked waiter, including unvisited siblings, and propagates
the original panic. No panic-abort cleanup guarantee is implied.

The CI harness replays saved redirect evidence through the same ordered matrix as live runs;
matching case/receipt counts alone are insufficient. These repairs do not promote capabilities,
alter original deadlines, weaken suppression, or close hosted/parity qualification gates.

### Fastly B31 Existing-Path Policy (2026-10-25)

The [scoped implementation approval](../../audits/2026-10-18-outbound-api-approval.md#scoped-b31-implementation-approval)
supersedes every client-namespaced/exact-budget backend algorithm, quarter/three-quarter phase
split and timing bound derived from that split in this document. Those older Fastly derivations
remain historical design records, not a compatibility policy or current enforcement claim.

At the existing method-entry snapshot, anchor provider timers to the configured per-call timeout
clamped to seven days; without one, use the originally selected duration. Round upward to
milliseconds, then choose the smallest member of `{2^k ms | k = 0..29} union {604800000 ms}`
at least that large. Connect, first-byte and between-bytes share this value. The selected absolute
deadline, source and observation cutoff stay unchanged. A shorter deadline/cutoff does not change
the configured-timeout backend. Positive sub-millisecond inputs select a 1 ms provider timer,
not a longer logical budget. Explicit Connect/idle options are still separate adoption work.

Versioned `ez_b31v1_` names hash canonical scheme, host and wire authority (NUL-delimited validated
text), then fixed big-endian port, TLS flag and selected timer milliseconds, using full SHA-256.
A single verified guest-instance registry replaces per-client namespaces/caches. It compares full
identities, serializes synchronous registration/insertion, rechecks expiry after acquiring the
lock, retains successful late registrations before reporting their original timeout, and refuses
unknown `NameInUse`. Only configuration metadata and SDK backend names are retained.

There are at most 31 deadline-only configurations per fixed transport tuple, not a total memory,
origin or registration bound. Existing 25 ms dispatch guards, blocking head/body operations and
late-result rejection remain. Larger provider timers can substantially outlive a shorter logical
deadline; neither the old phase-sum overshoot bound nor prompt interruption is claimed. Readiness,
retirement, hosted pooling/resource/cancellation proof and the new head-first migration remain open.
All portable caps, cutoff behavior, diagnostics and direct native optimizer dispatch are preserved.

### Native Image Optimizer Checkpoint (2026-10-24)

`OutboundRequest::image_optimizer` attaches typed region, format, quality, resize, dimension,
crop and query-preservation settings, retained through request parts. Fastly single sends map
them directly to native SDK options and share ordinary response handling. Other adapters and
Fastly batch slots reject the option before ordinary preflight or body polling. Begun requests,
redirect following and forwarded empty GET/HEAD settlement remain adoption-plan work, not
implemented by this checkpoint. No compatibility client or alternate transport is introduced.

The [scoped timing amendment](../../audits/2026-10-18-outbound-api-approval.md)
preserves original deadlines and rejection of late results. The synchronous optimizer call cannot
be interrupted; its full blocking horizon is unknown. The +5 ms timing target is qualification
evidence, not a hard scheduler guarantee. Existing failed evidence is retained. Native mapping
and local entitlement rejection do not qualify hosted transforms, pooling or performance.

### 1.1 Goal

Make EdgeZero a production-safe substrate for **outbound HTTP fan-out**: an app must be
able to issue many independent target requests, use concurrent complete exchanges where the
platform supports them, enforce per-request and whole-fan-out batch deadlines, keep memory
predictable, and run the *same handler source* unchanged on Axum, Cloudflare Workers, Fastly
Compute, and Spin.

"Predictable memory" here means: a documented, bounded cost per buffered outbound request
and response, plus an explicit batch-level memory model the app controls (§3.4.4).
It does **not** mean EdgeZero imposes a global allocation ceiling.

### 1.2 Context

At the historical implementation baseline, applications proxied a single outbound request
through `ProxyClient` / `ProxyHandle`. The gaps this design set out to close were:

- A first-class, **independently constructed** outbound request type.
- **Attempt-before-harvest fan-out.** The baseline Fastly client called
  `pending_request.wait()` inside a single `send()`, so any `join_all` of `send()` calls ran
  strictly serially. The implemented Fastly contract dispatches every eligible request before
  harvest without promising simultaneous transport overlap.
- A **portable deadline** primitive.
- **Bounded buffering** helpers with clean error mapping.
- A way for an app to **declare required capabilities** and fail the build early.

### 1.3 Non-goals

- No consumer-specific target logic in EdgeZero.
- EdgeZero does not own application target policy or allowlists. It exposes
  `OutboundRequest::uri()` so apps enforce their own policy; it never blocks a request itself.
- EdgeZero does not add an application loop counter, `Via` policy, or self-reference rejection.
  Those depend on deployment identity and trust boundaries and remain application policy; the
  reference proxy example must not imply that `PROXY_HEADER` is a loop-prevention mechanism.
- No new direct dependency on `tokio`, `reqwest`, `fastly`, `worker`, or `spin-sdk` in
  application/library crates or in `edgezero-core`. Those stay inside adapter crates.
- No general-purpose "timeout any future" combinator in this spec — see §3.3.5.
- Inbound admission, request-start stamping, request-body read deadlines, and raw request
  framing rejection are owned by the
  [inbound-body design](2026-08-22-inbound-body-design.md), not by outbound HTTP. Outbound
  implementation may start independently; it must not claim those ingress guarantees.
- The lifetime after a core `Response` reaches a platform adapter is a separate
  downstream-response concern owned by the
  [response-egress design](2026-09-08-response-egress-design.md) and its
  [implementation plan](../plans/2026-09-08-response-egress-implementation.md). The adapters now
  own that lifecycle through their strongest host boundary, but it remains distinct from the
  outbound request deadline and is conservatively classified `BestEffort`. §3.3.3 defines the
  precise boundary of the outbound request deadline.

### 1.4 Decisions locked before / during review

- **No backward compatibility.** `ProxyClient` is renamed and reshaped in place;
  `app-demo`, scaffolding templates, and docs are migrated. No deprecated
  aliases.
- **One adapter-owned buffered batch engine.** `start_batch_until` is the only
  adapter-facing fan-out primitive for buffered request bodies and buffered responses.
  `OutboundBatch::next` exposes indexed terminal results in observed completion order;
  `HttpClient::send_all_until` is an ordered collector over that same driver, not a second
  orchestration path. The hard cut removes `send_all`. Input validation and result identity
  are uniform, while cross-slot timing and teardown quality remain capability-qualified.
  Axum, Cloudflare, and Spin drive complete exchanges concurrently. Fastly issues sequential
  guest dispatches before selecting pending requests and retains its documented serial body
  drain and finite-teardown limitations. Streamed-response fan-out remains non-portable;
  applications use single `send` calls for streamed responses.
- **Transport policy is typed.** `OutboundRequest` carries a portable cache policy and an
  optional validated HTTP authority override. The URI always owns the connection target,
  SNI, and certificate identity. An authority override only changes the outgoing HTTP
  authority. An adapter unable to preserve that separation rejects the request before body
  polling or provider dispatch.
- **Fastly custom entrypoints remain closed over egress.** The advanced Fastly runner allows
  bounded request-preparation and response-finalization hooks while EdgeZero retains ingress,
  framing, streaming, deadline, transmission, and completion ownership. The retired
  request-extension-only runner is not retained as a compatibility alias.
- **Unified body.** Outbound request and response bodies use the existing core `Body`
  type and may be **buffered (default)** or **streamed (opt-in)**. Streaming
  proxy-forwarding is preserved — it is not dropped (review finding / residual risk).
- **Deliverables:** this design plus phased implementation plans. Phases 1a-7 and review
  hardening were subsequently implemented on PR 275; the status block above names the
  remaining response-egress certification boundary.

## 2. Historical implementation baseline

This table records the code state from which the outbound implementation began. It is retained
for design provenance and does not describe the current PR head; the status block above is the
current implementation summary.

| Concern | Baseline | File |
| --- | --- | --- |
| Outbound trait | `ProxyClient::send(ProxyRequest) -> Result<ProxyResponse, EdgeError>` | `crates/edgezero-core/src/proxy.rs:16` |
| Handle | `ProxyHandle` (`Arc<dyn ProxyClient>`), `RequestContext::proxy_handle()` | `proxy.rs:21`, `context.rs:97` |
| Request type | `ProxyRequest::new(method, uri)`; `ProxyRequest::from_request` (streaming) | `proxy.rs:138`, `proxy.rs:100` |
| Body | `Body { Once(Bytes), Stream(..) }`; `Body::into_bytes_bounded(max)` exists | `body.rs:14`, `body.rs:76` |
| Errors | Phase 1a has typed 502/504 errors; response-limit 502 remains Phase 2. `EdgeError` is `#[non_exhaustive]` | `crates/edgezero-core/src/error.rs` |
| Deadlines | Phase 1a has `Deadline` and constants; `DispatchBudget` / `dispatch_budget` remain Phase 1b | `crates/edgezero-core/src/time.rs` |
| Fastly send | `send_async_streaming()` then `pending_request.wait()` — serializes | `crates/edgezero-adapter-fastly/src/proxy.rs:30` |
| Fastly backend name | host with only `.`/`:` sanitized | `crates/edgezero-adapter-fastly/src/proxy.rs:110` |
| Manifest | no capability declaration or outbound host plumbing | `crates/edgezero-core/src/manifest.rs` |
| Adapter trait | `execute` / `name` plus existing non-outbound lifecycle hooks; no capability metadata | `crates/edgezero-adapter/src/registry.rs` |
| Contract tests | exist for Cloudflare/Fastly/Spin; **Axum has none** | `crates/edgezero-adapter-*/tests/contract.rs` |
| Scaffold templates | emit proxy code | `crates/edgezero-cli/.../handlers.rs.hbs`, `spin.toml.hbs:13` |
| Public docs | document `ProxyService`/`ProxyRequest` | `docs/guide/proxying.md`, `docs/guide/handlers.md`, `docs/guide/architecture.md`, `docs/guide/what-is-edgezero.md`, `docs/guide/adapters/*` |

## 3. Design

> **⚠️ Code blocks in this spec are ILLUSTRATIVE, and many predate the strict lint
> gate.** The workspace denies `clippy::restriction` and warns `clippy::pedantic` under
> `-D warnings` (root `Cargo.toml`). Any snippet copied into an implementation **must**
> be brought to that gate before it will compile in CI. The recurring offenders, with
> their required forms (the Phase 1a plan carries the full list and a verified-green
> example):
> - **`missing_inline_in_public_items`** → every public fn needs `#[inline]`.
> - **`min_ident_chars`** → no single-char idents (`d`→`duration`, `e`→`err`, `m`→`manifest`).
> - **`arithmetic_side_effects`** → no bare `+`/`-`/`*`/`/`; use `checked_*` / `saturating_*` / `try_from`.
> - **`as_conversions`** → no `as` casts; use `From`/`TryFrom`/`u64::from`.
> - **`expect_used` / `unwrap_used`** → forbidden in production (allowed in `#[cfg(test)]`); use `?`/`ok_or`.
> - **`arbitrary_source_item_ordering`** → module items, struct fields, enum variants, and impl fns alphabetical (or a documented `#[expect(..)]`).
> - **`duration_suboptimal_units`** → `Duration::from_hours(168)`, `from_mins(1)` — not `from_secs(7*24*60*60)` / `from_secs(60)`.
>
> Where a snippet below still shows a bare-`d` closure param, `x as u64`, or
> `a + b`, read it as shorthand for the lint-clean form — do not copy it verbatim.

### 3.1 Outbound HTTP client abstraction

`crates/edgezero-core/src/proxy.rs` is renamed to `crates/edgezero-core/src/outbound.rs`.
Bodies use the **existing core `Body`** type (`Once(Bytes)` | `Stream(..)`), so a request
or response may be buffered or streamed. Buffered is the default;
streaming is an explicit opt-in that preserves proxy-forwarding.

#### 3.1.1 Adapter-facing trait — two required methods

```rust
// crates/edgezero-core/src/outbound.rs

/// One terminal result produced by a buffered batch slot.
#[derive(Debug)]
#[non_exhaustive]
pub struct OutboundSlotResult {
    pub elapsed: Duration,
    pub outcome: Result<OutboundResponse, EdgeError>,
}

/// One terminal batch result paired with its original input index.
#[derive(Debug)]
#[non_exhaustive]
pub struct OutboundBatchItem {
    pub index: usize,
    pub result: OutboundSlotResult,
}

/// Ordered collection of the batch state at completion or observation cutoff.
#[derive(Debug)]
#[non_exhaustive]
pub struct OutboundBatchResults {
    /// Index-aligned with the input. `None` is valid only with `Cutoff` termination.
    pub slots: Vec<Option<OutboundSlotResult>>,
    pub termination: OutboundBatchTermination,
}

/// A batch-level driver failure and the terminal slots collected before it occurred.
#[derive(Debug, Error)]
#[non_exhaustive]
pub struct OutboundBatchFailure {
    pub error: EdgeError,
    /// Index-aligned with the input; unresolved slots remain `None`.
    pub slots: Vec<Option<OutboundSlotResult>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OutboundBatchTermination {
    /// Every input slot produced exactly one terminal result and the driver reached clean EOF.
    Completed,
    /// The observation cutoff won while one or more slots remained unresolved.
    Cutoff,
}

/// One observable step from an outbound batch.
///
/// After the final `Item`, callers poll once more to receive `Finished(Completed)`;
/// completion is not inferred from the number of items observed.
/// The final poll waits for driver EOF and still validates trailing events or finalization failures.
#[derive(Debug)]
#[non_exhaustive]
pub enum OutboundBatchNext {
    Finished(OutboundBatchTermination),
    Item(OutboundBatchItem),
}

/// Public adapter-to-core batch driver protocol.
#[derive(Debug)]
#[non_exhaustive]
pub enum OutboundBatchDriverEvent {
    Cutoff,
    Failed(EdgeError),
    Item(OutboundBatchItem),
}

/// Adapter-owned completion driver. The transport and pending handles remain opaque.
pub struct OutboundBatch { /* private */ }

impl OutboundBatch {
    /// Stops observation, applies strongest-available teardown, and returns unresolved indices.
    /// The caller still owes every returned slot an outcome because `EdgeZero` observed no
    /// terminal result for those indices.
    pub fn cancel(self) -> Vec<usize>;

    /// Collects terminal items into the original input order until completion or observation cutoff.
    pub async fn collect(self) -> Result<OutboundBatchResults, OutboundBatchFailure>;

    /// Builds an already-cut-off batch without polling adapter transport work.
    pub fn cutoff(slot_count: usize) -> Self;

    /// Builds a batch from an adapter-owned event stream.
    pub fn from_driver<StreamValue>(slot_count: usize, stream: StreamValue) -> Self
    where
        StreamValue: Stream<Item = OutboundBatchDriverEvent> + 'static;

    /// Shared future-based driver. Inputs retain original indices and terminal samples.
    /// Drain immediately ready futures before delivering the first item; introduce no timer.
    pub fn from_futures<F, Pending>(
        slot_count: usize,
        batch_started_at: MonotonicInstant,
        observation_cutoff: Deadline,
        completed: Vec<(usize, MonotonicInstant, Result<OutboundResponse, EdgeError>)>,
        pending_futures: Pending,
    ) -> Self
    where
        F: Future<Output = (usize, MonotonicInstant, Result<OutboundResponse, EdgeError>)>
            + 'static,
        Pending: IntoIterator<Item = F>;

    /// Returns the next observed terminal item or the explicit termination reason.
    /// Cancelling this future does not consume or lose a ready item.
    pub async fn next(&mut self) -> Result<OutboundBatchNext, EdgeError>;
}

#[async_trait(?Send)]
pub trait OutboundHttpClient: Send + Sync {
 /// Send a single request. Accepts streamed request bodies — this is the API
 /// for streaming proxy-forwarding (one inbound → one outbound).
 ///
 /// **`Buffered` mode:** `Ok(resp)` means the full exchange completed —
 /// headers AND the response body buffered within the deadline and the
 /// final collection cap, plus any configured encoded/decoded/resource caps.
 /// `Err(_)` is returned for transport failure
 /// (DNS/TLS/connect), deadline expiry, or over-cap.
 ///
 /// **`Streamed` mode:** `Ok(resp)` means headers completed. Body-phase
 /// failures surface later, when the caller consumes `resp.into_body()`:
 /// - **Read errors / decompression failures / deadline expiry** during
 /// chunk reads come from the deadline-aware stream wrapper
 /// as `Err(EdgeError::..)` chunks.
 /// - A configured **decoded-output cap** wraps effective identity and EdgeZero-decoded
 /// gzip/deflate/Brotli output in both response modes, but never raw passthrough. It can yield
 /// `ResponseLimitReason::DecodedBody` from the returned stream. A later bounded helper
 /// (`OutboundResponse::into_bytes_bounded(max)`, `into_bytes_bounded_until`, or
 /// `json_bounded[_until]`) owns a distinct final collection cap and reports
 /// `BufferedBody`. Independently configured response-resource controls still apply:
 /// header limits can fail `send` before it returns; encoded-byte, Brotli-window, and
 /// decoder-heap limits can yield a typed error from the returned stream; and
 /// `max_chunk_bytes` shapes emitted items (§3.4.5).
 /// - Raw passthrough bypasses `max_decoded_response_bytes` on every adapter because
 /// EdgeZero did not produce decoded output. Every standard adapter preserves the resulting
 /// `Body::Stream` lazily through its owned response-egress coordinator; there is no implicit
 /// downstream whole-body collection cap. The `lazy-streamed-response-passthrough` capability
 /// is `Native` on Axum and Cloudflare. It remains `BestEffort` on Fastly and Spin pending
 /// end-to-end target evidence, not because either buffers the complete stream.
 /// If the caller has *already started writing the downstream response
 /// headers* (e.g. a proxy-forward via `into_response` that the platform
 /// coordinator has begun sending), HTTP no longer allows a status change.
 /// The adapter response coordinator then requests the strongest platform-supported
 /// downstream-body abort and logs only a fixed typed category for the originating
 /// `EdgeError`; provider/application messages and request data are never interpolated.
 /// Clients observe an
 /// incomplete response rather than a synthetic 502/504. Exact wire behavior (for example,
 /// a connection close or stream reset) is platform/protocol behavior and must be
 /// characterized, not universally asserted. The separate response-egress contract in
 /// §1.3 owns write deadlines and exactly-once completion.
    async fn send(&self, req: OutboundRequest) -> Result<OutboundResponse, EdgeError>;

 /// Attempt every eligible request before waiting for transport completion. Axum,
 /// Cloudflare, and Spin drive complete exchanges concurrently. Fastly performs sequential
 /// guest dispatch before selecting pending requests, so simultaneous transport overlap is not
 /// guaranteed.
 ///
 /// Each yielded item carries the index of its originating request and that slot's terminal
 /// elapsed time. `start_batch_until`
 /// captures one `batch_started_at` monotonic instant as its first operation. Every slot,
 /// including a slot rejected during preflight, measures from that same instant through
 /// the instant its own outcome becomes terminal. Elapsed time therefore includes
 /// EdgeZero validation, adapter preparation, provider queueing, upload, response headers,
 /// Buffered body drain, and any platform-imposed delayed observation. It is not a pure
 /// wire RTT. Each terminal slot samples the clock independently; the batch's eventual
 /// final collection time is never copied into every slot. Monotonic subtraction is checked. A
 /// backwards injected clock replaces that slot's outcome with an internal invariant error
 /// and uses `elapsed = Duration::ZERO` as a fallback. Zero is also a valid elapsed value
 /// when start and terminal samples are equal at the clock's resolution; callers distinguish
 /// the clock-fault case by its internal outcome, not by elapsed alone.
 /// An `Ok` outcome is contractually terminal and on time. `elapsed` is metadata, not an
 /// independent lateness detector: callers must not sample their clock after the whole batch
 /// returns to reinterpret an earlier success. The API intentionally exposes neither an
 /// absolute terminal instant nor the internal `batch_started_at` instant.
 ///
 /// **Input handling is isolated per slot**: a `bad_request` for
 /// one preflight failure never changes another slot's input shape, and one
 /// slot's `Ok`/`Err` type never mutates another's. Cross-slot *timing* is
 /// **not uniformly isolated** — see the `outbound-batch-slot-isolation` capability
 /// (footnote 4): on Axum/CF/Spin it is `Native` (concurrent complete
 /// exchanges), but on Fastly it is `BestEffort` because dispatch is
 /// sequential, cold backend registration can block later issuance,
 /// background request uploads can leave their own slots unresolved, and
 /// each selected response body is drained synchronously before the next pending-handle
 /// selection. A selected slot can therefore delay later observation, and a later-observed slot
 /// whose own budget would have covered it can still return
 /// `gateway_timeout`. Apps that require the stricter cross-slot timing
 /// guarantee declare the capability required and get a hard build failure
 /// on Fastly. `start_batch_until(vec![], observation_cutoff)` produces an already-complete batch.
 ///
 /// **Memory model — CORE-OWNED retained payload only.** This formula bounds the
 /// buffers EdgeZero core holds; it deliberately EXCLUDES (a) adapter-side upload
 /// staging copies (e.g. a `chunk.to_vec()` handed to a platform write path) and
 /// (b) opaque host/runtime buffering (the Fastly/CF/Spin host may retain its own
 /// copy of in-flight bytes). Worst-case core-owned retained buffer for
 /// one `send_all_until` is `Σᵢ request_bodyᵢ.len + Σᵢ max_response_bytesᵢ`
 /// (per-slot caps). Transient core overhead during a buffered drain adds up to
 /// one in-flight chunk per actively-draining slot (the
 /// `current_chunk.len()` term from §3.4.4); the full core-owned bound is therefore
 /// `Σᵢ request_bodyᵢ.len + Σᵢ max_response_bytesᵢ + Σⱼ
 /// current_chunkⱼ.len()` where j ranges over slots currently in a drain
 /// step. Actual process RSS can exceed this by the excluded adapter/host terms. EdgeZero does NOT impose a global cap on N — apps are
 /// responsible for bounding the number of requests passed in. Fastly attempts
 /// to dispatch every slot before harvest, and every slot whose sequential
 /// dispatch returns is then in flight at the host. Cold dynamic-backend creation
 /// can delay a later dispatch; an unbounded background upload can leave its own slot
 /// unresolved, but does not block later `send_async` calls after it has returned or prevent
 /// another handle in the active selection group from being selected. A `max_concurrency` knob
 /// would not repair those
 /// platform gaps, so bound N at the application layer
 /// (typically the fan-out batch's target count).
 ///
 /// **Request bodies MUST be buffered (`Body::Once`).** A `Body::Stream`
 /// request body yields an indexed item whose outcome is
 /// `Err(EdgeError::bad_request("batch requires buffered request bodies; use send for a
 /// streamed upload"))`,
 /// identically on every adapter. This rule removes the unbounded
 /// **source-pull** problem from portable fan-out. It does NOT bound Fastly's
 /// guest-to-origin write of a non-empty `Body::Once`; that separate
 /// cross-slot limitation is owned by `outbound-batch-slot-isolation` footnote 4.
 ///
 /// **Response mode MUST be Buffered.** A request whose `response_mode`
 /// is `Streamed` (via `stream_response`) yields an indexed item whose outcome is
 /// `Err(EdgeError::bad_request("batch requires buffered responses;
 /// use send for a streamed response"))`, identically on every adapter.
 /// Reason: the portable batch transfers only terminal, fully buffered slots. A streamed
 /// response would transfer a live provider body out of the adapter-owned cancellation and
 /// observation-cutoff state machine. There is no portable concurrent
 /// body-consumption primitive in the batch driver to fix this (Fastly has no
 /// guest reactor). Apps that want streamed responses use
 /// single `send` and orchestrate concurrency themselves on the three
 /// reactor-bearing adapters: join N complete per-request async tasks, each
 /// awaiting `send` and immediately consuming its response through the
 /// **app-facing consuming accessor `into_body -> Body`** before that task
 /// completes. Do not join header-only sends and then start body consumption:
 /// that recreates the same fast-response deadline hazard. Each task drives
 /// its body while siblings may still be waiting for headers.
 /// `into_parts(..)` exists too but is labelled adapter-facing because it
 /// returns the (request method, status, headers, body) tuple that response converters
 /// need; pure orchestration paths just want the body. This rule keeps
 /// `outbound-batch-slot-isolation`'s `Native` claim on Axum/CF/Spin honest —
 /// the cross-slot body-lifetime problem is removed by construction rather
 /// than papered over.
 ///
 /// **"Identical" scope.** The trait contract guarantees identical
 /// **input handling**: same preflight, same index alignment, same
 /// per-slot Ok/Err shape. The *cross-slot timing behaviour* is **not**
 /// uniform — see the `outbound-batch-slot-isolation` capability.
 /// On Axum/CF/Spin the private completion driver fans out complete exchanges and a
 /// slot's result reflects what it would have produced in isolation.
 /// On Fastly, cold backend registration can delay later dispatch. A synchronously drained
 /// selected response body can delay later result observation; a background request upload
 /// leaves its own slot unresolved but does not block later `send_async` calls once the earlier
 /// call has returned. A later-observed slot can therefore return `gateway_timeout` even
 /// when its own `budget.deadline` would have covered it in isolation. Apps that require cross-slot
 /// isolation declare the capability required and get a hard build
 /// failure on Fastly.
 ///
 /// Per-slot `Ok`/`Err` semantics: since preflight rejects streamed bodies AND
 /// streamed responses, every surviving slot is Buffered on both sides, so the
 /// per-slot outcome shape matches `send`'s **Buffered-mode** semantics — `Ok(resp)`
 /// means the full exchange completed within the deadline and the body fits
 /// within `max_response_bytes`; `Err(_)` is transport / deadline / over-cap.
 /// Streamed-mode `Ok`-means-headers-only does not apply here because there are
 /// no streamed slots.
    fn start_batch_until(
        &self,
        reqs: Vec<OutboundRequest>,
        observation_cutoff: Deadline,
    ) -> OutboundBatch;
}
```

Both `send` and `start_batch_until` are required on the trait. Each adapter implements both and
shares its single-request preparation and buffered response processing with its batch driver.
`next()` yields every observed terminal item at most once and then returns
`Finished(Completed)` or `Finished(Cutoff)`. If its future is dropped before it returns, no item is
consumed. The observation cutoff wins equality; once the adapter clock is at or past that cutoff,
no newly observed success is yielded. Adapter drivers signal cutoff termination explicitly. Stream EOF is
valid only after all input indices have emitted; premature driver EOF, a duplicate or out-of-range
index, or polling after an invariant failure returns `EdgeError::Internal` rather than fabricating
timeout-like unresolved slots. Dropping the batch is equivalent to `cancel()` with the returned
unresolved-index report discarded. Cancellation stops observation and triggers
strongest-available teardown, but does not claim that already-issued network side effects were
undone.

Core reports normal completion only at driver EOF after every index has resolved. Trailing
`Failed`, duplicate or out-of-range index events remain failures even after the last slot item;
ordered collection retains every result already observed. A driver cutoff with no unresolved
slots is an invariant failure. Zero-slot drivers follow the same validation protocol;
`OutboundBatch::cutoff(0)` supplies an empty driver and completes normally. Custom drivers must
finish after their final item rather than leave finalization pending indefinitely.

#### 3.1.2 App-facing handle

```rust
/// Cloneable handle stored in request extensions and handed to handlers.
/// This is the only outbound *client/handle* type application code touches;
/// handlers also build `OutboundRequest` and read `OutboundResponse`.
#[derive(Clone)]
pub struct HttpClient {
    inner: Arc<dyn OutboundHttpClient>,
}

impl HttpClient {
    pub fn new(client: Arc<dyn OutboundHttpClient>) -> Self;
    pub async fn send(&self, req: OutboundRequest) -> Result<OutboundResponse, EdgeError>;
    pub fn start_batch_until(
        &self,
        reqs: Vec<OutboundRequest>,
        observation_cutoff: Deadline,
    ) -> OutboundBatch;
    pub async fn send_all_until(
        &self,
        reqs: Vec<OutboundRequest>,
        observation_cutoff: Deadline,
    ) -> Result<OutboundBatchResults, OutboundBatchFailure>;
    pub fn with_client<C: OutboundHttpClient + 'static>(client: C) -> Self;
}
```

`HttpClient::send_all_until` is exactly
`self.start_batch_until(reqs, observation_cutoff).collect().await`; it is not a second adapter operation.
On success, its `slots` vector always has the input length. A slot rejected during preflight is
`Some(OutboundSlotResult { outcome: Err(..), .. })`. `None` is legal only when `termination` is
`OutboundBatchTermination::Cutoff` and means that the slot had not become terminal before the
observation cutoff. `Completed` guarantees every slot is `Some`. An explicit adapter failure,
premature driver EOF, or invalid index is not a successful collection and is never `Cutoff`.
`OutboundBatchFailure.error` retains the precise `EdgeError`, while `slots` retains every terminal
result collected before the failure. Converting `OutboundBatchFailure` into `EdgeError` explicitly
discards those partial slots. The hard cut retains no deadline-free `send_all` alias.

Obtained from the context:

```rust
// crates/edgezero-core/src/context.rs — replaces proxy_handle
// The accessor is valid both before and after the inbound-body restructuring: as an
// inherent method it reads `self.request.extensions()` directly and does not require a
// new public `RequestContext::extensions()` API.
impl RequestContext {
    pub fn http_client(&self) -> Option<HttpClient> {
        self.request.extensions().get::<HttpClient>().cloned()
    }
}
```

#### 3.1.3 Request and response types

```rust
pub struct OutboundRequest {
    body: Body,                          // buffered or streamed
    cache_policy: OutboundCachePolicy,  // PlatformDefault (default) | Bypass | PlatformDefaultWithSurrogateKey
    deadline: Option<Deadline>,          // shared absolute cap; copy one value into every target request, do not recompute per request (see §3.3.2)
    headers: HeaderMap,
    host_authority_override: Option<Authority>, // validated wire authority only
    max_decoder_bytes: u64,               // source-audited decoder-state charge cap; default 32 MiB
    max_brotli_window_bits: u8,          // advertised-window cap; default 24, valid 10..=30
    max_chunk_bytes: Option<NonZeroU64>, // opt-in Streamed output rechunker
    max_decoded_response_bytes: Option<u64>, // identity/EdgeZero-decoded output only
    max_encoded_response_bytes: Option<u64>, // pre-decode guest-visible body cap
    max_request_body_bytes: u64,         // cap for buffered or streamed body bytes (default 8 MiB)
    max_response_header_bytes: Option<u64>, // adapter-visible upstream names + values before normalization
    max_response_header_count: Option<u64>, // adapter-visible upstream entries before normalization
    method: Method,
    response_mode: ResponseMode,         // Buffered { max_bytes } (default) | Streamed
    timeout: Option<Duration>,           // per-request budget
    uri: Uri,                            // validated + canonicalized; see below
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum OutboundCachePolicy {
    Bypass,
    #[default]
    PlatformDefault,
    PlatformDefaultWithSurrogateKey(HeaderValue),
}

// **All OUTBOUND public byte caps and byte-accounting counters are `u64`, NOT `usize`.**
// This invariant is intentionally scoped to the outbound APIs introduced or changed here.
// The
// crate compiles to `wasm32` on three of the four adapters, where `usize` is **32-bit**:
// a cap or a wire `Content-Length` above 4 GiB is not merely wrap-prone, it is
// **unrepresentable** as `usize`, which would silently break the "portable across all
// four adapters" claim on exactly the targets that matter. `u64` gives one ceiling
// (16 EiB) on every target. The buffered `Bytes` a drain produces is still `usize`-length
// (bounded by available guest memory), but the *cap* and the *running total* it is
// compared against are `u64`, so the comparison and the arithmetic cannot wrap or
// truncate. `Content-Length` is parsed as `u64`; for an **effective identity** response
// (no `content-encoding`, or exactly one bare `identity` value) it equals the decompressed
// size, so it can be compared against the
// `u64` decoded cap for an early over-cap reject BEFORE buffering. For a **compressed**
// response the wire `Content-Length` is the compressed size and does NOT bound the decoded
// size, so it cannot early-reject against either the decoded-output or final-buffer cap. When the optional
// `max_encoded_response_bytes` cap is set, that same length can reject against the encoded
// cap before the body read (§3.4.5). Conversions use `u64::from` / `TryFrom`, never `as`
// (denied lint).

/// How the adapter delivers the response body. Default is `Buffered`.
pub enum ResponseMode {
 /// Adapter reads the full delivered body within the deadline, enforcing a final
 /// collection/allocation cap regardless of whether the bytes are identity, decoded, or
 /// raw passthrough. `OutboundResponse.body` is `Body::Once`. This is independent of
 /// `max_decoded_response_bytes`: choose a larger `max_bytes` to permit a large raw
 /// passthrough while retaining a smaller decoded-output cap.
    Buffered { max_bytes: u64 },     // default max_bytes = DEFAULT_MAX_RESPONSE_BYTES
 /// Adapter returns headers; `OutboundResponse.body` is `Body::Stream`. The
 /// caller buffers later (e.g. `into_bytes_bounded`) or passes the body through.
    Streamed,
}

impl OutboundRequest {
 /// Constructors validate **and canonicalize** the URI once, before app policy or
 /// adapter conversion. The canonical serialized URI is the target identity that
 /// `uri()` exposes and every adapter sends:
 ///
 /// - Scheme must be `http` or `https` (plain `http` is permitted —
 /// required for loopback contract tests). Other schemes →
 /// `Err(EdgeError::bad_request("outbound URI scheme must be http or
 /// https"))`.
 /// - An authority must be present. Missing authority →
 /// `Err(EdgeError::bad_request("outbound URI must be absolute with
 /// authority"))`.
 /// - **Userinfo is rejected.** `https://user:pass@example.com` →
 /// `Err(EdgeError::bad_request("outbound URI must not contain
 /// userinfo; pass credentials via the `authorization` header"))`.
 /// This keeps the Fastly backend Host override unambiguous and
 /// stops accidental credential leakage. Before WHATWG parsing, every constructor inspects
 /// the serialized URI authority and rejects a literal `@`, including empty userinfo such as
 /// `https://@example.com/`; this applies equally to `new`, `from_parts`, `get`, and `post`.
 /// String constructors additionally reject every raw `\\` byte. Backslash is a special-URL separator that WHATWG parsing can
 /// normalize into `/`; rejecting it avoids a second, security-sensitive authority parser
 /// and prevents forms such as `https:\\@example.com/`, `https:/\\@example.com/`, and
 /// `https:\\/\\@example.com/` from hiding empty userinfo during normalization. The
 /// constructor then locates the raw authority only after the literal `://` delimiter and
 /// before the next `/`, `?`, or `#`, and rejects any literal `@`, including
 /// `https://@example.com/`. A percent-encoded `%40` in path/query data is not an authority
 /// delimiter and remains allowed. Tests pin all four slash/backslash separator shapes and
 /// verify rejection occurs before `url::Url` is invoked.
 /// - **Fragments are rejected at the string-input boundary.**
 /// `OutboundRequest::get("https://x/p#anchor")` and `::post(..)` parse
 /// the input as a string *first* (they take `impl AsRef<str>` — see
 /// below) and reject a `#` before `http::Uri` ever sees it, with
 /// `Err(EdgeError::bad_request("outbound URI must not contain a
 /// fragment"))`. A Uri-typed input has already passed through
 /// `http::Uri`; `new` and `from_parts` canonicalize its serialized value but cannot
 /// recover syntax the caller's parser discarded. Raw strings should therefore use
 /// `get`/`post`.
 /// - Canonicalization uses the pinned WHATWG `url::Url` parser, then converts
 /// `Url::as_str()` to `http::Uri`. This adds `url` as a direct workspace/core
 /// dependency in Phase 1b; adapters do not reparse or rebuild the URI. It normalizes
 /// scheme/host case, IDNA and numeric host spellings, default ports, and dot segments,
 /// and applies the pinned parser's path/query percent-encoding rules before an app
 /// allowlist sees the target.
 /// - **Default ports are normalized away.** A URL parsed from
 /// `https://example.com:443` is rewritten so `uri.port` returns
 /// `None`; `http://example.com:80` likewise. This means
 /// `https://example.com` and `https://example.com:443` produce
 /// identical `OutboundRequest`s — same `resolved_port` in the
 /// Fastly identity, same Host override, one dynamic backend. Explicit
 /// non-default ports (`:8443`, `:3000`) are preserved verbatim.
 /// - **Scheme and host are lowercased.** `https://EXAMPLE.com`,
 /// `HTTPS://example.com`, and `https://example.com` are the same
 /// origin. The canonicalization rewrites the stored URI to lowercase
 /// so `OutboundRequest::uri` always reports the lowercase form,
 /// and downstream consumers (including Fastly backend identity in §4.3,
 /// app-level allowlist checks, Spin `allowed_outbound_hosts`
 /// matching) compare against one canonical spelling. Userinfo and fragments are
 /// rejected above. Path and query are not promised verbatim: WHATWG serialization may
 /// remove dot segments or normalize percent-encoding. The canonical serialized result,
 /// not the caller's original spelling, is the security and wire identity.
 ///
 /// Every adapter passes this stored serialization to its SDK without independently
 /// joining path/query components. Tier 2 and live-host tests include dot segments,
 /// percent-encoded delimiters, numeric IPv4 aliases, IDNA, empty paths, and query
 /// characters; an adapter/runtime that changes the effective target after this boundary
 /// fails the portable URI contract rather than silently weakening app policy.
    pub fn new(method: Method, uri: Uri) -> Result<Self, EdgeError>;
 /// `get` and `post` take `impl AsRef<str>` (not `TryInto<Uri>`) so the raw
 /// string is available for fragment detection *before* `http::Uri`
 /// truncates at `#`. The impl checks for `#` in the input bytes, then
 /// parses with `url::Url`, converts the canonical serialization to `Uri`, then runs
 /// the remaining
 /// canonicalization. `&str`, `String`, and any `AsRef<str>` work; an
 /// already-built `Uri` goes through `OutboundRequest::new` (which cannot
 /// recover fragments because the `Uri` has already lost them — see
 /// "Fragments are rejected at the string-input boundary" above).
    pub fn get(uri: impl AsRef<str>) -> Result<Self, EdgeError>;
    pub fn post(uri: impl AsRef<str>) -> Result<Self, EdgeError>;

 /// Forward an inbound request to a new target. Preserves method and body
 /// (which may stream). Headers are normalized for proxy forwarding —
 /// the rules live in core so adapters cannot diverge:
 ///
 /// - hop-by-hop headers are stripped: `connection`, `keep-alive`,
 /// `proxy-connection`, `proxy-authenticate`, `proxy-authorization`, `te`, `trailer`,
 /// `transfer-encoding`, `upgrade` (RFC 7230), plus every header
 /// named in the inbound `connection` header value;
 /// - `host` is **dropped** from the headers. The only supported way to select a wire
 /// authority is `host_authority_override(..)` below; otherwise adapters derive it from
 /// the canonical URI. The accessor encodes the rules: explicit port preserved when the URI
 /// carries a non-default port (`https://example.com:8443` →
 /// `Host: example.com:8443`); port stripped when default
 /// (`https://example.com` → `Host: example.com`); IPv6 hosts
 /// bracketed. **Adapters MUST use `host_authority()` for the outgoing authority**; no part
 /// of the pipeline reads
 /// `host` from `req.headers`. `normalize_for_dispatch` re-strips
 /// `host` defensively as a safety net for callers that reached past
 /// `header(..)` via `headers_mut`;
 /// - raw `content-length` is dropped. Buffered lengths are recomputed. A single valid,
 /// non-nominated declaration without Transfer-Encoding is retained separately on a streamed
 /// Body; Spin uses it for bounded native upload validation rather than forwarding raw framing.
 ///
 /// All other headers are preserved verbatim. Validates `uri` per `new`.
    pub fn from_request(request: Request, uri: Uri) -> Result<Self, EdgeError>;

 /// Fallible: header name/value construction from arbitrary inputs can
 /// fail. The signature takes `impl AsRef<[u8]>` for both name and value
 /// — **not** `TryInto<HeaderName>` / `TryInto<HeaderValue>`. The standard
 /// `TryFrom<&str> for HeaderValue` path is built on
 /// `HeaderValue::from_str`, which rejects every byte outside visible
 /// ASCII and would refuse a valid non-ASCII UTF-8 header
 /// (`x-app-display-name: café`) before EdgeZero's own UTF-8 rule could
 /// run. By taking bytes directly:
 ///
 /// 1. `HeaderName::from_bytes(name.as_ref)` — strict name check (HTTP
 /// grammar).
 /// 2. `std::str::from_utf8(value.as_ref).is_err` → reject with
 /// `EdgeError::bad_request("header value is not valid UTF-8: <name>")`
 /// (the EdgeZero rule).
 /// 3. `HeaderValue::from_bytes(value.as_ref)` — applies the **HTTP
 /// header-value byte rule** (visible ASCII + obs-text; rejects
 /// control bytes like `\n`, `\0` that would enable header injection).
 /// Combined with step 2, the values that survive are exactly the ones
 /// that are **both** valid UTF-8 **and** valid HTTP header bytes — a
 /// valid-UTF-8 string containing a forbidden control byte is still
 /// rejected, which is intended security behaviour. Two distinct error
 /// messages distinguish the cause (forbidden-bytes vs invalid-UTF-8).
 ///
 /// Works for `&str`, `String`, `&[u8]`, `Vec<u8>`, and `HeaderName` /
 /// `HeaderValue` (both `AsRef<[u8]>`).
    pub fn header<N, V>(self, name: N, value: V) -> Result<Self, EdgeError>
    where
        N: AsRef<[u8]>,
        V: AsRef<[u8]>;
 /// Escape hatch for callers holding already-validated
 /// `HeaderName`/`HeaderValue` (or building from `from_request`). The
 /// returned `HeaderMap` is not validated here — non-UTF-8 values and
 /// stray hop-by-hop / framing headers (`host`, `content-length`,
 /// `transfer-encoding`) are caught by the adapter's
 /// `normalize_for_dispatch` sweep before the request is issued.
    pub fn headers_mut(&mut self) -> &mut HeaderMap;

 /// Set the body from `Body` or a buffered conversion. `Bytes`, `Vec<u8>`,
 /// `&[u8]`, `&str`, and `String` convert to `Body::Once`. A raw `Stream`
 /// does not implement `Into<Body>`; callers wrap typed streams with
 /// `Body::from_stream` and arbitrary external streams with
 /// `Body::from_external_stream`.
    pub fn body(self, body: impl Into<Body>) -> Self;
 /// Serialize `value` as JSON and set the request body to the resulting
 /// bytes. Sets `content-type: application/json` only if the request has
 /// no `content-type` yet — a caller-set value is preserved unchanged.
 /// `content-length` is left to the adapter (it is recomputed from the
 /// serialized body for `Body::Once` and omitted for `Body::Stream`).
 /// Serialization failure yields `Err(EdgeError::internal(..))`.
    pub fn json<T: Serialize>(self, value: &T) -> Result<Self, EdgeError>;

    pub fn timeout(self, duration: Duration) -> Self;
    pub fn deadline(self, deadline: Deadline) -> Self;
    pub fn cache_policy(self, policy: OutboundCachePolicy) -> Self;
    pub fn cache_policy_setting(&self) -> &OutboundCachePolicy;
    /// Sets a validated DNS name, IPv4 address, or bracketed IPv6 literal with an optional
    /// port. Schemes, userinfo, paths, queries, fragments, whitespace, controls, malformed
    /// brackets, and invalid ports are rejected as `bad_request`.
    pub fn host_authority_override(self, authority: &str) -> Result<Self, EdgeError>;
    pub fn max_decoder_bytes(self, max: u64) -> Self;
    pub fn max_brotli_window_bits(self, bits: u8) -> Self; // 10..=30 at dispatch
    pub fn max_chunk_bytes(self, max: NonZeroU64) -> Self;   // Streamed emitted-item size
    pub fn max_decoded_response_bytes(self, max: u64) -> Self;
    pub fn max_encoded_response_bytes(self, max: u64) -> Self;
    pub fn max_response_header_bytes(self, max: u64) -> Self;
    pub fn max_response_header_count(self, max: u64) -> Self;
    pub fn max_response_bytes(self, max: u64) -> Self; // selects Buffered { max }; last mode setter wins
    pub fn stream_response(self) -> Self;                    // selects Streamed; last mode setter wins

 // These two methods select mutually exclusive `ResponseMode` variants. They do not compose:
 // `max_response_bytes(..).stream_response()` is an uncapped streamed response, while
 // `stream_response().max_response_bytes(..)` is a buffered response with the supplied cap.

 // Zero is an intentional deny-all value for every `u64` cap. It is not a malformed
 // configuration: an empty body can satisfy a zero body cap, while the first visible byte or
 // header entry fails with the cap's typed reason. `max_chunk_bytes` alone requires
 // `NonZeroU64` because a zero-sized output item cannot make stream progress.

 /// Cap on the **request** body for both `Body::Once` and `Body::Stream`.
 /// EdgeZero's core `Body::Stream` is `LocalBoxStream`
 /// (WASM-friendly, not `Send + 'static`), so adapters cannot hand it
 /// directly to a SDK that requires `Send` streams (notably reqwest
 /// without its `stream` feature). The contract is therefore: every request
 /// body is **bounded** by this cap on every adapter; adapters
 /// MAY pass the stream through to the platform natively (Fastly's
 /// `send_async_streaming`, Spin's WASI outgoing body) or buffer to
 /// `Bytes` within the cap before dispatch (Axum, Cloudflare). Over-cap
 /// during drain → `PayloadTooLarge { origin: OutboundUpload }` (413).
 /// Buffered over-cap bodies fail in shared preflight before any provider dispatch.
 /// Default `DEFAULT_OUTBOUND_REQUEST_BODY_BYTES = 8 MiB`.
    pub fn max_request_body_bytes(self, max: u64) -> Self;

    pub fn method(&self) -> &Method;
    pub fn uri(&self) -> &Uri;          // canonical target apps inspect for their allowlist
    pub fn headers(&self) -> &HeaderMap;

 // ---- Canonicalized URI accessors (adapter-facing, non-consuming) ----
 //
 // These five accessors are the **single canonical source** of the
 // host/port/SNI/cert-host split that every adapter needs. They are
 // derived from `self.uri` after the canonicalization rules
 // have rejected **userinfo and fragments**, validated the port, and applied the pinned
 // WHATWG canonicalization. Path and query do not
 // appear in these accessors because none of them are host/port/SNI/cert
 // values, but they remain accessible via `self.uri` for the wire-level
 // request line. **Adapters MUST consume these accessors rather than
 // re-deriving from `uri`** for the host/port/SNI/cert split — both to
 // share the canonicalization logic and so the Fastly identity hash
 // sees a single canonical form. They are also the values
 // tested by the Tier 1 half of the five-value row.
 //
 // **Manifest `[capabilities.outbound].hosts` entries are a separate
 // grammar** — those entries are host-authority-only
 // declarations, so the manifest-host validator **rejects** path / query
 // / fragment / userinfo on the manifest side. That validator and the
 // request-URI canonicalization rules above share the userinfo / fragment
 // reject and the lowercase-scheme/host pass, but diverge on path/query:
 // request URIs canonicalize them; manifest host entries reject them. The
 // two rule sets must not be conflated.

 /// Connection target — always `"<host>:<port>"`, with the port resolved
 /// (default ports filled in: `http` → 80, `https` → 443). IPv6 hosts
 /// are bracketed (`[::1]:443`). This is what Fastly's
 /// `Backend::builder(name..)` expects and what Spin uses for its
 /// `allowed_outbound_hosts` rendering when the source had no explicit
 /// port. Stable across canonicalization (same value whether the input
 /// was `https://example.com` or `https://example.com:443`).
    pub fn backend_target(&self) -> String;

 /// Authority for the outgoing HTTP `Host`/`:authority`. Returns the validated explicit
 /// override when present; otherwise derives from the canonical URI and carries the port
 /// **only when it is non-default** for the scheme:
 /// `https://example.com:8443` → `"example.com:8443"`;
 /// `https://example.com` → `"example.com"`. IPv6 hosts are bracketed.
 /// This is what Fastly's `.override_host(..)`, Axum's `Host`, and Cloudflare's `Host`
 /// conversion consume. Spin rejects an explicit override before body polling because WASI
 /// HTTP cannot preserve a distinct URI connection authority and wire authority.
    pub fn host_authority(&self) -> &str;

 /// Canonical host only, with no port and no IPv6 brackets. Unlike
 /// `sni_hostname`, this returns IP literals too. Fastly uses this value in
 /// `BackendIdentity`; adapters MUST NOT recover it by reparsing `uri` or
 /// splitting `backend_target`.
    pub fn host_name(&self) -> &str;

 /// SNI hostname — what an HTTPS adapter passes to its TLS stack's
 /// SNI setter (Fastly's `.sni_hostname(..)`, Spin/CF's underlying
 /// TLS config, etc.). Port-stripped, bracket-stripped for IPv6.
 /// **Returns `None` for IP-literal hosts** (IPv4 and IPv6)
 /// RFC 6066, which forbids SNI for IP literals. Adapters call
 /// the TLS-stack SNI setter only when this returns `Some`; for `None`
 /// the SNI extension is omitted from the ClientHello. **Adapters
 /// MUST NOT fall back to `uri.host` for SNI** — `None` here
 /// means "send no SNI," not "derive it yourself." The cert verification
 /// host is `cert_host` below, not this accessor.
    pub fn sni_hostname(&self) -> Option<&str>;

 /// Certificate-verification host — what an HTTPS adapter passes to
 /// its TLS stack's certificate-verification setter (Fastly's
 /// `.check_certificate(..)`, Spin/CF's underlying TLS verifier).
 /// **Always present for HTTPS, always port-stripped, always
 /// bracket-stripped for IPv6.** Unlike SNI, certificate verification
 /// is meaningful for IP literals too — verification will check the
 /// presented certificate's SAN against the IP literal (e.g. `127.0.0.1`,
 /// `::1`). Returns `None` only for non-HTTPS schemes (i.e. `http`),
 /// where the accessor is not used by the adapter. **This is the
 /// single canonical source for `.check_certificate(..)` arguments
 /// across every adapter**; adapters MUST NOT call `uri.host` and
 /// post-process — they call `cert_host` and pass it through.
 ///
 /// Concrete examples:
 /// - `https://example.com` / `https://example.com:443` → `Some("example.com")`
 /// - `https://example.com:8443` → `Some("example.com")` (port stripped — cert is not port-qualified)
 /// - `https://127.0.0.1` → `Some("127.0.0.1")`
 /// - `https://[::1]` / `https://[::1]:443` → `Some("::1")` (brackets stripped)
 /// - `http://example.com` → `None`
    pub fn cert_host(&self) -> Option<&str>;

 // ---- Adapter-facing inspection (non-consuming) ----
 /// Cheap non-consuming check used by batch preflight: if `true`,
 /// the slot is rejected with `bad_request`
 /// *before* `send_one` is invoked, so the streamed-upload path is never
 /// reached from `start_batch_until`. `send` (single-request) handles `Body::Stream`
 /// directly per its trait contract.
    pub fn is_stream_body(&self) -> bool;

 /// Cheap non-consuming check used by batch preflight: if `true`
 /// (i.e. `response_mode == Streamed`), the slot is rejected with
 /// `bad_request` before `send_one` is invoked. `send` (single-request)
 /// handles streamed responses directly.
    pub fn is_stream_response(&self) -> bool;

 // ---- Adapter-facing disassembly / reassembly ----
 /// Consume the request into its constituent parts. Adapters call this
 /// inside `send` / `start_batch_until` after `normalize_for_dispatch` has run,
 /// to hand the components to the platform SDK.
    pub fn into_parts(self) -> OutboundRequestParts;
 /// Round-trip constructor for adapters that need to destructure, mutate
 /// a single field, and reassemble (rare — most adapter paths consume).
 /// All fields are pub on `OutboundRequestParts`, so this is just a
 /// disciplined re-wrap and applies the same invariants as
 /// `new`/`get`/`post` (URI validation re-runs).
    pub fn from_parts(parts: OutboundRequestParts) -> Result<Self, EdgeError>;
}

/// The one shared stream shape used by `Body` and every transport-independent outbound
/// wrapper. Returning this concrete erased type lets raw, gzip, Brotli, limit, and
/// rechunk branches compose without incompatible opaque `impl Stream` return types.
pub type BodyStream = LocalBoxStream<'static, Result<Bytes, EdgeError>>;

/// The public streamed-body error surface is exact: adapters, decoders, and
/// other EdgeZero-owned producers can carry typed 502/504/over-cap failures
/// without converting them through `anyhow::Error`.
pub enum Body {
    Once(Bytes),
    Stream(BodyStream),
}

// Public ownership paths are exact and stable:
// - `edgezero_core::body::BodyStream` and the root re-export
//   `edgezero_core::BodyStream` own the shared body stream type.
// - `edgezero_core::compression::{BROTLI_DECODER_FIXED_CHARGE_BYTES, ContentEncoding,
//   brotli_decoder_memory_charge, classify_content_encoding, decode_brotli_stream,
//   decode_gzip_stream}` own codec policy.
// - `edgezero_core::outbound::{ResponseHeaderLimiter, collect_response_stream,
//   enforce_payload_content_length, limit_decoded_stream, limit_encoded_stream,
//   normalize_response_headers, rechunk_stream}` own outbound response policy.
// Every listed item is also re-exported from `edgezero_core`; adapter crates import the
// root path and do not depend on private module layout.

impl Body {
 /// Explicit compatibility boundary for arbitrary external stream errors.
 /// Every source error is converted to `anyhow::Error` and then wrapped as
 /// `EdgeError::internal`; this constructor never attempts to recover a typed
 /// `EdgeError` hidden inside the external error.
    pub fn from_external_stream<S, E>(stream: S) -> Self
    where
        S: Stream<Item = Result<Bytes, E>> + 'static,
        anyhow::Error: From<E>;

 /// Construct a fallible stream whose errors are already classified. This is
 /// the required constructor for every in-tree adapter, decoder, and deadline
 /// wrapper that can emit an `EdgeError`.
    pub fn from_stream<S>(stream: S) -> Self
    where
        S: Stream<Item = Result<Bytes, EdgeError>> + 'static;

 /// Drain a buffered or streamed body with pre-append checked accounting. A typed
 /// `EdgeError` yielded by `Body::Stream` is returned unchanged; it is never wrapped as
 /// `internal`. Foreign/ingress errors have already been sanitized by
 /// `from_external_stream` before entering this method, so preserving the item here does
 /// not expose an unclassified external error.
    pub async fn into_bytes_bounded(self, max_size: usize) -> Result<Bytes, EdgeError>;

 /// Returns the exact typed stream for `Body::Stream`, or `None` for
 /// `Body::Once`.
    pub fn into_stream(self) -> Option<BodyStream>;

 /// Construct an infallible byte stream.
    pub fn stream<S>(stream: S) -> Self
    where
        S: Stream<Item = Bytes> + 'static;
}

impl From<Bytes> for Body {
    fn from(value: Bytes) -> Self { Body::Once(value) }
}
// The existing `From<Vec<u8>>`, `From<&[u8]>`, `From<&str>`, and
// `From<String>` implementations remain buffered conversions.

// The separate constructors are intentional. Stable Rust cannot provide one
// generic `from_stream<S, E>` that preserves `E = EdgeError` but maps every
// other `E` to `internal` without overlapping implementations/specialization.
// In-tree code MUST NOT pass an `EdgeError` stream through
// `from_external_stream`, because doing so would erase its status and kind.
// Conversely, platform inbound bodies and every other foreign producer MUST classify or
// sanitize its error before constructing `Body`: use `from_external_stream` when the
// existing behavior is an opaque internal failure, or map deliberately to a typed
// `EdgeError` before `from_stream` when that boundary owns a public classification. Tests
// cover exact propagation through `into_bytes_bounded` and sanitization of a foreign error.

// Shared transport-independent response pipeline. These helpers are public because
// adapters are separate crates. Every branch accepts and returns the same `BodyStream`,
// preserving exact typed source errors and making the pipeline skeleton buildable.
// All four adapters compose payload policy through `edgezero_core::outbound`:
#[derive(Clone, Copy, Debug)]
pub struct ResponseBodyPolicy {
    pub max_brotli_window_bits: u8,
    pub max_chunk_bytes: Option<NonZeroU64>,
    pub max_decoded_response_bytes: Option<u64>,
    pub max_decoder_bytes: u64,
    pub max_encoded_response_bytes: Option<u64>,
    pub response_mode: ResponseMode,
}
pub fn apply_response_body_policy(
    native: BodyStream,
    headers: &mut HeaderMap,
    policy: ResponseBodyPolicy,
) -> Result<BodyStream, EdgeError>;
// Checks declared lengths without polling, then composes encoded limits, decoding and header
// rewriting, decoded limits (not passthrough), and rechunking, in that order. Adapter-specific
// bodyless handling, transport reads, timers, cancellation, and final collection stay outside.
// `edgezero_core::compression` items, in module order:
pub const BROTLI_DECODER_FIXED_CHARGE_BYTES: u64 = 16_777_216;
pub const FLATE_DECODER_FIXED_CHARGE_BYTES: u64 = 1_048_576; // 1 MiB; see the flate memory audit
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ContentEncoding {
    /// One bare, case-insensitive `br` field.
    Brotli,
    /// One bare, case-insensitive `deflate` field. The body uses RFC 1950 zlib framing.
    Deflate,
    /// One bare, case-insensitive `gzip` field.
    Gzip,
    /// No visible `content-encoding`, or one bare `identity` field.
    Identity,
    /// A coding EdgeZero deliberately preserves as raw bytes.
    Passthrough(PassthroughReason),
}
#[non_exhaustive]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PassthroughReason {
    /// Invalid token syntax, empty elements, parameters, or non-UTF-8 bytes.
    Malformed,
    /// More than one field, or one valid comma-separated coding list.
    Stacked,
    /// One valid but unsupported coding token, normalized to ASCII lowercase.
    Unsupported(String),
}
// A direct call with bits outside 10..=30 is invalid caller policy and returns BadRequest;
// checked accounting overflow retains ResponseLimitReason::DecoderMemory.
pub fn brotli_decoder_memory_charge(window_bits: u8) -> Result<u64, EdgeError>;
pub fn classify_content_encoding(headers: &HeaderMap) -> ContentEncoding;
/// The returned state machine reads and validates the fixed-size stream prefix before it
/// constructs the decoder, so polling it inside the adapter wrapper keeps prefix reads,
/// decoder allocation, and all output under one absolute deadline/cancellation owner.
pub fn decode_brotli_stream(
    stream: BodyStream,
    max_window_bits: u8,
    max_decoder_bytes: u64,
) -> BodyStream;
pub fn decode_deflate_stream(stream: BodyStream, max_decoder_bytes: u64) -> BodyStream;
pub fn decode_gzip_stream(stream: BodyStream, max_decoder_bytes: u64) -> BodyStream;

// `edgezero_core::outbound` items, in module order:
pub fn finish_batch_item(
    index: usize,
    started_at: MonotonicInstant,
    completed_at: MonotonicInstant,
    observation_cutoff: Deadline,
    outcome: Result<OutboundResponse, EdgeError>,
) -> Option<OutboundBatchItem>;
pub async fn collect_response_stream(stream: BodyStream, max: u64) -> Result<Bytes, EdgeError>;
pub fn limit_decoded_stream(stream: BodyStream, max: Option<u64>) -> BodyStream;
pub fn limit_encoded_stream(stream: BodyStream, max: Option<u64>) -> BodyStream;
pub fn rechunk_stream(stream: BodyStream, max: Option<NonZeroU64>) -> BodyStream;

/// Cumulative adapter-visible upstream field-section accounting retained from the first
/// exposed informational block through final headers and exposed trailers, before EdgeZero
/// normalization, plus synthetic fields inserted by EdgeZero after normalization.
#[derive(Clone)]
pub struct ResponseHeaderLimiter { /* shared private checked-u64 counters and limits */ }
impl ResponseHeaderLimiter {
    pub fn new(max_bytes: Option<u64>, max_count: Option<u64>) -> Self;
    pub fn observe(&mut self, headers: &HeaderMap) -> Result<(), EdgeError>;
    pub fn observe_raw_field(&mut self, name: &[u8], value: &[u8]) -> Result<(), EdgeError>;
}

// `OutboundResponseContext::header_limiter()` clones this response's captured budget.
// Adapters retain that handle for exposed trailer sections; cloning never resets totals.
// Raw-field charging avoids constructing a second HeaderMap for SDK-owned trailer fields.

/// Disassembled form of an `OutboundRequest`. Adapter-facing only.
#[non_exhaustive]
pub struct OutboundRequestParts {
    pub body: Body,
    pub cache_policy: OutboundCachePolicy,
    pub deadline: Option<Deadline>,
    pub headers: HeaderMap,
    pub host_authority_override: Option<Authority>,
    pub max_decoder_bytes: u64,
    pub max_brotli_window_bits: u8,
    pub max_chunk_bytes: Option<NonZeroU64>,
    pub max_decoded_response_bytes: Option<u64>,
    pub max_encoded_response_bytes: Option<u64>,
    pub max_request_body_bytes: u64,      // applies to Body::Once and Body::Stream (u64 — see cap note)
    pub max_response_header_bytes: Option<u64>,
    pub max_response_header_count: Option<u64>,
    pub method: Method,
    pub response_mode: ResponseMode,
    pub timeout: Option<Duration>,
    pub uri: Uri,
}

// `into_parts` and `from_parts` move every field above without defaulting or dropping
// one. In particular, adapter request conversion must retain the response-resource
// settings until response metadata/body processing. Adapters that consume the request at
// dispatch copy the settings they need after the native send into their pending-response
// state; they do not reconstruct them from `ResponseMode`.

**Cache policy.** `PlatformDefault` leaves the adapter/provider cache behavior unchanged.
`Bypass` means do not satisfy the request from, store its response in, or revalidate through an
adapter-managed intermediary response cache. It does not synthesize `cache-control` or any other
origin-visible request header. Fastly maps it to request pass; Cloudflare maps it to Fetch
`NoStore`; Axum and Spin have no adapter-managed intermediary response cache, so the requested
semantics are already satisfied without transport mutation. Redirect hops are new requests and
must clone the policy deliberately.

`PlatformDefaultWithSurrogateKey(HeaderValue)` adds request-local cache metadata through
Fastly SDK 0.13.3, not an outbound request header or TTL/freshness override. It extends origin
response surrogate keys without making private/no-store responses cacheable. The enum cannot
also select `Bypass`, whose pass mode would be cleared by Fastly's tag setter. The list must
contain at least one key. Keys use printable ASCII bytes `0x21..=0x7e` and are separated by
ASCII spaces. Common dispatch preflight rejects the entire invalid list as `BadRequest` before
body polling or provider I/O. It limits each key to 1,024 bytes and the supplied value to
16,384 bytes, including spaces, which are Fastly's documented `Surrogate-Key` limits. It does
not deduplicate keys or set a count limit, and it cannot see keys the origin adds.
Axum and Spin accept valid lists without changing transport behavior. Cloudflare rejects
the tagged policy in adapter preflight before Fetch; its untagged cache modes are unchanged.
Image Optimizer still requires exactly `PlatformDefault` because the pinned SDK overrides tags
on its optimizer path. Tagged requests with Image Optimizer fail preflight before body polling
or provider I/O. The enum loses `Copy`; `cache_policy_setting()` borrows it.

**Authority separation.** The canonical URI remains the only source for DNS/backend target, TLS
SNI, and certificate verification. `host_authority_override` controls only HTTP `Host` or
`:authority` and is included in any adapter transport cache/backend identity that would otherwise
reuse a conflicting wire authority. Axum and Fastly provide Native separation. Cloudflare is
BestEffort until a deployed, host-observed probe proves Fetch retained the requested `Host` under
the pinned compatibility date and SDK. Spin returns `bad_request` before body polling because
WASI HTTP exposes one authority field for both routing and HTTP authority; it must never silently
retarget the connection.

/// Body policy from the authoritative raw-response metadata pass. Adapters must act on
/// `ResponseHeadNormalization::body_disposition` before inspecting content encoding/length
/// or constructing `OutboundResponse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseBodyDisposition {
    FramingBodyless, // HEAD, 1xx, 204, or 304: settle/drop the platform handle; never decode
    Payload,         // normal payload path: inspect encoding, decode, and enforce the cap
    ResetContent {
        // Captured before the helper rewrites the downstream `content-length` to zero.
        declared_body: bool,
    }, // 205: apply the bounded settle/abort protocol in §3.4.1
}

/// Why original Content-Type evidence cannot certify a retained textual singleton.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentTypeIneligibility {
    Missing,
    Modified,
    MultipleValues,
    NonText,
    Removed,
}

/// Original field multiplicity/UTF-8 evidence, not MIME validation or debug safety.
/// No trimming, comma splitting, raw-header retention, or body copying.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentTypeProvenance {
    Ineligible(ContentTypeIneligibility),
    SingleTextUnchanged,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResponseHeadNormalization {
    pub body_disposition: ResponseBodyDisposition,
    pub content_type_provenance: ContentTypeProvenance,
}

/// Parse the already-normalized payload-bearing `content-length` and apply every
/// sound pre-poll size decision. Adapters call this only for `Payload`: bodyless and
/// 205 settlement is owned by `ResponseBodyDisposition`. `max_buffered_bytes` is `Some`
/// only for Buffered mode; the independent decoded cap may also be present in Streamed.
/// Malformed, comma-list, or conflicting lengths are protocol 502. The encoded cap applies
/// to every coding. Effective identity compares decoded and Buffered caps too; raw
/// passthrough compares the Buffered cap but never the decoded cap; gzip/deflate/Brotli-to-decode
/// cannot soundly compare wire length with either output cap.
pub fn enforce_payload_content_length(
    headers: &HeaderMap,
    encoding: &ContentEncoding,
    max_buffered_bytes: Option<u64>,
    max_decoded_bytes: Option<u64>,
    max_encoded_bytes: Option<u64>,
) -> Result<(), EdgeError>;

pub fn normalize_response_headers(
    request_method: &Method,
    status: StatusCode,
    headers: &mut HeaderMap,
) -> Result<ResponseHeadNormalization, EdgeError>;

pub struct OutboundResponse {
    body: Body,                     // Once in Buffered mode, Stream in Streamed mode
    content_type_provenance: ContentTypeProvenance, // immutable original evidence
    headers: HeaderMap,
    headers_mutated: bool,          // separate conservative invalidation flag
    monotonic_clock: MonotonicClock, // paired app/client clock for bounded-until helpers
    request_method: Method,          // retained for HEAD/bodyless response semantics
    status: StatusCode,
}

impl OutboundResponse {
 /// Adapter-facing post-conversion constructor. Before calling this, the adapter MUST run
 /// `normalize_response_headers` on the raw response metadata, settle any bodyless response,
 /// and only then inspect `content-encoding` / `content-length`, decode, and cap. The headers
 /// supplied here are therefore already safe for app-facing `headers()` / `into_body()`:
 /// hop-by-hop fields and every `connection` nomination are gone; decompression has removed
 /// `content-encoding` / `content-length`; and non-UTF-8 header filtering has run. `Body::Once` is
 /// used in Buffered mode after the adapter has drained and capped; `Body::Stream` is wrapped
 /// with the decoded-output deadline guard in Streamed mode.
 /// The caller must provide the outbound client's retained application clock. There is no
 /// process-default fallback because deferred body operations must remain in that clock domain.
 /// `content_type_provenance` is mandatory pre-filter evidence from the original normalization
 /// pass, never inferred from these normalized headers. Use `Unknown` when original bytes or
 /// field boundaries are unavailable; Cloudflare MUST always supply `Unknown`.
    pub fn new(
        request_method: Method,
        status: StatusCode,
        headers: HeaderMap,
        body: Body,
        monotonic_clock: MonotonicClock,
        content_type_provenance: ContentTypeProvenance,
    ) -> Self;

 /// Adapter-facing destructure. Mirrors `OutboundRequest::into_parts`; the retained
 /// method is required by response converters for HEAD/bodyless normalization. The
 /// fifth element carries the effective provenance, including mutation invalidation. This method
 /// does not run the final defensive response-header normalization performed by
 /// `into_response`; application boundaries that need that pass call `into_response`.
    pub fn into_parts(self) -> (Method, StatusCode, HeaderMap, Body, ContentTypeProvenance);

 /// Adapter-facing mutation point. Merely obtaining this mutable reference marks the headers
 /// dirty: an originally eligible accessor result becomes `Ineligible(Modified)`, even without
 /// a Content-Type edit. The private original enum stays immutable; ineligible/unknown evidence
 /// cannot be upgraded. Apply normal adapter body/header policy before construction instead.
    pub fn headers_mut(&mut self) -> &mut HeaderMap;

 // ---- App-facing accessors ----
    pub fn status(&self) -> StatusCode;
    pub fn is_success(&self) -> bool;       // 2xx
    pub fn headers(&self) -> &HeaderMap;
    pub fn content_type_provenance(&self) -> ContentTypeProvenance;
    pub fn body(&self) -> &Body;

 /// **App-facing consuming accessor** for the response body — the orchestration
 /// path for streamed responses recommended by `send`'s rustdoc.
 /// Returns the underlying `Body` so app code can iterate `Body::Stream` chunks
 /// directly (the wrapper installed at response construction time still
 /// enforces `dispatch_budget(req).deadline`) or extract the
 /// `Body::Once` `Bytes` if the adapter buffered. This is distinct from the
 /// adapter-facing `into_parts(self) -> (Method, StatusCode, HeaderMap, Body, ContentTypeProvenance)`
 /// destructure used inside response converters; apps that need just the
 /// body for streaming orchestration call `into_body` and drop the rest.
 /// On `Streamed` mode with single `send`, this is the canonical orchestration
 /// path: on Axum/CF/Spin, join per-request async tasks that each await
 /// `send` and immediately iterate that response's `into_body` stream.
 /// Body consumption is inside each task, not deferred until all sends
 /// have returned headers. `send_all_until` remains buffered-only.
    pub fn into_body(self) -> Body;

 /// Buffer the delivered body with a final collection cap. Works for both `Once`
 /// and `Stream`. Over-cap yields
 /// `Err(EdgeError::response_too_large_with_reason(..,
 /// ResponseLimitReason::BufferedBody))` (distinct kind, 502 — NOT
 /// `bad_gateway`; §3.4.1).
 ///
 /// This is NOT a thin wrapper over `Body::into_bytes_bounded` — that
 /// helper maps over-limit to `payload_too_large` (413), correct for inbound
 /// bodies but wrong for an over-large upstream response. This method
 /// performs its own bounded drain (pre-append checked accounting)
 /// and maps over-cap to `response_too_large` with reason `BufferedBody`
 /// (distinct kind, 502 — §3.4.1; consistent with the top of this doc,
 /// NOT `bad_gateway`).
 /// For effective identity or EdgeZero-decoded gzip/deflate/Brotli, the request's independent
 /// `max_decoded_response_bytes` policy has already wrapped the response stream. For raw
 /// passthrough, this helper counts the delivered encoded bytes and does not invent a
 /// decoded interpretation.
 ///
 /// **Effective-budget deadline is already honoured on a streamed body.**
 /// Adapters wrap `Streamed` response bodies with a deadline-aware stream bounded by
 /// `dispatch_budget(req).deadline` — which is non-`None` even for
 /// timeout-only and no-deadline requests (the synthetic 30 s ceiling) —
 /// so a detected expiry yields a `gateway_timeout` error chunk and this
 /// drain returns 504. Axum/Cloudflare provide timer-backed cancellation;
 /// Spin and Fastly retain the BestEffort host gaps documented in §3.5.2.
 /// There is no need to thread the deadline through manually — call
 /// `into_bytes_bounded_until(max, deadline)` only when you want to
 /// **cooperatively narrow** the failure timing on top of the request
 /// budget (see the precise bound and caveat below).
    pub async fn into_bytes_bounded(self, max: u64) -> Result<Bytes, EdgeError>;

 /// As `into_bytes_bounded`, but additionally bounded by a `Deadline`
 /// that the caller passes per drain. **The helper is a *cooperative*
 /// post-read / EOF validator, not a timer-backed race.** The bound it
 /// provides is *exactly* "the first paired-clock expiry check that observes
 /// expiry returns `gateway_timeout`," where the check sites are
 /// enumerated below. A read that is already blocked when the deadline
 /// passes does **not** get preempted by this helper — it returns when
 /// the underlying source returns (chunk, EOF, or wrapper-emitted error
 /// chunk past the request budget), and the helper's *next* check (or
 /// post-return check for `Body::Once`) is what fires. Real-time
 /// preemption is the *wrapper's* job (the adapter installs a
 /// deadline-aware stream bounded by `dispatch_budget(req).deadline` at
 /// response construction time); the helper only catches the
 /// **tighter `until`** case at yield boundaries.
 ///
 /// Concretely, if the wrapper still has 500 ms and the caller passes
 /// `until_deadline = now + 100 ms`, and a body read happens to block
 /// for the full 500 ms, the helper does **not** return at 100 ms — it
 /// observes the expired `until` at the 500 ms post-read check and
 /// returns `gateway_timeout`. The bound the helper provides is "first
 /// expiry check at or after `until_deadline`," not wall-clock = `until`.
 /// Apps that need wall-clock preemption tighter than the request budget
 /// must either lower `dispatch_budget(req).deadline` (set
 /// `.deadline(min(req_deadline, app_inner_deadline))` on the builder)
 /// or split the work into a smaller request.
 ///
 /// Works on both `Body::Once` and `Body::Stream`:
 ///
 /// - **`Body::Once` (already buffered)**: the helper checks
 /// `until_deadline.is_expired_at(monotonic_clock.now())` **at entry**, before doing anything
 /// else, and returns `gateway_timeout` if expired. Otherwise it
 /// checks the buffered length against `max` — under cap → `Ok(bytes)`;
 /// over cap → `response_too_large` (distinct kind, 502; NOT `bad_gateway`
 /// — see "Oversize is a distinct outcome", §3.4.1). **Precedence: expired deadline beats
 /// over-cap** (an over-cap error after the deadline has expired is
 /// masked by the deadline check, since the caller's `until` rolled
 /// the result regardless of cap behaviour). This entry-time check
 /// makes single `send` + `Body::Once` callers see consistent
 /// `gateway_timeout` semantics whether their response arrived
 /// already-buffered or streamed.
 /// - **`Body::Stream`**: the helper checks
 /// `until_deadline.is_expired_at(monotonic_clock.now())` **both before issuing each blocking body read and again after it
 /// returns** — including the EOF read. Returns
 /// `Err(EdgeError::gateway_timeout(..))` (504) on the first expired
 /// check.
 ///
 /// **Enforcement composes layer-wise without sharing state.** The
 /// adapter wrapper installed at response construction time enforces
 /// the request's `dispatch_budget(req).deadline` by yielding
 /// `Err(EdgeError::gateway_timeout_caused(.., budget.cause))` chunks past *that* deadline
 ///; this helper enforces `until_deadline` cooperatively at
 /// the four check sites enumerated above (entry for `Body::Once`;
 /// before and after each underlying read including EOF for
 /// `Body::Stream`). **"Whichever fires first" is at yield boundaries
 /// only**: the wrapper's error chunk is timer-selected on Axum / CF / Spin
 /// (with Spin's host teardown still BestEffort) and cooperatively detected
 /// on Fastly; the
 /// helper's `until_deadline` fires at the next check site. If the
 /// caller's `until_deadline` is tighter and the next underlying read
 /// returns promptly, the helper fires first; if the next underlying
 /// read blocks past `until` but within the wrapper's budget, the helper
 /// still fires (post-read check) and the helper's bound is "read
 /// latency + at most one extra check," not zero. There is no shared
 /// "effective deadline" stored on `OutboundResponse`; it retains the paired clock,
 /// request method, status, headers, body, original Content-Type evidence, and a separate
 /// header-dirty flag. There is no `min(..)` computation in the helper.
 /// Apps that need a single combined check with **timer-backed
 /// preemption** of the tighter deadline pass
 /// `min(req_deadline, app_inner_deadline)` to `.deadline(..)` on the
 /// `OutboundRequest` builder instead of layering here — that pushes
 /// the tighter deadline into the wrapper. Adapter support remains exactly
 /// as classified by `outbound-deadlines` in §3.5.2.
 ///
 /// **Enforcement is layered.** The helper itself is cooperative on every
 /// adapter — its before-and-after-read `is_expired` check cannot
 /// preempt a read in progress. Real-time enforcement of the request
 /// budget comes from the adapter wrapping streamed response bodies at
 /// construction time:
 ///
 /// - **Axum, Cloudflare, Spin** — the adapter wraps the response body
 /// with a deadline-aware stream using its platform timer (tokio /
 /// `worker::Delay` / wasi monotonic-clock), bounded by
 /// `dispatch_budget(req).deadline`. That deadline is non-`None` for
 /// every request (synthetic 30 s ceiling when `req.deadline` was
 /// absent), so the wrapping is unconditional — *not* "only when
 /// `req.deadline.is_some`." Each chunk read is bounded by the
 /// request's effective deadline, so a peer that stalls mid-stream
 /// produces an error chunk at that deadline rather than blocking.
 /// `into_bytes_bounded_until`'s helper-side `is_expired` check on
 /// the caller-supplied `until_deadline` is what catches the
 /// *tighter* `until` case (e.g. the wrapper has 500 ms left but the
 /// caller passed a 100 ms `until`) **at the next yield boundary**,
 /// not in real time. If a read happens to block for the full 500 ms,
 /// the helper returns at 500 ms with `gateway_timeout` (post-read
 /// check observed expiry), not at 100 ms. Use
 /// `min(req_deadline, app_inner_deadline)` on the builder for
 /// timer-backed preemption.
 /// - **Fastly** — no guest async timer, but the adapter still
 /// wraps the streamed response body with a **cooperative
 /// deadline-aware stream** that checks `budget.deadline.is_expired()`
 /// **both before issuing the underlying body read and again after it
 /// returns** (including the read that discovers EOF) and
 /// emits a `gateway_timeout` error chunk past the deadline instead
 /// of `Ok(chunk)` or stream-end. This makes `into_bytes_bounded`,
 /// `into_response` passthrough, and any other consumer of the
 /// wrapped body honour the deadline uniformly — the deadline does
 /// not depend on whether the caller chose this helper specifically.
 /// Bounded-cooperative semantics apply: a stream that yields one
 /// chunk and then stalls returns control on the host's
 /// between-bytes-timeout, so worst-case overshoot per chunk
 /// gap is one between-bytes-timeout interval — never unbounded.
 ///
 /// The real-vs-bounded distinction matches the `outbound-deadlines`
 /// capability matrix. Decompression-cap and 502-mapping behavior matches
 /// `into_bytes_bounded`. Because this helper receives only a `Deadline`, expiry
 /// introduced by its `deadline` argument uses `BudgetSource::Unspecified`.
 /// An adapter-installed deadline wrapper instead retains and reports the
 /// `DispatchBudget::cause` that selected the request budget.
    pub async fn into_bytes_bounded_until(
        self,
        max: u64,
        deadline: Deadline,
    ) -> Result<Bytes, EdgeError>;
 /// JSON-decode the already-buffered body. Requires `Body::Once`; on a
 /// `Body::Stream` returns `Err(EdgeError::bad_gateway_with_reason("response body
 /// not buffered; use json_bounded(max) or json_bounded_until(max,
 /// deadline)", BadGatewayReason::Protocol))`. Malformed JSON uses reason
 /// `Decode(Json)` — an upstream returning unparseable JSON is a 502 outcome, not a 400.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, EdgeError>;

 /// Buffer (with a final collection cap) then JSON-decode in one step.
 /// Consuming convenience for the `Streamed` mode: equivalent to
 /// `into_bytes_bounded(max).await` + `serde_json::from_slice`, with
 /// malformed JSON mapping to `bad_gateway` reason `Decode(Json)` (502).
    pub async fn json_bounded<T: DeserializeOwned>(self, max: u64)
        -> Result<T, EdgeError>;

 /// As `json_bounded`, additionally bounded by a caller-supplied
 /// `Deadline`. **The caller-supplied deadline is enforced
 /// cooperatively by `into_bytes_bounded_until`** — that is, at the
 /// yield boundaries enumerated in that helper's rustdoc (entry for
 /// `Body::Once`; before and after each underlying read including EOF
 /// for `Body::Stream`). A read already blocked when `deadline` passes
 /// does **not** get preempted by this helper; it returns when the
 /// underlying source returns, and the next check fires. **Real-time
 /// enforcement is the wrapper's job** — Axum / CF / Spin install a
 /// timer-selected deadline-aware stream bounded by
 /// `dispatch_budget(req).deadline` at response construction time
 /// so expiry becomes a typed 504. Spin's host teardown is still cooperative
 /// and BestEffort (footnote 8). Fastly detects expiry cooperatively on the
 /// body phase; its capability remains BestEffort because cold dispatch and
 /// upload-write gaps are unbounded (footnotes 1–2).
 /// The `deadline` argument here only adds the cooperative
 /// post-read tighten; it does not get its own wrapper. Apps that need
 /// timer-backed preemption of a deadline tighter than the request
 /// budget set `.deadline(min(req_deadline, app_inner_deadline))` on
 /// the `OutboundRequest` builder so the tighter deadline lands in the
 /// wrapper. Malformed JSON maps to `bad_gateway` reason `Decode(Json)` (502).
    pub async fn json_bounded_until<T: DeserializeOwned>(
        self,
        max: u64,
        deadline: Deadline,
    ) -> Result<T, EdgeError>;
 /// Pass the response through as a core `Response` (keeps a streamed body lazy).
 /// Infallible in safe use: like the other terminal methods it takes `self` by
 /// move, so double-consumption of the body is prevented at compile time. The
 /// `Result` carries exactly two error classes on adapters with
 /// `outbound-header-fidelity = Native`: `Err(EdgeError::internal(..))` for an
 /// adapter-invariant violation, and `Err(EdgeError::bad_gateway_with_reason(..,
 /// BadGatewayReason::Protocol))` for a malformed `connection` value introduced after
 /// construction through adapter-facing mutation.
 /// Malformed visible nomination syntax is rejected on every adapter; a raw non-UTF-8
 /// value is additionally detectable on Native-fidelity adapters. Cloudflare receives
 /// only post-workerd strings, so it cannot detect the raw-byte case; its documented
 /// `BestEffort` behavior is scoped by `outbound-header-fidelity` (§3.5.2). No other
 /// network/status condition produces an error here.
 ///
 /// **RESPONSE-SIDE hop-by-hop normalization is re-applied here as an idempotent defense
 /// (symmetric with the request side, §3.1.4).** The authoritative pass already ran on
 /// raw response metadata before bodyless/decode/cap decisions. This final pass protects
 /// against a later adapter-side `headers_mut()` mutation. A proxied UPSTREAM response
 /// can carry hop-by-hop headers
 /// that MUST NOT be forwarded downstream: `into_response` strips `connection`,
 /// `keep-alive`, `proxy-connection`, `proxy-authenticate`, `proxy-authorization`, `te`, `trailer`,
 /// `transfer-encoding`, `upgrade`, **AND every header NOMINATED by the response's own
 /// `connection` value** — so an upstream `Connection: x-private` + `X-Private: secret`
 /// cannot leak `X-Private` to the downstream client. Both passes use one core helper,
 /// `outbound::normalize_response_headers(..)` (the response twin of
 /// `normalize_for_dispatch`), so every adapter and passthrough goes through the same
 /// stripping. On Axum/Fastly/Spin, the `connection` header is resolved
 /// **fail-closed** exactly as on the request side: a non-UTF-8 value is rejected as
 /// `bad_gateway` reason `Protocol`, never silently dropped. On every adapter, a visible
 /// nomination that is not an RFC field-name token uses that same reason; implementations
 /// do not partially honor a malformed list. Cloudflare applies the same stripping to
 /// the strings visible after workerd processing but cannot detect malformed raw bytes or
 /// recover original non-`set-cookie` field boundaries. §5.4 pins both the portable visible
 /// header behavior and the stronger `outbound-header-fidelity` contract.
 /// Uses `ResponseHeadNormalization::body_disposition` for final body suppression and carries
 /// effective `ContentTypeProvenance` in the resulting response's extensions. The final pass
 /// may downgrade an eligible result, but never upgrades original ineligible/unknown evidence.
 /// This extension is historical evidence at the outbound conversion boundary only; later
 /// ordinary `http::Response` edits are the application's responsibility.
    pub fn into_response(self) -> Result<Response, EdgeError>;
}
```

The complete builder surface — `new`/`get`/`post`/`from_request`/`header`/`headers_mut`/
`body`/`json`/`timeout`/`deadline`/`max_decoder_bytes`/
`max_brotli_window_bits`/`max_chunk_bytes`/`max_decoded_response_bytes`/
`max_encoded_response_bytes`/`max_request_body_bytes`/`max_response_header_bytes`/
`max_response_header_count`/`max_response_bytes`/`stream_response`. Every fallible step
returns `EdgeError`, so handler code uses `?` uniformly.

#### 3.1.4 Adapter behaviour contract — redirects and header encoding

These rules define two explicit levels. The portable baseline on all four adapters strips
visible hop-by-hop headers and visible `connection` nominations and preserves repeated
`set-cookie`. The fixed portable strip set includes the de facto `proxy-connection` field in
addition to the standard hop-by-hop fields. The stronger **`outbound-header-fidelity`**
capability covers both directions:
outbound request field lines reach the platform transport without EdgeZero coalescing, and
raw response-header octets plus original field-line boundaries reach normalization. This
includes fail-closed malformed `connection`, malformed/repeated `content-encoding`
disposition, and repeated non-`set-cookie` field-line preservation. Axum/Fastly are
`Native`; Cloudflare and Spin are `BestEffort`, so a `required` declaration hard-fails there.
Spin's host hides `Connection` before guest normalization; footnote 8 records the direct-WASI
control. Preserving the remaining raw fields is not sufficient for the stronger contract.
Cloudflare's Fetch `Headers` may semantically combine repeated request values, and response
processing sees post-workerd strings and comma-joined non-`set-cookie` values. It cannot
claim original request field-line preservation, malformed raw `connection` → 502, or
malformed raw `content-encoding` → forced passthrough.

**Redirects: not followed automatically.** A 3xx upstream response is delivered to the
app as `Ok(OutboundResponse)` with the 3xx status and the `Location` header preserved.
EdgeZero never silently follows a redirect on the app's behalf. This is a security
property: an app that allowlists `https://trusted.example` and checks `req.uri()` before
sending can never be diverted to `https://attacker.example` by an upstream 302, because
following the redirect requires the app to issue a fresh `OutboundRequest` — at which
point its allowlist runs again. Per-adapter mechanics:

| Adapter | How to disable auto-redirect |
| --- | --- |
| Axum | `reqwest::ClientBuilder::redirect(reqwest::redirect::Policy::none())` |
| Cloudflare | `worker::RequestInit { redirect: worker::RequestRedirect::Manual, .. }` (the enum, **not** the string `"manual"`) |
| Spin (WASI) | the hand-built `wasi:http` request (§4.4) does not auto-follow — no opt-out needed |
| Fastly | `fastly` does not auto-follow — no opt-out needed |

Apps that want to follow a redirect read `resp.headers().get("location")`, run their
allowlist against the new URI, and issue a new request.

**Header value encoding: UTF-8.** EdgeZero requires every outbound and inbound-of-outbound
header value to be valid UTF-8. The rationale is **portability, not a WASI limitation**:
WASI `http` `fields` values are `list<u8>`, so WASI *can* carry arbitrary bytes — but
Cloudflare Workers models headers as JS strings, and other adapters' header types
(`reqwest`'s `HeaderValue`, etc.) do not uniformly round-trip arbitrary bytes. A single
valid-UTF-8 rule is the portable intersection — uniform behaviour beats per-adapter
lossiness for headers that matter. (The check is additionally an HTTP-validity check: a
  UTF-8 string still bearing a forbidden control byte like `\n`/`\0` is rejected —
  §3.1.3 `header(..)`.)

- *Outbound request headers.* `OutboundRequest::header(..)` constructs the
  `HeaderValue` via `HeaderValue::from_bytes(value.as_ref())`, **not**
  `HeaderValue::from_str` — the latter rejects every byte outside visible ASCII and
  would refuse a perfectly valid non-ASCII UTF-8 header like
  `x-app-display-name: café` before EdgeZero's UTF-8 rule runs. The builder's
  `V: AsRef<[u8]>` bound means `value.as_ref() -> &[u8]` works uniformly for `&str`,
  `String`, `&[u8]`, `Vec<u8>`, `HeaderName`, and `HeaderValue`.
  `HeaderValue::from_bytes` accepts the **HTTP header-value byte set** (visible
  ASCII + obs-text, with control bytes like `\n`/`\0` rejected to prevent header
  injection); EdgeZero then layers its own UTF-8 check via
  `std::str::from_utf8(value.as_ref()).is_ok()`. The accepted set is therefore
  **valid UTF-8 *and* valid HTTP header-value bytes**, not "all valid UTF-8" — an
  HTTP-invalid byte (`\n`, `\0`) inside a UTF-8-valid string still rejects, and
  that's intended security behaviour. Two distinct failure messages:
  `Err(EdgeError::bad_request("header value contains forbidden bytes: <name>"))`
  for the HTTP-validity reject, `Err(EdgeError::bad_request("header value is not
  valid UTF-8: <name>"))` for the UTF-8 reject. Loud and at construction time.
  Repeated values in `HeaderMap` are appended separately at every adapter boundary.
  Axum/Fastly/Spin preserve those entries as distinct transport fields and satisfy the
  Native capability. Cloudflare also calls `Headers::append` for every entry, preserving
  list semantics and `set-cookie` behavior where Fetch permits it, but workerd owns final
  request serialization and may combine non-`set-cookie` lines. That is the request-side
  half of its documented BestEffort result; no code or test may promote semantic equality
  to original field-line fidelity.
- *Outbound response headers on `outbound-header-fidelity = Native` adapters.* If an upstream response carries non-UTF-8 header values,
  **each individual value** is checked (`std::str::from_utf8` on the raw byte slice from
  the platform SDK) — invalid values are dropped, valid sibling values for the same
  header name are preserved. Multi-value headers like `set-cookie` therefore keep
  every valid entry even if one duplicate is invalid. The adapter emits a `log::warn!`
  naming each dropped header.
  **TWO headers are exempt from this silent drop, because dropping one field line would
  change how the REMAINING lines are interpreted** (the same smuggling shape in both
  cases): (a) **`connection`** — resolved fail-closed by the authoritative raw-response
  normalizer before body disposition or decoding (a non-UTF-8 value → `bad_gateway`), else
  a nominated header could smuggle past hop-by-hop removal;
  and (b) **`content-encoding`** — an invalid value **forces the stacked/passthrough
  branch** (§3.4.1): the value is not decoded and `content-encoding`/`content-length` are
  **preserved**, never stripped. Otherwise `content-encoding: gzip` + a second, invalid
  `content-encoding` line would drop to an apparent *single* `gzip`, and the converter
  would decode a body that is still one layer compressed while stripping the very headers
  that revealed it. §5.4 pins a row **crossing** the two rules (repeated field lines where
  one is non-UTF-8). The rest of the response is delivered normally so a
  malformed exotic header cannot poison an otherwise valid fan-out batch response.
  Cloudflare cannot execute this raw-byte branch. It applies normalization only to the
  post-workerd strings it receives; this is the documented `BestEffort` deviation of
  `outbound-header-fidelity`, not part of the all-adapter baseline.
- ***Cloudflare degradation — precisely scoped (verified against `worker` 0.8.5 +
  workerd source).*** Earlier drafts said CF simply "cannot do multi-value headers."
  That is **too pessimistic and wrong for `set-cookie`**. The actual split:

  - **`set-cookie` IS preserved on Cloudflare.** workerd's `getDisplayedHeaders`
    special-cases it: with the `httpHeadersGetSetCookie` compatibility flag on, each
    `set-cookie` is yielded as its **own** `entries()` tuple. **This repo already
    qualifies** — `wrangler.toml.hbs` pins `compatibility_date = "2023-05-01"`, and the
    flag enables at `2023-03-01`. The historical `proxy.rs` implementation collapsed
    these values with `HeaderMap::insert`; the outbound implementation now appends each
    value in both conversion directions. (`worker`'s own `http`-feature conversion does
    the same.) The regression contract pins multiple `set-cookie` values so this
    EdgeZero-owned behavior cannot silently regress.
  - **Repeated *non*-`set-cookie` response headers are irrecoverably comma-joined.** workerd
    joins same-name values (`kj::strArray(values, ", ")`) in both `entries()` and
    `get()`, and its `getAll()` **throws `TypeError` for any name except
    `set-cookie`**. There is **no API** to recover the original separate field lines —
    two `x-foo` headers arrive as `x-foo: a, b`. Per RFC 9110 §5.3 that is semantically
    equivalent for list-valued fields (exactly why the standard special-cases
    `Set-Cookie`), but it is **not byte-faithful**. This is the real, narrow CF
    limitation.
  - **Raw bytes are unreachable; invalid UTF-8 is lost upstream of EdgeZero.** Header
    values cross `v8::String::NewFromUtf8` before the guest sees them, arriving as Rust
    `String`. So on CF the adapter **cannot detect** whether an upstream value was
    invalid UTF-8, and the "drop the invalid value, keep valid siblings" rule degrades
    to "whatever the runtime already decided". Axum, Fastly, and Spin expose raw bytes
    and honour the rule as written.

  > **⚠️ `get_all` landmine.** `worker-sys`'s `getAll` binding has **no `catch`**, and
  > workerd throws `TypeError` for any name other than `set-cookie`. A
  > `get_all("x-foo")` therefore **unwinds across the wasm boundary** rather than
  > returning `Err`. **Only ever call `get_all("set-cookie")`.**

  Worker 0.8.5 binds this Workers-only `Headers.getAll()` method without a catch boundary;
  ordinary browser WASM runners do not implement it. Therefore real SDK response conversion,
  the `get_all("set-cookie")` call, and repeated-Set-Cookie preservation execute only in the
  pinned workerd/deployed fixture. Browser WASM tests are limited to portable Web APIs, raw
  fetch-option construction, and bridge compilation; a browser pass cannot establish the
  Workers response-header contract.

  Narrowing the portable contract to ASCII-only was **rejected** — it would degrade the
  three adapters that *can* do this correctly. The §5.4 request/response repeated-field and
  non-ASCII rows are asserted on Axum / Fastly / Spin and are **best-effort on
  Cloudflare**.

**Method and request-body portability.** `OutboundRequest` accepts an arbitrary
`Method`, but the platforms do not. Cloudflare's `fetch` restricts the method set and
**forbids a body on `GET`/`HEAD`**. The historical adapter silently coerced unsupported
methods to `GET`, which could issue a `DELETE` as a `GET`; the shared preflight below
replaced that behavior.
The portable contract:

- **Supported methods** (all four adapters): `GET`, `HEAD`, `POST`, `PUT`, `PATCH`,
  `DELETE`, `OPTIONS`. These are guaranteed to reach the upstream with the method
  intact.
- **Custom / extension methods** are **not portable**. An `OutboundRequest` carrying a
  method outside the list above is rejected at **preflight** with
  `Err(EdgeError::bad_request("method <M> is not portable; supported: GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS"))`
  — on **every** adapter, so the failure is uniform rather than "works on Fastly,
  silently becomes GET on Cloudflare".
- **`GET`/`HEAD` with a non-empty body** is rejected at preflight with
  `Err(EdgeError::bad_request("GET/HEAD request must not carry a body"))` on every
  adapter (CF's `fetch` forbids it; the others would happily send it, so EdgeZero
  normalises to the strictest platform).
- **No silent coercion, ever.** An adapter MUST NOT rewrite the method to make a
  request sendable. Preflight rejects; it never downgrades.

**Enforcement point: one core validator, run at DISPATCH — not at construction.**
Validating at construction is **not enforceable**: `OutboundRequest::body(..)` is an
infallible chainable setter (`pub fn body(self, body: impl Into<Body>) -> Self`), so a
`GET` that passed a construction-time check can acquire a body immediately afterwards
(`OutboundRequest::get(url)?.body(payload)`) and reach the wire unchecked. The rules
above are therefore enforced by a **single core function**:

```rust
// edgezero-core/src/outbound.rs — the ONLY place these rules live.
// PUBLIC, not pub(crate): the four adapters are SEPARATE crates and must call it.
// (A pub(crate) fn is unreachable from edgezero-adapter-{axum,cloudflare,fastly,spin};
// verified — a pub(crate) validator fails to compile at the adapter call site.)
pub fn validate_for_dispatch(req: &OutboundRequest) -> Result<(), EdgeError>;
```

It is called **exactly once per request before body polling or platform request
construction**, from **both** paths: every adapter's `send`, immediately after its required
method-entry monotonic snapshot, and `start_batch_until`'s per-slot preflight after the one shared
batch snapshot. The snapshot is the only operation that precedes validation, so request
preparation time consumes the original budget (§3.3.3). Neither path may skip the validator
and no adapter re-implements it — that is what makes the failure identical on all four
adapters, keeps a single `send` and a one-slot collected batch equivalent (§5.4), and preserves
slot-index alignment (§3.1.1).

**`GET`/`HEAD` + `Body::Stream` is always rejected.** "Non-empty body" is not decidable
for a stream: `Body::Stream` has **no observable emptiness** without polling it, and
polling consumes it. The validator therefore does **not** attempt to peek-and-rechain.
**Preflight precedence (a `GET`/`HEAD` + `Body::Stream` in a batch matches TWO rules —
the method/body rule here AND the batch's generic "no `Body::Stream` in buffered fan-out"
rejection).** The **method/body check runs FIRST**, so the error is the specific
`"GET/HEAD request must not carry a streamed body…"` (below), NOT the generic
streamed-in-batch message — the more informative, method-specific diagnostic wins.
(§5.4 pins this precedence with a `start_batch_until([GET + Body::Stream], observation_cutoff)` row asserting the
method-specific message.) The rule is:

| Method | Body | Outcome |
| --- | --- | --- |
| `GET` / `HEAD` | `Body::Once(empty)` | `Ok` |
| `GET` / `HEAD` | `Body::Once(non-empty)` | `bad_request("GET/HEAD request must not carry a body")` |
| `GET` / `HEAD` | **`Body::Stream` (any)** | `bad_request("GET/HEAD request must not carry a streamed body; emptiness cannot be determined without consuming the stream")` — rejected **unconditionally**, even if the stream would have yielded nothing |
| other methods | any | `Ok` (subject to the portable-method check above) |

Rejecting an empty-but-streamed `GET` is a deliberate, documented false-positive: the
alternative (peek the first chunk and re-chain it) adds a buffering seam to every
request for a case with no legitimate use.

*Implementation guardrail.* The UTF-8 check uses `std::str::from_utf8(value.as_bytes())`,
**not** `HeaderValue::to_str()`. `to_str()` is stricter than UTF-8 — it rejects any
byte outside visible ASCII — and would incorrectly drop valid non-ASCII UTF-8 headers
(e.g. an `x-app-display-name: café` style header). Adapters and the core
`normalize_for_dispatch` helper both use `str::from_utf8(value.as_bytes()).is_ok()`.
Framing-sensitive response `Content-Length` is exempt from this lossy filter until its strict
parser runs; malformed or non-UTF-8 values fail as `bad_gateway` reason `Protocol` rather than
disappearing before framing validation.
§5.4 asserts exact non-ASCII UTF-8 request/response preservation on the three
Native-fidelity adapters. Cloudflare separately proves that its guest-visible string path
does not panic or discard a valid value, without claiming raw-octet or field-line fidelity;
that distinction is its documented BestEffort cell. The same tests assert that a raw header
containing a `\x80` byte is dropped on a Native response or rejected on a request.

Headers that matter for security, tracing, caching, and content negotiation
(`authorization`, `traceparent`, `cookie`, `cache-control`, `accept`, `content-type`,
…) are ASCII-only by spec and are unaffected by this rule. The trade-off only restricts
exotic non-UTF-8 custom headers; apps requiring fidelity for those must not use
EdgeZero outbound for that case.

**Response normalization happens before semantic interpretation.** Every adapter calls the
public core helper `outbound::normalize_response_headers(..)` immediately after extracting
the upstream method/status/header fields and **before** bodyless handling, `Content-Encoding`
selection, early `Content-Length` rejection, decompression, or construction of
`OutboundResponse`. Before any lossy filtering, the helper captures original `Content-Type`
multiplicity and UTF-8 validity. It then resolves every visible `connection` line fail-closed, strips
the standard hop-by-hop fields plus all valid nominations, applies the response UTF-8 policy,
and returns `ResponseHeadNormalization { body_disposition, content_type_provenance }`.
Adapters use `.body_disposition` for §3.4.1 and retain `.content_type_provenance` for the
sixth constructor argument, except that Cloudflare always supplies `Unknown`. This order is security-
relevant: `Connection: content-encoding` and `Connection: content-length` must remove those
fields before either can influence decoding or cap logic. As a result, app-facing
`OutboundResponse::headers()` and `into_body()` never expose raw hop-by-hop metadata.
`into_response()` runs the same helper again only as an idempotent defense against later
adapter-facing mutation.

**Original Content-Type evidence.** `ContentTypeProvenance` is a tiny, non-exhaustive enum,
not a raw-header snapshot or a body copy. Original evidence is determined before dropping
non-UTF-8 values or hop-by-hop/connection-nominated fields:

- No original value yields `Ineligible(Missing)`.
- More than one original value yields `Ineligible(MultipleValues)`, whether identical,
  conflicting, or a mixture of textual and non-textual values. Dropping an invalid value
  cannot turn an original duplicate set into an eligible singleton.
- Exactly one value that is not valid UTF-8 yields `Ineligible(NonText)`.
- Exactly one valid UTF-8 value yields `SingleTextUnchanged` only if retained unchanged;
  if stripped (for example by `Connection: content-type`), it yields `Ineligible(Removed)`.
- When original bytes or field boundaries are unavailable, the adapter must supply `Unknown`.
  Cloudflare MUST always use `Unknown`, including an absent or apparently single textual
  value, because Fetch string iteration has already lost original octets and multiplicity.
  Axum/Fastly/Spin retain the original pass's metadata on every response path.

This is provenance only: core does not MIME-validate, trim, redact, or split commas. A known
single value `application/json, text/plain` can be `SingleTextUnchanged` even though the
application's MIME parser must reject it as a media type. A quoted comma likewise does not
create another original field value. `Unknown` says evidence is unavailable, not that MIME
is invalid; `SingleTextUnchanged` does not establish MIME validity or debug safety.
MIME validation, acceptance, and redaction remain application-owned.

`OutboundResponse::new(method, status, headers, body, clock, content_type_provenance)`
requires explicit metadata from that original pass; it never infers provenance from the
already-normalized headers. The private original enum is immutable. `headers_mut()` sets a
separate dirty flag even if the caller makes no edit or changes an unrelated field.
`content_type_provenance()` then returns `Ineligible(Modified)` for an originally
`SingleTextUnchanged` response; original `Ineligible(..)` reasons and `Unknown` never upgrade.
Restoring the old value does not restore eligibility.

`into_parts()` returns `(method, status, headers, body, provenance)` with this effective
accessor result and without another normalization pass. `into_response()` runs the defensive
pass and inserts effective `ContentTypeProvenance` into the resulting `Response` extensions;
it can downgrade eligibility but cannot promote original ineligible/unknown evidence. Once
converted, the extension describes the historical outbound boundary only. Ordinary later
`http::Response` header edits are not tracked and must be handled by the application.
No raw header or body is retained or copied for this enum, and no new capability is added.

For 205, `ResponseBodyDisposition::ResetContent { declared_body }` captures whether a
still-visible, valid `Content-Length` declared a positive length **after** nomination
stripping but **before** the helper rewrites the downstream value to `0`. This lets an
adapter abort immediately without consulting a header the normalizer has already changed.

For ordinary payload responses, a still-visible `Content-Length` together with an original
`Transfer-Encoding` is rejected as Protocol 502 before declared-length or body-cap decisions.
Connection nominations are applied first; informational/204, HEAD/304 metadata, and 205
suppression/settlement retain their existing precedence. Stripping TE must never leave a stale
CL to be trusted as the framing of a decoded transport body.

For response `connection`, each nonempty comma-delimited nomination across every field line must be
an RFC field-name token after HTTP optional whitespace. Up to 32 empty members across all
field lines are ignored; the 33rd is rejected. A non-UTF-8 value (where raw
bytes are available), excess empty member, forbidden byte, or invalid token rejects the whole
upstream response as `bad_gateway` reason `Protocol` (502); valid prefixes are not
partially honored.
Cloudflare enforces the same visible-token rule on post-workerd strings but cannot detect a
raw malformed value that workerd did not expose, which remains its header-fidelity caveat.

**Final normalization at dispatch (`outbound::normalize_for_dispatch`).** Two surfaces
bypass the construction-time `header(..)` check — `headers_mut()` exposes raw
`HeaderMap`, and `from_request(..)` carries inbound headers in. Adapters MUST call a
core helper `outbound::normalize_for_dispatch(&mut OutboundRequest)` immediately before
handing the request to the platform SDK. The helper is idempotent and runs the same
rules end-to-end:

1. **First**, handle every `connection` field value (see step 3's nomination list) **before**
   any UTF-8 drop, because it governs the removal of *other* headers. A `connection`
   value that is **not valid UTF-8 is rejected** (`EdgeError::bad_request`), NOT silently
   dropped: dropping it would discard the removal intent and let a sender **smuggle a
   nominated header past hop-by-hop stripping** by appending an invalid byte
   (`Connection: x-private,<invalid>` would otherwise forward `X-Private`). This is the
   one header where the lossy drop below is a security hole, so it fails closed instead.
   Parse each comma-delimited nomination after optional whitespace as an RFC field-name
   token. Ignore up to 32 empty items across all field lines; an excess empty item,
   forbidden byte, or otherwise invalid token rejects the request as
   `bad_request`; do not strip only a valid prefix and continue. Header-name comparison and
   removal are case-insensitive, and nominations are accumulated across repeated
   `connection` field lines before any nominated field is removed.
2. Drop any *other* header value that is not valid UTF-8 (drop + `log::warn!` naming the
   header) — same lossy semantics as the response side. This applies **only** to
   values that arrived via `headers_mut()` or `from_request(..)` (which carries
   inbound headers verbatim). `OutboundRequest::header(..)` already rejects invalid
   UTF-8 at construction with `bad_request` (§3.1.3), so a non-UTF-8 value can only
   reach this stage by bypassing the checked builder. The policy split is
   deliberate: construction is loud (caller error → 400); proxy-forward and
   pre-validated-map paths are lossy (don't fail an otherwise-good forward over an
   exotic header). The `warn!` makes the drop observable in either case. **The
   `connection` header is exempt — it was already resolved fail-closed in step 1.**
3. Strip hop-by-hop headers (`connection`, `keep-alive`, `proxy-connection`, `http2-settings`, `proxy-authenticate`,
   `proxy-authorization`, `te`, `trailer`, `transfer-encoding`, `upgrade`, plus every
   header named in any `connection` header value — parsed and validated from the
   now-guaranteed-UTF-8 values per step 1). Idempotent for `from_request`
   output; mandatory for manually built requests.
4. Remove `host` — `normalize_for_dispatch` is the single source of truth for stripping
   unchecked header-map input. Adapters set final `Host`/`:authority` from the validated
   `req.host_authority()` accessor and never recover it from `req.headers()`. The URI remains
   separately available for connection target, SNI, and certificate identity. Spin rejects an
   explicit override because WASI HTTP cannot express that separation. Cloudflare applies the
   override through Fetch headers but remains BestEffort until the deployed host-observation gate
   passes under the pinned SDK and compatibility date. `from_request` (§3.1.3) also drops raw
   `host`, so only the typed override can create a URI/wire-authority difference.
5. Remove raw `content-length` — adapters derive buffered lengths from the body. Before
   filtering, `from_request` alone may capture one decimal u64 declaration (optional SP/HTAB
   around digits) for a streamed Body, provided no Transfer-Encoding or Content-Length
   Connection nomination exists. Duplicates, comma lists, invalid/non-text/overflow values
   supply no declaration; this does not replace ingress framing validation. Ordinary builder
   headers cannot create the fact. Later normalization may clear it, never recapture it.
6. Remove `transfer-encoding` — the adapter sets it per body type and HTTP version.

The declaration is scalar, immutable public metadata owned by the Body. Unchanged Parts
round-trips and ownership-only wrappers preserve it. Body replacement, JSON, raw payload/stream
extraction into a new Body and redirect body rewrites cannot retain stale lengths. Spin emits
the declared CL without TE and uses the shared `OutboundUploadCounter` before writes and at
clean EOF. Upload overflow remains typed 413 with OutboundUpload origin; observed length
overrun/short EOF is local BadRequest without fabricated provider details. Unknown streams
remain unknown. No prebuffer or validation drain is introduced: an early response/ReaderGone
abandons unread bytes, so equality applies only to observed chunks and clean EOF. Begin/Batch,
GET/HEAD, paired deadlines, typed source errors and cancellation contracts do not change.

Apps can therefore use `headers_mut()` and `from_request` freely; portability and
framing safety are guaranteed by this final sweep, not by individual callers
remembering to sanitize.

**Multi-value headers preserved.** `HeaderMap` permits repeated names — `set-cookie`,
`warning`, custom tracing headers, etc. EdgeZero adapters MUST preserve every entry for
a repeated header **on requests, and for response `set-cookie`**; repeated
*non-`set-cookie`* **response** field-lines are **outside the portable baseline**
(Cloudflare comma-joins them — the documented §3.1.4 exception), so apps needing that
fidelity declare the capability and target a `Native` adapter. Within that scope: use
`HeaderMap::append` (never `insert`) when building, and read with `get_all` (never `get`)
when serializing to the platform SDK or deserializing platform responses. The implemented
per-adapter mechanics are:

| Adapter | Request side (build platform request) | Response side (read platform response) |
| --- | --- | --- |
| Axum | `reqwest::RequestBuilder::header` (calls `HeaderMap::append`) | iterate `reqwest::Response::headers()` which is already a `HeaderMap` — preserve as-is |
| Cloudflare | `worker::Headers::append(name, value)` — **not** `set` (collapses) | iterate `worker::Headers` entries; `set-cookie` is enumerated separately by the worker runtime, handled explicitly |
| Fastly | `fastly::Request::append_header(name, value)` — **not** `set_header` | `fastly::Response::get_header_all(name)` per name, **not** `get_header` (returns first only) |
| Spin | append via the WASI HTTP `fields` resource (`wasip3::http::types::Fields::append`, re-exported through `spin_sdk`) — natively multi-value. There is **no** `spin_sdk::http::Headers` type; earlier drafts named one that does not exist | iterate WASI `fields` per name |

Contract tests in §5.4 exercise repeated `set-cookie` response headers and repeated
outbound request headers, so any regression to collapsing duplicates is caught at CI
time. Cloudflare's response-side case runs in workerd, never the browser harness. If a future SDK update breaks multi-value round-tripping on one adapter, the
spec downgrades the contract for that adapter and documents the limitation rather than
silently dropping headers.

### 3.2 Buffered fan-out

`OutboundHttpClient::start_batch_until` is the single adapter-facing concurrency API for
buffered fan-out. It rejects streamed request bodies and streamed response mode during isolated
per-slot preflight. All adapters capture one start instant before preflight and attempt every
eligible request before waiting for transport completion. Each emitted `OutboundBatchItem`
contains the original input index and one terminal `OutboundSlotResult`; completion order never
becomes request identity.

`OutboundBatch::next()` lets an application parse or otherwise consume a fast terminal response
while slower siblings are still pending. It returns `OutboundBatchNext::Item` for each observed
slot and then `OutboundBatchNext::Finished(Completed | Cutoff)`. This is materially different from
returning only a terminal vector: work performed between completions remains inside the caller's
shared deadline. Dropping a pending `next()` future is safe and does not consume a ready item. Each
index is emitted at most once. `cancel()` ends observation immediately, returns every index that
was not already emitted, and invokes the strongest nonblocking teardown available to the adapter.
The caller retains items it already received, which is the portable
partial-result-on-cancellation contract.

The driver owns the absolute observation cutoff. Before accepting a provider completion it
samples the same injected clock used for request budgets. Equality is expired. When the observation cutoff
wins, the driver stops yielding new terminal results, tears down or abandons unresolved work, and
emits an explicit cutoff event. A response that was provider-ready but not observable before a
blocking provider primitive returned remains unresolved; capability rows make that limitation
explicit. Core reports normal completion only at driver EOF after every input index emits exactly once. A
premature driver EOF and duplicate or out-of-range indices are invariant failures returned as
`EdgeError::Internal`; they never become `Cutoff`. An adapter that detects its own invariant
failure emits `OutboundBatchDriverEvent::Failed` carrying that exact `EdgeError` rather than ending
its driver or fabricating cutoff termination. Incremental `next()` callers receive the error directly.

On the concurrent Axum, Cloudflare, and Spin drivers, each child samples its terminal instant
synchronously when that child is observed ready. The terminal samples follow poll-observation order in the shared monotonic clock domain. Once one observation is at or past
the observation cutoff, a later-observed child cannot have an earlier on-time terminal sample unless the
injected clock violates its monotonic contract; backwards samples already fail closed as internal
slot outcomes. The drivers therefore emit `Cutoff` immediately rather than polling or grouping
siblings after expiry. Fastly stores provider-selected completions across blocking host operations
and retains its separately documented BestEffort completion-order limitation.

`HttpClient::send_all_until` is the simple ordered view. It constructs the batch and calls
`collect()`. A successful `OutboundBatchResults.slots` always has the input length. Preflight and
other terminal failures are `Some`; only work unresolved when the observation cutoff won is `None`, and
only when `termination == Cutoff`. `Completed` guarantees no missing slots. If the driver fails,
`OutboundBatchFailure.slots` has the same input length and preserves every result collected before
the failure; unresolved positions remain `None`, but that absence is distinguished from cutoff by
the `Err` result and precise `error` field. There is no second adapter collector and no
compatibility `send_all` method.

| Adapter | `start_batch_until` mechanism | Completion/cancellation quality |
| --- | --- | --- |
| Axum | `FuturesUnordered` of complete reqwest exchanges raced with the absolute observation cutoff | completion order and future-drop cancellation are Native |
| Cloudflare | completion set of complete Fetch exchanges, each retaining its `AbortController` | completion order is Native; host cancellation remains BestEffort pending deployed proof |
| Spin | completion set of owned WASI HTTP exchanges raced with the observation-cutoff timer | completion order is Native; host teardown remains BestEffort |
| Fastly | sequential `send_async` dispatch followed by indexed pending-handle selection | completion ordering, observation-cutoff handling, and teardown remain BestEffort |

**Why the adapter owns the batch.** Fastly's pending requests are not ordinary guest-reactor
futures, and its wait/select calls can block inside the host. Application code therefore cannot
construct one portable `FuturesUnordered` over four providers. The opaque batch driver keeps
pending handles, timer mechanics, abort guards, and provider-specific correlation out of the
application contract.

**Fastly limitations.** Dynamic backend registration can delay later dispatch. A buffered upload
may continue after `send_async` returns without a finite teardown bound. Pending-handle selection
can identify which request became ready, but draining a selected buffered response body remains a
blocking operation and can delay observation of another ready response. These limitations are
reported by `outbound-batch-completion-order`, `outbound-batch-cancellation`, and
`outbound-batch-slot-isolation`; none is hidden by relabeling serial guest work as parallel.

**Memory and partial failure.** Retained payload accounting remains the sum of bounded buffered
request and response bodies plus the documented in-flight chunk and provider exclusions. One
slot's validation, transport, timeout, HTTP status, or resource-limit outcome does not mutate any
other slot. `elapsed` is sampled when that slot becomes terminal, including preflight failures;
neither collection time nor cancellation time is copied into completed slots.

### 3.3 Portable deadline

#### 3.3.1 `Deadline` — portable value type, in core

```rust
// crates/edgezero-core/src/time.rs (new module)

/// Portable monotonic clock instant used by every public EdgeZero timing API. Downstream
/// crates do not need a direct `web-time` dependency to name or construct this value.
pub type MonotonicInstant = web_time::Instant;

/// Cloneable clock source shared by one application, its admitted requests, and the
/// standard outbound clients installed by adapters.
#[derive(Clone)]
pub struct MonotonicClock { /* Arc<dyn Fn() -> MonotonicInstant + Send + Sync> */ }

impl MonotonicClock {
    pub fn new<Now>(now: Now) -> Self
    where Now: Fn() -> MonotonicInstant + Send + Sync + 'static;
    pub fn deadline_after(&self, duration: Duration) -> Deadline;
    pub fn now(&self) -> MonotonicInstant;
}

impl Default for MonotonicClock { /* web_time-backed production source */ }

/// An absolute monotonic instant after which work should stop. A pure value type
/// — arithmetic over `MonotonicInstant`, identical on every target, with no
/// runtime dependency. `time.rs` contains `Deadline`, `DispatchBudget`,
/// `dispatch_budget`, and the public timing constants; the deliberate
/// constraint is that core carries **no runtime / timer / platform
/// dependency** — none of those types reaches outside the value-level
/// arithmetic and the trait surface adapters implement.
#[derive(Clone, Copy, Debug)]
pub struct Deadline(MonotonicInstant);

impl Deadline {
 /// `now + min(d, DEADLINE_FAR_FUTURE)`, where `DEADLINE_FAR_FUTURE` is a
 /// **defined constant** clamp (7 days, see below). Bounded far-future clamping,
 /// not "saturate to whatever MonotonicInstant::MAX happens to be" — `std::time::Instant`
 /// has no `MAX` and platform overflow behaviour differs. The clamp is
 /// finite and well above any realistic fan-out batch/proxy budget, so this never
 /// truncates a legitimate caller and never panics. Adapter boundaries must
 /// not crash the host. The internal `now + min(d, DEADLINE_FAR_FUTURE)` addition
 /// itself uses the same saturating `now.checked_add(clamped).unwrap_or(now)` form
 /// as `dispatch_budget`, so even the defensive case where the clamped add
 /// would overflow the underlying `Instant` yields an already-expired deadline
 /// (fails closed) rather than panicking.
    pub fn after(duration: Duration) -> Self;
    pub fn at_instant(instant: MonotonicInstant) -> Self;  // construct from absolute instant
    pub fn instant(&self) -> MonotonicInstant;    // accessor for the absolute instant
    pub fn is_expired(&self) -> bool;
    pub fn is_expired_at(&self, now: MonotonicInstant) -> bool;
    pub fn remaining(&self) -> Option<Duration>;   // None once passed
    pub fn remaining_at(&self, now: MonotonicInstant) -> Option<Duration>;
}

/// Hard upper bound on any caller-supplied duration. The clamp exists so
/// `Deadline::after` and `dispatch_budget` cannot panic on a pathological
/// `Duration::MAX` input. Set to **7 days** rather than something larger so the
/// ceiling fits inside every supported platform's per-request timeout range — in
/// particular Fastly's backend timeouts are `u32` milliseconds (≈ 49.7 days max
/// per Fastly 0.13.1), so the EdgeZero clamp must stay well below that. 7 days
/// is still orders of magnitude above any realistic outbound budget; nobody hits
/// it legitimately.
pub const DEADLINE_FAR_FUTURE: Duration = Duration::from_hours(168); // 7 days; from_hours, not from_secs(7*24*60*60), which trips clippy::duration_suboptimal_units
```

Every standard adapter entry clones the exact `App::monotonic_clock()` used to capture
ingress timing into the outbound client inserted in request extensions. Axum exposes
`try_with_time(OutboundTime)`; Cloudflare, Fastly, and Spin expose `with_time(OutboundTime)`.
These replace the clock-only constructors without compatibility aliases. A supplied pair must
provide wakeups in the same monotonic domain; advancing a fake clock alone is not a wakeup.
Default low-level constructors pair `MonotonicClock::default()` with the runtime timer.
They are not app-clock propagation paths. Cloudflare and Spin's former unit-struct literal
construction is intentionally removed by this hard cut; low-level callers migrate to
`CloudflareOutboundClient::new()` / `SpinOutboundClient::new()` or `Default` so every client
has an explicit clock source.

Once `send` or `start_batch_until` begins, every EdgeZero-owned outbound observation uses that stored
clock: method-entry and terminal slot samples, dispatch budget selection, preparation and
provider error precedence, pre/post-ready checks, and streamed upload/response checks. A
deferred body stream owns a clock clone; it never falls back to process-global time after
`send` returns. Each returned `OutboundResponse` also owns that clock clone, so
`into_bytes_bounded_until` and `json_bounded_until` remain in the same time domain after adapter
return. All EdgeZero-owned asynchronous deadline races use the supplied `OutboundTime` timer,
polled before source I/O. Default timer setup failures are internal errors, not timeouts;
supplied timer errors propagate unchanged. Workers use
checked host scheduling/cancellation, and Fastly registers timers with its existing progress
multiplexer, including timer-only waits; no per-slot blocking sleep is introduced. Native
reqwest total timeouts are disabled so they cannot override the supplied pair. Provider-side
phase timers and non-preemptible host calls retain their documented limitations. Later remaining-budget reads use
`min(budget.deadline.remaining_at(clock.now()), budget.duration)`, so a backwards injected
clock cannot enlarge the budget selected at method entry. Checked elapsed subtraction maps a
backwards terminal sample to the existing zero-elapsed internal invariant outcome.

#### 3.3.2 Mapping an external batch observation deadline to EdgeZero deadlines

| External concept | EdgeZero mechanism |
| --- | --- |
| External batch deadline (whole fan-out) | Compute one absolute observation cutoff at handler entry with `RequestContext::monotonic_clock().deadline_after(duration)` and pass it once to `start_batch_until(reqs, observation_cutoff)`. Do not use process-global `Deadline::after` with an injected app clock, and do not copy the observation cutoff into each request. |
| Optional request-specific absolute deadline | `OutboundRequest::deadline(request_deadline)` |
| Per-target request timeout | `OutboundRequest::timeout(per_target)` |
| Effective per-request budget | minimum of request timeout, request deadline, observation cutoff, and the default safety budget where applicable |

**Effective budget rule (`dispatch_budget(req)`).** Returns a `DispatchBudget` struct
carrying **both** the duration to feed to platform SDK timeouts AND the absolute
`Deadline` to use for cooperative body-phase `is_expired()` checks. The implementation
computes a single set of candidate **absolute** deadlines from one monotonic `now`
snapshot and takes the minimum — so the effective deadline can never extend an
original `req.deadline`, and "no deadline" never gets conflated with "expired
deadline" via an `Option<Duration>` round-trip.

```rust
pub struct DispatchBudget {
    pub cause: BudgetSource,    // WHICH input set the effective deadline (for attribution)
    pub deadline: Deadline,    // effective absolute deadline
    pub duration: Duration,    // SDK timeout setting
}

/// Records which configured input selected the effective deadline. The
/// per-call timeout, request deadline, and observation cutoff are separate inputs (§3.3.2 table);
/// the effective deadline is the tightest candidate, and `cause`
/// remembers which one won. This is provenance, not the physical timer phase and not
/// proof that the named deadline itself expired.
// ONE definition, shared by `DispatchBudget` (here) and `EdgeError::GatewayTimeout`
// (§3.4.3). **Defined in `error.rs` (Phase 1a Task 1)** — NOT the `time` module — because
// `error.rs` (Task 1, committed/built first) NAMES it in `GatewayTimeout`, so it must
// exist in Task 1's deliverable or the Task-1 commit fails to build. `time.rs` (Task 2)
// and `dispatch_budget` (Phase 1b) `use crate::error::BudgetSource;`.
// DERIVES + ORDER are COMPILE-VERIFIED (a throwaway crate under `arbitrary_source_item_ordering`):
//   - `Debug` — `EdgeError` derives `Debug` and contains `cause`.
//   - `Clone`, `Copy` — budget/error carriers pass provenance by value.
//   - `PartialEq, Eq` — the Phase 1a contract tests assert `cause == Unspecified` etc.
//   - Variants are **alphabetical** — the denied `clippy::arbitrary_source_item_ordering`
//     rejects any other order (verified: the earlier `PerCallTimeout`-first order errored).
/// Which budget INPUT produced the effective deadline (the tightest bound) — the budget
/// SOURCE, NOT the physical phase-timer that fired. On Fastly the per-phase timers
/// (connect/first-byte/between-bytes) are sub-divisions of the budget; when one fires the
/// timeout is still attributed to this source (documented `BestEffort` — §3.5.2 footnote 5),
/// so `RequestDeadline` or `BatchCutoff` may be reported for a connect-phase-slice expiry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// `#[non_exhaustive]`: a future phase/reason variant must stay non-breaking (public enum).
#[non_exhaustive]
pub enum BudgetSource {
    /// The `start_batch_until` observation cutoff was the tighter bound.
    BatchCutoff,
    /// Neither timeout nor deadline was set — `DEFAULT_NO_DEADLINE_BUDGET` (30 s) applies.
    Default,
    /// The per-call `OutboundRequest::timeout` was the tighter bound.
    PerCallTimeout,
    /// The request's own absolute `OutboundRequest::deadline` was the tighter bound.
    RequestDeadline,
    /// A timeout with no proven dispatch-budget source: either raised outside a dispatch
    /// budget (for example `json_bounded_until`) or reported early by a provider timer
    /// that the adapter cannot attribute. The default a bare `gateway_timeout(msg)` carries.
    Unspecified,
}

/// `now` is passed in (not snapshotted internally) so one batch can use
/// **one** `now` snapshot across every slot. Without that, sequential per-slot
/// stored-clock calls produce slightly different `duration` values for the same
/// shared `Deadline`, which on Fastly would produce different `budget_ms` values
/// and therefore different dynamic-backend identities for the same host under one
/// batch deadline. `send` (single request) passes its outbound client's first
/// `clock.now()` sample.
// PRIVACY + NAME-COLLISION CONTRACT (both verified by compiling a skeleton).
// `time.rs` is a sibling module of `outbound.rs` and cannot read `OutboundRequest`'s
// private fields directly — earlier pseudocode did, which does not compile.
// **Crucially, the accessors CANNOT be named `timeout` / `deadline` /
// `max_response_bytes`**: those names are already taken by the PUBLIC BUILDER SETTERS
// ( — `pub fn timeout(self, duration: Duration) -> Self`, etc.). Rust does not overload
// inherent methods, so a same-named getter on the same type is a hard `E0592`
// duplicate-definition error. The inputs are therefore exposed through **one**
// crate-visible accessor returning a struct — no name clash with any setter:
//
// pub(crate) struct BudgetInputs {
// pub timeout: Option<Duration>,
// pub deadline: Option<Deadline>,
// }
// impl OutboundRequest {
// pub(crate) fn budget_inputs(&self) -> BudgetInputs;
// }
//
// (`pub(crate)` — an internal contract between `outbound.rs` and `time.rs`, not app
// surface. Colocating `dispatch_budget` inside `outbound.rs` is rejected: `time.rs`
// must stay independently unit-testable and free of platform-shaped code.) The
// pseudocode below reads `let inputs = req.budget_inputs;` then `inputs.timeout` /
// `inputs.deadline` — **never** `req.timeout` (field) or `req.timeout` (setter).
// Lint contract (workspace denies `clippy::restriction`): public items need
// `#[inline]` (`missing_inline_in_public_items`); no single-char idents
// (`min_ident_chars`) — hence `duration`/`candidate`, never `d`; no bare arithmetic
// (`arithmetic_side_effects`) — hence `checked_add`; no `expect`/`unwrap`
// (`expect_used`/`unwrap_used`); items alphabetical (`arbitrary_source_item_ordering`).
#[inline]
pub fn dispatch_budget(
    req: &OutboundRequest,
    now: MonotonicInstant,
    observation_cutoff: Option<Deadline>,
) -> Result<DispatchBudget, EdgeError> {
    let inputs = req.budget_inputs();   // single crate-visible accessor (see contract above)

 // (1) Candidate absolute deadlines. Build candidates directly from the single `now`
 // snapshot; do NOT round-trip through `Deadline::remaining()`. An expired caller
 // deadline remains a real (past) candidate, while absence remains no candidate, so
 // "no deadline" and "expired deadline" cannot collapse into the same `None`.
 // Use checked_add throughout — a caller-
 // supplied Duration::MAX must not panic the adapter. The same clamp as
 // Deadline::after: cap the duration at DEADLINE_FAR_FUTURE
 // *before* the add, so the addition itself never overflows in practice
 // (now + 7 days is well within Instant range). checked_add on the
 // clamped value is belt-and-suspenders.
    let saturating = |duration: Duration| -> Deadline {
        let clamped = duration.min(DEADLINE_FAR_FUTURE);
        let inst = now.checked_add(clamped).unwrap_or(now);   // last-resort: now (immediate)
        Deadline::at_instant(inst)
    };
    let from_timeout      = inputs.timeout.map(&saturating);
 // `Deadline::at_instant` is public, so a caller could construct a
 // Deadline well past DEADLINE_FAR_FUTURE and bypass Deadline::after's clamp.
 // Re-clamp `from_caller` here: the caller's deadline is never honoured beyond
 // `now + DEADLINE_FAR_FUTURE`. This only tightens; a caller's deadline closer
 // than that is unaffected.
    let from_caller       = inputs.deadline.map(|deadline| {
        let far = now.checked_add(DEADLINE_FAR_FUTURE).unwrap_or(now);
        Deadline::at_instant(deadline.instant().min(far))
    });
    let from_observation_cutoff = observation_cutoff.map(|deadline| {
        let far = now.checked_add(DEADLINE_FAR_FUTURE).unwrap_or(now);
        Deadline::at_instant(deadline.instant().min(far))
    });
    let from_default_only =
        (inputs.timeout.is_none() && inputs.deadline.is_none())
            .then(|| saturating(DEFAULT_NO_DEADLINE_BUDGET));

 // (2) Effective deadline = min of the candidates (always at least one).
 // NOTE: no `.expect(..)` — `clippy::expect_used` is DENIED in production code
 // (the workspace denies the whole `restriction` group; the test exemption in
 // clippy.toml does not apply here). The "unreachable by construction" case
 // becomes an explicit invariant error instead of a panic, which is also the
 // rule that adapter/core boundaries never crash the host.
 // Tag each candidate with the BudgetSource it represents, pick the tightest, and
 // CARRY the cause. On an exact-instant tie the iteration order wins. The batch observation
 // cutoff is first so equality leaves the slot unresolved. Among request-owned
 // constraints, a per-call timeout precedes the absolute request deadline.
    let (cause, deadline) = [
        from_observation_cutoff.map(|deadline| (BudgetSource::BatchCutoff, deadline)),
        from_timeout.map(|deadline| (BudgetSource::PerCallTimeout, deadline)),
        from_caller.map(|deadline| (BudgetSource::RequestDeadline, deadline)),
        from_default_only.map(|deadline| (BudgetSource::Default, deadline)),
    ]
        .into_iter()
        .flatten()
        .min_by_key(|(_, deadline)| deadline.instant())
        .ok_or_else(|| {
            EdgeError::internal(anyhow::anyhow!(
                "dispatch_budget: no deadline candidate — invariant violated (adapter bug)"
            ))
        })?;

 // (3) Duration is derived from the chosen deadline and the same now snapshot
 // — never `Deadline::after(duration)`, which would re-anchor to a *later*
 // now and could extend the absolute deadline past the caller's intent.
    let duration = deadline.instant().saturating_duration_since(now);
    if duration.is_zero() {
        // `cause` was just computed above — attribute the zero-budget timeout to it.
        return Err(EdgeError::gateway_timeout_caused("effective budget is zero", cause));
    }

    Ok(DispatchBudget { duration, deadline, cause })
}
```

**Timeout provenance — the outcome carries the selected budget input, not the timer phase.**
Because `DispatchBudget` records `cause`, every timeout an adapter (or the pre-dispatch
check) raises carries the effective `budget.cause`. `BudgetSource::RequestDeadline` means
the request-carried absolute deadline was tightest; `BatchCutoff` means the observation cutoff
was tightest. Neither alone proves that its absolute instant has elapsed: Fastly may fire a rigid connect/first-byte phase timer
while that absolute deadline is still live (§4.3). It is not a retry classification,
physical timeout phase, or batch-abandonment signal. A timeout says only that EdgeZero
stopped waiting, while the origin may already have committed the effect. The provenance is
carried as a typed field on the error:
`EdgeError::GatewayTimeout { message, cause: BudgetSource }` (§3.4.3) — NOT a message string
to be parsed. A slot that times out is raised via `gateway_timeout_caused(msg,
budget.cause)`; a timeout outside a budget context uses `gateway_timeout(msg)`, whose cause
is `Unspecified`. `dispatch_budget` selects provenance before its zero-duration return, so
an already-expired request deadline is `RequestDeadline` unless a per-call zero timeout has
the same absolute instant; the documented equality rule then selects `PerCallTimeout`.
The zero-effective-budget timeout carries that selected cause.
`BudgetSource::BatchCutoff` attribution alone never emits `OutboundBatchDriverEvent::Cutoff`;
`OutboundBatchDriverEvent::Cutoff` may be emitted only when an observation from the batch's
monotonic clock shows that the absolute observation cutoff has expired; equality is expired.
An earlier Fastly phase timeout remains that slot's terminal `GatewayTimeout` item and does not
discard siblings.

**This is NORMATIVE for EVERY adapter, not just Fastly.** Every EdgeZero-owned budget timer
that expires — the `reqwest` timeout on **Axum**, the `worker::Delay` expiry on
**Cloudflare**, the raced wasi-timer on **Spin**, Fastly's explicitly configured
connect/response phase timers, and the **streamed-response wrapper's** `gateway_timeout`
chunk on all four — MUST use `gateway_timeout_caused(msg, budget.cause)`, NOT bare
`gateway_timeout`. A provider timeout not configured from the selected budget is different:
the pure classifier receives the absolute deadline and observation instant. At/after that
deadline, deadline precedence attributes the result to `budget.cause`; before it, an
independent provider timeout uses `gateway_timeout(msg)` and `BudgetSource::Unspecified`.
Spin applies that early rule to all five WASI timeout variants because the binding cannot
prove which accepted option caused a result. Fastly applies it to `DnsTimeout`, while its
configured `ConnectionTimeout` and `HttpResponseTimeout` phase timers remain attributed.
The deadline-aware stream wrapper is constructed with `budget.cause` so its past-deadline
chunk carries it. **§5.4 asserts the attributed cause
through ACTUAL adapter results** (not just the core helper): for each of Axum/CF/Spin, a
`.timeout(short).deadline(long)` expiry yields a `PerCallTimeout`-attributed harvested error
and the mirror yields `RequestDeadline`; a no-deadline default yields `Default`. §5.4 pins a Tier 1 test:
`.timeout(short).deadline(long)` that expires yields a `PerCallTimeout`-attributed error,
and `.timeout(long).deadline(short)` yields a `RequestDeadline`-attributed one — the two are
distinguishable from the harvested result alone.

Behaviour table (the implementation gives these directly; listed here for clarity):

All `now + t` entries in this table are shorthand for `now + min(t,
DEADLINE_FAR_FUTURE)` (§3.3.1) — the clamp is universal, not a special case for
`Duration::MAX`.

Below, `clamped(d)` denotes `Deadline::at_instant(d.instant().min(now +
DEADLINE_FAR_FUTURE))` — the re-clamp of a caller's `req.deadline` performed by
`dispatch_budget` so a `Deadline::at_instant` constructed past the 7-day clamp
cannot escape the bound (§3.3.2 step 1). For brevity the table writes
`clamped(d)` rather than the full expression.

| `req.timeout` | `req.deadline` | `duration` | `deadline` (absolute) |
| --- | --- | --- | --- |
| `None` | `None` | `30 s` | `now + 30 s` |
| `Some(t)` | `None` | `min(t, DEADLINE_FAR_FUTURE)` | `now + min(t, DEADLINE_FAR_FUTURE)` |
| `None` | `Some(d)` | `clamped(d).instant() - now` | `clamped(d)` |
| `Some(t)` | `Some(d)` with `now + min(t, …) ≤ clamped(d).instant()` | `min(t, …)` | `now + min(t, …)` (tighter) — **cause `PerCallTimeout`; EQUALITY goes HERE** |
| `Some(t)` | `Some(d)` with `now + min(t, …) > clamped(d).instant()` | `clamped(d).instant() - now` | `clamped(d)` (strictly tighter) — cause `RequestDeadline` |
| any nonzero/absent timeout | expired (`d.instant() <= now`) | — | `Err(gateway_timeout)` with cause `RequestDeadline` |
| `Some(Duration::ZERO)` | `Some(d)` with `d.instant() == now` | — | `Err(gateway_timeout)` with cause `PerCallTimeout` (the equality tie rule) |
| any | selected duration ends up zero | — | `Err(gateway_timeout)` with the selected cause |
| `Some(Duration::MAX)` | `None` | `DEADLINE_FAR_FUTURE` (7 d) | `now + DEADLINE_FAR_FUTURE` |
| `None` | `Some(d)` 100 years out via `at_instant` | `DEADLINE_FAR_FUTURE` (7 d) | `now + DEADLINE_FAR_FUTURE` |

`.timeout(50ms)` with no request deadline therefore yields `duration = 50ms` and
`deadline = now + 50ms`, **not** 30 s. The single absolute `deadline` is what Fastly's
between-chunk checks (§3.3.4) and the streamed-body wrappers in §4.1/§4.2/§4.4 use, so
per-request `timeout` is honoured across the entire exchange — including the streamed
body phase — whether or not a request deadline was provided. A batch driver also supplies its
observation cutoff to `dispatch_budget`. When `BatchCutoff` wins and expires, the driver ends with
that slot unresolved rather than manufacturing a per-slot timeout item. A tighter request
timeout or request deadline still produces its ordinary terminal timeout before the observation cutoff.

"No deadline configured" therefore differs from "deadline configured and expired" —
the former is bounded by the synthetic 30 s ceiling; the latter is a hard fail at
dispatch with `gateway_timeout`.

The same rule governs the dispatch+headers phase in `Streamed` mode. The body phase is
**also** governed by `dispatch_budget(req).deadline` (see §3.3.3) — the spec
deliberately does
not split the deadline into "before headers" and "after headers" pieces.

#### 3.3.3 What the deadline covers

The deadline on `OutboundRequest` covers the **entire upstream exchange** in both modes:
request preparation/upload, dispatch, response headers, and the upstream response-body
read/completion protocol. It ends when the core `OutboundResponse` has been fully buffered
or its Streamed body reaches validated native EOF. It does **not** include the later write of
a resulting core `Response` to the downstream client. That response-egress lifetime needs
its own absolute write deadline, abort semantics, and exactly-once completion contract
(§1.3); an outbound deadline must never be silently reused or restarted for it. The
adapter captures one monotonic `entry_now` as the first operation inside `send`, or one
`batch_now` as the first operation inside `start_batch_until`, **before** request normalization,
batch preflight, platform builder construction, or any other preparation. Validation still
runs before `dispatch_budget` so the portable bad-request precedence is unchanged, but every
valid request computes its budget from that entry snapshot and the optional observation cutoff. No
adapter re-anchors after preflight. Clock-seam tests advance time during preparation and prove it
consumes the same absolute budget; `start_batch_until` additionally proves every valid slot shares
exactly one snapshot.
The upstream mechanism differs:

- **`Buffered` (default):** the adapter buffers the body *inside* the deadline-bounded
  region, so a slow body counts against the budget. `Ok(resp)` from `send`, or a yielded
  successful batch item, means the full exchange completed within the applicable deadline.
- **`Streamed`:** `Ok(resp)` is returned once headers arrive — earliest possible
  delivery — but the **body stream returned in `resp` is adapter-wrapped to honour
  `dispatch_budget(req).deadline`.** That deadline is the *effective* one computed by
  the budget rule (§3.3.2), which is non-`None` even for timeout-only and no-deadline
  requests — adapters wrap the body stream in every case, not only when
  `req.deadline.is_some()`. Axum and Cloudflare provide timer-backed cancellation,
  though Cloudflare remains `BestEffort` until deployed host-observed evidence establishes
  a finite cancellation bound;
  Spin races a monotonic timer but has only cooperative Component Model teardown
  (BestEffort, footnote 8); Fastly checks cooperatively between host reads. Every
  adapter surfaces deadline expiry as a typed `gateway_timeout`; the capability
  matrix states where host work can outlive that result.

What this means in practice:

- `OutboundResponse::into_bytes_bounded(max)` on a streamed body already honours the
  effective-budget deadline through the wrapped stream — body chunks past the
  deadline yield `gateway_timeout`.
- `OutboundResponse::into_bytes_bounded_until(max, deadline)` is for tightening the
  bound below the effective-budget deadline (e.g. an inner budget for body-only) —
  not for re-applying the same deadline, which is automatic.
- If the caller dropped the `Deadline` value but still wants the same effective
  ceiling, passing `Deadline::after(remaining_budget_from_some_source)` works; or
  just call `into_bytes_bounded` and trust the wrapped stream.

This is one upstream contract for everyone: handlers never have to remember "Streamed cuts
the deadline at headers." Adapter notes (§4.1–§4.4) implement it through validated upstream
completion.

#### 3.3.4 Per-adapter enforcement (`Buffered` mode)

| Adapter | Mechanism | Strength |
| --- | --- | --- |
| Axum | `reqwest::RequestBuilder::timeout(effective)` — reqwest applies it through response-body read | Real, whole-operation |
| Cloudflare | race the adapter-private `fetch_raw_with_signal` (+ body drain) against `worker::Delay::from(effective)`; final fetch options carry manual response encoding and the abort signal (§4.2); the guard aborts on expiry | Real, whole-operation with cancellation |
| Spin | race the entire `send_one` future (send **and** body collect) against a WASI monotonic-clock timer; drop the guest future on expiry | Guest-visible 504 at the timer; host teardown is cooperative and therefore `BestEffort` (footnote 8) |
| Fastly | the current B31 aggregate policy above configures coupled, ceiling-rounded provider timers from the original timeout/duration anchor; body drain checks the unchanged absolute deadline **after every blocking read, including EOF** | `BestEffort`: timers can outlive a shorter logical deadline, and registration, request writes, head waits and body reads are not guest-preemptible. No phase-sum overshoot bound is claimed |

**Drop-cancellation guarantee, per adapter (what happens to a LOSING arm).** A fan-out
consumer under deadline pressure needs to know whether a timed-out/deadline-lost send is
actually *aborted* or merely *stopped-being-waited-on* — "harvest returns" ≠ "the pending
request is cancelled." The guarantee:

| Adapter | On deadline/timeout, the in-flight send is… | Origin observes cancel? |
| --- | --- | --- |
| **Axum** | the request/body future and EdgeZero source are dropped; Reqwest/Hyper performs protocol-specific transport cleanup | HTTP/1 may close the connection; HTTP/2 resets the stream while retaining the pooled connection. No generic connection-drop or bounded origin-observation claim |
| **Cloudflare** | **cancelled** — `controller.abort()` (NOT a bare future-drop, which would leave the subrequest running) | Yes (§5.3 blocking test) |
| **Spin** | guest future is dropped and Component Model cancellation is requested; completion writers default to `Err` | Not guaranteed within a finite bound; host-observed tests are upgrade evidence (footnote 8) |
| **Fastly** | **No bounded origin cancellation guarantee.** Buffered batches retain adapter-private pending handles and select completed headers only after every eligible slot has been issued. Dropping the batch drops unselected handles and stops guest observation, but the SDK does not establish finite host teardown; once a selected response enters a blocking body read, guest cancellation cannot preempt that read. Single-`send` streamed uploads follow §4.3's upload protocol: source/cap failure, deadline expiry, write/flush/finish failure, and future drop can exit without waiting for a response. Dropping unfinished upload handles aborts that guest protocol but likewise does not establish a finite host-teardown bound. Host phase timers can fail a request; a **sibling slot's** deadline never cancels another slot | **No finite bound** — documented BestEffort limitation |

Axum gives a bounded guest-visible timeout and deterministic future/source drop, while its
wire cleanup remains protocol-dependent. Cloudflare gives explicit bounded abort through
`AbortController`. Spin and Fastly expose different BestEffort gaps: Spin requests
cooperative teardown without a documented host bound, while Fastly exposes no guest
cancellation primitive for a dispatched request. Axum loopback tests distinguish HTTP/1
connection closure from HTTP/2 stream reset; optional deployed HTTP/2/HTTP/3
characterization records what intervening proxies and origins observe without promoting
that observation into a portable guarantee.

**Historical pre-B31 timing derivation (superseded).** The exact-budget phase split and its
derived overshoot bounds below are not the current B31 policy. Use the override in §1 for
backend/timer behavior; unchanged body/cancellation limitations still apply.

Fastly has no guest wall-clock primitive to
preempt a chunk read in progress. At dispatch the adapter computes `let budget =
dispatch_budget(req, now, observation_cutoff)?` (§3.3.2, where `observation_cutoff` is `None` for a
single `send` and `Some(observation_cutoff)` for a batch; `now` is snapshotted inline for single `send`
and passed in as the shared `batch_now` for `start_batch_until`. `DEFAULT_NO_DEADLINE_BUDGET = 30 s`
and the synthetic absolute deadline both apply when no deadline is set, identical to
every other adapter) and derives the host timeouts via the named helper:

```rust
// Lint contract: the workspace DENIES `clippy::restriction`, so `as_conversions`
// and `arithmetic_side_effects` are hard errors — no `as` casts, no bare `+`/`-`/`/`.
// Use `Duration::as_millis` (already integer-ms), saturating/checked arithmetic, and
// `u64::try_from` instead of `as u64`.
// Returns the EXACT host-timeout ms (true ceil-to-ms) — the single source used for BOTH
// the phase split (connect/first-byte/between-bytes) AND the backend identity key, so a
// cached backend's timers always match the identity it was registered under. No
// bucketing: the cache is per-session and bounded by the fan-out size, so the raw value
// is fine and keeps the deadline bound exact.
fn fastly_timeout_ms(budget: &DispatchBudget) -> u64 {
    // True ceil-to-ms — never floor a sub-ms remainder away.
    // `as_millis` floors, so add 1 when there is a sub-ms remainder.
    let nanos = budget.duration.subsec_nanos();
    let has_remainder = !nanos.is_multiple_of(1_000_000);
    let ceil_ms = budget
        .duration
        .as_millis()
        .saturating_add(u128::from(has_remainder))
        .max(1);

    // The DEADLINE_FAR_FUTURE clamp keeps this below Fastly's 2^32 ms ceiling. Clamp
    // defensively, then convert fallibly — a bug elsewhere must not crash the host,
    // and a bare `as` cast is forbidden by the lint.
    let ceiling = u128::from(u32::MAX).saturating_sub(1);
    let clamped = ceil_ms.min(ceiling);
    u64::try_from(clamped).unwrap_or(u64::from(u32::MAX).saturating_sub(1))
}

// `dispatch_budget` always takes an explicit `now` and optional observation cutoff. Public `send`
// snapshots at method entry before preflight; `start_batch_until` snapshots once into
// `batch_now` at method entry and reuses it
// across slots so the dynamic-backend identity stays consistent for a shared
// caller Deadline.
let now = self.clock.now();                    // single `send`; batch passes batch_now
let budget = dispatch_budget(req, now, None)?;

// Fastly 0.13.1 exposes the timeout setters on BackendBuilder, NOT on Request — see
// https://docs.rs/fastly/0.13.1/fastly/backend/struct.BackendBuilder.html.
// IMPORTANT: connect_timeout and first_byte_timeout are *separate* phase timers
// per Fastly's docs — connect bounds DNS+TCP+TLS setup; first_byte bounds the gap
// from "request sent" until headers are received. Setting both to the same `t`
// would make the dispatch+headers worst case ~2*t, breaking the absolute-deadline
// bound. We therefore SPLIT the budget across the two phases (and the third,
// between-bytes, which only applies once chunks are flowing during body drain),
// keeping the sum exactly equal to total_ms:
// total_ms = ceil-to-ms(budget.duration)
// connect_ms = total_ms / 4 [floor; most connects take <100ms]
// first_byte_ms = total_ms - connect_ms [remainder; sum invariant]
// between_ms = total_ms [body-phase ceiling unchanged]
// Sub-4 ms degenerate case: both = total_ms (sum = 2*total_ms, documented).
// SSL configuration also lives on BackendBuilder: `use_ssl` defaults to false, so
// HTTPS targets MUST opt in explicitly with .enable_ssl() and configure SNI +
// certificate verification (implemented by the dynamic-backend builder in
// crates/edgezero-adapter-fastly/src/outbound.rs). HTTP targets opt out via
// .disable_ssl().
//
// Five canonicalized values come from the OutboundRequest accessors —
// adapters MUST consume these, never re-derive from `req.uri`):
// - `req.backend_target` — connection target `"host:port"` with the
// resolved port; passed as the
// BackendBuilder's `target` arg.
// (implemented by `OutboundRequest::backend_target`).
// - `req.host_authority` — authority for `.override_host(..)`
// (carries the explicit port only when
// non-default; preserves Host
// semantics).
// - `req.host_name` — canonical host only, with no port or IPv6 brackets;
// used in `BackendIdentity`.
// - `req.sni_hostname` — `Option<&str>`. `Some(host)` for DNS-name HTTPS
// targets; `None` for IP-literal HTTPS (RFC 6066
// forbids SNI for IP literals). When `None`, the
// adapter omits `.sni_hostname(..)` entirely; it
// does NOT fall back to `req.uri.host`.
// - `req.cert_host` — `Option<&str>`. `Some(host)` for any HTTPS target
// (DNS name OR IP literal — port-stripped,
// bracket-stripped); `None` for non-HTTPS schemes.
// Passed to `.check_certificate(..)` verbatim; the
// adapter does NOT bracket-trim, parse, or
// post-process.
// Phase split. The documented semantics: connect gets a *floor quarter* of the
// already-ceiled total; first_byte gets the remainder; between_bytes gets the full
// budget. Invariant we want: connect_ms + first_byte_ms == total_ms exactly, so
// the worst-case dispatch+headers wall-clock is bounded by `budget.duration`
// (modulo ms rounding). Using `total_ms / 4` (floor) keeps the sum exact; the
// earlier "ceil-to-ms of budget * 1/4" framing was a misnomer — that would have
// made the sum exceed total_ms by up to 1 ms for some inputs. For tiny budgets
// where the 1/4 share would round to 0, we degenerate to "both = total_ms" —
// the absolute-deadline bound becomes 2*total_ms but at sub-4 ms scale this is
// negligible (and the ceil-to-ms rounding already dominates).
let total_ms = fastly_timeout_ms(&budget);                 // exact ceil-to-ms of budget.duration
let (connect_ms, first_byte_ms) = if total_ms < 4 {
    (total_ms, total_ms)                                   // sum = 2*total_ms; documented
} else {
    let connect    = total_ms / 4;                         // floor — keeps sum exact
    let first_byte = total_ms - connect;                   // sum = total_ms exactly
    (connect, first_byte)
};
let between_ms = total_ms;
let mut builder = Backend::builder(&backend_name, &req.backend_target())
    .connect_timeout(Duration::from_millis(connect_ms))
    .first_byte_timeout(Duration::from_millis(first_byte_ms))
    .between_bytes_timeout(Duration::from_millis(between_ms))
    .override_host(req.host_authority());
// TLS handling — the accessors carry the canonicalized split. We do NOT
// inspect `req.uri` directly: `cert_host` returns `Some` iff the scheme is
// HTTPS (the adapter-local "is TLS?" question), and `sni_hostname` carries
// the DNS-vs-IP-literal distinction (`None` for IP literals per RFC 6066).
builder = match req.cert_host() {
    Some(cert) => {
 // HTTPS: always set .check_certificate(..). Pass req.cert_host
 // through unmodified — bracket-stripping for IPv6 is already done in
 // the accessor; we never call .trim_start_matches('[').
        let mut b = builder.enable_ssl().check_certificate(cert);
 // SNI: only when the accessor returns Some (DNS-name host).
 // For IP literals (`None`).sni_hostname is omitted entirely.
        if let Some(sni) = req.sni_hostname() {
            b = b.sni_hostname(sni);
        }
        b
    }
    None => builder.disable_ssl(),    // HTTP
};
let backend = builder.finish()?;
// Fastly's Request public API has no `with_backend`. The backend is passed as
// the argument to `send` / `send_async` / `send_async_streaming` at send time
// (each accepts `impl ToBackend`). `Backend` implements `ToBackend`.
// Buffered request body (send_all_until only — preflight rejected streams):
let pending = fastly_req.send_async(&backend)?;
// Streamed request body (single `send` only):
// let (streaming_body, pending) = fastly_req.send_async_streaming(&backend)?;
```

The dynamic-backend identity tuple (§4.3) is `scheme + ":" + host + ":" +
resolved_port + ":" + tls_mode + ":" + budget_ms`, where `tls_mode` is derived from
`req.uri().scheme_str()` and `budget_ms = ceil-to-ms(budget.duration)` — the same
`total_ms` that drives the `connect_ms / first_byte_ms / between_ms` deterministic
phase split above. The cached `Backend` and a freshly-requested one therefore always
carry identical timeouts AND identical SSL configuration because both are
deterministic functions of the same tuple. The implementation in
`crates/edgezero-adapter-fastly/src/outbound.rs` applies the SSL setters to every dynamic
backend. The budget is set once
before `send_async` and not mutated afterwards — the Fastly SDK does not expose
dynamic per-chunk timeout updates. During body drain the adapter checks
`budget.deadline.is_expired()` **after every blocking body read returns, including
the EOF read** (per the §3.3.4 rule — the earlier "between chunks" wording was
incomplete because a final EOF read can itself cross the deadline). Because
`dispatch_budget` always returns a concrete `Deadline` (synthetic if the request
had none), this cooperative check works uniformly whether or not the caller
supplied a deadline.
`connect-timeout` and `first-byte-timeout` together bound the dispatch+headers phase
at `budget.duration` (their sum, by the §4.3 split) **when `total_ms ≥ 4`**; for
`total_ms < 4` the code degenerates to `connect = first_byte = total_ms` and the
sum is `2 * total_ms`. The absolute-deadline guarantee in the sub-4 ms branch is
therefore "≤ `total_ms + BATCH_DISPATCH_SLACK_MAX + ms_rounding` past deadline"
(strict upper bound: `BATCH_DISPATCH_SLACK_MAX + total_ms + ms_rounding`
which is `25 + (≤ 3) + (≤ 1) < 29` ms), not the common-case "≤ 26 ms" — see
the two explicit
branches in §4.3 "Net guarantee." Sub-4 ms outbound budgets are degenerate inputs
where ms-rounding already dominates, not a normal operating point. The documented trade-off (§4.3) is that a request
spending more than `budget/4` on the configured connect phase (TCP+TLS) fails at the
connect timer even if the remaining budget would have sufficed for headers; that
is captured by the separate `outbound-flexible-phase-budget` capability (§3.5.1).
DNS is excluded from this causal claim because the pinned SDK exposes no DNS-timeout
setter; live observations may characterize provider behavior but do not turn it into a
portable configured-timer guarantee.
During body drain (post-`wait()`), the adapter checks `budget.deadline.is_expired()`
**after every blocking body read returns, including the EOF read** (not "between
chunks" — the EOF read can itself block past the deadline and would otherwise
slip through with `Ok(resp)`). On the first expired check the slot is aborted
with `gateway_timeout`; each individual chunk-gap (including the gap before EOF)
is bounded by the host `between-bytes-timeout`. So the Buffered `Ok(resp)`
contract — "headers AND body completed within the deadline" — holds **for the response
phase**: either every read (including EOF) observed `!is_expired()`, or the slot returned
`gateway_timeout`. **The REQUEST-transmission phase is not covered by this argument** — no
Fastly timer bounds the guest-to-origin write (footnote 2), which is why Fastly's
`outbound-deadlines` is `BestEffort` rather than `Native`.

**Slot-level vs. wall-clock-observed completion.** The response-side bound above begins
only after a slot's sequential `send_async` dispatch has returned. A cold backend
registration can block before that call and prevent later dispatches. A buffered request
upload also has no finite host-write completion bound, but pinned Fastly 0.13.1
`send_async` returns as soon as sending begins and continues transmitting headers/body in
the background; that upload therefore cannot synchronously prevent the guest from issuing
later `send_async` calls. It can leave its own pending handle unresolved. For slots that have
been issued, the Fastly host runs requests independently and applies each slot's configured
response timeouts.

After dispatch, EdgeZero passes pending handles to `select_handles` in bounded groups. The
selected position and raw handle identity restore the original slot index even when the host
reorders the returned remaining handles. This removes input-order header blocking: a ready slot
in the active group can be observed while another remains pending. It does not make the whole
exchange concurrent in the guest. Once a response head is selected, EdgeZero drains that one
buffered body synchronously before selecting another handle. Therefore:

- **Per-slot headers after dispatch:** each dispatched slot's connect / first-byte /
  between-bytes timers derive from its own `budget.duration`, and the host enforces them
  independently. This does not cover a later slot that cold registration prevented from being
  dispatched, nor does it prove exact completion order across groups larger than
  `fastly_shared::MAX_PENDING_REQS`.
- **Observed completion order:** the adapter yields the slot selected by the host, paired with its
  original index. Preflight and synchronous dispatch failures are queued before selected host
  completions. Provider selection order, bounded grouping, and synchronous selected-body drain
  make `outbound-batch-completion-order` `BestEffort` on Fastly rather than `Native`.
- **Buffered body drain is serialized by selection, not input order.** While one selected body is
  draining, other completed headers cannot be observed by the guest. A later-observed slot can
  consequently cross its own request deadline or the observation cutoff even if its response would
  have completed within that bound when drained in isolation. A request-deadline expiry is a
  terminal attributed 504; an observation-cutoff expiry leaves that slot unresolved. Small response
  bodies reduce this serial drain term, but the contract assigns no universal threshold because
  host-call timing is deployment-specific.

There is deliberately no finite whole-batch wall-clock bound on Fastly. Dispatch may include cold
registration, request writes have no finite completion bound, `select_handles` is a blocking host
operation, and selected bodies drain one at a time. Once one selected response is actively
draining, however, the worst-case post-deadline overshoot for an individual blocking read is one
between-bytes-timeout interval, which is no greater than that slot's
`effective_at_dispatch`. The absolute check after every read, including EOF, then terminates the
slot. This active-read bound does not include time spent before selection or behind an earlier
selected body.

Apps reasoning about precise wall-clock behavior must not treat `effective_at_dispatch` as a
whole-batch bound. `outbound-batch-completion-order` exposes the observation-order limitation;
`outbound-batch-slot-isolation` exposes the fact that sequential dispatch and selected-body drain
can change a sibling's observed result; and `outbound-batch-cancellation` exposes the lack of a
finite host teardown proof. Requiring any of those capabilities produces a hard build failure on
Fastly. The warm single-slot body-read mechanism has a documented cooperative bound, while the
static `outbound-deadlines` cell remains `BestEffort` because cold registration and request-write
paths retain unbounded gaps.

#### 3.3.5 No general-purpose timeout combinator (deliberate)

An earlier draft put a `timeout(deadline, future)` combinator for *arbitrary* futures in
`edgezero-core`. That is **removed**: a real timer future needs a platform runtime
(`tokio` / `worker` / `spin-sdk`), which core may not depend on (§1.3). Core therefore
ships only the `Deadline` value type; outbound-deadline enforcement lives entirely inside
adapters (§3.3.4). A general arbitrary-future timeout would require an adapter-injected
`Timer` trait and a dedicated capability; it is **out of scope** here because the fan-out pattern's
timing needs are fully met by the outbound path. Noted as possible future work.

### 3.4 Bounded buffering & error mapping

#### 3.4.1 Outbound responses

**Adapter-visible upstream header limits happen first; normalization and no-content handling follow,
before body decode or body-cap logic.** §3.4.5 measures response headers at the earliest
adapter-visible boundary, before normalization can remove fields. After those limits
pass, `normalize_response_headers` captures pre-filter Content-Type evidence and strips
hop-by-hop fields and `connection` nominations (§3.1.4). Its returned
`ResponseHeadNormalization::body_disposition` determines the following handling; its
`content_type_provenance` is retained separately, with Cloudflare always using `Unknown`.
A response that is bodyless by HTTP framing — the response to a
**`HEAD`** request, or any **`1xx`**, **`204`**, or **`304`** status — carries no payload even
though HEAD/304 MAY legitimately carry `Content-Encoding` and a *representation*
`Content-Length` (e.g. a `HEAD` echoing what a `GET` would return; a `304` echoing the cached
representation's metadata). For these:
- **Do NOT attempt to decode.** There are no body bytes; feeding EOF to a compressed decoder
  would error and produce a **false `bad_gateway` (502)**. Skip the decoder entirely.
- **Framing headers are status-dependent (RFC 9110 §8.6 / RFC 9112 §6.2).** For a
  **`HEAD` response and `304`**, `content-encoding` and a *representation* `content-length`
  are legitimate metadata the client needs (a `304` or `HEAD` with them stripped breaks
  cache validation). Validate every visible `content-length` as one consistent `u64` first:
  malformed values, comma lists, conflicting duplicates, and values above `u64::MAX` are protocol
  502 before any body poll; valid values, including values above 4 GiB, are preserved unchanged.
  For **`1xx` and `204`**,
  `content-length` is prohibited and is removed. This framing normalization is centralized
  in the same response helper as hop-by-hop stripping so every adapter applies it
  identically.
- The adapter settles or drops the platform body handle according to that runtime's
  protocol and constructs an empty core body. It never feeds a framing-bodyless response
  to the content decoder.

**`205 Reset Content` is a separate semantic-suppression case.** RFC 9110 forbids a server
from generating content in a 205 response, but HTTP/1.1 message framing does not grant 205
the same automatic no-body precedence as HEAD/1xx/204/304. An illegal framed body therefore
cannot simply be replaced with `Body::Once(empty)` while leaving the native body unread:
that would risk connection reuse on unread bytes and, on Spin, falsely complete the
`consume_body` caller-result protocol. For 205, the adapter skips content decoding and awaits
at most one native body read under the effective deadline. An explicit EOF writes/observes
clean completion; any observed non-empty body bytes cause the adapter to abort/drop the
remaining native body and mark the platform completion protocol as failed. The
downstream/core result is still a 205 with an empty body, and `content-length` is normalized
to `0`. A native read failure before that disposition is `bad_gateway` reason `Transport`;
invalid completion/framing is reason `Protocol`; deadline expiry is the attributed
`gateway_timeout`. `ResetContent { declared_body: true }` permits
immediate abort without a read.

This contract applies to **guest-visible read results**, not HTTP frame boundaries.
Fastly's `std::io::Read` returns `Ok(0)` for EOF when given a non-empty buffer and cannot
expose an empty wire data frame. Stream APIs can instead yield an empty item before EOF:
that item is not proof of completion, so the adapter conservatively aborts/drops the
remaining body and marks completion failed, still returning an empty 205. It need not
classify the empty item as illegal HTTP content. The one-read limit avoids an unbounded
discard of empty items; tests exercise each SDK's observable EOF/empty-item distinction
without asserting that every adapter can inspect wire frames. On Cloudflare every early
abort disposition calls the subrequest's `AbortController::abort()` (§4.2).

Cloudflare has one narrower observable boundary: workerd can expose `Response.body == null`
for 205 after suppressing content itself. After adapter-visible upstream header checks, a positive
`Content-Length` still selects `declared_body` and aborts the subrequest. With absent/zero
length and a null body, the adapter treats the host-suppressed body as clean empty 205 and
does not call `stream()` or invent a read. It cannot prove whether illegal bytes existed
before workerd suppressed them, so Tier 3 characterizes this behavior and no test claims raw
framing visibility. A non-null body uses the ordinary one-read protocol above.

The bodyless determination is **method- and status-aware**. Every adapter passes the
originating request method into `OutboundResponse::new`; `OutboundResponse` retains it until
`into_parts`/`into_response`, so a downstream conversion cannot lose HEAD semantics. The
adapter performs the authoritative disposition before constructing the response; final
conversion only rechecks the already-normalized metadata defensively. §5.4 pins tests for
`HEAD 200` (with `Content-Encoding:
gzip` + representation `Content-Length`, no body → passes through, headers preserved, no
502), `1xx`, `204`, clean 205, illegal-body 205, and `304`. Only AFTER this handling do the
decode/cap rules below apply to payload-bearing responses.

In `Buffered` mode, `max_response_bytes` (default `DEFAULT_MAX_RESPONSE_BYTES = 1 MiB`)
caps the final collected `Body::Once` for every coding disposition. The independent
`max_decoded_response_bytes` cap is measured only in effective-identity or
EdgeZero-decoded gzip/deflate/Brotli output. Every adapter **must enforce that decoded cap
incrementally** and abort as soon as output exceeds it; this closes the decompression-bomb
gap while allowing a caller to set a larger final buffer for an intentionally retained raw
passthrough body. Decoded over-cap →
`Err(EdgeError::response_too_large_with_reason("response body exceeded N bytes",
ResponseLimitReason::DecodedBody))` (the distinct kind, 502 — §3.4.3; NOT
`bad_gateway`, so a consumer classifies it apart from transport). Final collection
over-cap uses `ResponseLimitReason::BufferedBody` instead.

**Early `Content-Length` rejection is sound ONLY for effective identity (no
`content-encoding`, or exactly one bare `identity` value) responses.** In that case the wire
`Content-Length` *is* the decompressed
size, so a `u64` `Content-Length` above the `u64` cap can be rejected **before buffering**
(cheap, correct). When the response **is** compressed, the wire `Content-Length` is the
*compressed* size, which bounds the decompressed size in NEITHER direction — gzip
typically expands, but incompressible input can make the compressed representation
*larger* than its decoded output — so an early reject on the wire `Content-Length` could
wrongly reject a body whose decompressed size is under the cap. For compressed responses
the decoded cap is therefore enforced **only** incrementally during decompression (above);
the decoded early-reject shortcut is skipped. It is also skipped for unknown/stacked
`Passthrough`, whose bytes may remain encoded. A configured encoded-byte cap is independent
and may reject the same wire `Content-Length` before reading (§3.4.5). (This corrects an
earlier note that implied every wire `Content-Length` over the decoded cap is rejected up
front.)

**Pre-append check is mandatory.** Outbound bounded drains
(`OutboundResponse::into_bytes_bounded` / `_until` and adapter buffered-response drains)
MUST check the running total against `max` **before** extending the buffer. The comparison
is done in the outbound cap's `u64` type (§3.1.3): convert `usize` lengths with
`u64::try_from`, use checked addition, compare, then extend. A single oversized chunk on a
small cap would otherwise allocate past the limit before erroring. The persistent collected
buffer therefore never exceeds `max`; inbound bounded-drain semantics are owned by the
[inbound body design](2026-08-22-inbound-body-design.md).

Worst-case **transient** resident memory during a drain is `max + current_chunk.len()`:
the in-flight chunk briefly co-exists with the collected buffer during the check, then
is dropped (over-cap) or appended (under-cap). **`current_chunk.len()` is
source-controlled, not bounded by this spec.** The `8–64 KiB` figure typical sources
yield (`tokio::io` 8 KiB, `hyper` 16 KiB, WASI body reads 64 KiB) is descriptive of the
adapters' incoming stream chunking, not a contract. Three concrete consequences readers
must internalise:

- **An upstream that yields one large `Bytes` exceeds the typical figure.** A peer
  returning a 4 MiB response in a single chunk produces a single 4 MiB in-flight
  `Bytes` while the over-cap check runs; if the cap is 1 MiB, the persistent buffer
  never grows past 1 MiB but resident memory transiently includes the full 4 MiB
  chunk. The check still aborts before any append, but the host did receive 4 MiB.
- **Rechunking is opt-in.** `OutboundRequest::max_chunk_bytes(NonZeroU64)` installs the
  §3.4.5 core wrapper on Streamed app-visible output. Unset requests preserve source chunk
  boundaries. Rechunking limits emitted item length; it does not prevent the adapter/host
  from allocating or yielding one large source chunk, and shared `Bytes` slices may retain
  that large backing allocation until the last slice is dropped.
- **The batch model in §3.4.4 inherits the same property.** `Σⱼ current_chunkⱼ.len()`
  for actively-draining slots is bounded by what each source yields, not by EdgeZero.
  EdgeZero cannot currently provide a hard per-batch ceiling against adversarial source
  allocation. Apps that require one must bound fan-out (N) against a documented
  provider/upstream frame or chunk ceiling; `max_chunk_bytes` alone is not that guarantee
  (§8 risk 11).

This is a per-call drain bound, **not** a whole-process memory ceiling; the batch-level
bound is `Σ persistent buffers + Σ in-flight chunks` per §3.4.4, with the same
source-controlled caveat on the in-flight term.

Decoded-output-cap responsibility per adapter:

- **Cloudflare** — first disables host response decoding in the final fetch options
  using `encodeResponseBody: "manual"` (§4.2). Only then can the shared decoder apply
  this policy and its independent decoded-output cap. Existing explicit decoding alone does
  not prevent workerd from decoding the subrequest body first.
- **Fastly, Spin** — already decompress gzip/deflate/br explicitly today; the cap obligation
  applies in-line in their decode paths.
- **Axum** — the workspace `reqwest` dependency is currently
  `default-features = false` and does not enable gzip/deflate/brotli decoding. This migration
  does **NOT** enable reqwest's `gzip`/`brotli` auto-decoding. Axum inserts
  `accept-encoding: identity` only when the normalized request does not already contain
  `accept-encoding`; a caller-supplied value is preserved and its response is processed by
  the shared decoder. reqwest's built-in decoder matches
  **exact lowercase** `content-encoding` values from a single map entry and would not
  honour the portable contract (case-insensitive `GZIP`, `identity`, unknown/**stacked**/
  repeated → passthrough untouched). Instead Axum routes the raw response body through
  the **same shared `content-encoding` inspection + decoder** the other adapters use
  (§3.4.1 policy table), enforcing the independent decoded-output cap incrementally. This is the
  only way all four adapters share one decompression contract.

**Portable `content-encoding` policy for visible values.** The action table is identical on
all four adapters for the values and field structure visible to the guest. Exact treatment
of malformed raw bytes or field lines that workerd has already joined is guaranteed only by
`outbound-header-fidelity`; Cloudflare applies the table to its post-workerd representation.
Every adapter calls the public core `classify_content_encoding(&HeaderMap)` helper and uses
its typed `ContentEncoding::{Brotli, Deflate, Gzip, Identity, Passthrough(reason)}` result. `Identity`
is distinct from `Passthrough` internally even though neither decodes: only `Identity` lets
`enforce_payload_content_length` compare the visible length with the decoded cap before the
first body poll. Unknown/stacked passthrough bytes may still be encoded, so their encoded
cap and, in Buffered mode, raw final-buffer cap are sound; the decoded cap is not.

| `content-encoding` value | Action |
| --- | --- |
| absent, or `identity` | **Identity delivery** — no codec runs and bytes are delivered as-is, but the independent decoded-output counter applies because these are already representation bytes. `identity` is treated exactly as absent. |
| a single `gzip` | **Decode** one gzip layer; strip `content-encoding` + `content-length`. |
| a single `br` | **Decode** one brotli layer; strip `content-encoding` + `content-length`. |
| a single `deflate` | **Decode** one RFC 1950 zlib-wrapped DEFLATE layer; strip `content-encoding` + `content-length`. Raw RFC 1951 streams without the zlib wrapper are malformed compressed content and fail as `Decode(Deflate)`. |
| one valid unsupported token (`zstd`, `compress`, …) | **Passthrough `Unsupported(token)`**, untouched; preserve the normalized lowercase token for application policy. |
| more than one field, or one valid coding list (`gzip, deflate`, `br, gzip`, …) | **Passthrough `Stacked`**, untouched. |
| invalid token syntax, an empty list element, a parameterized value, or non-UTF-8 bytes | **Passthrough `Malformed`**, untouched. |

- **Matching is case-insensitive** on the token (`GZIP` == `gzip`) and tolerant of
  optional ASCII space/tab surrounding whitespace. The classifier examines every value
  returned by `HeaderMap::get_all`; exactly one field is required for `identity`, `gzip`,
  `deflate`, or `br`. Two or more fields are `Passthrough(Stacked)`, even if each field
  contains the same token. A sole field containing two or more valid comma-separated tokens
  is also `Stacked`; an empty element, non-UTF-8 byte, or otherwise invalid token syntax is
  `Malformed`, never a decode attempt. One valid unknown token is lowercased and retained in
  `Unsupported(token)`.
  **`Content-Encoding` is a bare content-coding token
  (RFC 9110 §8.4.1) and carries NO `q=` weight** — quality values belong to
  `Accept-Encoding`, not `Content-Encoding`. A value bearing any parameter (`gzip;q=0.5`,
  `gzip;x=1`) is therefore **not** the bare `gzip`/`br` form: it falls through to
  **`Passthrough(Malformed)`**, never decoded. Only the three known bare single-layer forms
  decode; every other valid single token or valid stack passes through with its typed reason.
- **A repeated `content-encoding` field** (two header lines) is treated as the stacked
  case → passthrough untouched.
- Passthrough here means `max_encoded_response_bytes` still counts the raw transport body
  and Buffered `max_response_bytes` caps the raw final collection. The independent
  `max_decoded_response_bytes` counter does not run because EdgeZero produced no decoded
  representation.
- Rationale: decoding stacked/unknown encodings is unbounded surface for little value on
  edge fan-out; failing them hard (`502`) would break apps that can decode a `zstd` body
  themselves. Passthrough is deterministic and never worse than "the app got the bytes."

Whenever an adapter **does** decompress (the three known single-layer cases above), the
`OutboundResponse.headers` it returns MUST have
both `content-encoding` and `content-length` removed — the original values describe
compressed wire bytes and no longer match the app-visible body. This applies in both
`Buffered` and `Streamed` modes: callers must never see decoded bytes alongside stale
compressed metadata. Existing Cloudflare and Fastly proxy code already does this and
the contract codifies it.

**Streaming-decompressor design (Streamed mode).** Every adapter wraps the raw compressed byte
stream with a **streaming decoder** that emits decompressed chunks as they arrive,
never buffering the full body. Every standard response-egress path then preserves the wrapped
`Body::Stream` lazily. Axum and Cloudflare are `Native` for lazy passthrough; Fastly and Spin
remain `BestEffort` pending the end-to-end target evidence documented in footnotes 6 / 7. The
decoder's *only*
responsibilities are decoding bytes, stripping the two compressed-only headers, and
surfacing decoder errors. The independent `max_decoded_response_bytes` counter wraps
effective identity and known decoded output in both response modes; it is not part of the
codec implementation and never wraps passthrough. `ResponseMode::Streamed` carries no final
collection cap. The encoded-byte counter and Brotli prefix/window/decoder-state charge are
separate upstream layers (§3.4.5):

1. Pull a raw compressed chunk from the platform stream.
2. Feed it into the decoder; emit whatever decompressed output is currently available
   (zero, one, or many output chunks per input chunk).
3. Yield each decompressed chunk through the decoded-output counter. The decoder itself does
   no policy accounting. A later optional rechunker may split that item.
4. End successfully only after codec completion **and** verified native-body EOF;
   a codec end marker alone is not EOF. Apply the completion protocol below.
5. `content-encoding` and `content-length` are stripped from
   `OutboundResponse.headers` at construction time — the wrapper's output bytes are
   the new ground truth.

Every terminal error item is a resource-ownership boundary. Before a response limiter, gzip or
Brotli decoder, native-EOF validator, or framing wrapper yields `Err`, it drops its source and
decoder/native reader state. The caller need not poll the wrapper again or drop it to release the
owned upstream body; the yielded error item is already terminal and resource-free.

Cap ownership is then unambiguous:

- **Buffered mode:** the adapter drains the decompressed stream inside the
  buffered-drain helper with `max_response_bytes` (per-append-checked, §3.4.1).
  Cap fires inside the adapter.
- **Streamed mode + `into_bytes_bounded(max)` / `into_bytes_bounded_until(max,
  deadline)`:** the helper's own pre-append check enforces `max` against the
  decompressed chunks it pulls from the wrapped stream. Cap fires in the helper.
- **Streamed mode + `into_response()` passthrough (proxy-forward):** no final collection cap is
  implied on any adapter. Configured encoded/header/Brotli limits and any configured decoded cap
  still apply before the body reaches response egress. Apps that require a final byte cap do
  `into_bytes_bounded` first, then re-emit. The capability matrix records transport-boundary
  quality separately from whether EdgeZero preserves lazy production.

**Oversize is a DISTINCT outcome, not a transport error.** When a decoded/encoded/header
cap fires or a Brotli window is refused, the result is
`EdgeError::response_too_large_with_reason(.., reason)`, a distinct
variant/kind, **NOT** `bad_gateway`. The bare `response_too_large(..)` constructor uses
`ResponseLimitReason::Unspecified` for call sites with no narrower origin. It maps to HTTP
**502** on the wire, but its `kind_str()` is `response_too_large`, so a fan-out consumer can
classify policy/resource failure apart from a genuine transport `bad_gateway`; Rust callers
can additionally distinguish the exact resource without parsing the message. Byte-cap
enforcement stays **incremental**. For an identity response, a wire `Content-Length` above
the decoded cap rejects before buffering; a compressed wire length is not comparable to the
decoded cap, while the independent encoded cap may reject it (§3.4.5). Adding
`ResponseTooLarge` and `ResponseLimitReason` follows the same exhaustive-match discipline as
the Phase 1a variants (every `match` arm and test matrix updated; neither reason nor the
variant adds `Retry-After`/`field_path` to the wire). §5.4 pins resource-reason tests and
keeps transport failure distinguishable from every limit outcome.
- Request-body over-cap is `PayloadTooLarge { origin }` (413), kind `payload_too_large`.
  `RequestBodyOverflowOrigin::{Inbound, OutboundUpload}` is inspectable in Rust, not serialized.
  Every cap uses the fixed public message `request body too large`. Generated overflow responses
  suppress `Retry-After` after custom rendering and final egress preparation; this never strips
  a surviving retry header from an ordinary upstream 413 or changes config-503 retry policy.

**Pipeline order — resource and decoder work stay inside the absolute-deadline output
wrapper.** After adapter-visible upstream header limits and bodyless disposition, payload layers compose
in exactly one order:
`platform raw/completion stream → encoded-byte counter → optional Brotli prefix gate →
EdgeError/io::Error carrier bridge → gzip/deflate/br decoder + native-EOF validation → exact carrier
restoration → decoded-byte cap → optional rechunker → absolute-deadline/cancellation wrapper →
consumer`. Unknown/stacked encodings bypass only the prefix/decoder/carrier stages and decoded
cap; they still pass through raw counting, rechunking, and the deadline. The outer deadline sees
every emitted item and terminal result, while adapter-specific ready-input quotas prevent an
inner decoder poll from monopolizing the runtime. Codec completion and native-EOF validation
remain inside this pipeline, never in an unbounded drain after the deadline wrapper ends.
- Each adapter keeps whatever raw-read timer its transport provides. On Axum, Cloudflare,
  and Spin, the outer decoded-output wrapper races every `decoded.next().await` against the
  absolute deadline and re-checks the deadline after readiness, including terminal EOF and
  error. Fastly performs the same pre/post absolute-deadline checks around each blocking
  decoded read but cannot preempt that read guest-side. This covers work performed by the
  decoder after the final raw read; a converter-only check cannot cover lazy `Streamed`
  consumption. Cloudflare additionally applies §4.2's host-event yield quota to raw
  decoder input, decoded output, and terminal checks; clock reads alone cannot advance
  its production clock during ready-only processing.
- Its timeout chunk is a typed
  `EdgeError::gateway_timeout_caused(.., budget.cause)` (504). On timeout it drops the
  decoder/raw stream and invokes the adapter's available transport cancellation. Fastly has
  no guest timer, so it retains the host raw-read timeout plus cooperative pre/post checks at
  this same outer boundary.
- **Precedence at the decoded-stream boundary:** at or after the deadline, timeout wins over
  simultaneous success, EOF, raw-read failure, or decoder failure. A malformed-compression
  502 applies only when the decoder produces that error before the deadline. A caller-owned
  final collection cap outside this wrapper may legitimately win after the wrapper yielded a
  within-deadline chunk: the generic streamed helper does not retain the request deadline, so it
  cannot reclassify a cap decision merely because the clock crossed after that yield. Buffered
  adapter drains remain
  inside the adapter's whole-exchange race, and `into_bytes_bounded_until` rechecks its own
  caller-supplied deadline before returning over-cap; those two surfaces preserve
  timeout-over-cap precedence for the deadline they actually own.
- §5.4 tests all four: a compressed **stall before first decoded byte**, **mid-stream stall**,
  **stall at EOF** → each `gateway_timeout` (504); **malformed compression with no stall** → 502;
  and **malformed-compression-vs-timeout precedence** (deadline fires first → 504, not 502).
  Separate cap-precedence tests assert the narrower ownership rule above rather than claiming
  a universal race after a within-deadline chunk has already been yielded.

**Implementation hooks (shared helpers).** The async stream decoders for gzip and brotli live in
`edgezero-core/src/compression.rs`; they are core helpers, not adapter-local code. The removed
Spin slice decoder is not retained as an alternate path. The shared helpers' chunk error type is
**`io::Error`**, and that is **not a free choice**: `TryStreamExt::into_async_read`
(which both helpers use to feed the decoder) is hard-bound to
`Self: TryStreamExt<Error = std::io::Error>` (futures-util `try_stream/mod.rs`). A
decoder input stream therefore **cannot** simply be re-typed to `EdgeError` — that does
not compile — and naively mapping `EdgeError -> io::Error` on the way in would collapse a
`gateway_timeout` (504) into the decoder's generic 502 outcome, the exact bug §3.4.1
forbids. Their existing stop-at-first-decoder-EOF loops also need the following
completion correction; reusing those loops unchanged is not conformant.

**Codec completion is not native-body completion.** A gzip representation can contain
concatenated members within one content-coding layer
([RFC 1952 §2.2](https://www.rfc-editor.org/rfc/rfc1952.html#section-2.2)). The shared helpers
must preserve all decoded payload and observe late source errors before reporting success:

- **Gzip:** enable `GzipDecoder::multiple_members(true)` in the `async-compression`
  release the root `Cargo.toml` pins exactly. Decode every member in order under the same absolute
  deadline, including empty members. Any configured decoded-byte cap counts cumulatively
  across members in the separate output wrapper; no cap enters the decoder.
  Member boundaries reset neither budget. A truncated/corrupt later member or trailing bytes
  that are not a valid member are `bad_gateway` reason `Decode(Gzip)`; stacked content-coding
  passthrough is unchanged.
- **Brotli:** EdgeZero accepts one complete Brotli stream for a single `br` coding.
  After decoder completion, recover its buffered reader and inspect both unread buffered
  bytes and subsequent source input. Any trailing non-empty bytes, including a second
  Brotli stream, are `bad_gateway` reason `Decode(Brotli)`; never silently discard read-ahead bytes
  when recovering the reader. Empty source items are not EOF. Continue completion checks until native EOF
  or failure, inside the same deadline wrapper and Cloudflare yield discipline.
- **Both:** a late source `EdgeError` still passes through the exact carrier restoration
  below. A source that stalls after the codec end marker remains pending until the
  adapter's deadline enforcement yields attributed 504, with Fastly's documented host
  gaps unchanged. The outer wrapper checks terminal readiness before exposing EOF/error;
  timeout precedence and the existing cap-ownership rule remain unchanged. Do not drain
  the remaining input after a cap/error/timeout just to reach EOF; abort/drop it instead.
- Successful decoded-stream EOF requires native EOF and the adapter's required
  trailer/completion outcomes. Keep the underlying reader and cancellation/completion
  ownership until success or early termination; no terminal result may swallow unread
  input or a pending native error. Cloudflare disarms its abort guard only after this
  success, and Spin reports caller-result success only after the response protocol and
  decoding have succeeded. Already-yielded Streamed bytes remain delivered, but a later
  failure must still surface as an error chunk rather than false clean EOF.

**The bridge (compile-verified).** Carry the typed error *through* the `io::Error`
boundary instead of converting it. On input, wrap each inner `EdgeError` in a private
carrier: `stream.map_err(|error| io::Error::other(Carried(error)))`. On output, first
capture the `io::Error` diagnostic, then inspect `into_inner()` and restore the original
`EdgeError` only when the boxed source downcasts exactly to `Carried`. A missing or failed
downcast is the decoder's own failure and maps to
`EdgeError::bad_gateway_with_reason(.., BadGatewayReason::Decode(coding))`, where the
helper supplies `Gzip` or `Brotli`, while preserving the captured diagnostic. The restored
stream is then wrapped by the
decoded-output deadline guard above, so a lazy stream checks every yield and terminal EOF.

All adapter outbound clients call these existing core helpers. The wrapper runs incrementally on
every target (§3.4.1), never as a whole-body decode. When an outbound response is forwarded, each
response-egress coordinator continues polling that same portable stream lazily.

In `Streamed` mode a configured `max_decoded_response_bytes` is enforced incrementally on
effective identity and EdgeZero-decoded gzip/deflate/Brotli output before each item reaches the app.
If that optional policy is unset, there is no default decoded-output cap. A caller may still
apply a distinct final collection cap later with
`OutboundResponse::into_bytes_bounded(max)`. The independent encoded, header, and
Brotli-window/decoder-state limits in §3.4.5 also apply before or during streamed delivery.
The bounded collection method does **not** delegate to
`Body::into_bytes_bounded` directly — `Body::into_bytes_bounded` maps over-limit to
`payload_too_large` (413), correct for the inbound body case but wrong for an over-large
upstream response. `OutboundResponse::into_bytes_bounded` performs its own bounded
drain and maps over-cap to **`response_too_large`** (distinct kind, 502 — §3.4.1; NOT
`bad_gateway`, so a consumer classifies it apart from transport). On adapters that
decompress, the cap is enforced against decompressed output here too.

#### 3.4.2 Inbound dependency boundary

Inbound `RequestContext::into_request` semantics are owned by the dedicated
[inbound body design](2026-08-22-inbound-body-design.md). This outbound spec requires only
that `OutboundRequest::from_request` preserve the source method, normalized headers, and
whatever buffered or streamed `Body` the core request supplies; it does not deliver or test
the inbound body state machine, extractor limits, or adapter ingress buffering.
#### 3.4.3 New `EdgeError` variants & mapping

New variants extend the non-exhaustive enum. Exact field construction/matching of existing
variants is a hard-cut API change, not a compatibility guarantee.

```rust
// crates/edgezero-core/src/error.rs
// Phase 1a lands the first TWO variants (needed for deadline/transport mapping).
// BadGateway carries a typed reason so consumers never classify retries or diagnostics by
// parsing a provider-specific message. `Unspecified` preserves the ergonomic bare
// constructor and is used when a platform exposes no narrower cause.
EdgeError::BadGateway { message: String, reason: BadGatewayReason, provider_detail: Option<ProviderFailureDetail> } // -> 502
// GatewayTimeout carries a TYPED `cause`, NOT just a message: consumers can observe
// which configured budget input selected the effective deadline without parsing strings
// (§3.3.2). This does not say which physical timer fired or prove that input elapsed.
// **Phase 1a MUST land this shape** (the `BudgetSource` enum +
// the field), even though its producer `dispatch_budget` is Phase 1b — freezing
// `GatewayTimeout { message }` now would bake in a variant the master contract can't use,
// forcing a breaking change later. `inner()` is still `None` (a `cause` is not a source error).
EdgeError::GatewayTimeout { message: String, cause: BudgetSource, provider_detail: Option<ProviderFailureDetail> } // -> 504
// The OUTBOUND response-handling phase adds a THIRD, so response-cap over-run is a
// distinct machine-classifiable outcome, NOT collapsed into `bad_gateway` (§3.4.1):
EdgeError::ResponseTooLarge { message: String, reason: ResponseLimitReason }
// -> 502, kind "response_too_large"
// Request byte caps have a separate fixed-message error; the origin is not serialized.
EdgeError::PayloadTooLarge { origin: RequestBodyOverflowOrigin }
// -> 413, kind "payload_too_large"

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BadGatewayDecodeReason { Brotli, Deflate, Gzip, Json }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BadGatewayReason {
    Decode(BadGatewayDecodeReason),
    ImageOptimizerUnavailable,
    Protocol,
    Transport,
    Unreachable,
    Unspecified,
}

// `BudgetSource` is defined once in §3.3.2 and `error.rs`; use that canonical definition
// here. Its variants are `BatchCutoff`, `Default`, `PerCallTimeout`, `RequestDeadline`, and
// `Unspecified`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestBodyOverflowOrigin { Inbound, OutboundUpload }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResponseLimitReason {
    BrotliWindow,
    BufferedBody,
    DecodedBody,
    DecoderMemory,
    EncodedBody,
    HeaderBytes,
    HeaderCount,
    Unspecified,
}

pub fn bad_gateway(message: impl Into<String>) -> Self;
pub fn bad_gateway_with_reason(
    message: impl Into<String>,
    reason: BadGatewayReason,
) -> Self;
pub fn gateway_timeout(message: impl Into<String>) -> Self;              // cause = Unspecified
pub fn gateway_timeout_caused(message: impl Into<String>, cause: BudgetSource) -> Self;
pub const fn payload_too_large(origin: RequestBodyOverflowOrigin) -> Self;
pub const fn request_body_overflow_origin(&self) -> Option<RequestBodyOverflowOrigin>;
pub fn response_too_large(message: impl Into<String>) -> Self; // reason = Unspecified
pub fn response_too_large_with_reason(
    message: impl Into<String>,
    reason: ResponseLimitReason,
) -> Self;
```

`Unreachable` is reserved for a failure before any upstream response head is available:
DNS resolution, connection establishment/refusal, or TLS establishment. `Transport` covers
an established exchange failing during request upload, response body/trailer reads, native
completion, or a later connection termination. If a provider does not expose enough phase
information, use `Unspecified`; never guess from message text. EdgeZero-owned decoders always
use `Decode(BadGatewayDecodeReason::{Brotli,Deflate,Gzip,Json})` as applicable. Provider-native decoding
remains `BadGatewayReason::Unspecified` unless the adapter can establish the coding without
parsing a diagnostic string.

`EdgeError::status()` gains `BadGateway => 502`, `GatewayTimeout => 504`, and (outbound
phase) `ResponseTooLarge => 502` with `kind_str() == "response_too_large"`. Like the other
two it carries no `Retry-After` and no `field_path`. `BadGatewayReason` and
`ResponseLimitReason` are Rust-side fields and are not serialized; the JSON envelope stays
`status`/`kind`/`message`. The message at that HTTP boundary is category-only:
`BadGateway` emits `"bad gateway"`, `GatewayTimeout` emits `"gateway timeout"`,
`ResponseTooLarge` emits `"upstream response exceeded configured limits"`, and `Internal`
emits `"internal server error"`. `EdgeError::message()` and `Display` remain internal
diagnostic surfaces, but adapters never interpolate a provider error, URL, query, token, or
response content into an outbound diagnostic. Tests use token-bearing fixtures to prove
`IntoResponse` cannot serialize those values. Each addition follows the same
exhaustive-match discipline (every `match` arm + test matrix updated, alphabetical
insertion); Phase 1a does the first two plus `BadGatewayReason`, and the outbound work does
the third plus `ResponseLimitReason` in the same mechanical style.

The SDK diagnostic checkpoint adds optional `ProviderFailureDetail` directly to `BadGateway`,
`BadRequest`, `GatewayTimeout` and `Internal`. Semantic constructors default to no detail; the
explicit `*_with_detail` constructors and `provider_failure_detail()` retain/read fixed-size,
text-free adapter/phase/cause evidence. Exact field patterns must migrate; no wrapper variant or
old-shape alias is provided. SDK send/body boundaries on all four adapters, Fastly backend/upload
I/O, and Spin request completion project only closed causes, numeric codes and I/O kinds. Provider
text is never copied into this field. Existing error text, status, kind, typed reason and wire
envelopes remain unchanged, including host-rejected request errors that already mapped to 400.

`Capability::OutboundFailureDiagnostics` (`outbound-failure-diagnostics`) publishes this existing
SDK-boundary projection: Fastly/Spin are Native; Axum/Cloudflare are BestEffort. Native preserves
typed causes/codes exposed by the pinned SDK, not information hidden by its host. Viceroy can
expose only an internal cause where hosted Fastly may supply a connection-refused cause. Axum's
reqwest predicates/optional I/O kind and Cloudflare's allowlisted exception names do not promise
complete network cause attribution. Catalogs live in `edgezero_core::error_detail`; opaque causes
remain Unknown and absent codes stay absent. Framework provider-detail logging, if added, must
be debug or lower; currently it is application-owned. Publication does not close full EZ-16/P1,
failed Fastly G2, consumer acceptance or hosted qualification, or alter other capability levels.

An existing deadline check can still replace a ready error with its selected timeout, but preserves
the observed error's diagnostic field. Pure timer wins, successful operations observed late and
clean EOF carry no invented cause. Core bounded collection follows the same rule without changing
its cooperative deadline behavior. Raw Fetch failures use only an allowlisted exception name;
opaque/text-only failures remain Unknown and never become timeouts solely because of that name.
The preparation checkpoint adds `RequestPreparation` for Cloudflare request headers/construction,
raw Fetch setup exceptions, and Spin request-resource setters. The phase names the observed API
boundary, not whether request bytes were sent; SDK send failures retain Send, including reqwest
builder failures. Cloudflare constructor exception types erased by its SDK remain Unknown, while
the original internal source is retained. A false manual-encoding setting result is not a thrown
exception and gains no invented exception detail. Shared response-header conversion is unchanged.
Spin records all five HeaderError categories, the rejected `SpinTimeoutOption`, and explicit
component rejection from unit-returning target setters without fabricating an ErrorCode. Neither
Other strings nor local validation failures become provider evidence, and NotSupported timeout
options still succeed.

The source-observer checkpoint adds `ResponseEgressReport::source_failure`, an optional, text-free
`ResponseEgressSourceFailure` snapshot shared unchanged by per-response completion and the global
observer. Its getters expose the existing static source-error category, copied optional
`ProviderFailureDetail`, and observation-time body kind. Recording is first-wins even when provider
detail is absent, never allocates or samples the clock, and cannot change a terminal attempt.
All four converters record an observed body-source error before existing post-read deadline or
cancellation arbitration, including zero-length validation and EOF lookahead where those paths
poll the source. Cloudflare and Spin record inside their existing source-read race, before it can
discard a ready error. Terminal precedence, byte accounting, source polling and delivery ownership
are unchanged. An application observation keeps its original tag through fallback delivery;
successful delivery of a rendered application error is not a source failure. Unobserved errors,
clean EOF and transport-only failures carry no invented snapshot. Report field construction is a
hard cut.

The framing checkpoint exposes the existing six `ResponseEgressFramingError` rules through
`ResponseEgressReport::framing_failures.application()` and `.fallback()`. Two fixed optional slots
retain the first actual precommit normalization rejection per body kind. The shared attempt-owned
normalization wrapper is used by `begin()`, all four fallback preparers and Axum's empty-stream
revalidation. It logs the same enum's fixed text at error level and returns the original error;
header values, body bytes and provider text are excluded. Recording/logging are initial-only;
writing/terminal calls still return the unchanged normalization result. Metadata capture adds no clock read,
source poll, callback or allocation; existing normalization and backend-dependent logging costs
remain. Policy panics, deadline normalization, SDK head rejection and postcommit source failures
gain no invented framing reason. Existing streamed length errors retain their source categories.
`EdgeError::response_framing_error()` downcasts an already-owned internal source without changing
Display or wire rendering. Exact report construction must supply the new carrier, with its empty
default when no rejection was observed; no compatibility shape is provided. Stock fallbacks cannot
currently violate these rules, so direct fallback-tagged normalizer tests are not adapter-invalid-
fallback evidence. Diagnostic capability publication, consumer acceptance and hosted qualification
remain tracked by F6a/F6c; no capability promotion is made.

| Condition | `EdgeError` | HTTP status |
| --- | --- | --- |
| Invalid outbound URI (relative / no authority / bad scheme) | `bad_request` | 400 |
| EdgeZero-owned inbound/request-upload byte-cap overflow | `payload_too_large`, typed `RequestBodyOverflowOrigin` (not serialized) | 413 |
| Upstream unreachable before a response head (DNS / connect / TLS establishment / connection refusal) | `bad_gateway`, reason `Unreachable` when the adapter can establish it, else `Unspecified` | 502 |
| Outbound transport failure after connection progress (request upload, response read, trailer/completion, connection termination) | `bad_gateway`, reason `Transport` when the adapter can establish it, else `Unspecified` | 502 |
| Outbound protocol/framing/completion failure | `bad_gateway`, reason `Protocol` | 502 |
| Outbound response over a body/header/window resource limit | `response_too_large`, typed `ResponseLimitReason` (§3.4.5) | 502 |
| Outbound response body not valid JSON, gzip, or Brotli / `json::<T>` called on a streamed body | `bad_gateway`, reason `Decode(Json/Gzip/Brotli)` for malformed content and `Protocol` for invalid API state | 502 |
| Outbound per-request timeout or request deadline exceeded | `gateway_timeout` (carries `budget.cause`: per-call vs request deadline — §3.3.2) | 504 |
| Batch observation cutoff reached | collection terminates as `Cutoff`; unresolved slots are `None`; no synthetic terminal slot error is emitted | n/a |
| Malformed or explicitly failed batch driver | `OutboundBatchFailure` with the precise batch-level `Internal` and all previously collected slots; never represented as `Cutoff` | 500 |
| Outbound completed with a non-2xx status | **not an error** — `Ok(OutboundResponse)` | app decides |

The non-2xx rule is load-bearing: a target returning 204/400/500 is a normal fan-out batch
outcome, not a transport error.

#### 3.4.4 Batch memory model (explicit)

`send_all_until` does not impose a global allocation ceiling. Its logical payload accounting has
two parts —
a **persistent collected buffer** term that holds the request payloads and the
buffered response payloads, plus a **transient in-flight chunk** term that
briefly co-exists with the collected buffer per actively-draining slot (per
§3.4.1's pre-append checked accounting, the in-flight chunk is held during the
overflow check before being appended or dropped):

```
persistent collected buffer  =  Σᵢ request_bodyᵢ.len()
                              + Σᵢ max_response_bytesᵢ      (send_all_until is buffered-only)

transient in-flight chunks   =  Σⱼ current_chunkⱼ.len()
                                                            // j ranges over slots
                                                            // currently inside a drain
                                                            // step; typically 8-64 KiB
                                                            // per active slot

worst-case LOGICAL PAYLOAD bytes   =  persistent + transient
// This is NOT a complete core-allocation or process-RSS bound. It EXCLUDES:
// `Vec`/`BytesMut` spare capacity (amortised growth over-allocates), shared `Bytes` backing
// allocations not yet freed, gzip decoder state, Brotli state other than the separately
// bounded source-audited decoder-state charge, and allocator overhead/fragmentation. During active Brotli
// decodes, add up to each slot's `max_decoder_bytes` to this logical payload number;
// even that sum remains narrower than RSS. Actual RSS also includes adapter/host buffering
// and every opaque term listed below (§ send_all_until rustdoc).

// Equivalently, when all slots share the same response cap, the persistent term is:
//     Σᵢ request_bodyᵢ.len()  +  N × max_response_bytes
// — but the precise sum is over the per-slot caps, not a single N × max.
// Heterogeneous caps (mix of `.max_response_bytes(small)` and unset slots) bound
// the persistent term by Σᵢ instead of N × max(capᵢ).
```

`send_all_until` rejects streamed request bodies and streamed responses in preflight
(§3.1.1), so a Streamed-mode batch memory model does not exist. Single `send`
with `Streamed` is the path for lazy bodies, where memory is bounded by the
streaming chunk buffer plus whatever the consumer chooses to buffer via
`into_bytes_bounded`.

This arithmetic is not an admission-safe process/isolate RSS bound. Informational response
blocks that a host consumes before exposing the final response, parser tables, provider-side
field sections, trailers not exposed to the guest, native receive-chunk allocation, shared
backing storage, `BytesMut` spare capacity, allocator metadata/fragmentation, task stacks,
and host copies can all exist outside it. When an adapter exposes informational fields or
trailers to guest code, it applies the configured header count/byte totals cumulatively
across every exposed field section and final completion; it never claims that this prevents
an earlier host allocation. When those fields are not exposed, their allocation is opaque.
The counter is one shared guest allocation per prepared response context. Spin charges exposed
trailers against that same counter before acknowledging clean response completion. Overflow
returns the typed count/byte error: buffered calls fail during finalization, while streamed
calls emit a terminal body error. Trailer fields are not added to the normalized final head.
The `outbound-complete-resource-accounting` capability is therefore `Unsupported` for every
current adapter. This is a deliberate fail-closed statement, not a reason to weaken the
narrower limits below.

EdgeZero's contract — **persistent** (post-append, retained) vs **transient**
(in-flight, dropped after the cap check):

- **Per-response (Buffered).** *Persistent* memory — the collected buffer — is bounded
  by `max_response_bytes`. *Transient* worst-case core-owned payload during a drain is
  `max_response_bytes + current_chunk.len()`, where `current_chunk.len()` is
  source-controlled (§3.4.1). The post-check buffer never exceeds `max_response_bytes`.
- **Batch (N)** memory is the app's responsibility: the app must bound the number of
  requests passed to `send_all_until`. Both terms add up — *persistent* is
  `Σᵢ request_bodyᵢ.len() + Σᵢ max_response_bytesᵢ` (`request_bodyᵢ` and
  `max_response_bytesᵢ` denote slot `i`'s buffered request body length and its
  per-request response cap respectively); *transient* adds
  `Σⱼ current_chunkⱼ.len()` over actively-draining slots, source-controlled, plus up to
  `Σₖ max_decoder_bytesₖ` over actively decoding Brotli, gzip, or deflate slots. This remains a set of
  enforceable guest terms rather than a complete memory bound.
  For typical fan-out workloads this is intrinsic — `N` is the fixed, configured target count and
  target responses are small JSON. The spec deliberately does **not** add a
  `max_concurrency` knob: on Fastly all requests must be in-flight at once for
  fan-out to work, so throttling concurrency would defeat the feature. This
  requirement is documented in the `send_all_until` rustdoc and in `docs/`. The optional
  `max_chunk_bytes` wrapper shapes app-visible items but does not remove the source-chunk
  term from this model (§3.4.5).

#### 3.4.5 Response resource limits

`ResponseMode::Buffered { max_bytes }` (set by `max_response_bytes`) is the final collection
cap for every Buffered response, including raw passthrough. It is not the decoded-output
policy. Eight independent controls cover transport bytes, identity/decoded output, decoder
heap requests, field metadata, and Streamed item shape. This separation permits, for
example, a 4 MiB decoded limit with a 16 MiB final buffer for an intentionally retained raw
passthrough representation:

| Builder | Default | Measures | Typed overflow/rejection reason |
| --- | --- | --- | --- |
| `max_decoder_bytes(u64)` | `DEFAULT_MAX_DECODER_BYTES = 32 MiB` | conservative decoder-state charge for Brotli, gzip, or deflate, checked before decoder construction | `ResponseLimitReason::DecoderMemory` |
| `max_encoded_response_bytes(u64)` | unset | cumulative guest-visible body bytes before content decoding | `ResponseLimitReason::EncodedBody` |
| `max_decoded_response_bytes(u64)` | unset | cumulative identity or EdgeZero-decoded gzip/deflate/Brotli output; never raw passthrough | `ResponseLimitReason::DecodedBody` |
| `max_response_header_bytes(u64)` | unset | sum of each adapter-visible upstream field name length plus value length before normalization, plus EdgeZero's synthetic `x-edgezero-proxy` marker | `ResponseLimitReason::HeaderBytes` |
| `max_response_header_count(u64)` | unset | adapter-visible upstream name/value entries before normalization, including repeated values, plus EdgeZero's synthetic `x-edgezero-proxy` marker | `ResponseLimitReason::HeaderCount` |
| `max_brotli_window_bits(u8)` | `DEFAULT_MAX_BROTLI_WINDOW_BITS = 24` | advertised Brotli window bits, valid configured range `10..=30` | `ResponseLimitReason::BrotliWindow` |
| `max_chunk_bytes(NonZeroU64)` | unset | each app-visible `Body::Stream` item after decode or passthrough | no overflow; items are split lazily |
| `max_response_bytes(u64)` | `DEFAULT_MAX_RESPONSE_BYTES = 1 MiB` | final bytes collected into `Body::Once`, regardless of coding disposition | `ResponseLimitReason::BufferedBody` |

All byte/count fields and running totals use checked `u64` arithmetic. A Brotli limit outside
`10..=30` is caller configuration and fails dispatch as `bad_request`; zero chunk size is
unrepresentable through `NonZeroU64`. Unset optional controls preserve existing behavior.
These are per-response controls, not aggregate batch limits.

**Enforcement order and precedence:**

1. At the earliest adapter boundary where an upstream response field section is exposed, count
   entries and `name.as_bytes().len() + value.as_bytes().len()` for every visible pair
   before normalization, duplicate coalescing by EdgeZero, or additional collected header
   state. Fields that normalization later strips still count. Maintain one cumulative count/byte
   total across every adapter-visible informational block, the final response headers, and
   adapter-visible trailers; a later field section can
   therefore fail the returned body/completion stream with the same typed reason.
   Increment and check the entry count before adding/checking bytes for that entry, so if
   the same field crosses both configured limits, `HeaderCount` wins. Reject on the first
   exceeded configured limit; never truncate. Cloudflare can measure
   only workerd's already-materialized strings and merged non-`set-cookie` entries. No
   adapter claims these limits prevent provider/SDK allocation, parsing of an informational
   block or trailer the SDK does not expose, or a host-side rejection that occurs before
   metadata reaches the guest. After normalization, account EdgeZero's synthetic
   `x-edgezero-proxy: <adapter>` field against the same cumulative limiter before inserting it.
2. Apply bodyless/205 disposition. Framing-bodyless responses do not consume a body or
   invoke body/window limits. A visible normalized `Content-Length` greater than a configured
   encoded cap rejects a payload-bearing response before reading, including compressed
   responses. Identity responses independently reject against the decoded cap and, in
   Buffered mode, the final-buffer cap. Passthrough responses compare their raw length to
   the encoded cap and, in Buffered mode, the final-buffer cap, but never to the decoded cap.
   A compressed response that EdgeZero will decode cannot compare wire `Content-Length` to
   either output cap. For a
   payload-bearing response or 205, malformed, comma-list, or conflicting repeated visible
   `Content-Length` is `bad_gateway` reason `Protocol` before body reads. HEAD/304 preserve
   representation metadata without interpreting it as a body promise.
3. Count every guest-visible raw body item before handing it to the content decoder or
   passthrough stream. The encoded total is cumulative across gzip members and native
   completion reads. Check before forwarding/appending. On raw overflow, abort/drop the
   owned native response and return/yield `response_too_large_with_reason(..,
   ResponseLimitReason::EncodedBody)`.
4. For a single `br` coding, parse only the fixed-size stream prefix needed to determine
   WBITS **before constructing the decoder or allocating its state**, then replay those
   bytes unchanged. The parser handles both the standard one-byte encoding and the
   two-byte large-window extension (10 through 30 bits); the extension cannot bypass the
   configured cap. A valid over-limit value is `BrotliWindow`; malformed or truncated prefix
   syntax is `bad_gateway` with reason `Decode(Brotli)`. The pinned decoder is strict
   (RFC 7932 only), so a large-window stream within the cap and memory charge is also
   `bad_gateway` with reason `Decode(Brotli)`.
5. Before decoder construction, compute
   `brotli_decoder_memory_charge(WBITS) = BROTLI_DECODER_FIXED_CHARGE_BYTES + 2^WBITS`
   with checked `u64` arithmetic. `BROTLI_DECODER_FIXED_CHARGE_BYTES` is 16 MiB and covers
   the pinned Rust decoder's state beyond its final ring, including the previous ring kept
   during regrowth; `2^WBITS` charges its maximum ring window. The
   normal dependency graph is pinned exactly to `alloc-no-stdlib 3.0.0`, `alloc-stdlib 0.3.0`,
   `async-compression 0.4.55`, `brotli 9.1.6`, `brotli-decompressor 6.4.2`,
   `compression-codecs 0.4.50`, and `compression-core 0.4.34`. Core constructs
   `async_compression`'s reader with the explicitly
   pinned `compression_codecs::BrotliDecoder`, and CI runs
   `scripts/test_integration.sh check dependencies` against root, demo and reusable-fixture
   lockfiles with one metadata snapshot per workspace shared by both decoder audits. The
   checked-in [decoder memory audit](../../audits/2026-09-27-brotli-decoder-memory-accounting.md)
   derives a 13,610,932-byte allocation-payload subtotal for that graph, including the ring's
   write-ahead/dictionary slack and the previous ring kept live while it regrows to `2^WBITS`.
   The 16 MiB fixed charge
   is a conservative accounting reservation with explicit headroom for wrapper and allocator
   overhead; it is not represented as an exact total-heap bound. A core regression test checks
   compiled type and EdgeZero buffer sizes, while CI pins every audited normal dependency by
   version, registry source, and checksum to protect private table, grammar, and layout
   assumptions. Allocation measurements may supplement but never replace this source proof. A
   dependency upgrade must repeat the audit and may raise the constant; it may not retain the old
   charge on test evidence alone. Reject with
   `DecoderMemory` before constructing the decoder when the charge exceeds
   `max_decoder_bytes`. The default 32 MiB cap therefore admits the default WBITS 24
   and rejects a raised window unless the caller also raises the memory policy. This is a
   conservative reservation charge, not a claim that the process reserves or uses exactly
   that many bytes. It excludes allocator metadata, fragmentation, output/body buffers,
   task stacks, adapter/SDK buffers, and host RSS; `outbound-complete-resource-accounting`
   remains Unsupported because those terms are not portable (§3.5.2).
6. Apply `max_decoded_response_bytes` only to effective identity and EdgeZero-decoded
  gzip/deflate/Brotli output. Unknown, parameterized, stacked, or otherwise passthrough encodings
   bypass this decoded counter. The encoded counter still applies to every path.
7. For Streamed output apply the optional rechunker, then wrap the stream in the adapter's
   absolute deadline/cancellation owner. For Buffered output, collect under
   `ResponseMode::Buffered { max_bytes }`; that final cap applies to identity, decoded, and
   passthrough bytes and reports `BufferedBody`.
   The rechunker preserves byte order, error order, cancellation ownership, and absolute
   deadline/fairness checks. It pulls lazily and emits items no larger than the configured
   value. It does not alter a final Buffered body. Splitting a `Bytes` value may retain its
   original backing allocation; copying can temporarily coexist with it. Therefore
   `max_chunk_bytes` is an item-shape guarantee, not a source-allocation or RSS guarantee.

For adapter-owned decisions inside the exchange wrapper, if the request deadline is already
expired when a resource decision becomes ready, the attributed `gateway_timeout` wins.
`into_bytes_bounded_until` applies the same rule to its caller-supplied deadline. The generic
`into_bytes_bounded` helper intentionally retains no deadline; after it receives a chunk that
the stream yielded within budget, its decoded cap can therefore win even if wall clock crosses
the original request deadline before the helper finishes accounting (§3.4.1). Otherwise
pipeline order breaks simultaneous resource ties: header limits precede body limits; encoded
bytes precede decoder/window/decoded bytes. All early termination follows each adapter's
existing native cleanup and completion protocol.

### 3.5 Capability declaration

#### 3.5.1 Manifest section

```toml
# edgezero.toml
[capabilities]
# This strict declaration intentionally rejects Fastly: both of these cells are
# BestEffort there. A portable four-adapter app declares `outbound-http` optional and
# accepts Fastly's documented dynamic-backend service prerequisite.
required = ["outbound-http", "outbound-deadlines"]

[capabilities.outbound]
# Optional plumbing. OMITTING this field is NOT the same as `["*"]`:
#   - field absent      → https-only default `["https://*:*"]` (no cleartext)
#   - hosts = ["*"]     → explicit opt-in to BOTH http and https
# So an existing manifest that never declared hosts keeps its https-only posture.
hosts = ["*"]
```

```rust
// crates/edgezero-core/src/manifest.rs — defined INLINE here, NOT in a separate
// capability.rs. `manifest.rs` is textually `include!`d by edgezero-macros
// (manifest_definitions.rs), and edgezero-core depends on edgezero-macros, so the
// macro crate can neither see `edgezero_core::` paths nor add core as a dep (cycle).
// A separate `capability.rs` that `manifest.rs` imports would fail to compile in the
// macro crate. Core re-exports these: `pub use manifest::{Capability, CapabilitySupport};`.
//
// MUST derive Serialize as well as Deserialize: `Manifest` derives `Serialize` and
// `app!` calls `serde_json::to_string(&manifest)` — a Deserialize-only capability type
// breaks the `Manifest` derive. (Both facts verified against the current tree.)

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive] // a future capability must not break out-of-tree adapters
// Outbound-only excerpt. The complete shared enum also contains config, ingress, and
// response-egress cells specified by their owning designs. Declaration order follows the
// repository's alphabetical-item lint.
pub enum Capability {
    LazyStreamedResponsePassthrough, // downstream response chunks flow without
                                     // collecting the whole body. Cloudflare is
                                     // Native alongside Axum; Fastly/Spin are BestEffort.
    OutboundAuthorityOverride,        // wire HTTP authority can differ from connection/TLS
                                      // identity without retargeting the request.
    OutboundBatchCancellation,        // unresolved observation can stop and invokes the
                                      // adapter's strongest documented teardown.
    OutboundBatchCompletionOrder,     // indexed terminal slots are observable as they finish.
    OutboundBatchSlotIsolation,       // sibling timing cannot change the result a slot
                                      // would have produced in isolation.
    OutboundCacheBypass,              // bypasses adapter-managed intermediary response cache
                                      // without synthesizing origin-visible headers.
    OutboundCompleteResourceAccounting, // every response allocation from host parsing
                                        // through guest delivery has a portable bound;
                                        // Unsupported on all current targets.
    OutboundDeadlines,               // one exchange budget: connect, headers,
                                     // buffered body, and streamed body yields.
                                     // Cross-slot selection/drain delay is owned by
                                     // OutboundBatchSlotIsolation.
    OutboundFailureDiagnostics,      // text-free cause/phase and available numeric SDK detail;
                                     // Fastly/Spin Native, Axum/Cloudflare BestEffort.
    OutboundFlexiblePhaseBudget,     // the total budget is one elastic pool rather
                                     // than a rigid provider-specific phase split.
    OutboundHeaderFidelity,          // request field lines survive transport conversion;
                                     // raw response-header octets and original field-line
                                     // boundaries reach security-sensitive normalization.
    OutboundHttp,                    // adapter supplies an outbound HTTP dispatch path;
                                     // support level and documented prerequisites determine
                                     // whether a selected deployment may rely on it
    StreamedUploadDeadlines,         // can preempt a stalled request-body source/write;
                                     // Fastly and Spin are BestEffort.
}

impl Capability {
    pub fn as_str(&self) -> &'static str;   // kebab-case, for messages
}

// Also inline in manifest.rs (see Capability note above). `Serialize` is needed only if
// it ever appears in a serialized manifest field; it does not today (support is computed
// per-adapter via `Adapter::capability`, not stored), so `Deserialize`/`Serialize` are
// omitted here. If a future manifest field carries a `CapabilitySupport`, add both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CapabilitySupport {
 /// Implemented, but with a documented limitation or deployment prerequisite that the
 /// matrix footnotes describe. A prerequisite that static adapter metadata cannot prove
 /// may make the path unavailable in a particular deployment; applications declaring the
 /// capability optional explicitly accept that runtime failure mode. The limitation can
 /// otherwise be timing-related (unbounded cooperative
 /// enforcement, e.g. Fastly source-stream-stall in
 /// `streamed-upload-deadlines`) **or observational** (the adapter preserves lazy delivery but
 /// cannot prove end-client acceptance, e.g. Axum `lazy-streamed-response-passthrough`).
 /// `BestEffort` therefore means
 /// "implemented, with a real-world deviation or prerequisite you need to read the
 /// footnote to understand" — not specifically "unbounded cooperative timing."
    BestEffort,
 /// Real enforcement with a precisely documented, deterministic bound on any
 /// deviation. No current outbound matrix cell uses this level; it remains in
 /// the support ladder for future capabilities with a true end-to-end bound.
    BoundedCooperative,
 /// Fully supported with no documented caveats.
    Native,
 /// Not available.
    Unsupported,
}
```

The capability is named **`outbound-deadlines`**, not `timers`, and describes the
wall-clock budget contract for one outbound HTTP exchange. The matrix support level says
whether that contract is Native or has a documented BestEffort gap. It makes no claim
about timing arbitrary guest computation (which EdgeZero does not offer — §3.3.5).

```rust
// crates/edgezero-core/src/manifest.rs — new field on Manifest.
//
// MUST derive Serialize as well as Deserialize: `Manifest` derives `Serialize`
// (manifest.rs) and `app!` calls `serde_json::to_string(&manifest)`. A
// Deserialize-only member breaks `Manifest`'s derive and therefore edgezero-core
// AND the macro crate (which textually `include!`s this file). Same for every
// nested type and for `Capability` itself.
// `deny_unknown_fields` is REQUIRED — without it a typo like `require = [..]` or
// `host = [..]` is silently ignored, disabling enforcement or invoking the broad default
// (fail-open). The `#[validate(custom = ..)]` attaches the disjoint/duplicate check.
// `#[non_exhaustive]` matches the existing manifest-struct precedent and keeps future field additions
// non-breaking for out-of-tree code and composes fine with `Default` + `Deserialize`
// (these are built by deserialization / `..Default::default()`, never external literals).
#[derive(Debug, Default, Serialize, Deserialize, Validate)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
#[validate(schema(function = "validate_capabilities_disjoint"))]
pub struct ManifestCapabilities {
    #[serde(default)]
    pub required: Vec<Capability>,
    #[serde(default)]
    pub optional: Vec<Capability>,
    #[serde(default)]
    #[validate(nested)]
    pub outbound: ManifestOutboundCapability,
}
// `validate_capabilities_disjoint(&ManifestCapabilities) -> Result<(), ValidationError>`
// rejects a capability DUPLICATED within `required` or `optional`, or listed in BOTH
// (required ∩ optional must be empty — asking for a capability as both is a
// contradiction). Every manifest parse path rejects these failures; baked input becomes
// `Malformed`. §5.4 tests: an unknown field (typo `require`), a duplicate, and a
// required∩optional overlap each fail.

#[derive(Debug, Default, Serialize, Deserialize, Validate)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ManifestOutboundCapability {
 /// Outbound host plumbing.
 ///
 /// **`Option<Vec<String>>`, NOT `Vec<String>` — this is security-relevant.**
 /// The renderer defines an explicit `"*"` as **http + https**, while an
 /// **absent** field must preserve today's **https-only** default
 /// (`["https://*:*"]`). A bare `Vec` with `#[serde(default)] = ["*"]` collapses
 /// those two cases, so **every existing manifest that never declared hosts would
 /// silently gain cleartext (http) outbound permission** on its next build. The
 /// `Option` keeps them distinct:
 /// - field absent → `None` → render `["https://*:*"]` (unchanged)
 /// - explicit `hosts = ["*"]`→ `Some(["*"])` → render http + https (opt-in)
 /// - explicit `hosts = []` → `Some([])` → rejected by `length(min = 1)`
 ///
 /// Validation applies only when present: `length(min = 1)` enforces at least one
 /// entry, and `validate_outbound_hosts` (below) checks each entry against
 /// the accepted forms (wildcard, scheme-prefixed, host:port, bare host,
 /// wildcard subdomain). `#[validate(nested)]`-style option handling: the custom
 /// validator is a no-op for `None`.
    #[serde(default)]
    #[validate(length(min = 1), custom(function = "validate_outbound_hosts"))]
    pub hosts: Option<Vec<String>>,
}

/// Per-entry validation for `[capabilities.outbound].hosts`. This is
/// **host-authority-only plumbing**, not a URI field — the same rationale as
/// `OutboundRequest`'s userinfo rejection: credentials must not leak
/// through the manifest into `allowed_outbound_hosts`.
///
/// Each entry MUST be one of:
/// - `"*"` (the wildcard).
/// - `scheme://host[:port]` where:
/// - `scheme ∈ {http, https}`, case-**insensitive** at the validator
/// (RFC 3986) — `HTTPS`, `https`, `Https` all accepted. The
/// Spin renderer then canonicalizes to lowercase before emitting
/// `spin.toml`, so the rendered manifest carries one canonical
/// spelling. Other schemes → rejected at the validator.
/// - `host` is a DNS label, IPv4 literal, IPv6 literal in brackets, or
/// `*` / `*.domain.tld` wildcard form.
/// - `port`, if present, is a decimal integer in `1..=65535` **or the literal
/// `*` (wildcard port = any port)**. The wildcard port is what lets a manifest
/// express "**HTTPS to any host on any port**" as `https://*:*` while still
/// scoping HTTP narrowly (`http://api.internal:8080`) — a distinction the bare
/// `"*"` (which grants http+https on any host/port) cannot make. `:*` is
/// therefore VALID; only a bare numeric out of `1..=65535` rejects.
/// - **NO userinfo, NO path, NO query, NO fragment.** `https://user:pass@x`,
/// `https://x/p`, `https://x?q`, `https://x#f` all reject.
/// - `host[:port]` (no scheme) — same host/port rules as above.
///
/// Empty entries, schemes other than `http`/`https`, ports outside
/// `1..=65535` or non-numeric, any userinfo / path / query / fragment, and
/// malformed authorities the hand-rolled splitter rejects (NOT `http::Uri` —
/// the macro-crate constraint below forbids that dep) all yield a `ValidationError`. `"*"`
/// mixed with specific hosts is allowed; the wildcard renders both schemes
/// and specific hosts render alongside.
///
/// **Grammar (this is a security-relevant splitter — spell it out, don't hand-wave):**
/// `entry := "*" | [scheme "://"] authority`; `scheme := "http" | "https"` (ASCII,
/// case-insensitive); `authority := hostpat [":" port]`; `hostpat := "*" |
/// "*." label ("." label)* | label ("." label)* | "[" ipv6 "]"`. A **`label`** is a
/// non-empty LDH DNS label: 1..=63 chars of ASCII letter/digit/hyphen, **no leading or
/// trailing hyphen, no underscore, no empty label** (so `-x.com`, `x-.com`, `x..com`
/// (empty middle label), `x_y.com` all reject; full name ≤ 253 chars). **`ipv6`** is a
/// standard RFC 4291 address parsed by `std::net::Ipv6Addr::from_str` on the
/// bracket-stripped inner text — anything it rejects (`[::g]`, `[:::1]`, `[12345::]`,
/// `[1:2:3:4:5:6:7:8:9]`) rejects here. `port := "*" | 1..=65535`. **ASCII/IDNA policy:** hostnames are **ASCII-only** — a non-ASCII byte
/// or a raw Unicode label is REJECTED (callers must pre-encode to punycode `xn--`);
/// this splitter does not perform IDNA itself.
///
/// has a Tier 1 test row exercising every accept AND reject case. Rejects:
/// empty string, bad scheme (`ftp://x`), missing authority (`https://`),
/// userinfo (`https://u:p@x`), path (`https://x/p`), query (`https://x?q`),
/// fragment (`https://x#f`), out-of-range port (`https://x:0`, `https://x:70000`),
/// non-numeric port (`https://x:abc`), **empty port (`https://x:`)**,
/// **malformed brackets (`https://[::1` unclosed, `https://::1]` no open bracket)**,
/// **unbracketed IPv6 (`https://::1` — colons ambiguous with the port sep)**,
/// **invalid wildcard placement (`ex*ample.com`, `*.*.com`, `a.*.com`, `**.com`)**,
/// **internal/leading/trailing whitespace (`https:// x`, `x .com`, ` x.com`, `x.com `)**,
/// **trailing dot (`x.com.`)**, **non-ASCII / raw-Unicode host (`ex€ample.com`, `café.com`)**.
/// Accepts: wildcard (`*`), wildcard subdomain (`*.example.com`), bare host with port
/// (`x:8443`), bracketed IPv6 (`https://[::1]`), IPv4 (`https://127.0.0.1`),
/// punycode (`xn--caf-dma.com`), and mixed `"*"` + host.
// Takes the INNER Vec — `validator` applies a custom function on `Option<T>` to the
// contained value only, so `None` (field absent → https-only default) is a
// no-op and never fails validation. Signature matches the `Option<Vec<String>>` field.
fn validate_outbound_hosts(hosts: &[String]) -> Result<(), ValidationError>;

// SHARED CANONICALIZER — one parser, three consumers, ATOMIC entries. `validate_outbound_hosts`
// returns `()` (validator contract), but platform-manifest rendering and the
// build/serve/deploy DRIFT check both need the *canonical* form to compare — and they
// MUST NOT re-implement parsing (divergence = a manifest that validates but drifts, or
// drifts spuriously). So both delegate to one function that expands each manifest entry
// into a SET of ATOMIC `(scheme, host, port)` triples — because ONE manifest entry can
// render as MULTIPLE `spin.toml` entries (`"*"` = http AND https → two lines), a
// canonicalizer that returned a single multi-scheme value could never set-equal the two
// rendered lines. Atomic-and-flatten fixes that:
// PUBLIC + cross-crate: the consumers (platform-manifest generation and Spin drift validation
// in the adapter crate) are DIFFERENT crates, so the fn and ALL its types MUST be `pub` and
// exported from `edgezero-core` (a private `fn`/type would not compile at those call sites).
// Concretely:
//   - The error is a DEDICATED `pub enum HostParseError` — NOT the validator's
//     `ValidationError` (that would leak validator internals into the adapter crate, which
//     doesn't depend on `validator`). The MANIFEST validator is a thin wrapper that calls
//     `canonicalize_outbound_host` and maps `HostParseError -> ValidationError` at the
//     validator boundary only; rendering/drift get the `HostParseError` directly.
//   - `AtomicHost` and ALL its component types are public: `pub struct AtomicHost` with
//     `pub scheme: Scheme`, `pub host: HostPat`, `pub port: Port`, and `pub enum Scheme`,
//     `pub enum HostPat` (`Any` | `Exact(String)` | `WildcardSubdomain(String)`),
//     `pub enum Port` (`Any` | `Exact(u16)`). `HostPat` is part of the surface (an earlier
//     draft omitted it). Derive `Hash, Eq, PartialEq` for the drift `HashSet`.
//   - The parser error surface is exact and safe to expose across crates:
//
//     #[non_exhaustive]
//     #[derive(Clone, Debug, Eq, PartialEq)]
//     pub enum HostParseError {
//         Empty,
//         FragmentNotAllowed,
//         InvalidHost,
//         InvalidPort,
//         InvalidScheme,
//         InvalidWildcard,
//         MissingAuthority,
//         NonAsciiHost,
//         PathNotAllowed,
//         QueryNotAllowed,
//         UserinfoNotAllowed,
//         Whitespace,
//     }
//
//     It implements `std::error::Error`. Its `Display` messages are respectively
//     `host entry is empty`, `fragment is not allowed`, `host is invalid`,
//     `port must be * or 1..=65535`, `scheme must be http or https`,
//     `wildcard is invalid`, `authority is required`, `host must be ASCII`,
//     `path is not allowed`, `query is not allowed`, `userinfo is not allowed`, and
//     `whitespace is not allowed`.
//     Messages never echo the caller input. Tier 1 maps every reject-table row to one
//     variant and asserts nonempty stable Display output; downstream callers include a
//     wildcard arm because the enum is non-exhaustive.
//     For inputs violating multiple rules, classification precedence is fixed as follows;
//     host syntax (including malformed brackets or unbracketed IPv6) is resolved before a
//     trailing port is parsed: Empty → Whitespace → InvalidScheme →
//     MissingAuthority → UserinfoNotAllowed → PathNotAllowed → QueryNotAllowed →
//     FragmentNotAllowed → NonAsciiHost → InvalidWildcard → InvalidHost → InvalidPort.
//   - Platform-manifest generation must not hand-inspect internals to build `spin.toml`, so `AtomicHost`
//     exposes a canonical rendering method: `pub fn render_spin_host(&self) -> String`.
//     **It OMITS a scheme-default exact port** (443 for `Https`, 80 for `Http`) so the
//     output is deterministic: `https://x` and `https://x:443` both canonicalize to
//     `{Https, Exact("x"), Exact(443)}` and BOTH render as **`"https://x"`** (NOT
//     `"https://x:443"` — explicitness is already lost at canonicalization, so the renderer
//     must not re-introduce a port that would then mismatch the manifest's `https://x`
//     form). A non-default port renders explicitly: `{Https, Exact("x"), Exact(8443)}` ->
//     `"https://x:8443"`. `Port::Any` renders `":*"`; `HostPat::Any` renders `"*"` as
//     the HOST COMPONENT while retaining the atomic's concrete scheme and port. Therefore
//     `{Https, Any, Any}` renders exactly `"https://*:*"`, NEVER bare `"*"` (which Spin
//     interprets as both http and https and would widen the https-only default).
//     `WildcardSubdomain("example.com")` renders the host component `"*.example.com"`.
//     Drift uses `Eq`/`Hash` on the atomics; rendering uses `render_spin_host`. Neither
//     re-parses. The input shorthand `"*"` expands to two atomics and consequently renders
//     as two explicit lines: `"http://*:*"` and `"https://*:*"`.
// Keep it dependency-free (no `http::Uri`, per the macro-crate constraint below).
//   pub fn canonicalize_outbound_host(entry: &str) -> Result<Vec<AtomicHost>, HostParseError>;
//   pub struct AtomicHost { pub scheme: Scheme /* Http | Https, CONCRETE — never "both" */,
//                       pub host: HostPat, pub port: Port /* Any | Exact(u16) */ }
// `"*"` -> [ {Http, *, *}, {Https, *, *} ] (two); `https://x` -> [ {Https, x, Exact(443)} ]
// (one); `https://x:*` -> [ {Https, x, Port::Any} ]. Both the manifest hosts AND the parsed
// `spin.toml` `allowed_outbound_hosts` are flattened through this into a `HashSet<AtomicHost>`,
// and DRIFT compares the two SETS. So `https://x:443` == `https://x`, `HTTPS`==`https`,
// `:*` == any-port, list order is irrelevant, AND `"*"`/`:*` round-trip
// (manifest one-entry -> two atomics == spin.toml two-lines -> two atomics). §5.4 pins a
// render-then-validate round-trip for BOTH `"*"` and `:*` (the generated values must
// report NO drift).
//
// DEPENDENCY CONSTRAINT: `canonicalize_outbound_host` lives in `manifest.rs`, which is
// **textually `include!`d into `edgezero-macros`** — a crate with **no `http` dependency**.
// So the canonicalizer/`validate_outbound_hosts` MUST be **dependency-free**: parse the
// authority with a small hand-rolled splitter (scheme `://` split, rsplit host:port,
// bracket-strip IPv6), **NOT** `http::Uri`. Using `http::Uri` here would force adding
// `http` to `edgezero-macros`'s `Cargo.toml` (and the include! then drags it into every
// build of the macro crate). Either keep it dependency-free (preferred) or the §7
// inventory must add `http` to `crates/edgezero-macros/Cargo.toml`. Preferred: no dep.

// Manifest gains: #[serde(default)] #[validate(nested)]
// pub capabilities: ManifestCapabilities,
//
// AND the TOP-LEVEL `Manifest` struct itself gains `#[serde(deny_unknown_fields)]`.
// Without it the strictness above is defeated one level up: `deny_unknown_fields` on
// `ManifestCapabilities` only catches a bad key INSIDE a correctly-spelled
// `[capabilities]` table. A misspelled SECTION — `[capabilites]`, `[capability]`,
// `[Capabilities]` — is an unknown top-level field, silently dropped, leaving
// `capabilities` at its `Default` (empty required+optional). That is fail-OPEN: the
// app declares a contract, the contract vanishes, and `ensure_capabilities` waves it
// through because `caps.required` is empty.
// #[serde(deny_unknown_fields)]
// pub struct Manifest { .. }
```

Every capability field is `#[serde(default)]`, so **schema-conforming** manifests parse
unchanged. This is deliberately narrower than "all existing manifests": the top-level
`#[serde(deny_unknown_fields)]` (above) is an intentional behaviour change — a manifest
carrying an **unknown top-level section** (a custom/misspelled `[...]` table that older
builds silently ignored) now **fails to parse**. That break is the fail-closed direction
and is inventoried here; any repo relying on unknown top-level sections for custom
metadata must move them under a modelled section.

**Top-level strictness is safe here** — `Manifest` already models every documented
section (`adapters`, `app`, `environment`, `logging`, `stores`, `triggers`), so
`deny_unknown_fields` rejects only genuinely-unknown sections, not valid ones. It is a
deliberate behaviour change: a stray/misspelled top-level section becomes a **hard parse
error** instead of a silent drop, which is the fail-closed direction for a
security-relevant contract. (`#[serde(skip)]` internals are unaffected — they are never
read from input.) §5.4 pins this with regression rows: a manifest whose only capability
declaration is under `[capabilites]` (transposed) must **fail**, not parse to an empty
contract; likewise `[capability]` and a stray unknown section.

**Top-level `deny_unknown_fields` is necessary but NOT sufficient — a `[capabilities]` table
misplaced at ANY depth would be silently dropped.** Per-struct `deny_unknown_fields` only
catches ONE level (`[app.capabilities]`), and chasing every level is whack-a-mole:
`[triggers.http.capabilities]`, `[environment.variables.capabilities]`,
`[adapters.axum.build.capabilities]` are two levels down, and `ManifestAdapter` can't even
take `deny_unknown_fields` (its `#[serde(flatten)]` legacy map is mutually exclusive with
it). **So the PRIMARY defense is a depth-independent reserved-key scan, not per-struct
strictness.** Before deserializing into `Manifest`, parse the input into a `toml::Value`
or `serde_json::Value` and recursively inspect table/object keys. The only accepted reserved
key is the exact lowercase top-level `capabilities`; any nested key for which
`key.eq_ignore_ascii_case("capabilities")`, and any non-lowercase top-level spelling, is a
hard error. The TOML and baked-JSON walkers share this key policy and array recursion. This
catches
`[app.capabilities]`, `[triggers.http.capabilities]`, `[environment.variables.capabilities]`,
`[adapters.axum.build.capabilities]`, and anything future, in one place, without touching
every struct and without the `flatten` conflict. (Top-level `deny_unknown_fields` still
guards misspelled top-level *sections* like `[capabilites]`; the two are complementary — the
scan owns the depth problem.) §5.4 adds rows: a `capabilities` table nested under `app`,
`triggers.http`, `environment.variables`, and `adapters.axum.build` must EACH **fail to
parse**, not silently drop the block and run with an empty contract.

#### 3.5.2 Adapter capability metadata

The `Capability` / `CapabilitySupport` enums are `#[non_exhaustive]` (a future capability
must not force every out-of-tree adapter to recompile-or-break), and `Adapter::capability`
carries a **default returning `CapabilitySupport::Unsupported`** for any capability an
adapter doesn't recognize — so an out-of-tree adapter compiled against an older core still
builds, and an unknown capability fails closed (Unsupported → a `required` mismatch
hard-fails) rather than failing to compile. The registry `Adapter` trait also reports typed target
resource facts through a defaulted `platform_metadata` method. This outbound spec does not change
or depend on the trait's store/config lifecycle methods:

```rust
// crates/edgezero-adapter/src/registry.rs — current (post-#269) shape
pub trait Adapter: Sync + Send {
    fn execute(&self, action: AdapterAction, args: &[String]) -> Result<(), String>;
    fn name(&self) -> &'static str;
    // Added by this spec. MUST carry a default body: without one, every existing
    // (and every out-of-tree) adapter compiled against an older core would fail to
    // build, and the intended "unknown capability ⇒ unsupported" contract would not
    // hold. The default returns `Unsupported`; in-tree adapters override it.
    fn capability(&self, _capability: Capability) -> CapabilitySupport {
        CapabilitySupport::Unsupported
    }
    // Target resource metadata, separate from behavioral capability support. The
    // default preserves unknown memory, population, and host-accounting facts.
    fn platform_metadata(&self) -> PlatformMetadata {
        PlatformMetadata::default()
    }
    // NOTE for in-tree overrides: an adapter that overrides `capability` REPLACES this
    // default — the default does not run for capabilities the override's `match` doesn't
    // name. `Capability` is `#[non_exhaustive]`, so every in-tree `match capability { .. }`
    // MUST end with `_ => CapabilitySupport::Unsupported`, or a capability added later
    // reads as some accidental value instead of the intended fail-closed `Unsupported`.

 // Existing non-outbound methods are elided. `ensure_capabilities` consults only
 // `capability(..)` for behavior gates. Resource-policy consumers consult
 // `platform_metadata()` independently.
}
```

This reference is intentionally partial. Existing non-outbound trait methods retain
their current ownership and behavior.

`PlatformMetadata` carries `PlatformFact` values for the memory ceiling, the maximum live inbound
request population charged to that memory domain, and whether host-owned ingress memory counts
toward the ceiling. Each known fact carries `PlatformResourceSource`; each unknown fact carries a
`PlatformUnknownReason`. `MemoryCeiling` itself carries exact primary bytes, an optional separately
published stack allowance, and `MemoryCeilingScope::{PerExecution, PerInstance}`.

Axum records all three facts as `Unknown(OperatorConfigured)`. Cloudflare records a platform-limit
memory fact of 128,000,000 bytes per instance while population and host accounting are
`Unknown(ProviderUnpublished)`. Its six-simultaneous-outbound-connection limit applies to
connections waiting for response headers within one invocation and is not evidence of an inbound
request population bound. Fastly records a platform-limit 128,000,000-byte heap plus a separate
1,000,000-byte stack per execution, a platform-limit population of one, and
`Unknown(ProviderUnpublished)` host accounting. Generic Spin records all three facts as
`Unknown(RuntimeConfigured)`. The explicit Akamai Functions Spin profile records a hosted-default
134,217,728-byte ceiling per execution, a hosted-default population of one, and
`Unknown(ProviderUnpublished)` host accounting. Generic Spin does not inherit that profile because
its deployment memory is runtime-configurable.

All adapters currently receive host-parsed requests. Provider-unpublished host parser, HPACK, and
framing allocations therefore remain unknown; guest-visible allocation accounting cannot replace
that missing provider fact. `PlatformMetadata::validate_memory_envelope` returns `Fits` only when
the ceiling, population, host accounting, scope, and any separate-stack requirement are complete
and compatible. A known minimum excess returns `Exceeds` even if another fact is unknown.
Otherwise, missing facts return `Indeterminate` with typed reasons and must not be treated as a
complete validation result.

The registry is CLI-owned, so runtime adapters also pass the same canonical `PlatformMetadata`
to the core-owned `App::build::<A>(platform)` before `Hooks::configure` runs. Application hooks
cannot replace this assembly step. `App::platform()` therefore
supports startup resource validation without linking CLI registration code into runtime artifacts.

Application assembly preserves the same platform contract for externally built routers through
`App::from_router::<A>(router, platform)`. Hook-based `App::build` first obtains the fallible
`Hooks::routes() -> Result<RouterService, EdgeError>` and delegates to that shared assembly path.
Route failure returns unchanged and skips configuration. Both paths install the application
name and selected platform before configuring exactly once, and reject a changed platform only
after successful configuration. Borrowed `App::state::<T>()` and `RouterService::state::<T>()`
read the existing registered state, including during configuration; they create no second registry.
The macro-generated `build_router` also returns Result, and callers must handle its failure.
This foundation changes no outbound dispatch or entrypoint assembly-error serving policy.

**Publication order:** adding the trait/default does not immediately advertise the matrix.
Each in-tree adapter inherits `Unsupported` until its outbound implementation, deterministic
contracts, and any required host evidence land. That adapter's exact override is committed
in the same phase. The completed repository has the matrix below; no intermediate branch
state may claim support for behavior that has not landed.

Capability matrix (all four adapters):

| Capability | Axum | Cloudflare | Fastly | Spin |
| --- | --- | --- | --- | --- |
| `outbound-http` | Native | Native | BestEffort⁹ | Native |
| `outbound-authority-override` | Native | BestEffort⁸ | Native | Unsupported[^spin-authority] |
| `outbound-batch-cancellation` | Native | BestEffort⁸ | BestEffort⁴ | BestEffort⁸ |
| `outbound-batch-completion-order` | Native | Native | BestEffort⁴ | Native |
| `outbound-batch-slot-isolation` | Native | Native | BestEffort⁴ | Native |
| `outbound-cache-bypass` | Native | Native | Native | Native |
| `outbound-complete-resource-accounting` | Unsupported[^resource-accounting] | Unsupported[^resource-accounting] | Unsupported[^resource-accounting] | Unsupported[^resource-accounting] |
| `outbound-connect-timeout` | BestEffort | BestEffort | Native[^connect-timeout] | BestEffort |
| `outbound-header-fidelity` | Native | BestEffort⁸ | Native | BestEffort⁸ |
| `outbound-deadlines` | Native | BestEffort⁸ | BestEffort¹ | BestEffort⁸ |
| `outbound-failure-diagnostics` | BestEffort | BestEffort | Native | Native |
| `outbound-image-optimizer` | Unsupported | Unsupported | BestEffort[^native-image-optimizer] | Unsupported |
| `outbound-flexible-phase-budget` | Native | Native | Native | BestEffort⁵ |
| `streamed-upload-deadlines` | Native | BestEffort⁸ | BestEffort² | BestEffort⁸ |
| `lazy-streamed-response-passthrough` | Native³ | Native | BestEffort⁶ | BestEffort⁷ |

[^native-image-optimizer]: Fastly single sends require optimizer entitlement and an explicit
    region, bodiless GET/HEAD and default caching. The synchronous call has no proved total
    blocking horizon; late returns become the original attributed 504. Viceroy returns typed
    `BadGatewayReason::ImageOptimizerUnavailable` (502). Buffered/streamed response caps,
    provenance and normalization are unchanged. Hosted behavior and performance remain unqualified.

[^spin-authority]: Spin's WASI HTTP authority is both the connection target and outgoing HTTP
    authority. EdgeZero rejects an explicit override before body polling or provider dispatch
    rather than silently retargeting the connection or ignoring the requested wire contract.

[^resource-accounting]: This capability means a complete pre-admission bound for process or
    isolate memory attributable to one outbound response, including provider parser and
    field-section materialization, informational responses, final headers, trailers,
    native receive chunks, guest buffers and spare capacity, decoder state, allocator
    metadata, and runtime copies. Current platform APIs do not expose or bound every term,
    so all four adapters report `Unsupported`. EdgeZero still enforces and documents its
    narrower guest-visible body limits and adapter-visible field limits: encoded bytes,
    decoded bytes, final Buffered bytes, upstream header fields before normalization plus
    EdgeZero's synthetic proxy marker, Brotli decoder-state charge, and emitted item shape. A caller
    requiring a complete RSS/isolate bound must declare this capability required and fail
    closed on every current target rather than treating the narrower arithmetic in §3.4.4
    as a complete memory guarantee.

¹ **Fastly `outbound-deadlines` is `BestEffort`, because it cannot be guaranteed on
every request.** Even with an already-registered/cached backend, any non-empty request body
has an unbounded guest-to-origin host-write interval: Fastly exposes no upload-write timer.
For a zero-length request body on the warm path, the dispatch/headers and response-read
portions have the documented deterministic overshoot bounds below (common-case
`total_ms ≥ 4` phase split; the sub-4 ms branch adds `total_ms`, see §4.3 "Net guarantee").
Separately, the **FIRST request to a new host** calls `Backend::builder(..).finish()`, a synchronous host
call that can block waiting for a service-wide dynamic-backend slot. In `send_all_until`, a cache miss
checks the absolute deadline and `BATCH_DISPATCH_SLACK_MAX` before entering `finish()`, which
prevents an already-delayed later slot from starting another registration. Nothing guest-side
can preempt a registration after it starts, so it may still overshoot before the post-registration
guard executes; on that path the guard checks the **absolute deadline FIRST** and returns an
**attributed `gateway_timeout` (504)** — a `finish()` that returns past the deadline is a
genuine expiry, not an EdgeZero bug (`internal` is reserved for slack exceeded *while time
remains*, §4.3). Either way the wall-clock overshoot happened, so the capability is still
`BestEffort`. Because `capability()` is a **static** value
that cannot distinguish cached from cold, the honest declaration is **`BestEffort`** — a
`required outbound-deadlines` therefore hard-fails on Fastly rather than passing a gate it
cannot actually honour for cold registration or body-bearing writes. Apps that accept
those gaps declare it **`optional`** (logged, never gated) and get the documented partial
bounds below.

**These dispatch/headers and response-read bounds hold once the backend is registered
(cached); they do not bound request-body transmission.** On the
**first** request to a new host, `Backend::builder(..).finish()` — a
synchronous host call that can block waiting for a service-wide dynamic-backend slot —
may overshoot after the batch pre-registration guard admits it and before the post-registration
guard immediately ahead of `send_async`. On that path the latter guard checks
the deadline first and returns an **attributed `gateway_timeout` (504)** for the actual
expiry (not `internal`); the wall-clock was still overshot, which is exactly why the
capability is `BestEffort` and not `BoundedCooperative` — see §4.3
*Honesty note — what the guard can and
cannot do*.
- **Single `send`** — `now` is snapshotted inline so there is no batch drift,
  and the post-registration **`BATCH_DISPATCH_SLACK_MAX` guard** applies to the gap between
  `dispatch_budget(req, now, None)` and `send_async` (backend lookup, possible
  `Backend::builder().finish()`, SDK request construction; see §4.3). Worst-case
  warm-path dispatch+headers overshoot is `BATCH_DISPATCH_SLACK_MAX + ms_rounding`; the
  window is typically narrower than a batch because there is no multi-slot preflight and
  dispatch loop. Response-body phase overshoot ≤ one between-bytes-timeout
  interval (§3.3.4). For a non-empty buffered or streamed request body, the upload write
  remains unbounded and sits outside these finite terms. **Streamed-upload-specific
  post-upload overshoot**: when the request
  body is `Body::Stream` and the upload drain leaves a tiny positive
  `budget.deadline.remaining()`, the post-upload headers wait can additionally
  cost up to one dispatch-time `first_byte_ms` interval before the cooperative
  check at the `wait()` boundary or the response-wrapper preemption fires
  (§4.3 "Response phase"). That overshoot is **one-shot**, not per-chunk —
  the response wrapper preempts at the first post-deadline read.
- **`start_batch_until` / `send_all_until`** — `batch_now` is shared across slots so the measured setup and
  host-timer portions of dispatch+headers carry
  `BATCH_DISPATCH_SLACK_MAX + ms_rounding` (≈ 26 ms when `total_ms ≥ 4`, §4.3
  "Dispatch-overhead slack"). A non-empty buffered body's unbounded host write proceeds
  after `send_async` has returned, so it does not prevent later dispatch calls, but the slot
  cannot complete until that background transmission and its response progress. Response-body
  phase **once a slot is actively draining** is still ≤ one between-bytes-timeout — but the slot's **observed
  completion** can additionally be delayed while previously selected response bodies drain.
  That selection/drain delay is what the separate
  `outbound-batch-slot-isolation` capability owns (footnote 4); the
  `outbound-deadlines` bound here is on the active-drain phase only, not on
  total observed wall-clock across the batch.

The finite terms above are hard adapter constants, not "scales with preflight"; cold
registration and request-write completion remain explicitly unbounded. `Native` is reserved
for adapters with no such caveat — this rubric lets future adapters be judged consistently
without quiet downgrading. A new adapter unable to honour a capability declares
`Unsupported` and is caught at build time. The batch *buffered-body* cross-slot
caveat (selected-body-drain false 504s) is **not** within this capability — that one is
`outbound-batch-slot-isolation` (footnote 4), so each label means exactly one thing.

² Fastly has no guest primitive to preempt a stalled `stream.next().await` while feeding
a streamed REQUEST body via `send_async_streaming` (§4.3). **Both phases are unbounded
on Fastly:** (a) the *source pull* — a source stream that never yields the next chunk
cannot be preempted; and (b) the *host write* — `between_bytes_timeout` is documented as
**receive-side only** (it bounds the gap between bytes *received from origin*) and does
**not** bound guest-to-origin writes, so it gives no inter-chunk guarantee on the upload
path. (An earlier draft of this footnote claimed `between-bytes-timeout` still bounds
upload inter-chunk gaps — that is wrong; §4.3 and §8 risk 7 are correct.) The only
adapter-side bound is the cooperative `budget.deadline.is_expired()` check **between**
chunks. This is `BestEffort` — no documented preemption bound — and is exposed as the
separate
`streamed-upload-deadlines` capability so apps that need real-time enforcement on this
specific path declare it required and get a hard build failure on every BestEffort target,
including Fastly and Spin, per §3.5.3.
Apps that buffer their request bodies before calling `send` are unaffected **on the
source-pull axis only** — buffered uploads use `Body::Once` with no `stream.next().await`.
They are **NOT** exempt on the **host-write** axis: Fastly's `connect_timeout` ends at TLS
setup and `first_byte_timeout` starts at *"request sent"*, so the interval in which the
host pushes the buffered body to the origin is bounded by **no** Fastly timer, and
`between_bytes_timeout` is receive-side only. An origin that completes the handshake then
stops reading stalls that write unbounded, and the guest cannot abort a dispatched
`PendingRequest` (§3.3.3). Buffered uploads therefore fall under `outbound-deadlines`,
which is **`BestEffort` on Fastly** (footnote 1) — a label that already covers this gap;
buffering narrows the exposure to the write phase, it does not remove it.

[^connect-timeout]: Fastly declares its independent provider-backed connect setting Native,
not hosted timing qualification. Viceroy does not enforce connect expiry; hosted precision and
provider DNS/TLS phase coverage remain unqualified. This does not establish blocking-call
preemption or promote `outbound-deadlines`. Other adapters accept the setting at BestEffort.
Keep connect settings as configuration constants because Fastly includes them in backend identity
and different settings select different connection pools.

⁵ `outbound-flexible-phase-budget` describes the absence of an artificial aggregate-budget
split, not prompt host interruption. Fastly's B31 timers are ceiling-rounded from the original
budget/configured timeout. Without an explicit connect setting, no phase receives a shorter
share; an explicit connect timeout never shortens the response-head budget. Fastly therefore
declares this capability Native while deadlines, cancellation and hosted timing retain their
separate limitations. Spin runs an outer monotonic total race, but WASI permits any
`RequestOptions` phase-timer setter to return `NotSupported`. In that case an opaque host
default can fail earlier than the configured total budget, so the static capability is
`BestEffort` even though the guest-visible outer race remains. Promotion requires a target
whose three setters are guaranteed or a host API that disables independent defaults.

⁴ `outbound-batch-slot-isolation` is `BestEffort` on Fastly for two direct cross-slot reasons.
**(a) Selected response-body drain** (§3.3.4): a slot whose own
`budget.deadline` would have covered its body in isolation can still return
`gateway_timeout`, or remain unresolved at the observation cutoff, because another selected body
monopolised the guest before the next `select_handles` call. Selection is not input-ordered, but
body consumption is still one selected slot at a time. **(b) Cold sequential registration**
(§4.3): a first-time `Backend::builder(..).finish()` can block without a guest-side bound,
preventing later slots from being dispatched. A non-empty buffered upload has no finite
guest-to-origin write bound and can leave its own slot unresolved, but after `send_async` returns
it does not by itself block later dispatch or selection of another ready handle in the active
group.

Selected-body delay becomes smaller for small response bodies. Small responses do not repair
cold registration, and a small request body still has no documented write-time bound for its own
slot. Consequently the
spec makes no general "typical small-body fan-outs are unaffected" claim. Apps that need
cross-slot result isolation declare this capability required and get a hard build failure on
Fastly per the "required + BestEffort = hard fail" rule (§3.5.3). On Axum/CF/Spin,
the completion driver polls complete per-slot exchanges concurrently, so isolation is `Native`.

³ `lazy-streamed-response-passthrough` captures whether
`OutboundResponse::into_response()` delivers a streamed upstream body to the platform
response **without whole-body buffering**. Axum and Cloudflare are `Native`; Fastly and Spin are
`BestEffort` under footnotes 6 / 7 pending end-to-end target evidence. Axum runs the non-`Send`
portable stream directly on the connection's `LocalSet` and yields one frame under Hyper demand;
unit and raw-socket tests prove first-frame delivery before source EOF. Socket/client completion
and collateral HTTP/1 deadline closure belong to the separate response-egress capabilities and
remain BestEffort.

⁶ Fastly uses an undecorated, send-owning entrypoint. EdgeZero receives the request and owns
`stream_to_client`, writes portable chunks with short-write accounting, and closes or abandons the
body handle exactly once. The cell remains `BestEffort` because synchronous source polls and host
writes cannot be preempted, and a consuming `finish` failure leaves no handle to abandon.

⁷ Spin returns EdgeZero's raw `SpinResponse` and keeps the WASI response, body, and result writers
inside one spawned coordinator. It preserves lazy production, accounts accepted prefixes, races
pending writes against the absolute deadline, and destroys the response on failure. The cell
remains `BestEffort` because guest cancellation does not establish a deployed finite host-teardown
or end-client-completion bound. The hand-built outbound request path remains independently
`BestEffort` per footnote 8.

⁸ **Spin/Cloudflare deadline and header-fidelity caveats.** Spin has a monotonic timer and can race the
guest-visible exchange, but Component Model cancellation is cooperative. Dropping a
`FutureWriter` that has not written launches a background default write, and dropping a
canonical-ABI subtask does not establish a documented one-tick host teardown bound. The
adapter therefore implements explicit request/response completion protocols (§4.4) and
returns a timeout when its timer wins, while `outbound-deadlines` and
`streamed-upload-deadlines` remain `BestEffort` until host-observed runtime tests prove
bounded teardown for stalled upload and response paths. A local Spin 4.1 SDK-only WASI control
observes `Connection` removed before guest normalization while a nominated extension field remains.
Spin preserves the bytes and boundaries exposed by the host, but cannot establish original raw
header fidelity or filter hidden nominations, so `outbound-header-fidelity` is `BestEffort`.
The stronger raw-header contract in §5.4 is unchanged; adapter-visible injection tests do not
prove host-original fidelity. This local characterization is not hosted qualification.
Cloudflare wires one owned `AbortController` through the final fetch options and body wrapper,
but the PR has no deployed host-observed cancellation artifact proving a finite bound. Its
`outbound-deadlines` and `streamed-upload-deadlines` cells therefore remain `BestEffort` until
that evidence exists. Cloudflare's separate `BestEffort` header-fidelity cell reflects workerd's loss of raw octets and
original non-`set-cookie` field boundaries; its response-out runtime can also recompute or
ignore `Content-Length` for a streamed passthrough. EdgeZero uses `EncodeBody::Manual` to
preserve already encoded bytes and visible `Content-Encoding`, but it does not claim an
exact downstream-wire length where Workers owns framing.

⁹ **Fastly `outbound-http` requires service enablement.** The adapter implements arbitrary
dynamic destinations, but Fastly disables dynamic backends by default and the local CLI has
no authoritative service-entitlement query. A static capability result therefore cannot
promise that the selected deployment can issue any request. The current cell is
`BestEffort`: optional use is supported with an explicit warning, while a required
declaration fails closed. Trusted Phase 6 live probes characterize enabled and disabled
services; promotion to `Native` requires a separately reviewed deployment preflight that
proves enablement for the selected service.

#### 3.5.3 Build / startup enforcement

`ensure_capabilities` is an **outbound runtime gate**, not the owner of every CLI lifecycle.
It runs before shell or registry dispatch for `build` / `serve` / `deploy` /
`deploy --staging`, and before the Axum `demo` runtime starts. The outbound-scoped adapter
dispatch entry points, `execute_runtime(..)` and `execute_capture_runtime(..)`, accept only an owned
`ResolvedRuntime` plus adapter arguments. They derive the canonical adapter identity and
action from that runtime and call the same action-aware gate **before** dispatching to its
already resolved shell or registry target. This is required because
`execute_capture_runtime(..)` owns a separate `run_shell_tee(..)` branch and can otherwise bypass
a gate placed only in `execute_runtime(..)`. `auth *`, `EmitVersion`, `Healthcheck`, and `Rollback`
are operational actions rather than construction/deployment of the current manifest's
runtime and remain exempt; the latter three may be invoked without any manifest contract.
`provision` and every `config` subcommand are outside this outbound specification. Their
owning store/capability specifications decide whether they participate in any broader
cross-capability gate.

```rust
// crates/edgezero-cli/src/adapter.rs
// Keep the action classification exhaustive over today's Action variants. A newly added
// action must be deliberately classified here; it must not inherit an accidental default.
fn produces_current_runtime(action: Action) -> bool {
    match action {
        Action::Build | Action::Deploy | Action::DeployStaging | Action::Serve => true,
        Action::AuthLogin
        | Action::AuthLogout
        | Action::AuthStatus
        | Action::EmitVersion
        | Action::Healthcheck
        | Action::Rollback => false,
    }
}

fn ensure_action_capabilities(runtime: &ResolvedRuntime) -> Result<(), String> {
    if !produces_current_runtime(runtime.action()) {
        return Err("operational action entered outbound runtime dispatcher".to_string());
    }
    ensure_capabilities(
        runtime.adapter_name(),
        ManifestContract::from_opt(runtime.manifest()),
    )
}

// Outbound-scoped dispatch path 1. Gate BEFORE branching to the resolved target.
pub fn execute_runtime(
    runtime: ResolvedRuntime,
    adapter_args: &[String],
) -> Result<(), String> {
    ensure_action_capabilities(&runtime)?;
    // Existing shell-command / registry dispatch follows. The registered-adapter branch
    // lives in a private helper so execute_capture can reuse it without gating twice.
    execute_after_gate(runtime, adapter_args)
}

// Outbound-scoped dispatch path 2. This owns a distinct shell/tee branch, so it gates too.
pub fn execute_capture_runtime(
    runtime: ResolvedRuntime,
    adapter_args: &[String],
) -> Result<Option<String>, String> {
    ensure_action_capabilities(&runtime)?;
    if let ResolvedAdapterTarget::Shell(shell) = runtime.target() {
        // Command/root/environment/bind setup is already stored in `shell`; this branch
        // does not re-run `manifest_command`, target discovery, or manifest parsing.
        return run_shell_tee(shell, adapter_args).map(Some);
    }
    // Call the private already-gated registry path, NOT public execute_runtime(..): calling the
    // public entry point would duplicate optional-capability warnings. Pass the complete
    // resolved pair so the registry branch executes `runtime.target` and preserves
    // manifest-present/absent diagnostics without rediscovery.
    execute_registered_after_gate(runtime, adapter_args)?;
    Ok(None)
}

// crates/edgezero-cli/src/demo_server.rs — no manifest FILE exists; read the
// manifest baked in by `app!` (Hooks::manifest).
#[cfg(feature = "demo-example")]
pub fn run_demo() -> Result<(), String> {
 // baked ('static): BakedManifest -> ManifestContract via as_contract
    ensure_capabilities("axum", <App as Hooks>::manifest().as_contract())?;
    /* …Axum runner… */
}

```

There is deliberately no separate `adapter_name` or `action` argument on either outbound
dispatcher. The resolver records the canonical adapter identity and requested action in
`ResolvedRuntime`; the gate, registry lookup, shell diagnostics, and
`AdapterAction` conversion all consume those same fields. Resolver-produced values are the
only construction path exposed outside `manifest_source`, so a caller cannot gate adapter A
or action X and then dispatch adapter B or action Y. The private post-gate helpers likewise
accept the complete runtime rather than duplicate identity arguments. The pre-existing
`execute(..)` / `execute_capture(..)` operational path remains available to auth, version,
healthcheck, and rollback and never accepts `ResolvedRuntime`.

`run_demo` is feature-gated (`demo-example`) and always selects Axum implicitly, so its
gate hardcodes the adapter name and reads the **baked** manifest rather than a file. The
two adapter dispatch entry points plus `run_demo` are exhaustive for the outbound runtime
gate; unrelated CLI lifecycles are deliberately absent. The exact private-helper split may
follow the current module, but the invariant is normative: each public dispatch path gates
exactly once before either shell or registry work.

`ensure_capabilities` itself reads from the **registry** (not from `Adapter::execute`)
because capability metadata is the trait fact `capability(Capability) ->
CapabilitySupport`, and the registry is where adapter implementations are looked up
by name. That means **shell-overridden adapters still get checked**: even if the
manifest configures `[adapters.<name>.commands.build]` so dispatch never reaches
`Adapter::execute`, the gate still consults the registered adapter's `capability(..)`
tuple — the shell override only routes the *action*, it does not opt out of the
*manifest contract*.

**Missing-from-registry policy.** If `registry::get_adapter(adapter_name)` returns
`None`, the policy depends on whether the manifest declares any required or optional
capabilities:

| Manifest `[capabilities]` shape | Adapter in registry? | Outcome |
| --- | --- | --- |
| absent or empty (`required = []`, `optional = []`) | no | `log::warn!` "capability check skipped (no capabilities declared)" — proceed |
| **any `required`** entry | no | **hard failure**: `Err("adapter '<name>' is not in the registry; cannot verify REQUIRED capabilities. …")` |
| **only `optional`** entries (no `required`) | no | `log::warn!` "cannot verify its OPTIONAL capabilities — proceeding, since optional capabilities never hard-fail" — proceed |
| absent / empty | yes | proceed (loop bodies trivially pass) |
| has entries | yes | check each per the rubric below |

This preserves the "required capabilities fail early" contract while honouring
"optional never hard-fails" (§3.5.3) — an unverifiable *optional* capability warns and
proceeds, exactly as a known-degraded optional one does; only an unverifiable **required**
capability is fatal. It also keeps the brand-new-shell-only-adapter ergonomics for the
*no-capabilities* case (e.g. a contributor wiring a new edge platform via shell-out,
before they've written the adapter stub). An app that declares a **required** capability
needs a registered adapter that can answer the `capability(Capability) ->
CapabilitySupport` question; there is no silent bypass of a required contract.

Commands covered by the outbound gate sites above:

| Command/action | Entry point | Gate site |
| --- | --- | --- |
| `edgezero build` | `run_build` resolves `Action::Build` → `execute_runtime(runtime, ..)` | `execute_runtime(..)` — **gated** |
| `edgezero serve` | `run_serve` resolves `Action::Serve` → `execute_runtime(runtime, ..)` | `execute_runtime(..)` — **gated** |
| `edgezero deploy` | `run_deploy` resolves `Action::Deploy` → `execute_runtime(runtime, ..)` or, for captured Fastly output, `execute_capture_runtime(runtime, ..)` | whichever outbound-scoped dispatcher is selected — **gated before its shell branch** |
| `edgezero deploy --staging` | `run_deploy` resolves `Action::DeployStaging` → `execute_runtime(runtime, ..)` | `execute_runtime(..)` — **gated** |
| `edgezero auth login` / `logout` / `status` | existing `run_auth` → existing `execute(adapter, action, manifest, ..)` | **EXEMPT** (credential + read-only class); no paired resolver migration |
| version emission / healthcheck / rollback | existing operational call sites → existing dispatcher | **EXEMPT** — no paired resolver or manifest requirement |
| `edgezero demo` (feature `demo-example`) | `run_demo` → Axum runner. `run_demo()` takes **no path or loader** and reads no manifest file, so a file-based gate is impossible. **Locked resolution — gate on baked manifest metadata via a new `Hooks` accessor** (see below) | `run_demo()` calls `ensure_capabilities("axum", <App as Hooks>::manifest().as_contract())` before the Axum runner starts |

**The `demo` gate needs a baked-manifest accessor — `app!` must emit one.**
`run_demo()` (`crates/edgezero-cli/src/demo_server.rs`) hardcodes `run_app::<App>()` for the
concrete `app_demo_core::App` (a **struct**, so it cannot be a trait bound), so a test cannot
inject a crafted `Hooks`. **Add a PURE gate helper**, not a generic `run_demo`:

```rust
// edgezero-cli — no server start, so a test can call it directly and cheaply.
// NOT feature-gated: this helper and its test are compiled UNCONDITIONALLY (they do not
// live behind `#[cfg(feature = "demo-example")]`), so the row runs under the plain
// `cargo test --workspace --all-targets` CI gate. Only `run_demo()` itself — which pulls
// in the `app-demo` example — stays behind `demo-example`; the pure gate does not depend
// on the example, only on the `Hooks` trait, so keeping it always-compiled is free.
pub(crate) fn demo_capability_gate<A: Hooks>() -> Result<(), String> {
    ensure_capabilities("axum", <A as Hooks>::manifest().as_contract())
}
```

`run_demo()` (behind `demo-example`) calls `demo_capability_gate::<app_demo_core::App>()?`
**before** `run_app`. The failure test calls `demo_capability_gate::<TestApp>()` directly
with an in-crate `TestApp` — no `demo-example` feature, no blocking server on the success
path — so it is exercised by the default test command. **`TestApp` must override `manifest()`, not just `manifest_json()`:** the default
`manifest()` returns `Absent` (a static in the trait default would be shared across impls), so
overriding only `manifest_json()` would leave the gate seeing `Absent` and proceeding. `TestApp`
overrides `manifest()` to return `Manifest::from_baked_json(<crafted-json>)`.
`run_demo` has no path, no `ManifestLoader`, and no way to find `edgezero.toml` at runtime. But
the `app!` macro **already parses, validates, and serializes the manifest at compile
time** (`crates/edgezero-macros/src/app.rs`: `manifest.finalize()` →
`serde_json::to_string(&manifest)` → `manifest_json_lit`) — it just embeds that JSON for
the router and never exposes it. Today `Hooks`
(`crates/edgezero-core/src/app.rs`) has `routes()` / `stores()` / `name()` and **no
manifest accessor**, so the gate has nothing to consult. Add one:

```rust
// edgezero-core/src/app.rs — extend the existing Hooks trait.
pub trait Hooks {
 // …existing: build_app / configure / name / routes / stores…

 /// Raw manifest JSON baked in at compile time by `app!`.
 /// Default `None` for hand-written `Hooks` impls that never ran the macro.
    fn manifest_json() -> Option<&'static str> { None }

 /// Parsed + finalized, cached view of the above.
 ///
 /// **The default MUST be `Absent` — it must NOT hold a cache.** A `static` declared
 /// inside a trait default method body is **one item shared by every implementor**,
 /// not one per `Self` (items in generic fns are not monomorphized — Rust Reference).
 /// A caching default would therefore let the FIRST app to call `manifest`
 /// populate the value every OTHER app reads — capability checks against the wrong
 /// manifest. Proven: two impls relying on such a default both returned the first
 /// impl's value. The cache lives in each **macro-generated impl** instead (below),
 /// where the `static` is a distinct item per impl.
    fn manifest() -> BakedManifest { BakedManifest::Absent }
}

// edgezero-core/src/manifest.rs
//
// THREE states, not `Option`. `Option<&Manifest>` conflates "this app has no baked
// manifest" (legitimate: a hand-written `Hooks`, no macro → no capability contract →
// proceed) with "the baked manifest is CORRUPT" (an adapter/macro contract bug). If
// both collapse to `None` and `ensure_capabilities` treats `None` as permission to
// proceed, a malformed contract **silently disables required-capability enforcement**
// — it fails OPEN. This enum makes that unrepresentable.
// `#[non_exhaustive]`: a future state (e.g. a lazily-parsed variant) must not silently
// pass a match written today. Matches in OTHER crates (the CLI gate) therefore need a
// `_` arm, and that arm MUST fail closed (treat an unknown state as "cannot verify →
// refuse"), never proceed — see `ensure_capabilities`.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum BakedManifest {
 /// No `app!`-baked manifest (hand-written `Hooks`). No capability contract.
    Absent,
 /// `manifest_json` returned Some, but it did not parse/finalize. An
 /// adapter/macro contract bug: the JSON came from `serde_json::to_string` on an
 /// already-validated `Manifest`, so this is unreachable unless the macro is broken.
    Malformed(&'static str),   // static reason, for the diagnostic
 /// Successfully parsed + finalized.
    Present(&'static Manifest),
}

impl Manifest {
 /// Parse baked JSON and rebuild derived state (`finalize`). Returns
 /// `BakedManifest::Malformed` — never `Absent` — on failure, so a corrupt
 /// contract can never be mistaken for "no contract".
    pub fn from_baked_json(json: &'static str) -> BakedManifest { /* … */ }
}

// What `app!` GENERATES per app — each impl gets its OWN `manifest` fn, hence its
// OWN `static`, hence a genuinely per-app cache.
//
// TWO requirements on the generated code:
// 1. FULLY-QUALIFIED PATHS. This expands in the DOWNSTREAM crate, which may not have
// `Manifest` or `OnceLock` in scope (or may shadow them). Macro output must name
// `::edgezero_core::manifest::Manifest`, `::std::sync::OnceLock`, etc. — never a
// bare `Manifest`/`OnceLock`. (The snippet below is written qualified for exactly
// this reason; do not "tidy" it into short paths.)
// 2. FAIL CLOSED on a malformed baked contract — see `BakedManifest` below.
impl ::edgezero_core::app::Hooks for MyApp {
    fn manifest_json() -> Option<&'static str> { Some(r#"{…baked…}"#) }

    fn manifest() -> ::edgezero_core::manifest::BakedManifest {
 // per-IMPL: a distinct static item, because this fn is generated per impl.
        static CACHE: ::std::sync::OnceLock<::edgezero_core::manifest::BakedManifest> =
            ::std::sync::OnceLock::new();
        *CACHE.get_or_init(|| {
            match <Self as ::edgezero_core::app::Hooks>::manifest_json() {
                None => ::edgezero_core::manifest::BakedManifest::Absent,
                Some(json) => ::edgezero_core::manifest::Manifest::from_baked_json(json),
            }
        })
    }
 // …routes/stores/etc…
}

// edgezero-core/src/manifest.rs — the accessor CANNOT parse+finalize itself, because
// `Manifest::finalize` is `pub(crate)` and the `app!`-generated `manifest` lives in
// the DOWNSTREAM crate, which can't reach it. Core owns the parse+finalize:
impl Manifest {
 /// Parse baked JSON and rebuild derived state (`finalize`).
 /// Returns `Malformed` — NEVER `Absent` — on failure, so a corrupt contract can
 /// never be mistaken for "no contract" (fail closed, see `ensure_capabilities`).
    pub fn from_baked_json(json: &'static str) -> BakedManifest {
        // SAME pipeline as `try_load_from_str`: parse -> VALIDATE -> finalize.
        // Skipping validate() would fail OPEN: `{}` is valid JSON and parses to a
        // default Manifest with EMPTY capabilities, so an invalid-but-parseable
        // contract would become `Present` and the gate would proceed against no
        // required capabilities. finalize() only rebuilds derived logging state — it
        // is NOT validation. A parse OR validation failure is a contract bug -> Malformed.
        let value: serde_json::Value = match serde_json::from_str(json) {
            Ok(value) => value,
            Err(_) => return BakedManifest::Malformed("baked manifest did not parse"),
        };
        if reject_reserved_capability_keys_json(&value).is_err() {
            return BakedManifest::Malformed("baked manifest has misplaced capabilities");
        }
        let mut manifest: Manifest = match serde_json::from_value(value) {
            Ok(manifest) => manifest,
            Err(_) => return BakedManifest::Malformed("baked manifest did not parse"),
        };
        if manifest.validate().is_err() {
            return BakedManifest::Malformed("baked manifest failed validation");
        }
        manifest.finalize(); // pub(crate) — reachable here, inside core
        // Leaked into a 'static: parsed once per process behind the generated
        // per-impl OnceLock, and the result must outlive the call.
        BakedManifest::Present(Box::leak(Box::new(manifest)))
    }
}
```

> **`from_baked_json` is `#[doc(hidden)]` macro-support API — call it AT MOST ONCE per
> process.** Each successful call `Box::leak`s a `Manifest` into a `'static`; the generated
> `app!` code invokes it exactly once behind a per-impl `OnceLock`, so the leak is bounded
> to one allocation per app. It is `pub` only because the macro expands in the app's crate,
> **not** an invitation for arbitrary callers — a hand-written caller that invokes it per
> request would leak unboundedly. The doc-comment states the once-per-process contract and
> the type is `#[doc(hidden)]`; direct use is out of contract.

- **`app!` MUST emit BOTH methods explicitly.** The macro's generated `impl Hooks`
  cannot rely on the trait defaults: `crates/edgezero-macros/src/app.rs` sets
  **`clippy::missing_trait_methods = deny`** (verified — a generated impl that omits a
  defaulted method is a hard clippy error: *"missing trait method provided by default"*).
  So the macro emits `manifest_json()` (returning `Some(#manifest_json_lit)`) **and**
  `manifest()` (the `OnceLock` + `from_baked_json` body above), exactly as it already
  emits `configure`/`build_app` for the same reason. **Any hand-written `Hooks` impl in
  the codebase must also emit both** (or locally `#[allow]` the lint) — "additive and
  defaulted" is **not** free here.
- **Reparsing JSON alone is WRONG — it skips `finalize()`.** `Manifest::finalize()`
  rebuilds derived state (e.g. resolved routes) that is **not** in the serialized JSON,
  and several fields are `#[serde(skip)]`. A bare `serde_json::from_str` yields a
  half-built `Manifest`. Hence `from_baked_json` calls `finalize()` — and hence it must
  live in **core** (only core can call the `pub(crate)` `finalize`), not in the generated
  downstream impl.
- **Ownership / lifetime — the cache MUST live in the generated impl, never in the trait
  default.** The JSON is a `&'static str` in the binary. The `OnceLock` is a
  function-local `static` inside **each generated `manifest()`**; because every impl
  emits its own `manifest()` fn, each gets a **distinct** `static` — a genuine per-app
  cache, parse paid once per process. **A `static` in the trait DEFAULT body is shared
  by all implementors** (items inside generic fns are not monomorphized), so a caching
  default would serve app A's manifest to app B. This was **empirically proven** with two
  impls relying on such a default: both returned the first one's value. Hence the default
  is `BakedManifest::Absent`, and a single core-global `OnceLock` is likewise rejected. *(This is a second,
  independent reason the macro must emit `manifest()` explicitly — beyond the denied
  `clippy::missing_trait_methods`.)*
- **Failure mode — FAIL CLOSED, and the two failures are distinct.** `manifest()`
  returns a three-state `BakedManifest`, never an `Option`, because `Option` conflates
  two opposite situations: `Absent` (hand-written `Hooks`, no macro → genuinely *no
  capability contract* → `ensure_capabilities` short-circuits `Ok(())`, the same "no
  manifest" policy as §3.5.3) versus `Malformed` (the JSON was baked but doesn't
  parse → an `app!`/core contract bug). If both were `None` and `None` meant "proceed",
  **a corrupt baked contract would silently disable required-capability enforcement** —
  the gate would report success precisely when it can no longer verify anything.
  `Malformed` therefore **hard-fails** with an actionable message. A gate that fails
  open on unreadable input is worse than no gate.
- **Test seam:** capability-gate failure tests drive `demo` with a **test-only `Hooks`
  impl** overriding `manifest_json()` to return crafted JSON (which then flows through
  the real `from_baked_json` + `finalize`) — no file, no macro re-expansion. This is why
  `manifest_json()` is a trait method with a default, not a free function or bare `const`.
  (The test impl must also emit `manifest()` — or `#[allow(clippy::missing_trait_methods)]`
  — per the lint above.)

Commands **not** covered (and why):
- `edgezero new` — generates source files; no adapter is selected, so capabilities
  cannot be checked. The scaffold itself is identical across adapters.
- `edgezero auth *` — **exempt by command class** (credential; §3.5.3 table), so the
  gate never runs for it regardless of manifest presence. (Independently, a genuinely
  absent manifest is `BakedManifest::Absent` ⇒ no capability contract ⇒ `Ok(())`; a
  *malformed* one hard-fails. Documented in the rustdoc.)

**Support-level enforcement ladder (what `required` means).** `capability()` returns one of `Native` > `BoundedCooperative` > `BestEffort` > `Unsupported`. A capability in `required` is satisfied by **`Native` or `BoundedCooperative`** (both are *real* enforcement — `BoundedCooperative` has a precisely documented, deterministic bound); it **hard-fails** on `BestEffort` (real-world deviation the app must opt into) or `Unsupported`. `optional` never hard-fails — a `BestEffort`/`Unsupported` optional capability is logged, not gated. **Apps that require the documented outbound-deadline guarantee declare `outbound-deadlines` `required`.** No adapter reports `BoundedCooperative` for that capability, so the declaration is currently accepted only on Axum; it hard-fails on Cloudflare, Fastly, and Spin. A separate `outbound-deadlines-exact` capability is unnecessary.

**Historical (pre-#269) shape — now superseded (PR #269 has merged to main):**
Before #269 landed, `Command::{Build, Serve, Deploy, Dev}` all dispatched through
the registry's `Adapter::execute(AdapterAction::{Build, Serve, Deploy}, ..)` plus
`Command::Dev`'s implicit-Axum runner, and the gate went at the top of each of
those four handlers (or the equivalent helper they called). #269 collapsed the
runtime-producing actions into the single `execute(..)` dispatcher; `demo` remains
the second outbound runtime gate.

```rust
// NOTE: takes an already-parsed manifest, NOT a `ManifestLoader`. The `demo` gate has
// no manifest *file* to load — it reads the manifest baked in by `app!` via
// `<App as Hooks>::manifest` (see the demo row above). File-backed callers pass
// `Present`/`Absent` from their loader; `demo` passes the baked `BakedManifest`.
//
// FAIL CLOSED. `Absent` (no contract) proceeds; `Malformed` MUST NOT — an earlier
// draft used `Option` and treated `None` as permission to proceed, so a corrupt baked
// contract silently disabled required-capability enforcement. A capability gate that
// fails open on malformed input is worse than no gate: it reports success.
// INPUT TYPE: a LIFETIME-BEARING contract, NOT `BakedManifest`. File-backed runtime
// sites hold a **local** `&Manifest` borrowed from a loader — those are not
// `'static`, so they cannot be wrapped in `BakedManifest::Present(&'static Manifest)`.
// Only `run_demo` has a `'static` (baked) manifest. So the gate accepts a borrow of any
// lifetime, and `BakedManifest` (which is `'static`) converts INTO it:
//
// #[non_exhaustive]  // future states must fail closed in the cross-crate CLI match
// pub enum ManifestContract<'a> {
// Malformed(&'static str), // corrupt baked contract → fail closed
// None, // no contract → proceed (legit: no manifest)
// Present(&'a Manifest), // any lifetime — file-backed OR baked
// }
// impl BakedManifest {
// pub fn as_contract(&self) -> ManifestContract<'_> { /* Absent→None, Malformed→Malformed, Present→Present */ }
// }
// impl<'a> ManifestContract<'a> {
// pub fn from_opt(manifest: Option<&'a Manifest>) -> Self {
//     manifest.map_or(Self::None, Self::Present)
// }
// }
// `ManifestContract` + `as_contract` are public because the generated demo app lives
// outside edgezero-core. File-backed callers build `Present(local_ref)` / `None`;
// `run_demo` calls `<App as Hooks>::manifest.as_contract`.
// `ensure_capabilities` is `pub(crate)` because `run_demo` imports it from another
// edgezero-cli module.
pub(crate) fn ensure_capabilities(
    adapter_name: &str,
    manifest: ManifestContract<'_>,
) -> Result<(), String> {
    let manifest = match manifest {
 // No manifest ⇒ no capability contract to enforce. Legitimate.
        ManifestContract::None => return Ok(()),
 // Corrupt baked contract ⇒ we cannot know what was required. Refuse.
        ManifestContract::Malformed(reason) => {
            return Err(format!(
                "capability check aborted: {reason}. This is an EdgeZero/app! contract \
                 bug — the baked manifest is unreadable, so required capabilities \
                 cannot be verified. Refusing to proceed rather than silently skipping \
                 enforcement."
            ));
        }
        ManifestContract::Present(manifest) => manifest,
 // `ManifestContract` is `#[non_exhaustive]`; a future state we don't recognize is
 // treated like `Malformed` — we cannot verify the contract, so we FAIL CLOSED.
        _ => {
            return Err(
                "capability check aborted: unrecognized manifest-contract state. \
                 Refusing to proceed rather than skipping enforcement."
                    .to_string(),
            );
        }
    };
    let caps = &manifest.capabilities;
    let Some(adapter) = registry::get_adapter(adapter_name) else {
 // Missing-from-registry policy (see table). If the manifest
 // declares no capabilities, we can't verify anything anyway — log
 // and proceed so brand-new shell-only adapters work before a stub
 // is wired. Optional declarations still warn and proceed because optional never
 // hard-fails; only a REQUIRED declaration is unverifiable and must fail closed.
        if caps.required.is_empty() {
            // No REQUIRED capabilities to verify. Optional ones can't be verified either,
            // but "optional never hard-fails" (§3.5.3) — so warn and proceed rather than
            // erroring. A hard fail here would break an optional-only manifest.
            if caps.optional.is_empty() {
                log::warn!(
                    "adapter '{adapter_name}' not in registry; capability check skipped (no capabilities declared)",
                );
            } else {
                log::warn!(
                    "adapter '{adapter_name}' not in registry; cannot verify its OPTIONAL \
                     capabilities — proceeding, since optional capabilities never hard-fail",
                );
            }
            return Ok(());
        }
        // At least one REQUIRED capability and no metadata to check it against → fail closed.
        return Err(format!(
            "adapter '{adapter_name}' is not in the registry; cannot verify REQUIRED \
             capabilities. Register an adapter stub that returns capability metadata, or \
             move those entries to `optional`.",
        ));
    };

    // POSITIVELY accept only `Native | BoundedCooperative` for a REQUIRED capability.
    // `CapabilitySupport` is `#[non_exhaustive]`; matching the two acceptable values and
    // routing EVERYTHING else — `BestEffort`, `Unsupported`, and any FUTURE variant via
    // `_` — to a rejection fails CLOSED. A `.filter(== Unsupported)` / `.filter(==
    // BestEffort)` pair would let an unknown future support level pass a required gate.
    let mut unsupported: Vec<&str> = Vec::new();
    let mut best_effort: Vec<&str> = Vec::new();
    for cap in caps.required.iter().copied() {
        match adapter.capability(cap) {
            CapabilitySupport::Native => {}
            CapabilitySupport::BoundedCooperative => log::info!(
                "adapter '{adapter_name}': required capability '{}' is bounded-cooperative; \
                 see capability docs for the bound",
                cap.as_str(),
            ),
            CapabilitySupport::BestEffort => best_effort.push(cap.as_str()),
            // `Unsupported` AND any unknown/future variant → treated as unsupported.
            _ => unsupported.push(cap.as_str()),
        }
    }
    if !unsupported.is_empty() {
        return Err(format!(
            "adapter '{adapter_name}' does not support required capabilities: {}",
            unsupported.join(", "),
        ));
    }
    if !best_effort.is_empty() {
        return Err(format!(
            "adapter '{adapter_name}': required capabilities are only best-effort: {}. \
             best-effort means a documented limitation applies — timing (e.g. \
             unbounded cooperative enforcement) or functional (e.g. lazy streaming \
             becomes buffered). See the capability reference at \
             https://iabtechlab.github.io/edgezero/guide/capabilities. Declare them \
             `optional` if the documented limitation is acceptable.",
            best_effort.join(", "),
        ));
    }
    // Optional: warn on BestEffort, Unsupported, AND any unknown/future variant (the
    // ladder logs all degradations, per §3.5.3); only `Native | BoundedCooperative` is
    // "available" and silent. An unknown future support level is a degradation we can't
    // characterize, so it warns rather than passing silently.
    for cap in caps.optional.iter().copied() {
        match adapter.capability(cap) {
            CapabilitySupport::Native | CapabilitySupport::BoundedCooperative => {}
            CapabilitySupport::Unsupported => log::warn!(
                "adapter '{adapter_name}': optional capability '{}' unavailable",
                cap.as_str(),
            ),
            CapabilitySupport::BestEffort => log::warn!(
                "adapter '{adapter_name}': optional capability '{}' is best-effort — a \
                 documented deviation applies; see the capability reference at \
                 https://iabtechlab.github.io/edgezero/guide/capabilities",
                cap.as_str(),
            ),
            _ => log::warn!(
                "adapter '{adapter_name}': optional capability '{}' reports an unrecognized \
                 support level; treating as degraded",
                cap.as_str(),
            ),
        }
    }
    Ok(())
}
```

**Resolve the execution target and its capability contract as one operation.**
`ManifestContract::None → proceed` is safe only when it means no contract belongs to the
target that will actually execute. Resolving `./edgezero.toml` while Spin independently
searches ancestors and workspace descendants for `spin.toml` lets the gate inspect one app
or no app and then build another. The shared resolver therefore returns both values:

```
// crates/edgezero-adapter/src/registry.rs — the exact cross-crate handoff.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct AdapterExecutionTarget {
    app_root: PathBuf,
    component: Option<String>,
    platform_manifest: Option<PathBuf>,
}

impl AdapterExecutionTarget {
    pub fn app_root(&self) -> &Path;
    pub fn component(&self) -> Option<&str>;
    pub fn new(
        app_root: PathBuf,
        component: Option<String>,
        platform_manifest: Option<PathBuf>,
    ) -> Self;
    pub fn platform_manifest(&self) -> Option<&Path>;
}

// The existing `execute` remains the direct-discovery API. The CLI's resolved-runtime
// path calls this method, which may not rediscover from cwd or encode the target in args.
pub trait Adapter {
    fn execute_target(
        &self,
        action: AdapterAction,
        target: &AdapterExecutionTarget,
        args: &[String],
    ) -> Result<(), String>;
}

// crates/edgezero-cli/src/manifest_source.rs
pub enum ResolvedAdapterTarget {
    Registered(AdapterExecutionTarget),
    Shell(ResolvedShellTarget),
}

pub struct ResolvedManifest {
    loader: ManifestLoader,
    path: PathBuf,
}

pub struct ResolvedRuntime {
    action: Action,
    adapter: String,
    contract: Option<ResolvedManifest>,
    target: ResolvedAdapterTarget,
}

pub struct ResolvedShellTarget {
    bind_host: Option<String>,
    bind_port: Option<u16>,
    command: String,
    environment: ResolvedEnvironment,
    root: PathBuf,
}

```

These declarations and their fields are alphabetized for the repository's denied
`arbitrary_source_item_ordering` lint. `AdapterExecutionTarget` lives in
`edgezero_adapter::registry`; its fields are private and its public constructor/accessors are
the only cross-crate handoff. The remaining fields are private to `manifest_source`.
`ResolvedRuntime` exposes only the alphabetically ordered crate-private read-only getters
`action()`, `adapter_name()`, `manifest()`, and `target()`; the contained
target/manifest types expose read-only getters for their listed fields. No `ResolvedRuntime`
constructor or mutator is exposed outside the resolver.

`ResolvedRuntime` exists only for the outbound-gated runtime-producing actions `Build`,
`Serve`, `Deploy`, and `DeployStaging`. Its `ResolvedAdapterTarget` is action-specific and
complete: the shell variant owns every input the current shell dispatcher derives from a
manifest; the registered variant pins its app root and optional platform
manifest/component. `AdapterExecutionTarget::app_root` and `ResolvedShellTarget::root` are
absolute canonical directories. `ResolvedManifest::path` and any
`AdapterExecutionTarget::platform_manifest` are absolute canonical regular files contained
by the corresponding root; a platform manifest must also belong to the same selected app
target as the capability contract. Pre-dispatch code asks the target value whether the selected action is
shell- or registry-backed; it does not call `has_manifest_command` or independently resolve
an adapter manifest path after the pair is formed.

Capture the invocation directory once. An explicit `EDGEZERO_MANIFEST` is authoritative;
resolve a relative value against that captured directory, load exactly that file, and
resolve the adapter target declared relative to its manifest root. Missing, malformed, or
conflicting explicit input fails without fallback. For default discovery, apply the
adapter's existing ancestor/workspace-descendant selection domain to **paired app
candidates**: each candidate `edgezero.toml` is loaded once and its declared target is
resolved with the existing canonical containment/regular-file checks. Select the same
candidate for contract and execution; reject ambiguity or a target/contract mismatch.
`contract: None` is reserved for a selected hand-written target for which discovery proved
there is no associated `edgezero.toml`, not merely no ancestor manifest from the invocation
directory.

`run_build`, `run_serve`, and `run_deploy` pass one owned `ResolvedRuntime` into new
`execute_runtime(..)` or `execute_capture_runtime(..)` entry points. The scoped dispatcher
derives the adapter and action from that runtime, gates its `contract` exactly once, then executes its pinned `target`;
neither shell nor registry branches rediscover a path or reparse a manifest. A registry
adapter receives `AdapterExecutionTarget` through `Adapter::execute_target`; every in-tree
adapter implements that method by calling target-aware internal build/serve/deploy helpers.
The default trait implementation fails with an explicit "pinned target unsupported" error,
so an out-of-tree adapter cannot silently fall back to `execute` and rediscover cwd. The
existing `Adapter::execute` remains the direct adapter API and preserves its current
discovery behavior for callers outside the paired CLI path. The resolved-runtime dispatcher
must not inject paths/components into stringly passthrough arguments.
Shell overrides retain their declared arguments and run with `Command::current_dir` rooted
at the selected manifest; the CLI never mutates process-wide cwd or environment. A shell
can retarget itself, so the checked target is the declared contract, not a claim that an
arbitrary script's behavior was statically verified. Spin target/component validation must
remain available even when no Spin registry adapter is linked.

The existing `execute(..)` / `execute_capture(..)` signatures and resolution behavior remain
unchanged for `AuthLogin`, `AuthLogout`, `AuthStatus`, `EmitVersion`, `Healthcheck`, and
`Rollback`. They do not construct `ResolvedRuntime`, enter the outbound capability gate, or
acquire a new manifest requirement. After a captured Fastly Deploy produces no version,
`run_deploy` invokes the existing registered `EmitVersion` path exactly as it does today;
that second operational action is explicitly outside the paired outbound resolver. Provision
and config commands are likewise unchanged. Any attempt to migrate all actions to one owned
runtime belongs in a separate CLI lifecycle specification.

- **Required + `Unsupported` → hard failure** with an explicit message.
- **Required + `BestEffort` → hard failure.** `BestEffort` means a **documented
  deviation from `Native`** — that can be timing (e.g. Fastly's unbounded source-stall
  in `streamed-upload-deadlines`) or observational (e.g. Axum cannot prove that a
  Hyper-accepted response frame reached the client). Either way the deviation is
  real, the matrix footnotes describe it, and "required" should mean the deviation
  is unacceptable. If degradation is acceptable, declare the capability `optional`
  instead — the principle is "required means the matrix footnote's deviation is not
  acceptable for this deployment."
- Required + `BoundedCooperative` → informational log (works, with a documented bound).
- Optional + **`BestEffort` OR `Unsupported`** → `log::warn!` naming the capability and
  the degradation (the ladder logs *both*, not just Unsupported); never a hard fail.

#### 3.5.4 Outbound host plumbing — not policy

`[capabilities.outbound].hosts` is **plumbing**, not an application security allowlist
(non-goal §1.3). Applications still enforce target policy in handler code.

- **Spin** requires `allowed_outbound_hosts` in `spin.toml`. The platform manifest
  consumes the canonical list below; absent hosts preserve today's
  `["https://*:*"]` default. The outbound runtime path for `build` / `serve` /
  `deploy` resolves the component with existing CLI semantics: an explicit selector must
  exist, one component is implicit, and zero or multiple components without a selector
  fail. It compares only that selected component's canonicalized
  `allowed_outbound_hosts` set before shell or registry dispatch; a union across components
  could let one component's permission mask drift in the component being built. On drift,
  fail with the `edgezero.toml` path, selected component, and expected canonical list.
  Synchronization is manual: update that component field and rerun. Generation initializes
  new projects; this spec does not promise a regeneration command for an existing
  user-owned `spin.toml`.

  Every entry is canonicalized by the host-authority subset of `OutboundRequest`'s
  URI rules (§3.1.3): lowercase scheme and host; strip `:443` for `https` and
  `:80` for `http`; reject userinfo and fragments. Manifest host entries are
  declarations, not request targets, so paths and queries are also rejected. Drift
  comparison is set-based and order-insensitive. A platform entry with another literal
  scheme (for example `redis://` or `postgres://`) serves Spin's non-HTTP outbound APIs,
  which outbound HTTP never consults, so the comparison skips it. Wildcard-scheme
  (`*://`) and templated entries still fail as unverifiable.

  The absent default deliberately remains `["https://*:*"]`; it is not widened to
  cleartext HTTP. Apps that need cleartext outbound access declare it explicitly.

  | Input form (after canonicalization) | Example | Spin output |
  | --- | --- | --- |
  | wildcard | `"*"` | `["http://*:*", "https://*:*"]` |
  | scheme-prefixed | `"http://localhost:3000"`, `"https://api.example.com:8443"` | rendered as-is |
  | `host:port` (no scheme) | `"api.example.com:8443"` | `"https://api.example.com:8443"` |
  | bare host | `"api.example.com"` | `"https://api.example.com"` |
  | wildcard subdomain | `"*.example.com"` | `"https://*.example.com"` |

  The §3.5.1 validator is authoritative; there is no fallback for other forms.
  Mixing `"*"` with specific hosts is allowed. Bare hosts mean HTTPS on the default
  port only. Canonicalization occurs once before both rendering and drift comparison.
- **Fastly** uses runtime dynamic backends, so it does not need the list at build time;
  `hosts` is informational there.
- **Axum / Cloudflare** ignore the list because they require no host pre-declaration.

## 4. Adapter-by-adapter implementation notes

Each adapter renames `src/proxy.rs` → `src/outbound.rs`, replaces its `ProxyClient`
impl with an `OutboundHttpClient` impl, adds `capability()`, and gains a
`tests/contract.rs`.

### 4.1 Axum — `crates/edgezero-adapter-axum`

- `AxumProxyClient` → `AxumOutboundClient`; keeps the pooled `reqwest::Client`.
- Build that client with `no_gzip()`, `no_brotli()`, `no_deflate()`, and `no_zstd()` in
  addition to the manifest's disabled default features. This makes the raw-byte boundary
  explicit even if Reqwest feature selection changes later; only the shared EdgeZero
  classifier/decoder may transform a response body.
- `start_batch_until` first snapshots `let batch_now = self.clock.now()` once, then runs a
  **preflight** per slot: call `validate_for_dispatch(&request)` first; only a request that
  passes that portable validator reaches the batch-only checks. Then any request whose `body` is
  `Body::Stream` OR whose `response_mode` is `Streamed` is converted in place to
  `Err(EdgeError::bad_request(..))` (§3.1.1) so the trait contract holds identically
  on every adapter. Buffered survivors become complete-exchange futures in a
  `FuturesUnordered`; the adapter polls every eligible future before yielding the first item and
  emits each terminal completion with its original index. It passes that entry snapshot and the
  observation cutoff to every per-slot `dispatch_budget(req, batch_now, Some(observation_cutoff))` — see §3.3.2 /
  §4.3 for why a per-slot
  second clock sample would drift the shared-deadline `duration` and (on Fastly) the
  backend identity.
- A public single `send` takes its monotonic snapshot first, calls
  `validate_for_dispatch(&req)` exactly once immediately afterward, then invokes the same
  private already-validated flow used for batch survivors.
- The private prepared-request flow runs in this order:
  1. **Compute the budget.** `let budget = dispatch_budget(req, now, None)?` (§3.3.2 —
     never an adapter-local formula, so `DEFAULT_NO_DEADLINE_BUDGET = 30 s` is
     applied uniformly when no deadline is set). On expiry-before-dispatch this
     returns `Err(gateway_timeout)` for the slot immediately. For a single `send`,
     `now = self.clock.now()` is taken inline.
  2. **If the request body is `Body::Stream`, drain it to `Bytes` first.** Core
     `Body::Stream` is `LocalBoxStream` (not the `Send + 'static` stream
     `reqwest::Body::wrap_stream` requires), so Axum drains a streamed request body
     into `Bytes` up to `req.max_request_body_bytes` (default 8 MiB) **before**
     constructing the reqwest request. Pre-append checked accounting per §3.4.1;
     over-cap → `payload_too_large` (413, `OutboundUpload`). Every pull uses this absolute-deadline protocol:
     (a) call `budget.deadline.remaining()` immediately before the pull and return
     attributed `gateway_timeout` if it is `None`; (b) race `source.next()` against
     `tokio::time::sleep(remaining)`; (c) when the source arm becomes ready, call
     `budget.deadline.is_expired()` **before** inspecting or accepting its chunk,
     EOF, or error, and return the same timeout if expired. The post-ready check
     makes the deadline win simultaneous source/timer readiness and prevents an
     always-ready stream, including one yielding empty chunks, from starving the
     timer past the absolute boundary. Only a source result proven ready before the
     deadline proceeds to error propagation and pre-append cap accounting. Adding
     reqwest's `stream` feature is **not** required.
  3. **Construct the reqwest request.** Build the `reqwest::Request` /
     `RequestBuilder` from the buffered (or now-buffered) body, URI, method,
     and normalized headers. Do not arm the timeout yet — it gets re-read
     at the very last moment in step 4.
  4. **Arm the reqwest timeout and send.** Immediately before
     `.send().await`, re-read `budget.deadline.remaining()`. If `None` (drain
     + construction consumed the budget) → `gateway_timeout` without
     sending. Otherwise `.timeout(remaining)` is set from this
     just-re-read value, **not** from the cached value at end-of-drain and
     **not** from the original `budget.duration`. Re-reading at arming time
     (matching Spin's "at the moment the race starts" — round 21) closes
     the construction-time gap that would otherwise let a 100 ms build
     phase silently extend the SDK timeout past the absolute deadline.
     reqwest's timeout covers the response-body read, so a `Buffered`
     drain inherits the deadline. `Buffered` mode drains the response
     body with a running decompressed-byte counter against `max_bytes`
     (pre-append check per §3.4.1). `Streamed` mode wraps `reqwest`'s
     byte stream with a `tokio::time::timeout`-per-chunk wrapper bounded
     by `budget.deadline`; the wrapper yields a `gateway_timeout` (attributed via `budget.cause`, §3.3.2) error
     chunk past the deadline so the streamed body honours the deadline
     end-to-end per §3.3.3.
- **Downstream response delivery is connection-owned and lazy.** `run_app` serves HTTP/1 with a
  private Hyper connection on a Tokio `LocalSet`. Its non-`Send` response body owns the sole
  `ResponseEgressAttempt`, polls one portable chunk only when Hyper asks for a frame, and accounts
  the frame before returning it. An independent connection timer closes the HTTP/1 connection at
  the absolute write deadline even when Hyper is not polling the body. The deadline-owning
  response reports `DeadlineExceeded`; other unsettled pipelined responses report
  `TransportError`. There is no blocking bridge or whole-response collection path.
- Errors: `reqwest` timeout → **`gateway_timeout_caused(msg, budget.cause)`** (carries the
  attribution — §3.3.2, NOT bare `gateway_timeout`); connect/DNS/TLS before a response
  head → `bad_gateway_with_reason(.., Unreachable)`; transport failure after connection
  progress → `Transport`; invalid upstream framing/completion → `Protocol`; shared JSON,
  gzip, and Brotli failures → `Decode(Json)`, `Decode(Gzip)`, and `Decode(Brotli)`;
  response over-cap → the exact
  typed `response_too_large` reason (§3.4.5). Any completed exchange (incl. non-2xx) →
  `Ok`.
- `capability()` per §3.5.2: `outbound-http` = `Native`,
  `outbound-complete-resource-accounting` = `Unsupported`,
  `outbound-header-fidelity` = `Native`, `outbound-deadlines` = `Native`,
  `outbound-failure-diagnostics` = `BestEffort` (reqwest predicates and optional I/O evidence),
  `outbound-flexible-phase-budget` = `Native` (Axum's reqwest exposes a single total
  timeout, not a phase split), `outbound-batch-slot-isolation` = `Native`,
  `streamed-upload-deadlines` = `Native`, `lazy-streamed-response-passthrough` =
  `Native` (footnote 3 — direct non-`Send` body and raw-socket tests prove no collection).
- Reference adapter for the contract (§5): real loopback HTTP.

### 4.2 Cloudflare — `crates/edgezero-adapter-cloudflare`

- `CloudflareProxyClient` → `CloudflareOutboundClient` (stays stateless).
- `start_batch_until` first snapshots `let batch_now = self.clock.now()` once, then runs a
  **preflight** per slot: call `validate_for_dispatch(&request)` first; only a request that
  passes that portable validator reaches the batch-only checks. Then any request with `Body::Stream`
  OR `response_mode = Streamed` is converted to `Err(EdgeError::bad_request(..))`
  per §3.1.1 before provider construction. It passes that entry snapshot and the observation cutoff to
  every `dispatch_budget` call. Buffered survivors become complete Fetch-exchange futures in a
  `FuturesUnordered`; the adapter polls every eligible future before yielding and associates each
  terminal completion with its original index. The Workers event loop provides the concurrency.
- The scheduled batch owns a paired wait on its original observation cutoff independently of
  individual exchange timers. Poll that registered wait first and preserve its error as an exact
  driver failure, not successful cutoff. Recheck expiry after ready child work and before parking.
  At expiry, final-poll each parked pipeline once, including unnotified members, so its existing
  absolute guards can expose earlier own-deadline outcomes and registered timer errors. Never
  resume the unordered collection after this terminal sweep. Drop remaining work and the batch
  wait before publishing termination; an entirely resolved batch ends through clean EOF rather
  than an unconditional cutoff. This removes dependence on separate child notifications, not
  synchronous cleanup costs or provider scheduling limits. Existing earlier-own-deadline
  validation, resource-release requirements and qualification bounds remain unchanged.
- A public single `send` takes its monotonic snapshot first, calls
  `validate_for_dispatch(&req)` exactly once immediately afterward, then invokes the same
  private already-validated flow used for batch survivors.
- The private already-validated flow runs in this order:
  1. **Compute the budget.** `let budget = dispatch_budget(req, now, None)?` (§3.3.2).
     Expiry before dispatch returns `Err(gateway_timeout)` for the slot.
  2. **If the request body is `Body::Stream`, drain it to `Bytes` first.** Up to
     `req.max_request_body_bytes` (default 8 MiB), pre-append checked accounting;
     over-cap → `payload_too_large` (413, `OutboundUpload`). Every pull uses the same absolute-deadline protocol
     as Axum: read `remaining()` immediately before the pull and fail with an
     attributed `gateway_timeout` when absent; race `source.next()` against
     `worker::Delay::from(remaining)`; then, if the source arm becomes ready,
     recheck `is_expired()` **before** accepting its chunk, EOF, or error. Timeout
     wins simultaneous readiness. Also apply the host-event yield quota below:
     post-ready clock checks alone do not prevent starvation on Cloudflare.
     Source errors and cap accounting run only after the deadline checks.
  3. **Construct the `worker::Request`.** Build the request from the
     buffered (or now-buffered) body, URI, method, and normalized headers.
     Set `worker::RequestInit::redirect` to `RequestRedirect::Manual` here and assert
     `request.inner().redirect()` is manual. Do not add a `Host` header: pass the exact
     canonical URI serialization as the string supplied to `worker::Request` and let Fetch
     derive Host from that authority. The Web API may apply its own WHATWG
     parse/serialization before network dispatch, so no test claims byte-for-byte equality
     between that input string and the final wire URL. Native bridge tests assert the
     supplied string; workerd/deployed tests assert the effective origin-observed
     scheme/authority/path/query and Host against the corresponding WHATWG canonical
     semantics, including dot segments, numeric IPv4 aliases, IDNA, percent encodings,
     empty paths, and queries.
     Do not start the `worker::Delay` race yet.
  4. **Prepare raw, signal-aware fetch options, then arm the race and send.**
     Create a `worker::AbortController` owned by the guard below and take its `signal()`.
     The adapter-private `fetch_raw_with_signal` helper follows worker 0.8.5's
     `global.rs::fetch_with_request` bridge, but supplies **both** the abort signal and
     top-level `encodeResponseBody: "manual"` in the **final fetch options**:

     - Create `worker::web_sys::RequestInit` and call `set_signal(Some(&**signal))`
       where `signal: &worker::AbortSignal`.
     - Set the `encodeResponseBody` property to the JS string `"manual"` with
       `worker::js_sys::Reflect::set`. Handle both an exception and `Ok(false)` as
       `internal` setup failures with no dispatch; never ignore a failed property set.
     - Use the SDK's `WorkerGlobalScope` bridge to call
       `fetch_with_request_and_init(request.inner(), &init)`. Await the Promise through
       `worker::wasm_bindgen_futures::JsFuture`, cast the result to
       `worker::web_sys::Response` with `JsCast`, then convert it to `worker::Response`.
       Fetch rejection before a response head is `bad_gateway` reason `Unreachable` only when
       platform evidence establishes DNS/connect/TLS establishment failure. The current Workers
       Fetch bridge exposes a generic rejected promise without a stable phase discriminator, so
       current generic rejections are `Unspecified`; expiry still wins. An unexpected JS response
       type is an `internal` binding invariant failure.

     Redirect mode remains on the already-constructed Request; the final raw
     `web_sys::RequestInit` owns only the abort signal and response-encoding override and
     must not reset redirect behavior.

     The property setup completes **before** issuing fetch. Immediately before the
     fetch call and timer arming, re-read `budget.deadline.remaining()`; `None` →
     `gateway_timeout_caused(.., budget.cause)` without sending. Otherwise race the
     helper's fetch/response conversion **and**,
     in `Buffered` mode, the body drain against `worker::Delay::from(remaining)`
     (worker 0.8.5 — `Delay` has private fields, so `worker::Delay(remaining)` tuple
     construction does NOT compile; use the `From<Duration>` impl). **On expiry,
     abort through the guard.** Dropping the underlying fetch future alone does not
     cancel the in-flight subrequest; dropping the guarded send future cancels it through
     the guard's `Drop`. Return `gateway_timeout_caused(.., budget.cause)` on expiry.
     The existing gzip/deflate/br
     decompression path is kept; the independent decoded-output cap is enforced
     incrementally for identity and EdgeZero-decoded output (§3.4.1). The final Buffered
     collection cap is enforced separately for every coding disposition.
- **Raw-response option placement is mandatory.** Workerd's
  [request initializer](https://github.com/cloudflare/workerd/blob/f2300a54038995b2ceaf0851447aa5b5b36cda13/src/workerd/api/http.h)
  defaults to automatic response decoding; `encodeResponseBody: "manual"` returns raw
  encoded bytes. Worker 0.8.5's high-level `RequestInit` does not expose this option,
  and `Fetch::send_with_signal` constructs final options containing only the signal.
  Setting the property on an earlier Request is insufficient: the pinned workerd
  [Request-copy path](https://github.com/cloudflare/workerd/blob/f2300a54038995b2ceaf0851447aa5b5b36cda13/src/workerd/api/http.c%2B%2B)
  can reset its response-encoding mode. The helper must set it at the final fetch call.
  It is a top-level request option, not a `cf` property, and is independent of the
  downstream `EncodeBody::Manual` setting. Keep ordinary `worker::Request` construction;
  no raw Request re-wrapping or post-construction mutation is needed. Worker re-exports
  `web_sys`, `js_sys`, `wasm_bindgen`, and `wasm_bindgen_futures` with the necessary
  bindings, so this bridge adds no direct dependency. Phase 4 pins a workerd harness
  that implements this option and verifies actual raw bytes; successful `Reflect::set`
  alone does not prove the host honors it.
- **Host-event fairness is required, not just repeated clock reads.** In deployed
  Cloudflare Workers, `performance.now()` (and therefore `MonotonicInstant`) advances
  only after I/O, unlike the normal local workerd clock
  ([Cloudflare timing semantics](https://developers.cloudflare.com/workers/runtime-apis/performance/)).
  `worker::Delay` depends on a `setTimeout` callback. An always-ready empty source can
  otherwise keep the clock frozen, starve that callback, and never hit the byte cap.
  Apply a fixed, nonzero adapter-private ready-item quota of at most 64 items between
  explicit host-event yields, counting empty items. The Phase 4 authoring gate must select
  a primitive that a deployed timing probe proves both yields to another host event and
  permits the production clock to advance. The adapter uses a cancellable
  `globalThis.setTimeout(0)` future because worker 0.8.5's `Delay` binding does not execute
  under the pinned Node WASM runner; the future owns its callback and timer handle and clears
  the timer when dropped. Absolute outbound waits use the same primitive but retain the original
  deadline and paired clock through callback construction and both host-function lookups.
  Immediately before timer registration, reject an observed clock regression and recompute the
  remaining budget; an expired deadline registers nothing. Encountered scheduling failures remain
  typed errors, including when setup consumed the budget. Terminal completion releases the owned
  callback, clock and waker even if the completed future is retained. A fairness yield still
  registers a real zero-delay host event; it is not an already-expired absolute wait. These checks
  do not guarantee callback delivery or executor resumption within the qualification tolerance.
  After the yield, recheck the original absolute
  deadline before processing another item. Count state persists across Rust polls, stream
  yields, and `next()` calls; reset it only after the proven host-event yield completes. A
  self-wake, `Poll::Pending` round trip, microtask-only yield, or fake clock that advances
  independently of the host event is insufficient.

  This discipline applies to request-source draining, raw response input **before** the
  stream-to-reader bridge, and decoded-output processing, including the completion
  protocol in §3.4.1. Raw-input enforcement must interrupt ready-empty loops even when
  the decoder emits no output. Before returning/yielding terminal success, EOF, or error,
  and before an adapter-owned cap error, perform a host-event yield and recheck expiry;
  a terminal result must not use a clock snapshot frozen throughout its CPU work.
  The generic streamed consumer's cap decision after a within-budget yield retains
  §3.4.1's narrower deadline ownership; this does not add request-budget state to core
  helpers. Existing per-read remaining-budget races may remain: neither progress nor
  host yielding reanchors the absolute deadline. All yield futures and native handles
  remain owned, so cancellation during a yield follows the same cleanup rules below.
  This is cooperative scheduling between bounded processing steps, not preemption of
  arbitrary synchronous work inside one source poll.
- **One abort guard owns every in-flight subrequest.** Arm an adapter-private guard
  before polling fetch; it owns the `AbortController` and calls `abort()` on early
  termination. In Buffered mode it remains owned through metadata normalization,
  bodyless/205 settlement, decoding, and bounded draining. Cap overflow (including
  identity `Content-Length` rejection), malformed metadata, decoder/read failure,
  timeout, and an early 205 abort disposition all abort the subrequest before return.
  Dropping the send future while it owns a live subrequest also aborts via the guard's
  `Drop`. Preserve each restored `EdgeError` unchanged. Native transport and genuine
  codec/trailing-data failures are `bad_gateway`, cap overflow is `response_too_large`,
  and the already-expired adapter budget wins with
  `gateway_timeout_caused(.., budget.cause)`. An early 205 disposition still returns an
  empty 205 after aborting, as specified in §3.4.1. Disarm only after normal native-body
  settlement and successful decoding; headers or decoded EOF alone do not prove that
  the native body has completed. Abort is idempotent, and the guard records settlement
  so explicit abort followed by `Drop` does not repeat it. Native transport failures use
  `BadGatewayReason::Transport`; protocol/completion failures use `Protocol`; shared
  codec/trailing-data failures use `Decode(Gzip)` or `Decode(Brotli)`. In worker 0.8.5,
  `AbortController::abort(self)` consumes the controller: store it as an `Option` and
  `take()` it when aborting or disarming; `Drop` aborts only a remaining `Some`.
  A successful Streamed return moves the still-armed guard into the decoded-output
  wrapper without an ownership gap.
- **205 host suppression.** If workerd exposes a null body for 205, apply the §3.4.1
  branch: positive visible `Content-Length` aborts immediately; absent/zero length plus
  null body is accepted as host-suppressed clean EOF without calling `stream()`. A non-null
  body receives the ordinary one-read disposition. The adapter does not claim visibility
  into bytes workerd may have suppressed before the guest boundary.
- **Streamed responses honour the deadline AND cancel the subrequest.** Wrap the
  response body as `Body::Stream`, with a per-chunk race against a `worker::Delay`
  bounded by `budget.deadline`. **The abort guard moves into the decoded-output wrapper**,
  because the subrequest is still live while the body streams. The guard aborts in
  **all three** cases, but what it yields differs by cause, so the status is not
  conflated: (a) the deadline `worker::Delay` fires → abort **+ a
  `gateway_timeout_caused(.., budget.cause)` (504) error chunk**; (b) a read, decoding,
  or completion failure → abort **+ the restored `EdgeError` unchanged**; native
  transport and genuine codec/trailing-data failures map to typed-reason `bad_gateway`
  (502), while expiry of the adapter deadline wins over either class; (c) the **consumer drops the stream early** (`Drop` on the wrapper) →
  **abort only, no error chunk** (the consumer that dropped is not waiting for one).
  Merely yielding an error chunk without `abort()` (an earlier draft) leaves the CF
  subrequest running after EdgeZero has stopped reading — the same bug the buffered path
  fixes. So the deadline is honoured end-to-end and a mid-stream transport failure maps to
  502 (not 504). The guard invokes `abort()` on every early-exit case. Origin-observed
  cancellation is required only for probes that deliberately keep the origin active after
  that trigger; a transport/completion failure after the origin already closed cannot
  produce a second observable disconnect and is not used as cancellation evidence.
- Errors: `worker::Delay` expiry →
  **`gateway_timeout_caused(msg, budget.cause)`** (attributed — §3.3.2);
  `worker::fetch` DNS/TLS/connection-establishment failures before a response head →
  `bad_gateway_with_reason(.., Unreachable)` when provider evidence establishes that
  category, otherwise `Unspecified`; later transport failures → `Transport`; invalid
  visible upstream framing/completion → `Protocol`; shared JSON/gzip/deflate/Brotli failures →
  `Decode(Json)` / `Decode(Gzip)` / `Decode(Brotli)`; **request**-body over-cap →
  `payload_too_large` (413, `OutboundUpload`); response-resource failures preserve their exact
  `ResponseLimitReason`. A provider error with no defensible narrower category uses
  `Unspecified`. Any completed exchange (incl. non-2xx) → `Ok`.
- **Method / body preflight — no silent coercion.** The historical adapter mapped
  unsupported methods to `GET`; the outbound implementation removed that behavior. Per §3.1.4,
  a non-portable method
  or a `GET`/`HEAD` carrying a body is rejected in **core preflight** with
  `bad_request`, identically on every adapter. The CF adapter never rewrites the
  method to satisfy `fetch`'s restrictions.
- **Multi-value response headers — EdgeZero-owned behavior, not a platform limit.**
  `worker::Headers` has both `append(&self, ..)` and `get_all(&self, ..)`, and this
  repo's pinned `compatibility_date = "2023-05-01"` already enables workerd's
  per-`set-cookie` `entries()` behaviour. `set-cookie` is therefore **fully
  preservable** on CF. The outbound and response converters append every value rather than
  replacing prior values, and the shared header bridge decodes `HeaderValue::as_bytes()` with
  `std::str::from_utf8` instead of calling the stricter `HeaderValue::to_str()`. Valid UTF-8
  such as `café` survives; invalid UTF-8 returns the typed request-validation error before
  fetch, never an unwind or lossy conversion. Contract tests pin repeated `set-cookie` values
  in both directions and the non-ASCII request path.
- **What stays irrecoverable (§3.1.4):** repeated **non**-`set-cookie` headers are
  comma-joined by workerd (`x-foo: a, b`) with no API to recover the separate field
  lines, and raw upstream bytes / invalid UTF-8 are lost before the guest sees them.
  **Never call `get_all` with any name but `"set-cookie"`** — the binding lacks `catch`
  and workerd throws, unwinding across the wasm boundary.
- **Encoded passthrough must stay byte-preserving.** When the portable content-encoding
  policy chooses passthrough (unknown, parameterized, or stacked/repeated encoding), the
  core response retains the raw bytes and visible `content-encoding`. The Cloudflare
  response-out converter MUST then select `worker::EncodeBody::Manual` (via
  `Response::with_encode_body`) whenever it forwards an already encoded body; leaving the
  default automatic mode lets Workers transform bytes that EdgeZero promised to pass
  through unchanged. Known gzip/deflate/br responses decoded by EdgeZero have their encoding
  header removed and use the normal automatic/identity path. Workers can recompute or
  ignore a user `content-length` for a streamed response, so exact downstream-wire
  `Content-Length` retention is part of Cloudflare's documented
  `outbound-header-fidelity = BestEffort` deviation; the app-visible header decision and
  raw encoded payload remain deterministic.
- `capability()` follows the outbound matrix in §3.5.2. `outbound-http`,
  `outbound-flexible-phase-budget` (single `worker::Delay` for the total race, no per-phase
  split), `outbound-batch-slot-isolation`, `outbound-batch-completion-order`,
  `outbound-cache-bypass`, and `lazy-streamed-response-passthrough` are `Native`.
  `outbound-deadlines` and
  `streamed-upload-deadlines` are `BestEffort` because the owned abort path lacks deployed
  host-observed cancellation evidence. `outbound-header-fidelity` is independently
  `BestEffort` because workerd removes raw-octet/field-line information before the guest,
  `outbound-failure-diagnostics` is `BestEffort` because Fetch exposes limited exception kinds,
  and `outbound-complete-resource-accounting` is `Unsupported`.
  Cloudflare's WASM single-threaded guest carries no
  `Send` constraint, so `worker::Body::from_stream` consumes the core `Body::Stream`
  directly **in the response-out direction**
  (`lazy-streamed-response-passthrough` — see §7 `src/response.rs`). The
  **outbound-request upload direction** still drains `Body::Stream` to `Bytes`
  first (bounded by `max_request_body_bytes`, raced against `budget.deadline`),
  because `send_async`-style streamed uploads aren't part of this migration and
  the worker SDK's request-body shape differs from `Body::from_stream`. Don't
  conflate the two — `send_one`'s flow above is the request side; this bullet is
  the response side.

### 4.3 Fastly — `crates/edgezero-adapter-fastly`

**Backend/timing override:** the B31 checkpoint in §1 supersedes this section's older
client-namespaced/exact-budget cache, rigid phase split, and overshoot derivations. The old
pseudocode is retained for history only on those subjects. Dispatch-before-harvest, typed errors,
ownership, normalization/caps, and the closed custom lifecycle remain current; this checkpoint
does not replace pending selection/body reads or remove dispatch guards.

The Fastly outbound implementation uses **dispatch-all-then-select**. This replaced the
historical `proxy.rs` flow, which called `send_async_streaming()` and then
`pending_request.wait()` inside one `send()` and therefore serialized a `join_all` batch.

Confirmed `fastly` 0.13.1 API:

```rust
// fastly::http::request
pub fn select<I: IntoIterator<Item = PendingRequest>>(pending_reqs: I)
    -> (Result<Response, SendError>, Vec<PendingRequest>);   // no index returned
pub fn select_handles<I: IntoIterator<Item = PendingRequestHandle>>(pending_reqs: I)
    -> (
        Result<(ResponseHandle, BodyHandle), SendErrorCause>,
        usize,
        Vec<PendingRequestHandle>,
    ); // reports the selected position
pub enum PollResult { Pending(PendingRequest), Done(Result<Response, SendError>) }
// PendingRequest::poll(self) -> PollResult (non-blocking)
// PendingRequest::wait(self) -> Result<Response, SendError> (blocks on one)
// Request::send_async(self, backend) -> Result<PendingRequest, SendError>
```

The high-level `select` discards the selected position, so the adapter uses `select_handles`.
Before each call it records every unique handle's original slot index; the returned selected
position identifies the terminal slot, and returned remaining handles are re-associated by handle
identity because their order is not stable. Provider request/response handles never cross the
core API. The selected response handles are immediately reconstructed as a Fastly `Response` and
drained under that slot's policy:

```rust
// Dispatch consumes `OutboundRequest`, so each pending slot retains every setting needed to
// finish and bound its buffered response. Provider handles remain adapter-private.
struct PendingSlot {
    metadata: PendingSlotMetadata,
    pending: PendingRequestHandle,
}

struct PendingSlotMetadata {
    index: usize,
    budget: DispatchBudget,
    max_decoder_bytes: u64,
    max_brotli_window_bits: u8,
    max_decoded_response_bytes: Option<u64>,
    max_encoded_response_bytes: Option<u64>,
    max_response_header_bytes: Option<u64>,
    max_response_header_count: Option<u64>,
    request_method: Method,
    response_mode: ResponseMode,
}

fn start_batch_until(
    &self,
    requests: Vec<OutboundRequest>,
    observation_cutoff: Deadline,
) -> OutboundBatch {
    let batch_started_at = self.clock.now();
    let slot_count = requests.len();
    if observation_cutoff.is_expired_at(batch_started_at) {
        return OutboundBatch::cutoff(slot_count);
    }

    // Validate and synchronously issue every eligible request before selecting any response.
    // `validate_for_dispatch` runs before the buffered-batch-only checks, preserving the shared
    // GET/HEAD body-error precedence. A preflight/dispatch failure becomes a terminal item only
    // when it is observed before the observation cutoff.
    let mut completed = Vec::new();
    let mut pending = Vec::new();
    let mut cutoff_reached = false;
    for (index, request) in requests.into_iter().enumerate() {
        match self.prepare_batch(request, batch_started_at, observation_cutoff)
            .and_then(|prepared| self.dispatch_batch_slot(index, prepared))
        {
            Ok(slot) => pending.push(slot),
            Err(error) => {
                let Some(item) = finish_batch_item(
                    index,
                    batch_started_at,
                    self.clock.now(),
                    observation_cutoff,
                    Err(error),
                ) else {
                    cutoff_reached = true;
                    break;
                };
                completed.push(item);
            }
        }
    }

    let clock = self.clock.clone();
    OutboundBatch::from_driver(slot_count, stream! {
        for item in completed {
            yield OutboundBatchDriverEvent::Item(item);
        }
        if cutoff_reached {
            yield OutboundBatchDriverEvent::Cutoff;
            return;
        }
        while !pending.is_empty() && !observation_cutoff.is_expired_at(clock.now()) {
            // `select_pending_slot` calls `select_handles`, restores metadata by raw handle
            // identity, and supports bounded groups up to Fastly's MAX_PENDING_REQS.
            let (selection, metadata) = match select_pending_slot(&mut pending) {
                Ok(selected) => selected,
                Err(error) => {
                    yield OutboundBatchDriverEvent::Failed(error);
                    return;
                }
            };
            let index = metadata.index;
            let outcome = finish_selected(selection, metadata, &clock).await;
            let Some(item) = finish_batch_item(
                index,
                batch_started_at,
                clock.now(),
                observation_cutoff,
                outcome,
            ) else {
                yield OutboundBatchDriverEvent::Cutoff;
                return;
            };
            yield OutboundBatchDriverEvent::Item(item);
        }
        if !pending.is_empty() {
            yield OutboundBatchDriverEvent::Cutoff;
        }
    })
}
```

- **Selection begins only after dispatch.** Every eligible request is handed to `send_async` before
  the first `select_handles` call. Fastly dispatch remains sequential and synchronous, so this is
  attempt-before-harvest rather than a guarantee of simultaneous overlap. Preflight/dispatch
  failures are yielded before selected host completions; completion ordering therefore remains
  `BestEffort`.
- **Deadline:** each request's host timeouts are set to the effective budget at dispatch,
  so connect+headers cannot block past it. The body phase checks `budget.deadline`
  **after every blocking body read returns, including the EOF read** (per §3.3.4 —
  the read that discovers EOF can itself cross the deadline and would otherwise
  slip through with `Ok(resp)`). Streamed bodies are wrapped to check before and
  after each underlying read. Bounded overshoot per §3.3.4.
- **Cancellation / drop semantics.** Dropping `OutboundBatch` drops every retained pending handle
  and stops guest observation, but Fastly exposes no finite host-cancellation proof for those
  already-issued requests. A selected response body is still drained synchronously, so cancellation
  cannot preempt a blocking host body read. A sibling request deadline never actively cancels
  another slot. The observation cutoff ends the driver and leaves remaining slots unresolved; a provider-selection
  failure that prevents the driver from preserving its slot invariants is a batch-level `Internal`
  error and is never represented as unresolved work.
- **Dynamic backends.** Arbitrary HTTPS hosts use Fastly dynamic backends
  (`Backend::builder`). Per Fastly's
  [`BackendBuilder` docs](https://docs.rs/fastly/latest/fastly/backend/struct.BackendBuilder.html),
  the **session-uniqueness rule is unconditional** — a dynamic backend name must
  not match the name of any static service backend nor any other dynamic backend
  built during this session. `NameInUse` carries no property-comparison
  semantics: the SDK signals only "this name is taken in this session," and its
  documented recovery (`Backend::from_str(name)`) returns a handle without
  exposing the registered properties. EdgeZero therefore owns the entire
  uniqueness story **at the guest layer**: a **session-scoped** adapter-local cache
  (a `Mutex<HashMap<String, (BackendIdentity, Backend)>>` field on the
  request-context `FastlyOutboundClient` — `Mutex` not `RefCell`, because the trait is
  `Send + Sync`; see *Cache ownership* below) holds the identity →
  backend mapping, and a hit
  reuses the cached `Backend` while a miss calls `Backend::builder(..).finish()`
  exactly once. Because EdgeZero hashes every relevant property into the
  backend name (`ez_{sha256_128(identity)}_{client_namespace}`), distinct identities map to
  distinct names — so a 50 ms slot and a 3 s slot to the same host get distinct
  backends by construction, not by SDK-side property comparison. A
  process-local atomic counter assigns a distinct namespace to every client instance;
  this prevents two separately constructed clients in one host session from reusing
  an uninspectable registration. Clones of one client retain the same cache and namespace.
  `NameInUse` on a name **not** in the adapter's collision map can therefore
  only mean an externally-registered backend (a static service backend, or another
  component in **this** session — NOT a prior session, whose names are gone) is squatting the name — fail-closed `EdgeError::internal` because
  the SDK does not let us prove identity match. The precise collision-detection
  protocol is in the §4.3 algorithm later in this section.

  Identity tuple:
  `scheme + ":" + host + ":" + resolved_port + ":" + tls_mode + ":" + budget_ms`,
  where:
  - `resolved_port` is the URI port or scheme default (`80`/`443`).
  - `tls_mode` is `"tls"` for `https` or `"plain"` for `http`.
  - `budget_ms` is the **exact true-ceil-to-ms** of `dispatch_budget(req).duration` —
    `((duration.as_nanos() + 999_999) / 1_000_000).max(1)`, lint-clean form in the
    `fastly_timeout_ms` helper. **No bucketing.** The cache is **per-session** (below),
    so it cannot grow unbounded across requests — earlier drafts bucketed the budget to
    bound a *cross-request* thread-local cache, but that cache model was wrong. Dynamic
    backend registration names are session-scoped. Connection pooling is a separate SDK
    feature. Fastly 0.13.1 reuses a connection only when both the backend name and every
    backend setting are identical; the name below incorporates the exact rounded
    budget, host, port, scheme, TLS mode, and client namespace. EdgeZero leaves the SDK
    default pooling enabled, but a newly constructed client does not intentionally reuse a
    previous client's connection by name. Within one client instance,
    `send_all_until`
    shares a single `batch_now`, so same-budget slots to the same host compute the
    **same** `budget_ms` → one backend; distinct budgets → distinct backends. The cache
    is therefore bounded by the number of distinct `(host, budget)` pairs in the
    session's fan-out (≤ batch size), with **no** millisecond drift to bucket away.
  - The **host timers use `budget_ms` exactly** (`connect-timeout` /
    `first-byte-timeout` / `between-bytes-timeout` derive from the exact value), so the
    headers phase is bounded by `budget.duration` (+ ms-rounding + `BATCH_DISPATCH_SLACK_MAX`),
    **not** a looser bucket. The body phase is additionally enforced to the millisecond by
    the cooperative `budget.deadline.is_expired()` check against the original `Deadline`.
    Removing the bucket removes the ~10 % headers-phase overshoot an earlier draft
    introduced; the net guarantee is again exactly what §4.3 "Net guarantee" states.
  - `budget_ms` is the **true ceil-to-ms** — `((duration.as_nanos() + 999_999) /
    1_000_000).max(1)` (lint-clean form in `fastly_timeout_ms`), since `as_millis()`
    floors and would make the host timeout too tight. (Apps wanting sub-ms wall-clock
    should not target Fastly — host timeouts are millisecond-granular.) §3.3.4's "host
    timeouts = `budget.duration`" is an abbreviation for "= ceil-to-ms of `budget.duration`".

  A 50 ms slot and a 3 s slot to the same host get **distinct** backends (distinct
  `budget_ms` → distinct identity → distinct name) — they must, since their host timeouts
  genuinely differ. Within one `send_all_until`, same-budget slots share `batch_now` → identical
  `budget_ms` → one backend.

  Name = `format!("ez_{:032x}_{client_namespace}", sha256_128(identity))` — the first
  128 bits of a SHA-256 digest plus a process-local per-client counter. The digest
  is collision-resistant in any realistic deployment (the previous 64-bit FNV-1a
  draft was not). The name fits inside Fastly's backend-name length limit and is
  valid for any host. In a
  homogeneous-budget batch all slots targeting the same host
  share one backend — **but only because `send_all_until` takes a single `now` snapshot
  and passes it to every per-slot `dispatch_budget` call** (§3.3.2). Without that,
  sequential `MonotonicInstant::now()` per slot would derive slightly different `duration`s
  for the same shared caller `Deadline`, which would produce slightly different
  ceiled `budget_ms` values and therefore different identities for the same host
  under one batch deadline. The shared-`now` snapshot is a normative requirement
  of the `send_all_until` flow, not an implementation hint. In heterogeneous-budget
  fan-out each distinct budget gets its own backend, by design. Per-handler
  backend count is bounded by `unique(host, port, tls, budget_ms)` tuples; apps
  that mix wildly varying budgets should be aware of the dynamic-backend limit on
  their Fastly service. Because Fastly dispatch is sequential, a multi-host or
  heterogeneous-budget batch may require several synchronous registrations. If an earlier
  registration or adapter work consumes more than the 25 ms dispatch slack while a later
  slot's deadline remains live, the later cache miss fails as `Internal` at the
  pre-registration guard without invoking another `finish()` host call.

  **Dispatch-overhead slack — hard-bounded for a CACHED backend, fail-closed-*detected*
  for first-time registration** (see the honesty note after the bullets). Because `batch_now` is captured
  *before* preflight, dynamic-backend creation, and `send_async`, the `budget_ms`
  baked into the backend identity is a *snapshot* timeout (computed from `batch_now`) —
  not the exact remaining wall-clock at the moment the SDK timer is armed. The Fastly host enforces
  `budget_ms` from the moment it sees the request, so a request can in principle
  complete up to `(now_at_send_async − batch_now) ms` after the absolute fan-out batch
  deadline before the host fires its timeout. To keep this slack
  **deterministically bounded** for warm/cached adapter setup and host-timer arming (not
  request-body transmission, whose write gap remains unbounded). The capability itself is
  `BestEffort` because both the cold path below and non-empty request writes have no such
  bound:

  - The adapter caps `(now_at_send_async − batch_now)` at
    `pub const BATCH_DISPATCH_SLACK_MAX: Duration = Duration::from_millis(25);`
    (defined alongside `DEADLINE_FAR_FUTURE` in `src/time.rs`, §7).
  - On a batch cache miss, the adapter performs this check before synchronous backend
    registration. Every slot performs it again immediately before `send_async`. Each check
    evaluates two things **in this order**:
    **(1) the absolute deadline FIRST** — `if budget.deadline.is_expired() { return
    Err(EdgeError::gateway_timeout_caused("deadline expired during Fastly dispatch",
    budget.cause)); }`. A cold `Backend::builder(..).finish()` can block past the deadline
    (§4.3 honesty note), and when it returns *after* the deadline, that is a genuine
    **504 timeout**, NOT an EdgeZero bug — so it must be an attributed `gateway_timeout`,
    never `internal`. **(2) THEN, only if time still remains** (`!is_expired()`) but the
    adapter overhead exceeded the slack, `MonotonicInstant::now() - batch_now >
    BATCH_DISPATCH_SLACK_MAX` → the remaining slots fail closed with
    `Err(EdgeError::internal("Fastly batch adapter overhead between batch_now \
     and SDK arming (preflight + dynamic-backend lookup/creation + SDK setup) \
     exceeded BATCH_DISPATCH_SLACK_MAX; refusing to arm SDK timers with stale \
     duration"))`. So `internal` is reserved for **excess adapter overhead while the
     deadline still had time** — a real "our setup is too slow" signal — and never for an
     actual expiry. This is an internal diagnostic about **adapter-side** work,
    not a handler-side complaint — handler code runs before `start_batch_until` is even
    invoked, so it runs before `batch_now` is captured and cannot exhaust this
    budget. The interval measured here is adapter overhead: per-slot preflight
    validation, dynamic-backend lookup/creation host calls, and SDK setup
    before `send_async`. If this fires in production, the operator looks at
    backend-creation hostcall latency or a noisy neighbour, not at handler
    code.
  - The cooperative `budget.deadline.is_expired()` check during body drain still
    catches body-phase overshoot per §3.3.4 (one between-bytes-timeout bound).

  **Honesty note — what the guard can and cannot do.** Batch dispatch checks both before a cold
  `Backend::builder(..).finish()` and immediately before `send_async`; single `send` retains
  the latter check. The pre-registration check prevents later heterogeneous host/budget slots
  from beginning more synchronous registrations once earlier adapter work has exhausted the
  dispatch slack. It cannot preempt the first admitted `finish()` after that host call starts.
  The post-registration check detects any overshoot. That distinction splits the claim in two:

  - **Cache hit (no `finish()` call).** The measured interval is pure adapter compute —
    preflight, a map lookup, SDK setup. It is genuinely bounded, and the setup/arming
    portion holds the stated `BATCH_DISPATCH_SLACK_MAX + ms_rounding` bound. This does not
    turn a body-bearing exchange into a finite end-to-end bound because the subsequent
    host write remains untimed.
  - **First-time dynamic-backend registration.** `finish()` is a **synchronous host
    call that can block** — Fastly may make it wait for a service-wide dynamic-backend
    slot. Nothing guest-side can interrupt it. If it blocks past the deadline, the
    wall-clock overshoot has *already happened* by the time the post-registration guard runs — so it
    **checks the absolute deadline FIRST and returns an attributed `gateway_timeout` (504)**
    (the honest outcome for a real expiry). It does **not** call this `internal`: `internal`
    is reserved for the *other* case — adapter overhead exceeding the slack **while the
    deadline still has time** (a genuine "our setup is too slow" bug), never for a
    time-that-actually-ran-out. **On this path the dispatch+headers phase is `BestEffort` for
    wall-clock, not bounded** — the guard detects the overshoot and surfaces it as a 504, it
    does not prevent it.

  So the honest one-line statement, which the matrix footnote and §5.4 rows must match:
  *Fastly declares `outbound-deadlines` = `BestEffort`. The warm/cached path enforces a
  documented bound, but a first-time `finish()` registration can overshoot the deadline; the
  guard checks the absolute deadline first and returns an **attributed `gateway_timeout`
  (504)** for that expiry (NOT `internal` — `internal` is reserved for adapter overhead
  exceeding the slack while time still remains), and `capability()` cannot tell warm from
  cold — so the static value is `BestEffort`, and a `required outbound-deadlines` hard-fails
  on Fastly.* Apps
  needing an exact absolute deadline on the dispatch+headers phase — including the first
  request to a new host — target Axum. Cloudflare and Spin also avoid Fastly's blocking
  registration step, but their cooperative host-teardown semantics keep
  `outbound-deadlines` BestEffort (footnote 8).

  Net guarantee, with the explicit **sub-4 ms branch** broken out separately. **Both
  branches below hold on the WARM path only — an already-registered (cached) backend, no
  `finish()` in the measured interval.** On the first request to a new host,
  `Backend::builder(..).finish()` can block unboundedly (per the honesty note above), so
  these equations do NOT apply and the phase is `BestEffort`; that is exactly why the
  capability is `BestEffort` (footnote 1). The bounds:

  - **`total_ms ≥ 4` (the common case), cached backend**: a Fastly slot can complete at most
    **`BATCH_DISPATCH_SLACK_MAX + ms_rounding`** past the absolute fan-out batch
    deadline on the dispatch+headers phase. Because connect and first-byte are
    *separate* host timers (Fastly docs), the budget is split — `connect_ms =
    total_ms / 4`, `first_byte_ms = total_ms - connect_ms` — so their sum equals
    `total_ms` exactly and the dispatch+headers host enforcement is bounded by
    `budget.duration`. If dispatch happens at `batch_now + Δ` with
    `Δ ≤ BATCH_DISPATCH_SLACK_MAX`, the host fires at
    `(batch_now + Δ) + (connect_ms + first_byte_ms) = (batch_now + Δ) + total_ms`,
    which is `Δ + ms_rounding` past the absolute deadline. Setting *both* timers
    to the full budget would have made the worst case ~2× — explicitly *not* what
    this design does (see §3.3.4 / §4.3 code block).
  - **`total_ms < 4` (the sub-4 ms degenerate case)**: §4.3 sets both
    `connect_ms = first_byte_ms = total_ms`, so the dispatch+headers host
    enforcement is bounded by `2 × total_ms` (≤ 6 ms total at the edge). The
    post-deadline slack is therefore up to `BATCH_DISPATCH_SLACK_MAX + total_ms +
    ms_rounding` (strict upper bound `25 + (≤ 3) + (≤ 1) < 29 ms` wall-clock).
    At this scale ms-rounding already
    dominates a meaningful deadline; sub-4 ms outbound budgets are degenerate
    inputs, not a normal operating point. The test row asserts the 2× bound
    explicitly rather than the `=` invariant.

  The body-phase cooperative check still adds up to one between-bytes-timeout
  overshoot during drain (§3.3.4) in either case, but that's the only other
  source. All terms are hard adapter constants, not "scales with preflight."

  Single `send` snapshots `now` at the public method entry before preflight and passes it
  into `send_one` — there is no
  `batch_now` shared across slots — but time still passes between
  `dispatch_budget(req, now, None)` and `send_async` (backend lookup, possible
  `Backend::builder().finish()` host call, SDK request construction). The
  **same TWO-CHECK guard in the SAME ORDER as batch dispatch** applies (§4.3 — this was
  inconsistent before; corrected): immediately before `send_async`, the adapter checks
  **(1) the absolute deadline FIRST** — `if budget.deadline.is_expired() { return
  Err(gateway_timeout_caused("deadline expired during Fastly dispatch", budget.cause)); }`
  (a cold `finish()` returning past the deadline is a genuine **504**, not an EdgeZero bug);
  **(2) THEN, only while time remains**, `MonotonicInstant::now() - now > BATCH_DISPATCH_SLACK_MAX`
  → `EdgeError::internal(..)` with the same "adapter overhead between dispatch_budget and
  SDK arming" diagnostic as batch dispatch. So single `send` returns the attributed **504** for a
  real expiry and `internal` only for excess overhead with time to spare — identical to
  batch path. The slack window is typically narrower for single `send` (no multi-slot preflight
  and dispatch loop), but the bound is the same hard constant; the previous "structurally 0" wording was
  incorrect. The phase-budget split and sub-4 ms branch apply identically.

  §5.4 has a row that locks this. The test cannot use a handler-side sleep before
  `start_batch_until` — that runs *before* the adapter captures `batch_now`, so it never
  exercises the slack guard. The test instead uses an **adapter-internal injection
  hook** (a **`#[cfg(feature = "test-utils")]`** callback on the SDK-independent
  dispatch driver used by `FastlyOutboundClient`, invoked between `batch_now` capture
  and per-slot dispatch) to introduce a
  synthetic delay exceeding `BATCH_DISPATCH_SLACK_MAX`. **It must be feature-gated,
  not `#[cfg(test)]`** — `tests/contract.rs` is an external integration test and
  compiles the adapter *without* `cfg(test)`, so a `#[cfg(test)]` hook would be
  invisible to it (§5.5 *Executable test seams*). With the hook set, late slots return
  `internal("Fastly batch adapter overhead between batch_now and SDK arming \
   (preflight + dynamic-backend lookup/creation + SDK setup) exceeded \
   BATCH_DISPATCH_SLACK_MAX; refusing to arm SDK timers with stale duration")`;
  without it, no slot ever returns that error. Apps that need exact
  absolute-deadline enforcement on the dispatch+headers phase target Axum. Cloudflare and
  Spin also arm from `budget.deadline.remaining()` (§4.4 step 3), but neither claims a
  finite host-teardown bound. **Collision detection** is
  belt-and-suspenders.

  **Cache ownership — a request-context/session map (a `Mutex` field on the client).**
  This is the single authoritative statement; it governs the protocol below and the
  §4.3 *Dynamic backends* discussion. **Fastly dynamic-backend names are
  session-scoped, NOT global across requests** (verified against the `BackendBuilder`
  docs: dynamic-backend *registration* is per-session — each session registers into its
  own namespace, so a `NameInUse` applies to the active session). The SDK separately
  enables same-name/exact-same-settings connection pooling across sessions by default;
  EdgeZero leaves pooling enabled, but the per-client namespace prevents intentional
  same-name reuse across newly constructed clients. `FastlyOutboundClient` is constructed for
  each EdgeZero request context (`crates/edgezero-adapter-fastly/src/request.rs`), receives
  a fresh cache, and must not be retained beyond that context. The cache is therefore a
  field on the client whose intended lifetime is the active request/session:

  ```rust
  struct FastlyOutboundClient {
      backend_namespace: u64,
      // Per-request/per-session dedup map. MUST be Mutex, not RefCell:
      // OutboundHttpClient: Send + Sync (stored as Arc<dyn ..> in http::Extensions),
      // and RefCell is !Sync. The Mutex is uncontended on the single-threaded WASM
      // guest — it satisfies the Sync bound, it does not serialize anything.
      backends: Mutex<HashMap<String, (BackendIdentity, Backend)>>,
      // …
  }
  ```

  **This reverses two earlier drafts wrong for the same root reason** — the
  belief that registration names persist across requests. One made the cache a cross-request
  `thread_local!` (which would carry **stale** entries into a reused instance's next
  session, where those names are unregistered); another bucketed the budget to bound
  that non-existent cross-request growth. Neither is needed: the map exists only to
  **dedup within a single session's fan-out** (multiple `send_all_until` slots / multiple
  `send`s in one handler to the same host+budget reuse one registration), so its size
  is bounded by the fan-out, and it is discarded when the request context ends. Disabling
  SDK connection pooling is distinct from discarding this registration cache. The **test seam**
  (§5.5) exposes this client field.

  The protocol below takes the map's **uncontended `Mutex`**. To state the one model
  plainly, because earlier drafts said three different things: the `Mutex` exists solely
  to satisfy `OutboundHttpClient: Send + Sync` (the handle is stored as
  `Arc<dyn OutboundHttpClient>` in `http::Extensions`) — **not** to serialize anything.
  The Fastly guest is single-threaded, so no two `send_one` bodies interleave during a
  synchronous host call, and **the lock is never held across a host call** (step 3).
  (Read any surviving "no lock", "thread-local", or "lock held through `finish()`"
  phrasing here as superseded by this paragraph.)

  1. Lock the map (`self.backends.lock()` — uncontended; handle any poison by treating a poisoned lock as an internal error, never by unwrapping in production).
  2. If the name maps to a stored entry `(stored_identity, cached)`:
     - **`stored_identity == identity`**: clone the cached `Backend`, drop the
       lock, dispatch.
     - **`stored_identity != identity`** (an in-adapter SHA-256-128 collision
       between two distinct identities mapping to the same name): fail closed with
       `EdgeError::internal("Fastly dynamic backend name collision in this
       adapter's map — two distinct identities hashed to the same backend name;
       refusing to silently swap settings")`. The previous-round wording reused
       the cached backend by name alone, which would have silently bound a new
       request to whichever identity got cached first — that bug is fixed by the
       explicit identity comparison here. Release the borrow. §5.4 has a row that
       exercises this path via an injectable hash collision under the `test-utils` feature
       (**not** `#[cfg(test)]` — see §5.5 *Executable test seams*).
  3. Otherwise (name is absent), **release the lock**. For `send_all_until`, run the absolute
     deadline-then-dispatch-slack guard before starting more synchronous work; if it fails,
     return the typed timeout or `Internal` without registering a backend. Then call
     `Backend::builder(..).finish()`. The lock is **not** held across this host call:
     `finish()` registers a dynamic backend and can block waiting for a service-wide
     backend slot (see *Dispatch-phase deadline honesty* below), and holding a lock
     across a potentially-blocking host call is a hazard for any future multi-threaded
     host. Releasing it does **not** reintroduce the same-identity race an earlier draft
     worried about: the guest is single-threaded and `finish()` is a synchronous
     (non-`await`) call, so no other `send_one` can run in the gap — a `NameInUse` from a
     genuine miss is therefore still unambiguously external (step 5).
  4. On `Ok(backend)`: **re-acquire the lock**, insert `(identity, backend.clone())`
     into the map, drop the lock, and return the `Backend`.
  5. On `Err(NameInUse)`: per Fastly's
     [`BackendBuilder` docs](https://docs.rs/fastly/latest/fastly/backend/struct.BackendBuilder.html),
     the **session-uniqueness rule is unconditional** — "a dynamic backend name
     must not match the name of any static service backend nor match any other
     dynamic backend built during this session." `NameInUse` does **not** carry
     property-comparison semantics ("same identity → returns Ok" was a false
     premise in earlier drafts); the SDK signals only "this name is taken in
     this session," period. The SDK's documented recovery pattern is to call
     `Backend::from_str(name)` (alias `Backend::from_name`) to obtain a handle
     to the already-registered backend — but `from_str` returns a handle only
     and **does not expose the registered backend's properties** to the guest
     for comparison.

     The lock is released across `finish()` in step 3 and re-acquired in step 4 (not
     held continuously — see *Cache ownership*), but the reasoning is unaffected because
     the Fastly guest is **single-threaded** and `finish()` is a synchronous
     (non-`await`) call: nothing else can run in the gap, so any
     name *we* registered in this session necessarily showed up in step 2's borrow. A
     `NameInUse` here therefore means the name was registered by an **external
     party in this same session**: a static service backend, or another component
     of this instance (**not** a prior session — dynamic-backend names are
     session-scoped and a fresh session starts with a clean namespace). Since the
     SDK does not let us inspect that external
     backend's properties, we cannot prove its identity matches ours. Fail
     closed with `EdgeError::internal("Fastly Backend::builder returned
     NameInUse for a name not in this adapter's collision map; the SDK does
     not expose the externally-registered backend's properties, so we cannot
     prove identity match — refusing to dispatch to a backend with possibly
     mismatched TLS / timeout / SNI configuration")`. Release the borrow.

     The alternative — falling back to `Backend::from_str(name)` and trusting
     the external registration — is exactly the "you should be careful to only
     use this capability in situations in which you are 100% sure that this
     name will always lead to the same place" caveat that Fastly's docs
     attach to `from_str`. Since EdgeZero owns the `ez_{sha256_128(identity)}_{client_namespace}`
     naming scheme, a `NameInUse` for a name **absent from this session's map**
     can only mean one of: (a) a **static service backend** is configured with
     that name (the SDK's uniqueness rule spans static + dynamic within the
     session), or (b) another component **in this same session** registered it,
     or (c) a SHA-256-128 collision (vanishingly unlikely given the 128-bit
     identity space). None is safe to silently inherit.

     > Note: it canNOT mean "a prior session registered it." Dynamic-backend
     > names are **scoped to the session** and may overlap freely across
     > sessions/instances — a fresh session starts with a clean namespace. An
     > earlier draft attributed the collision to a prior session / another
     > EdgeZero deployment sharing an edge dictionary; that is not how the
     > lifetime works. This matters for the session-scoped cache above: the map
     > and the host's name registry share **exactly** the same lifetime (the
     > session), which is precisely why the map is a reliable mirror of it — and
     > why a *cross-request* (process-persisted) map was not: a longer-lived map would
     > carry stale names into a new session whose host registry has been cleared, so it
     > would stop mirroring the registry. (The map here is per-session/per-request — the
     > correct, shorter lifetime; the rejected alternative is the *cross-request* one.)
  6. On any other `Backend::builder(..).finish()` error — i.e. a
     **`BackendCreationError`** — **map per the exhaustive stage-1 table below, NOT
     with a blanket `bad_gateway`.** This is the one authoritative mapping; earlier
     prose here said "map every other creation error to `bad_gateway`", which is wrong:
     `ConnectTimeoutTooLarge` / `FirstByteTimeoutTooLarge` / `BetweenBytesTimeoutTooLarge`
     / `NameTooLong` / `EncodingError` mean **EdgeZero** violated its own clamp/naming
     invariant → **`internal` (500)**, not a 502. Only genuine host rejections
     (`Disallowed`, `HostError`) are `bad_gateway`. `Disallowed` gets the dedicated
     "enable dynamic backends" diagnostic. (`Backend::builder` is `#[non_exhaustive] =
     false`, so the match is exhaustive with **no** `_` arm — a future SDK variant is a
     compile error to be classified deliberately.)

     > **DNS / TLS / connect failures do NOT occur at this stage.** The SDK separates
     > **`BackendCreationError`** (registering a backend — this step) from
     > **`SendErrorCause`** (actually performing the exchange). Registration does not
     > resolve DNS or complete a TLS handshake; those happen on **send**, and are
     > mapped by the send-stage `SendErrorCause` table below. An earlier draft listed
     > "DNS resolution failure / TLS misconfiguration" here — that is wrong, and it
     > made the corresponding §5.4 test unwritable (a fake *builder* cannot produce a
     > DNS branch). Test the two stages against their own error types.
     `EdgeError::internal` is reserved for **adapter contract bugs** — invariant
     violations the adapter itself should have prevented (pending-handle selection/correlation
     invariants, the `BATCH_DISPATCH_SLACK_MAX` overshoot, this
     section's `NameInUse` external-registration case). Release the borrow.

  **Backend *creation* errors are not the transport errors.** The list above covers
  `Backend::builder(..).finish()` — i.e. *registering* a dynamic backend. **DNS, TLS,
  and connection failures do not surface there**; they arrive later, from the **send**
  itself, as a `SendError` whose `SendErrorCause` names the failure. Mapping the two
  stages together (as earlier drafts did) would mislabel a connect failure as a
  "backend setup" error. The normative **send-stage** mapping — applied at
  the selected pending-handle result and the single-`send` wait path,
  replacing today's blanket `EdgeError::internal(..)` on `wait()` failure:

  **Per-variant policy.** The variant names below are the real `fastly` 0.13.1 enums
  (`backend::builder::BackendCreationError`, `http::request::SendErrorCause`). **A
  blanket "anything else → 502" is wrong**: several variants mean *EdgeZero* violated
  its own invariant, and reporting those as an upstream gateway failure hides an adapter
  bug behind a plausible 502.

  > **⚠️ The two enums have different exhaustiveness properties — verified against the SDK source, and
  > this drives both the code and the tests:**
  >
  > | | `BackendCreationError` | `SendErrorCause` |
  > | --- | --- | --- |
  > | `#[non_exhaustive]`? | **No** | **Yes** |
  > | Exhaustively matchable by us? | **Yes** — omit a `_` arm so a future SDK variant is a **compile error** | **No** — a `_` arm is *mandatory*; new variants silently fall through |
  > | Constructible in a test? | **Yes** (`PartialEq` too) | **Yes**, for public known variants; hypothetical future variants cannot be constructed |
  >
  > So: match `BackendCreationError` exhaustively (no `_`). For `SendErrorCause` an
  > exhaustive match is **impossible** — an earlier draft's instruction to "match them
  > exhaustively so a future variant is a compile error" is unachievable there, and the
  > mandatory `_` arm is exactly why its default must be the *narrow* `Custom`-style
  > 502 rather than a blanket. By contrast, the `SendError` wrapper is unconstructible (private fields,
  > no public ctor), though `SendError::root_cause() -> &SendErrorCause` lets the
  > adapter read the cause. See *Send-stage test seam* below for how this is tested.

  **Stage 1 — `BackendCreationError` (registration):**

  | Variant | EdgeError | Status | Why |
  | --- | --- | --- | --- |
  | `Disallowed` | `bad_gateway`, reason `Unspecified` | 502 | Dynamic backends off on the service — operator action; carries the dedicated diagnostic but is not a transport/protocol/decode failure. |
  | `NameInUse` | *(not an error here)* | — | Handled by the cache protocol above (identity compare → reuse or fail closed). |
  | `ConnectTimeoutTooLarge`, `FirstByteTimeoutTooLarge`, `BetweenBytesTimeoutTooLarge` | **`internal`** | **500** | **EdgeZero bug.** The `DEADLINE_FAR_FUTURE` clamp (7 d) plus `fastly_timeout_ms`'s u32-ms clamp exist precisely to make these unreachable. Reaching one means our clamp is broken — not an upstream failure. |
  | `NameTooLong` | **`internal`** | **500** | **EdgeZero bug.** We own the naming scheme (`ez_` + 32 hex = fixed length); too-long is impossible unless the scheme changed. |
  | `EncodingError` | **`internal`** | **500** | **EdgeZero bug.** We construct the backend strings; invalid UTF-8 is ours. |
  | `HostError(FastlyStatus)` | `bad_gateway`, reason `Unspecified` | 502 | Genuine host-side registration rejection with no narrower portable category. |

  **Stage 2 — `SendErrorCause` (the exchange):**

  | Variant(s) | EdgeError | Status |
  | --- | --- | --- |
  | `DnsTimeout` | `gateway_timeout`; `Unspecified` before absolute expiry, selected cause at/after expiry | **504** |
  | `ConnectionTimeout`, `HttpResponseTimeout` | `gateway_timeout` with selected cause because EdgeZero configures those phase timers from the selected budget | **504** |
  | `DnsError`, `DestinationNotFound`, `DestinationUnavailable`, `DestinationIpUnroutable`, `ConnectionRefused`, `ConnectionLimitReached` | `bad_gateway`, reason `Unreachable` | 502 — the exchange did not establish a usable upstream response path. |
  | `TlsProtocolError`, `TlsCertificateError`, `TlsAlertReceived`, `TlsConfigurationError` | `bad_gateway`, reason `Unreachable` | 502 — TLS establishment failed before a response head. |
  | `ConnectionTerminated` | `bad_gateway`, reason `Transport` | 502 — the connection made progress and then terminated. |
  | `HttpIncompleteResponse`, `HttpResponseHeaderSectionTooLarge`, `HttpResponseBodyTooLarge`, `HttpResponseStatusInvalid`, `HttpUpgradeFailed`, `Http2StreamError`, `HttpProtocolError` | `bad_gateway`, reason `Protocol` | 502 — malformed/oversized **upstream** response. |
  | `IoError` | `bad_gateway`, reason `Transport` | 502 |
  | `ImageOptimizerUnsupported` | `bad_gateway`, reason `Unspecified` | 502 — no narrower portable category. |
  | `HttpRequestUriInvalid`, `HttpRequestCacheKeyInvalid`, `HttpCacheLimitExceeded`, `HttpCacheApiUnsupported` | **`internal`** | **500** — **EdgeZero bug.** We build the request/URI and don't use the cache API; a *locally-invalid request* is ours, not the upstream's. (§3.1.3/§3.1.4 validate the URI long before dispatch.) |
  | `InternalError(..)` | **`internal`** | **500** — the SDK's own unexpected host-internal fault: not the *origin's* failure (so not 502) and not a malformed request WE built (so not kind-(i)), but a platform-internal error. `internal` (500) covers this kind-(ii) fault per the broadened taxonomy (§5.4). |
  | `Custom(..)` | `bad_gateway`, reason `Unspecified` | 502 — unknown/extension cause; the only defensible default, and it is *narrow* rather than a blanket. |

  **Send-stage test seam — test known SDK causes and SDK-independent policy.**
  Public known `SendErrorCause` variants are constructible outside the SDK; enum-level
  `#[non_exhaustive]` prevents exhaustive external matching, not construction of those
  variants. Only the `SendError` wrapper requires an SDK-produced value. Retain the
  two-stage classification so native policy tests remain SDK-independent, and directly
  test the SDK boundary for every known cause:

  ```rust
 // 1. A locally-defined, CONSTRUCTIBLE classification of what went wrong.
 // Unit tests build these directly — no SDK types involved.
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub(crate) enum SendFailure {
      BudgetedTimeout,   // ConnectionTimeout | HttpResponseTimeout
      LocalInvariant,    // HttpRequestUriInvalid | HttpRequestCacheKeyInvalid | HttpCacheLimitExceeded | HttpCacheApiUnsupported
      PlatformInternal,  // InternalError: Fastly host/runtime internal fault, not caller input
      ProviderTimeout,   // DnsTimeout: no Fastly SDK DNS-timeout setter
      Transport,         // ConnectionTerminated | IoError
      Unknown,           // Custom, and any future #[non_exhaustive] variant
      Unreachable,       // DnsError | Destination* | Connection{Refused,LimitReached} | Tls*
      UpstreamProtocol,  // HttpIncompleteResponse | Http*TooLarge | HttpStatusInvalid | Http2StreamError | ...
  }

 // 2. The POLICY: pure, total, unit-testable, zero SDK dependency. Native policy tests
 // assert one case per SendFailure, constructed directly. It receives the absolute deadline,
 // selected cause, and an injected observation instant. `BudgetedTimeout` is always attributed
 // because EdgeZero configured Fastly's connect/response phase timer from that budget.
 // `ProviderTimeout` is unattributed before the absolute deadline because Fastly exposes no
 // DNS-timeout setter; at/after the deadline, deadline precedence attributes any result. The
 // other arms select `BadGatewayReason::{Protocol, Transport, Unreachable, Unspecified}`
 // from `failure` when observed in budget. Injecting the instant makes the boundary deterministic and avoids
 // a second clock read inside the classifier.
  pub(crate) fn classify(
      failure: SendFailure,
      deadline: Deadline,
      cause: BudgetSource,
      observed_at: MonotonicInstant,
  ) -> EdgeError { /* per the table above */ }

 // 3. The BOUNDARY: known SDK variants are directly tested. A `_` arm is
 // MANDATORY (#[non_exhaustive]); future variants map to `Unknown` -> narrow 502.
  fn cause_to_failure(cause: &SendErrorCause) -> SendFailure { /* match … , _ => Unknown */ }
  ```

  Tier 2 retains native
  **`classify(SendFailure::X, deadline, cause, observed_at)`** tests and adds SDK-gated,
  in-crate tests constructing every pinned public `SendErrorCause` variant. Assert both
  `cause_to_failure` classification and the composed error's status/kind/reason, including
  all budget-source values for both timeout classes before, exactly at, and after the
  absolute deadline, plus the exact `BadGatewayReason` for every 502 bucket. These are
  Fastly adapter tests, not core
  Tier 1 tests; execute the SDK-gated tests through the Fastly WASM `--lib` gate (§5.5).
  Only hypothetical future variants use cross-crate compilation and review coverage
  for `_ => Unknown => 502`; never fabricate them with unsafe code. Tier 3 retains
  real-failure end-to-end coverage of the SDK-produced `SendError` wrapper.

  **Consequence for the "internal is legal on only three paths" assertion (§5.4):** that
  claim is now **wrong** and must be widened — `internal` is also correct for the
  invariant and platform-internal variants above. The §5.4 row asserts `internal` appears
  **only**
  for: (a) `BATCH_DISPATCH_SLACK_MAX` overshoot, (b) pending-handle
  selection/correlation invariants, (c) the `NameInUse` external-registration case, **(d) the
  clamp/name/encoding `BackendCreationError` variants, (e) `SendFailure::LocalInvariant`,
  and (f) `SendFailure::PlatformInternal`**. Cases (a)–(e) are EdgeZero-invariant
  violations; case (f) is the separately classified Fastly host/runtime internal fault.
  Neither class includes an origin transport/protocol failure.

  **`DnsTimeout` is 504, not 502, but early DNS timeout provenance is unspecified.** It names DNS
  (transport-shaped, which reads 502) but it **is a fired timer**. Classify by
  **"did a timer fire?"**, not by which subsystem reported it. A DNS answer of "no such
  host" is 502; a DNS lookup that ran out of time is 504. Fastly exposes no DNS-timeout
  setter, so a `DnsTimeout` observed before EdgeZero's absolute deadline uses
  `BudgetSource::Unspecified`; at/after the deadline, the deadline wins and carries the
  selected cause. Retry policy remains an application decision and is not encoded by this
  mapping. Live characterization records which provider cause each configured phase
  produces but does not replace the deterministic boundary tests.

  Rationale: a fired host timer is a **deadline** outcome (504) and must be
  distinguishable from an upstream that was unreachable (502) — the fan-out caller
  retries those differently. `EdgeError::internal` **is** correct for a **narrow** set
  of send-stage causes: the `SendFailure::LocalInvariant` group
  (`HttpRequestUriInvalid`, `HttpRequestCacheKeyInvalid`, `HttpCache*`) means EdgeZero
  built an invalid request, while `SendFailure::PlatformInternal` represents Fastly's
  explicit host/runtime `InternalError`. It is **never** correct for a
  *transport/upstream* cause
  (those are 502/504). (An earlier draft said `internal` is never correct for any
  send-stage failure — that contradicts the `LocalInvariant` row of the §4.3 table,
  which is authoritative.) A completed exchange, including any non-2xx, is `Ok`.

  **`BackendCreationError::Disallowed`** (dynamic backends not enabled on the
  service) is the one creation error that gets its own Rust-side diagnostic: map to
  `EdgeError::bad_gateway_with_reason(DYNAMIC_BACKENDS_DISABLED_MESSAGE, BadGatewayReason::Unspecified)`,
  so application diagnostics can point at the deployment fix. Rendering that error as an
  HTTP response still emits only `"bad gateway"`; the provider-specific text is never a
  wire message.
  `DYNAMIC_BACKENDS_DISABLED_MESSAGE` is the one shared exact diagnostic:
  `"Fastly dynamic backends are not enabled on this service; enable them in the service configuration"`.

  There is no `BackendSlot::Building` / `Failed` variant and no condvar. There **is** an
  uncontended `Mutex` (the field is `Mutex<HashMap<..>>`, required for `Send + Sync`), but
  it exists only to satisfy that bound — the Fastly guest is **single-threaded**, so there
  is no concurrency for a state machine to guard, and **the lock is never held across the
  `finish()` host call** (the *Cache ownership* protocol releases it, then re-acquires to
  insert). Nothing can observe an intermediate state because nothing else runs while the
  lock is held, and the lock isn't held across the one call that could block. The race the
  round-34 review flagged is structurally impossible for that reason. (Earlier drafts
  variously said "no lock", "hold the `Mutex` across the host call", and used finer-grained
  per-name reservations; all are superseded by the single model in *Cache ownership*.) The protocol applies
  to:

  - **`send_all_until`** — each slot looks up its name; if the name already maps to its own
    identity, reuse; if it maps to a *different* identity, fail closed with
    `EdgeError::internal("dynamic backend name collision — refusing to reuse")`.
  - **Single `send`** — same lookup path; same fail-closed behaviour.
  - **Across calls within ONE request context — a session-scoped
    `Mutex<HashMap<..>>` field.** Fastly dynamic-backend registration names are
    session-scoped. The cache is therefore a field on the request-context
    `FastlyOutboundClient`, fresh with that client —
    it exists to dedup **within** a single session's fan-out (multiple `send_all_until` slots /
    multiple `send`s in one handler to the same host+budget reuse one registration), and
    is discarded when the request context ends. **It MUST be a `Mutex<HashMap<..>>`, NOT a
    `RefCell`:** `OutboundHttpClient: Send + Sync` (the handle stores `Arc<dyn
    OutboundHttpClient>` in `http::Extensions`, which require `Sync`), and `RefCell` is
    `!Sync` — a `RefCell` field would fail to compile. The `Mutex` is **uncontended** on
    the single-threaded WASM guest (it exists to satisfy `Sync`, not to serialize), and
    the lock is never held across a host call. A SHA-256-128 collision against an earlier
    registration in this session is still caught. *(Two earlier drafts got this wrong for
    the same root cause — the false belief that registration names persist across requests: one made
    the cache a cross-request `thread_local!`, another used a non-`Sync` `RefCell`. Both
    are superseded by this request-context `Mutex` field. Connection pooling remains at the
    Fastly SDK default because reuse requires the same name and exact same settings; the
    deterministic identity/settings prevent cross-budget or cross-TLS reuse.)*
  - **`Backend::builder` returns `NameInUse`** — the adapter cannot fully verify
    the registered identity. Fastly's `Backend::from_name` returns a handle to the
    existing backend but its public getters do not round-trip every builder field
    (SNI hostname / certificate hostname are notably opaque per the
    `BackendBuilder` / `Backend` docs). So the adapter **fails closed** with
    `EdgeError::internal("Fastly Backend::builder returned NameInUse for a name \
     not in this adapter's collision map — refusing to reuse an externally \
     registered backend")`. Names already in the adapter's own map are reused
    cheaply with no `Backend::builder` call (the in-memory `Backend` handle is
    already present); only an *external* registration of a colliding name
    triggers this path, and the safest response is to surface it rather than
    guess. This makes the adapter's collision map authoritative.

  Backends are deduplicated by full identity within and across calls. Requires
  dynamic backends enabled on the service (surfaced via the `outbound-http`
  capability and the service prerequisite below).
- Requests in `start_batch_until` / `send_all_until` are required to have buffered request bodies AND buffered
  response mode per the trait contract (§3.1.1). A `Body::Stream` request body
  yields `out[i].outcome = Err(EdgeError::bad_request(..))`; a request with
  `response_mode = Streamed` also yields
  `out[i].outcome = Err(EdgeError::bad_request(..))`.
  This removes unbounded application **source pulls** from Fastly's
  dispatch-all-then-select model and removes the cross-slot streamed-response
  deadline-lifetime problem (§3.1.1), identically on every adapter. It does not
  prevent a non-empty buffered body from blocking in Fastly's untimed host-write
  interval; that separate limitation is footnotes 1/4.
- **Streamed request bodies in single `send`.** The single-request path accepts
  `Body::Stream` and uses `Request::send_async_streaming(&backend) ->
  Result<(StreamingBody, PendingRequest), SendError>`. Classify an initial send error
  through `SendFailure` (§4.3); on success, feed chunks from the core stream to the
  `StreamingBody`, with these rules:
  - **Byte count cap.** Pre-append checked accounting against
    `req.max_request_body_bytes` (default 8 MiB). Over-cap → `payload_too_large` (413) —
    the `StreamingBody` is dropped without `finish()`, the `PendingRequest` is
    dropped, and the slot returns the error.
  - **Upload ownership and terminal results.** Keep both SDK handles owned until an
    explicit terminal branch. Check `budget.deadline.is_expired()` before each source
    pull and immediately after it returns, including EOF or a source error. Expiry
    drops both handles without `finish()` and returns
    `gateway_timeout_caused(.., budget.cause)`. A source `EdgeError` observed before
    expiry is preserved unchanged, with the same cleanup. For every `write_all` /
    `flush()` result, recheck the deadline before interpreting success or failure;
    otherwise an I/O failure maps to `bad_gateway` reason `Transport` and drops both
    handles.
    On clean source EOF within budget, consume the `StreamingBody` with **exactly one
    `finish()` call**. Fastly 0.13.1's `finish(self) -> io::Result<()>` can flush buffered
    bytes and fail; dropping the body instead aborts an otherwise successful upload.
    Recheck the absolute deadline after `finish()` returns, before interpreting its
    result: expiry wins with the attributed 504; an in-budget finish error is 502 reason
    `Transport`.
    Either error drops `PendingRequest` without calling `wait()`. Only an in-budget
    successful finish advances to the response phase. `finish()` consumes the body
    even on error, so it is never retried. Dropping the entire send future before
    finalization also drops both owned handles without a successful finish.
  - **Deadline enforcement has two phases with different bounds:**
    - *Source-stream yield* (`stream.next().await`): **unbounded on Fastly** — no
      guest async primitive can preempt a stalled `stream.next()` waiting for the
      app's source stream to yield. This is the `BestEffort` aspect of
      `streamed-upload-deadlines` on Fastly. Apps that need real-time enforcement
      against an untrusted upload source must pass a buffered request body
      (`Body::Once`) where the bytes are already in hand and no `stream.next().await`
      is involved. **This removes only the SOURCE-PULL stall.** It does not bound the
      host write: a `Body::Once` is still pushed to the origin in the untimed window
      between `connect` and `first_byte`, so a slow-reading origin stalls a buffered
      upload too. Buffering is not a remedy for the write path — only a different
      adapter is.
    - *Host write* (`StreamingBody::write_all` / `flush()` / terminal `finish()`): these
      are synchronous host calls. **Fastly's `between_bytes_timeout` applies only to
      received bytes (the gap between bytes Fastly receives from the origin), not
      to guest-to-origin writes** — see the [Fastly Backend API
      docs](https://www.fastly.com/documentation/reference/api/services/backend/),
      which describe `between_bytes_timeout` as "maximum duration … that Fastly will
      wait while receiving no data on a download from a backend." No published
      Fastly backend-timeout field bounds the host-side write of guest-supplied
      bytes to origin. **BestEffort** for the write phase: a `StreamingBody::write_all`
      whose host TCP buffer is full because origin stopped acking has no
      adapter-configurable timeout. The adapter's only recourse is the
      `budget.deadline.is_expired()` checks around source pulls, writes, and finalization
      described below; these checks cannot interrupt a blocked synchronous host call.
      Apps that need real-time enforcement against a slow
      origin **read path** rely on `between_bytes_timeout` once the response body
      starts flowing. Apps that need real-time enforcement against a slow origin
      **write path** must target a different adapter. `max_request_body_bytes` bounds
      bytes and memory, not elapsed write time: even one small `write_all` can block
      without a documented finite bound, so no cap value creates a wall-clock guarantee.
    - *Around each chunk*: the pre-pull and post-ready checks above prevent further
      source work after an observed expiry. The post-ready check also prevents a
      source that stalled past the deadline from writing the chunk it eventually
      yielded. Recheck after each host write/flush, including errors, and after
      terminal `finish()`. These cooperative checks detect expiry only once the
      synchronous call returns; finalization has the same unbounded host-write gap.

    Net: the capability matrix entry `streamed-upload-deadlines = BestEffort` for
    Fastly reflects **both** phases — **source-stream yield AND host write are each
    unbounded** on the guest side. There is **no** `BoundedCooperative` write-side
    bound: `between_bytes_timeout` is documented as **receive-side only** (it bounds the
    gap between bytes *received from origin*) and does **not** bound guest-to-origin
    writes. (An earlier draft claimed the write phase was `BoundedCooperative` via
    `between-bytes-timeout` and that only source-yield was the "worst phase" — both are
    wrong; footnote 2 and §8 risk 7 are correct.) The only adapter-side bound on either
    phase is the cooperative `budget.deadline.is_expired()` check around source pulls,
    writes, and finalization described above.
  - **Response phase: host timeouts are *not* adjustable mid-flight.** The Fastly
    SDK sets connect / first-byte / between-bytes timeouts once before `send_async`
    (§3.3.4) and does not expose post-dispatch mutation. For
    `send_async_streaming`, dispatch happens **before** chunks are fed, so the
    response-phase host timeouts are locked to the phase-split values computed at
    dispatch (`first_byte_ms` for the headers wait, `between_ms` for inter-chunk
    gaps once the response body flows). After the upload `finish()`es the adapter
    checks `budget.deadline.remaining()` cooperatively before calling `wait()` —
    if `None`, drop the `PendingRequest` and return `gateway_timeout` without
    waiting. **If the upload leaves a tiny positive remaining budget**, the
    cooperative check at this boundary passes, and the host then waits up to
    its dispatch-time `first_byte_ms` for headers even though only the tiny
    remainder of batch budget is left. **The headers wait is bounded by at
    most one dispatch-time `first_byte_ms` interval past `budget.deadline`** —
    a single, one-shot overshoot, not a per-chunk accumulator.

    Once headers arrive, the **response body** flows through the cooperative
    deadline-aware wrapper (§4.3 "Streamed-response wrapping"), whose
    `is_expired()` check fires before and after **each** underlying read.
    Because the wrapper checks after the read that delivered the first body
    chunk, and the deadline is already expired by construction in this
    scenario, **the very next deadline-check yields `Err(gateway_timeout)`** —
    the wrapper does **not** wait another `between_bytes_timeout` per chunk
    indefinitely. **After an upload finalizes within budget, response-phase
    post-deadline overshoot is bounded by `first_byte_ms`
    (the headers wait) plus one `between_bytes_timeout` (the worst-case
    interval during which the host is mid-read of the *first* body chunk
    when the wrapper fires)** — a closed-form bound, not a per-chunk
    accumulator. The previous "plus one between-bytes-timeout per body-chunk
    gap" wording in earlier drafts was wrong; the wrapper preempts after the
    first post-deadline read returns. This bound excludes the unbounded source pulls,
    host writes, and `finish()` call; it is not an end-to-end upload bound.

    This is a deliberate, documented Fastly-specific behaviour of streamed uploads.
    Passing `Body::Once` removes only the source-pull stall and avoids this post-upload
    timer-staleness shape; it does **not** bound Fastly's host write of those buffered bytes.
    Apps that require a strict end-to-end wall-clock bound for any non-empty upload must
    target an adapter whose upload path is Native.
- `capability()` per §3.5.2: `outbound-http` = `BestEffort` (footnote 9: adapter
  support depends on a service entitlement the static gate cannot verify),
  `outbound-complete-resource-accounting` = `Unsupported`,
  `outbound-header-fidelity` = `Native`, `outbound-deadlines` =
  **`BestEffort`** (footnote 1 — a warm zero-body path has documented partial bounds, but
  every non-empty request retains an unbounded host-write interval and the FIRST request
  to a new host calls `Backend::builder(..).finish()`, which can also overshoot before the
  guard runs; since `capability()` is static and cannot distinguish those paths,
  the honest value is `BestEffort`, so a `required outbound-deadlines` correctly hard-fails
  on Fastly rather than fooling the gate),
  `outbound-failure-diagnostics` = `Native` for available typed SDK causes and numeric fields,
  `outbound-connect-timeout` = `Native` for its independent provider-backed setting,
  with hosted precision still unqualified (connect-timeout footnote),
  `outbound-flexible-phase-budget` = `Native` (footnote 5 — no fixed connect share or
  shortened response-head budget), `outbound-batch-slot-isolation` = `BestEffort` (footnote 4 — sequential
  cold registration can delay sibling dispatch and a selected buffered response body can delay
  the next selection/result observation),
  `streamed-upload-deadlines` = `BestEffort` (footnote 2 — no preemption of a
  stalled `stream.next().await`), `lazy-streamed-response-passthrough` =
  `BestEffort` (footnote 6 — the send-owning entrypoint preserves lazy streaming, but
  synchronous source polls/host writes cannot be preempted and close is only a host-acceptance
  observation).
  This is the exact outbound tuple `Adapter::capability()` returns on Fastly.

**Streamed-response wrapping.** Even without a guest async timer, the Fastly adapter
wraps streamed response bodies with a **cooperative deadline-aware stream**. Each
`Stream::next` checks `budget.deadline.is_expired()` **both before issuing the
underlying body read and again after it returns** (including the read that
discovers EOF and would otherwise complete the stream cleanly). On expiry at
either check it yields `Err(EdgeError::gateway_timeout_caused(.., budget.cause))` instead of `Ok(chunk)`
or stream-end. This applies to *every* consumer of the wrapped body —
`into_bytes_bounded`, `into_bytes_bounded_until`, `into_response()` proxy
passthrough — so the deadline cannot be bypassed by choosing a non-helper
consumption path or by riding the final blocking read to EOF. Bounded-cooperative
semantics apply: a chunk gap (including the gap before EOF) is bounded by the
host's `between-bytes-timeout` (set to `budget.duration` at dispatch), so per-gap
overshoot ≤ one between-bytes-timeout interval.

**Limitation, stated explicitly.** `select_handles` blocks the single-threaded guest until one
handle in the active bounded group completes. Every eligible request is issued before selection,
but sequential dispatch does not prove simultaneous host overlap. Once selected, that response's
buffered body drains synchronously before the next selection. There is no busy-polling, but guest
application work cannot run inside either blocking host boundary.

**Service prerequisite — dynamic backends.** Fastly outbound HTTP to arbitrary hosts
requires **dynamic backends to be enabled on the Fastly service**. That is a
deployment-time service configuration, not adapter code, and the adapter itself cannot
turn it on. EdgeZero handles the gap as:

1. **Build / deploy:** the static CLI cannot prove this account/service entitlement. The
   Fastly adapter therefore reports `outbound-http = BestEffort`, not `Native`; a required
   declaration fails closed, while an optional declaration emits the standard degradation
   warning. Here `optional` is an explicit application contract that the handler tolerates
   an outbound dispatch failure when the deployment prerequisite is absent; it is not a
   promise that every selected service can issue the request. An application whose behavior
   requires outbound success cannot use this escape hatch and must select a deployment whose
   capability check passes. EdgeZero deliberately does not pretend an informational reminder
   is admission control.
2. **Runtime:** if dispatch fails because dynamic backends are disabled, the adapter
   surfaces `EdgeError::bad_gateway_with_reason(DYNAMIC_BACKENDS_DISABLED_MESSAGE,
   BadGatewayReason::Unspecified)` using the exact shared constant defined in the creation
   error mapping above. Apps can inspect/log the Rust-side diagnostic before response
   conversion; an HTTP response remains the fixed category-only 502 contract.

Fastly can be promoted to `Native` only when a separately reviewed deploy-time prerequisite
can prove dynamic-backend enablement for the selected service before publication. Phase 6
still runs a trusted live-host characterization against one enabled disposable service and
one disabled disposable service: the enabled probe must reach arbitrary canonical
destinations, while the disabled probe must produce the exact typed diagnostic above. That
evidence proves adapter behavior but does not make the static gate deployment-aware, so the
current matrix remains `BestEffort`.



#### 4.3.1 Closed custom-entrypoint lifecycle

Applications that need Fastly-only request metadata, late response finalization, or work after
client transmission must not call the router and `stream_to_client` directly. That bypasses
EdgeZero ingress admission and response-egress accounting. The adapter instead exposes one closed
service operation for an already-received request:

```rust
impl FastlyService {
    pub fn send_request_with_hooks<RequestHook, ResponseHook, PostSend>(
        self,
        request: fastly::Request,
        prepare_request: RequestHook,
        finalize_response: ResponseHook,
    ) -> FastlyRequestDelivery<PostSend>
    where
        RequestHook: FnOnce(&mut fastly::Request, &mut Extensions),
        ResponseHook: FnOnce(&mut Response) -> PostSend;
}
```

The exact order is normative:

1. Borrow the received Fastly request for sanitization and native metadata extraction; merge the
   scratch extensions into the core request.
2. Convert through EdgeZero, resolve the route, perform ingress admission, and dispatch the
   admitted request.
3. Run the routed-response hook before response-egress policy and framing are finalized. Detached
   conversion, framing, and admission-refusal responses skip this application hook.
4. Revalidate response framing, begin the egress attempt with the application clock/deadline, and
   let the adapter alone commit headers, stream bytes, close or abandon the body, and record one
   terminal observation.
5. Return an owned `FastlyRequestDelivery<PostSend>` after the adapter's terminal boundary.
   `Routed { state, delivery }` retains finalizer state on failure and fallback; `Detached`
   skips finalization. `Aborted` means intentional policy abort, not `NoAttempt`. `NoAttempt`
   carries payload-free typed required-store or request-head-conversion detail.

Attempted results carry the exact `ResponseEgressReport` already sent to completion and the
applicable observer, the last selected body's commitment, and its last delivery error separately
from a fallback's original failure cause. `NotCommitted` means its head never reached the host
send; `Unknown` means host rejection leaves client visibility unknown; `Committed` means host
acceptance, not client delivery. `may_send_native_response()` authorizes native replacement only
for NoAttempt or confirmed NotCommitted, never policy abort, Unknown or Committed. An attempted
response is already terminally accounted; a native replacement is outside EdgeZero accounting.
Pre-admission/refusal responses retain observer exclusion; an admitted source-error response
also reports Detached but retains the application observer. Post-send application work must
inspect body kind to avoid running after fallback; routed state remains available after a
committed application-source failure. Complete pending work before returning from the callback.

Hooks borrow the platform/core values. They cannot take the response, access the egress envelope,
or invoke the platform sender. `run_app` remains the simple generated entrypoint and is built on
this operation. `run_app_with_hooks` is the advanced auto-receiving wrapper; standard entrypoints
retain their existing Result and stop-on-error serving policy, including successful fallback
delivery. Custom callbacks select their own policy, including continuing after committed failure
without a replacement send. The former
`run_app_with_request_extensions` symbol is removed in the hard cut.

### 4.4 Spin — `crates/edgezero-adapter-spin`

- `SpinProxyClient` → `SpinOutboundClient` (stays stateless).
- `start_batch_until` first snapshots `let batch_now = self.clock.now()` once, then runs a
  **preflight** per slot: call `validate_for_dispatch(&request)` first; only a request that
  passes that portable validator reaches the batch-only checks. Then any request with `Body::Stream`
  OR `response_mode = Streamed` is converted to `Err(EdgeError::bad_request(..))`
  per §3.1.1 before provider construction. It passes that entry snapshot and the observation cutoff to
  every `dispatch_budget` call. Buffered survivors become complete-exchange futures in a
  `FuturesUnordered`; each drives the hand-built `wasi:http` request plus
  `wasip3::http::client::send`. The adapter polls every eligible future before yielding and
  preserves original indices. Concurrency materializes only under the real Spin/WASI executor —
  see §5.3 for the test consequence.
- A public single `send` calls `validate_for_dispatch(&req)` exactly once immediately after
  its method-entry snapshot, then invokes the same private already-validated flow as batch
  survivors. The private prepared-request flow computes the single-send budget via the core helper
  `dispatch_budget(req, now, None)` (§3.3.2) before consuming the request into parts, then builds
  the hand-built `wasi:http` request (§4.4 — all body kinds, buffered and streamed); race
  the **whole** operation
  (send **and**, in `Buffered` mode, body collect) against a wasi monotonic-clock
  timer for **`budget.deadline.remaining()` at the moment the race starts** —
  *not* the snapshot-time `budget.duration`. The two differ by however long
  preflight + builder construction took since `batch_now`; using `remaining()`
  pins the SDK timer to the absolute batch deadline, matching Axum/CF (§4.1 /
  §4.2 step 4). If `remaining()` is `None`, return
  `gateway_timeout_caused(.., budget.cause)` without
  issuing the request. Single `send` snapshots `now = MonotonicInstant::now()` at its
  public method entry before preflight.
- **Streamed responses honour the effective-budget deadline — STREAMED MODE ONLY.** This
  is the second phase for `Streamed` mode, where `to_core` returns `Body::Stream` **without
  draining** (the single exchange race covered upload + headers only). Wrap that
  `Body::Stream` with a per-chunk race against a wasi monotonic-clock timer bounded by
  `budget.deadline`; the wrapper yields a `gateway_timeout` (attributed via `budget.cause`, §3.3.2) error chunk past the deadline so
  the streamed body honours the deadline end-to-end per §3.3.3. **BUFFERED mode does NOT get
  this second race:** there, `to_core` `.await`s the full body drain **inside `exchange`**,
  which is already bounded by the single deadline race below — the buffered body is consumed
  once, under one race, never twice. (So the design is: one exchange race covering
  upload+headers+*buffered*-body; for *streamed* bodies the exchange race stops at headers and
  this per-chunk wrapper takes over. No path drains the same body under two races.)
- **ALL uploads — including BUFFERED — use the hand-built `wasi:http` request, not
  `spin_sdk::http::send`.** `spin_sdk::http::send`'s `IntoRequest` conversion spawns a
  **detached, uncancellable** body pump (§4.4) even for a *buffered* `Body::Once`: a
  finite buffer still blocks on **host backpressure** if the origin reads slowly, and
  dropping the `send` future does not cancel that pump — so a buffered upload could block
  past the deadline. Therefore buffered bodies also go through the hand-built request +
  owned in-race pump below (a buffered body is just a one-shot stream of a single
  chunk), which lets the timer select a guest-visible 504 for both body kinds without an
  unowned pump. It does **not** prove bounded host teardown; `streamed-upload-deadlines`
  therefore remains `BestEffort` for Spin (footnote 8).

- **Streamed request bodies — hand-built `wasi:http` request (SDK 7 / WASI 0.3).**

  > **⚠️ Corrected against verified SDK source.** Earlier drafts of this section
  > prescribed a WASI-**0.2** loop — `OutputStream::subscribe()` → `Pollable`,
  > `check_write()` for a permitted byte count, then `write()`. **That API does not
  > exist in Spin SDK 7.** WASI 0.3 deletes `wasi:io` entirely: there is no
  > `pollable`, `output-stream`, `check-write`, or `subscribe` anywhere in `wasip3`'s
  > WIT or in spin-sdk 7's Rust, and `wasi:http@0.3.0`'s `request.new` takes
  > `contents: option<stream<u8>>` (a component-model stream), not an `OutputStream`
  > resource. The old algorithm was not merely deprecated — it was **unimplementable**.
  >
  > **Nor can the upload go through `spin_sdk::http::send`.** Its `IntoRequest` impl
  > (`http_into_wasi_request`) hands a streaming `http_body::Body` to a **detached,
  > uncancellable** pump (`wit_bindgen::spawn`; the runtime's own docs: *"cannot be
  > cancelled or monitored"*). Dropping the `send` future cancels the **subtask** but
  > **not the pump** — so a *stalled source* (precisely what this capability exists to
  > bound) leaves the pump parked in `poll_frame` forever, and the export executor
  > will not exit until spawned tasks drain. That is not a weak timing guarantee; it
  > **pins the component task alive indefinitely**. Routing streamed uploads through
  > the SDK's high-level `send` would make Spin `BestEffort` *and* leak.

  The adapter therefore **builds the `wasi:http` request by hand** and keeps every
  request-body and completion handle inside the raced exchange. This avoids the SDK's
  detached pump, but it does **not** create a documented synchronous host-teardown bound;
  that limitation is why Spin is `BestEffort` for the two deadline capabilities. All of
  this uses public API re-exported by `spin_sdk`: `wasip3`, `wit_stream`, and `wit_future`.

  ```rust
  use spin_sdk::wasip3::{http::{types, client}, wit_stream, wit_future};
  use futures::future::{poll_fn, select, Either};
  use std::task::Poll;

  let (mut writer, contents_rx) = wit_stream::new::<u8>();
  // Dropping an unwritten FutureWriter writes its DEFAULT asynchronously. The default
  // must therefore be failure, never a false clean completion.
  let (trailers_tx, trailers_rx) = wit_future::new(|| {
      Err(types::ErrorCode::InternalError(Some(
          "outbound request body producer dropped before completion".into(),
      )))
  });

  // The pinned wasip3 API has TWO error shapes. Request component setters return
  // `Result<(), ()>`; RequestOptions timer setters return
  // `Result<(), types::RequestOptionsError>`. Do not route both through one closure.
  let bad_request_component = |()| {
      EdgeError::internal(anyhow::anyhow!("invalid outbound request component"))
  };
  let opts = types::RequestOptions::new();
  // Set every available host transport/response timer from a nonzero nanosecond
  // snapshot of the remaining effective budget. Ignoring a setter result or leaving
  // first-byte/between-bytes at host defaults can weaken those fallback bounds. Even when
  // a setter is accepted, an early WASI timeout variant does not prove which timer caused
  // it and remains `BudgetSource::Unspecified`; only absolute expiry attributes the selected
  // cause. The outer absolute race below remains authoritative and re-reads `remaining()`
  // immediately before `select`.
  let Some(options_remaining) = budget.deadline.remaining() else {
      return Err(EdgeError::gateway_timeout_caused(
          "deadline expired before upload setup", budget.cause));
  };
  // `Deadline` is clamped to seven days, so this conversion cannot overflow u64;
  // keep the checked conversion so violating that invariant fails locally and loudly.
  let transport_ns = u64::try_from(options_remaining.as_nanos())
      .map_err(|_| EdgeError::internal(anyhow::anyhow!(
          "outbound deadline exceeds WASI duration range"
      )))?
      .max(1);
  use edgezero_core::error_detail::SpinTimeoutOption;
  let mut advisory_timer_refusal = false;
  let mut apply_timer_option = |option, option_result| {
      match option_result {
          Ok(()) => Ok(()),
          // WASI explicitly permits a host not to implement an option. The outer
          // monotonic race still provides the guest-visible deadline, so this is the
          // documented BestEffort fallback rather than a request-fatal 500.
          Err(types::RequestOptionsError::NotSupported) => {
              advisory_timer_refusal = true;
              Ok(())
          }
          Err(types::RequestOptionsError::Immutable | types::RequestOptionsError::Other(_))
              if option == SpinTimeoutOption::Connect => {
                  advisory_timer_refusal = true;
                  Ok(())
              }
          Err(types::RequestOptionsError::Immutable) => Err(EdgeError::internal(
              anyhow::anyhow!(
                  "WASI outbound request options unexpectedly immutable"
              ),
          )),
          Err(types::RequestOptionsError::Other(_)) => Err(EdgeError::internal(
              anyhow::anyhow!(
                  "WASI outbound request option failed"
              ),
          )),
      }
  };
  apply_timer_option(SpinTimeoutOption::Connect, opts.set_connect_timeout(Some(transport_ns)))?;
  apply_timer_option(SpinTimeoutOption::FirstByte, opts.set_first_byte_timeout(Some(transport_ns)))?;
  apply_timer_option(SpinTimeoutOption::BetweenBytes, opts.set_between_bytes_timeout(Some(transport_ns)))?;
  if advisory_timer_refusal {
      log::debug!(
          "Spin host refused one or more advisory WASI HTTP timeout settings; \
           retaining the outer EdgeZero deadline race"
      );
  }

  // Bound as `wasi_req`, NOT `req` — the WASI request must not shadow the OUTBOUND
  // request `req`, whose `max_request_body_bytes` / `body` we read below.
  let (wasi_req, request_done) =
      types::Request::new(headers, Some(contents_rx), trailers_rx, Some(opts));
  wasi_req.set_method(&method).map_err(bad_request_component)?;
  wasi_req.set_scheme(scheme.as_ref()).map_err(bad_request_component)?;
  wasi_req.set_authority(auth).map_err(bad_request_component)?;
  wasi_req.set_path_with_query(pq).map_err(bad_request_component)?;

 // The pump lives INSIDE the raced future — no `wit_bindgen::spawn`.
 // `max_req` carries the portable body cap for both body kinds. **`parts` is the
 // `OutboundRequestParts` from `req.into_parts()`** — the adapter is a SEPARATE crate and
 // cannot read `OutboundRequest`'s PRIVATE fields, so it destructures into the pub-field
 // `OutboundRequestParts` first (this also gives it `method`/`uri`/`headers`/`body` used
 // to build `wasi_req` above). `max_req` is **`u64`** (the cap type, §3.1.3) and is always
 // `parts.max_request_body_bytes`. A buffered `Body::Once` rides this same pump for
 // cancellability (§4.4), re-expressed as a one-shot single-chunk stream, and must fail before
 // its first write when its known length exceeds the cap.
  let max_req: u64 = parts.max_request_body_bytes;
  // Force one scheduler boundary after each accepted chunk, even when both the
  // source and host writer are continuously ready. Without this, an async `while`
  // loop over empty/immediately-ready chunks can monopolize one poll and prevent
  // both `client::send` and the outer deadline timer from being polled.
  async fn cooperative_yield_once() {
      let mut yielded = false;
      poll_fn(move |cx| {
          if yielded {
              Poll::Ready(())
          } else {
              yielded = true;
              cx.waker().wake_by_ref();
              Poll::Pending
          }
      }).await
  }

  let upload_deadline = budget.deadline;
  let upload_cause = budget.cause;
  enum PumpCompletion { Complete, ReaderGone }
  let pump = async move {
      let mut sent: u64 = 0;   // u64 accounting vs the u64 cap (`max_req`) — usize is u32
                               // on wasm32, so a usize counter could wrap below the cap.
 // `source` yields `Option<Result<Bytes, EdgeError>>`
 // (the error-type change). The item MUST be unwrapped — a source error is a real
 // failure (`bad_gateway` from the wrapped stream, or a `gateway_timeout` chunk), not
 // a `Bytes`. Dropping it would silently upload a truncated body.
      loop {
          if upload_deadline.is_expired() {
              return Err(EdgeError::gateway_timeout_caused(
                  "deadline expired during request upload", upload_cause));
          }
          let next = source.next().await;                         // cancellable
          // Absolute post-ready check: timeout outranks a chunk, EOF, or source error
          // that becomes ready at the deadline.
          if upload_deadline.is_expired() {
              return Err(EdgeError::gateway_timeout_caused(
                  "deadline expired during request upload", upload_cause));
          }
          let Some(item) = next else { break };
          let chunk: Bytes = item?;                               // propagate source error
 // pre-append cap check against max_request_body_bytes (u64; no `as`, use try_from)
          let chunk_len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
          if sent.checked_add(chunk_len).is_none_or(|total| total > max_req) {
              return Err(EdgeError::payload_too_large(RequestBodyOverflowOrigin::OutboundUpload));
          }
 // checked: bare `+=` trips `clippy::arithmetic_side_effects` (denied).
          sent = sent.saturating_add(chunk_len);
          let unwritten = writer.write_all(chunk.to_vec()).await; // backpressure; cancellable
          if upload_deadline.is_expired() {
              return Err(EdgeError::gateway_timeout_caused(
                  "deadline expired during request upload", upload_cause));
          }
          if !unwritten.is_empty() {
              // READER GONE is NOT an error. The origin stopped reading — almost always
              // because it is about to send (or already sent) an EARLY FINAL response
              // (413 Payload Too Large, 401, a redirect, …). Returning an error here
              // would DISCARD that valid response and report 502 instead, violating
              // "a completed exchange, including non-2xx, is Ok". So end the pump
              // cleanly and let `send` surface the response.
              drop(writer);
              let _ = trailers_tx.write(Ok(None)).await;
              return Ok::<PumpCompletion, EdgeError>(PumpCompletion::ReaderGone);
          }
          cooperative_yield_once().await;
      }
      drop(writer);                                               // EOF
      match trailers_tx.write(Ok(None)).await {                   // completion signal
          Ok(()) => Ok::<PumpCompletion, EdgeError>(PumpCompletion::Complete),
          // The host dropped the completion reader. Treat this exactly like an origin
          // that stopped consuming the request: preserve the response path and never
          // poll `request_done`.
          Err(_future_write_error) => Ok(PumpCompletion::ReaderGone),
      }
  };

  // `run_exchange` is an ORDERED state machine, NOT `join!`. `join!` would delay an
  // already-available response behind a stalled source and could let a moot upload
  // override an early final response. `request_done` is the request-transmission result
  // returned by Request::new; it is load-bearing and must not be discarded.
  // `client::send` resolves to `Result<wasip3::http::types::Response, ErrorCode>` — the
  // LOW-LEVEL WASI response, NOT core `OutboundResponse`. Each success arm must (a) map the
  // transport `ErrorCode` via `map_spin_send_err`, THEN (b) convert to core via
  // **`to_core`, which is `async`** — `.and_then(to_core)` does NOT compile because WASI
  // body collection is asynchronous. Before request fields move into the WASI request and
  // upload pump, `req.into_parts()` also produces an owned `SpinResponsePolicy` containing
  // `request_method`, `response_mode`, and all five response-resource settings
  // (`max_brotli_window_bits`, `max_chunk_bytes`, encoded bytes, header bytes, and header
  // count). `to_core` wraps status + `Fields`→multi-value
  // `HeaderMap` synchronously, then: **Streamed mode** wraps the body as `Body::Stream`
  // and returns immediately (no drain); **Buffered mode** `.await`s the FULL body drain +
  // incremental decompress + `max_response_bytes` cap + EOF **inside `exchange`**, so the
  // whole collection is bounded by the outer deadline race below (a slow buffered body
  // cannot outlive the deadline). This is the hand-rolled equivalent of the SDK's
  // `Response::from_response`, done here because we bypass the high-level `send` (§4.4).
  // Header/resource enforcement and method-aware body disposition consume the policy;
  // no value is reconstructed from the native response.
  // `to_core: async fn(wasip3::http::types::Response, SpinResponsePolicy)
  //     -> Result<OutboundResponse, EdgeError>`.
  // Upload completion protocol (the normative transition table follows this snippet):
  // - `Uploading` polls one pump step first, then `send`. A ready source/cap/deadline
  //   failure therefore wins over a send result ready in the same poll.
  // - `Complete` transitions to `AwaitingRequestDone`; keep polling `send` for host
  //   progress, but retain any ready result without accepting it until `request_done`
  //   settles. Success releases it to response conversion. An error follows the table's
  //   arbitration: a body-describing error, or one after a stored response, wins; any
  //   other error defers to the stored or later send error.
  // - `ReaderGone` transitions to `ReaderGone`; retain but never poll `request_done`, and
  //   wait for the early response/error from `send`.
  // - if `send` is ready after the pump returned Pending, it is authoritative. Drop the
  //   pump and `request_done` before response conversion.
  // - source/cap/deadline failure does not write success to trailers. Dropping
  //   `trailers_tx` writes its default Err while the original EdgeError is returned.
  // `client::send`, `pump`, and `request_done` are owned by one exchange; no detached task
  // exists. Both WASI result sites pass through
  // `map_spin_send_err(err, budget.deadline, budget.cause)`.
  let exchange = run_exchange(
      client::send(wasi_req),
      pump,
      request_done,
      budget.deadline,
      budget.cause,
      move |native_response| to_core(native_response, response_policy),
  );

  // Response completion is a separate two-way WASI protocol, not just a trailers await.
  // Create a caller-result future whose default is Err(InternalError), pass its reader to
  // `Response::consume_body`, and retain its writer together with the returned body stream
  // and trailers future. The body itself is a component `stream<u8>`, not an `ErrorCode`
  // result. Its clean EOF/termination is handled by the stream bridge. After body EOF, await
  // the response trailers/completion future; an `ErrorCode` from that future is the THIRD
  // `map_spin_send_err(err, budget.deadline, budget.cause)` site, alongside `client::send`
  // and `request_done`, so response-side timeout codes remain 504 rather than collapsing to
  // 502. Only clean trailers permit writing `Ok(())` to the caller-result writer. That write
  // returns `Result<(), FutureWriteError<_>>`, not `ErrorCode`: rejection means the host
  // dropped its result reader. While a consumer is still waiting, classify that failed
  // completion handshake as protocol 502; during wrapper drop, perform cleanup only because
  // no consumer remains to receive an error chunk. The absolute deadline still wins and produces the
  // attributed gateway_timeout (504). A local deadline/decode/cap failure or early consumer
  // drop leaves or explicitly writes Err, never a false clean completion. Buffered conversion
  // completes this protocol inside `exchange`; Streamed conversion stores all three handles
  // in the `Body::Stream` wrapper until terminal EOF or drop. §5.4 pins clean EOF,
  // truncated-response, and early-drop cases.

 // `remaining` is Option<Duration>, NOT Result — `?` here would not compile in a
 // Result-returning fn. An already-expired budget must become gateway_timeout
 // explicitly, matching the "expiry before dispatch" contract above.
  let Some(race_remaining) = budget.deadline.remaining() else {
      // Attribute via the budget's cause — every budget timeout is caused (§3.3.2).
      return Err(EdgeError::gateway_timeout_caused(
          "deadline expired before upload dispatch", budget.cause));
  };

  match select(pin!(exchange), pin!(spin_sdk::time::sleep(race_remaining))).await {
      // RECHECK the absolute deadline for BOTH arms (deadline-wins, §3.4.1). `select`
      // polls `exchange` first, so on *simultaneous* readiness (exchange completes exactly
      // as the timer fires) it would return a result produced at/after the deadline —
      // whether that result is `Ok` OR a decode/transport `Err`. An expired deadline
      // outranks both, so a completed-at-deadline exchange becomes a 504 timeout, never a
      // success and never a simultaneously-ready 502. A §5.4 boundary test drives exactly-
      // simultaneous readiness (success AND failure) and asserts 504 for each.
      Either::Left((resp, _)) => {
          if budget.deadline.is_expired() {
              Err(EdgeError::gateway_timeout_caused("deadline expired during upload", budget.cause))
          } else {
              resp // Ok(within deadline) or a real Err (e.g. bad_gateway) passes through
          }
      }
      Either::Right(_) => Err(EdgeError::gateway_timeout_caused("deadline expired during upload", budget.cause)),
  }
  ```

  **`run_exchange` state machine (normative).** The helper owns pinned `send`, `pump`,
  and `request_done` futures. “Poll first” is an explicit biased poll order, not merely
  source-code order passed to a fairness-rotating selector.

  | State | Polling and transition | Request-side ownership boundary |
  | --- | --- | --- |
  | `Uploading` | Poll `pump` first for one cooperative step, then poll `send`. `pump = Err(e)` returns `e`; this includes source, cap, and upload-deadline failures. `pump = Complete` transitions to `AwaitingRequestDone` without accepting a simultaneous send result. `pump = ReaderGone` transitions to `ReaderGone`. A send result is authoritative only when that pump poll returned `Pending`. | All three futures remain owned. On authoritative send success/error, drop `pump` and `request_done` before mapping/converting the send result. On pump error, drop `send` and `request_done`; the request trailers writer defaults to failure. |
  | `AwaitingRequestDone` | Poll `request_done` first, then poll `send` when its result has not already been retained. A ready send response/error is stored, not returned, so polling can continue to drive host progress. A `request_done` error that describes the request body (body, trailer-section or trailer size), or that follows a stored response, is mapped with `map_spin_send_err(err, budget.deadline, budget.cause)` and wins over any stored send result. Any other `request_done` error defers to `send`: a stored or later send error is mapped as the `Send` failure, because Wasmtime 50+ hosts also fail request completion with the pre-head send error; a later response keeps the `request_done` error. On `request_done` success, consume/drop it, then use the stored send result or continue polling `send`; map its error with the same three arguments or run async `to_core` on success. Only a successful request-trailers completion write enters this state; `FutureWriteError` transitions to `ReaderGone`. | `send` and any ready low-level response remain owned while transmission completion is established. Response conversion runs only after `request_done` succeeds. Before that, a caller-visible error comes only from a `request_done` failure, arbitrated as in the previous column: the mapped `request_done` error, or the stored or later send error it defers to. |
  | `ReaderGone` | Do not poll `request_done`; poll `send` until its response/error is ready. That result is authoritative because the peer ended request consumption. | Retain `request_done` only until `send` resolves to response headers or error, then drop it **before** `to_core`. It is never stored in the response body wrapper. |

  The cooperative pump boundary after every accepted chunk is part of this state machine:
  an immediately-ready or empty-chunk source cannot monopolize one poll, so `send` and the
  outer timer are polled. A pump failure already ready in the same poll wins; a later source
  failure after an authoritative send result is moot. For `Streamed` responses, the returned
  `Body::Stream` owns only response-side body/trailer/caller-result handles described below;
  no request-side writer, pump, or `request_done` handle crosses the header-return boundary.

  **Response decoder fairness.** The request pump's one-step boundary does not protect a
  decoder that consumes continuously ready raw input without producing output, or decoded
  output that remains continuously ready. Wrap both raw decoder input and decoded output
  with independent finite, nonzero ready-item quotas no greater than 64; empty items count.
  At quota exhaustion, preserve the counters across stream calls, self-wake, and return
  `Poll::Pending` so `run_exchange`/the outer monotonic timer and sibling work are polled
  before the next item. This self-wake is sufficient on Spin because the WASI monotonic
  clock is not frozen by guest CPU work; unlike Cloudflare, no claim depends on a JS host
  event advancing `performance.now()`. Recheck the original absolute deadline before
  accepting the next item and before terminal EOF/error/cap decisions. Never reanchor it.
  The quotas are scheduling guarantees, not byte or allocation caps.

  **Why this remains `BestEffort`.** Before response headers, dropping `client::send`
  requests cancellation of its canonical-ABI subtask. After headers, that subtask is
  complete; cancellation instead drops/cancels the response stream and trailers handles
  and resolves the response-result protocol with `Err`. These are the correct cooperative
  Component Model operations, but neither establishes synchronous host teardown or a
  one-monotonic-tick bound. In addition, dropping an unwritten `FutureWriter` schedules its
  default write rather than completing synchronously. The timer can select a 504 result,
  but host work may outlive that selection, so both deadline capabilities stay
  `BestEffort` until runtime evidence proves a finite teardown bound.

  **Completion signalling.** Clean request EOF or reader-gone explicitly writes
  `Ok(None)` to the trailers future; every other drop defaults to `Err`. The separate
  `request_done` result is awaited on full upload and retained on reader-gone as described
  above. The `max_request_body_bytes` cap (default 8 MiB) is enforced with pre-append
  checked accounting inside the pump loop, `payload_too_large` (413) on EdgeZero cap overflow.
  Shared preflight rejects oversized buffered bodies before constructing or sending a WASI request.

  **`RequestOptions` do not bound the upload.** WASI 0.3 keeps `set-connect-timeout` /
  `set-first-byte-timeout` / `set-between-bytes-timeout`, but these are transport /
  response-side only — the WIT states they are *"separate from any the user may use to
  bound an asynchronous call."* They are **not** a substitute for the race above. Attempt
  to set all three to the ceiled remaining effective budget and classify every
  `RequestOptionsError`: `NotSupported` is advisory for every setting. Every connect-setting
  refusal, including `Immutable` and `Other(..)`, proceeds under the authoritative outer race;
  it does not attach a provider cause to a later timeout. First-byte/between-bytes `Immutable`
  and `Other(..)` remain typed internal setup failures. Advisory logs never include provider text.
  When all three are accepted, the host's connect, first-byte, and between-bytes phases use
  the configured budget. Other host timeout classes such as DNS and connection-write have
  no corresponding WASI setter and may still fire independently. When one is unsupported,
  the already-declared Spin BestEffort deadline limitation also covers the unsupported
  phase's host default; the guest still observes the outer race if EdgeZero's absolute
  deadline wins.

  **This applies to STREAMED response mode ONLY.** In **Buffered** mode `to_core` already
  drained the full response body **inside** `exchange` (bounded by the outer deadline race),
  so there is **no** second response race — the exchange result IS the finished response.
  In **Streamed** mode, `to_core` returned `Body::Stream` without draining, so after the
  exchange completes the adapter re-reads `budget.deadline.remaining()`; if `None`, the
  streamed response is dropped and the slot returns `gateway_timeout` — no response wait;
  otherwise the remaining duration bounds the per-chunk streamed-body wrapper race (the
  §3.3.3 wrapper), so upload time is included in the batch budget rather than added on top.
  (An earlier draft prescribed this second race unconditionally, contradicting the buffered
  single-race flow — corrected to Streamed-only here.)
- Existing gzip/deflate/br decompression is kept; the independent decoded-output cap is enforced
  incrementally for identity and EdgeZero-decoded output (§3.4.1), while the final
  Buffered cap remains separate. `Streamed` mode wraps the response body as `Body::Stream`.
- **Errors — `map_spin_send_err(err, deadline, cause)` classifies the WASI `ErrorCode`,
  mirroring Fastly's deadline-aware `classify` policy (§4.3) but without inventing
  provenance.** At the mapping instant it checks `deadline.is_expired()` first. If true,
  timeout precedence yields `gateway_timeout_caused(.., cause)` for **any** simultaneous
  SDK failure. If false, one of WASI's five provider timeout variants yields bare
  `gateway_timeout(..)` and therefore `BudgetSource::Unspecified`: DNS and
  connection-write timeouts cannot be configured through `RequestOptions`, and no host
  timeout that fires early proves which EdgeZero input selected it. The caller passes all
  three values and never stamps `budget.cause` onto a provider event solely because its
  variant contains `Timeout`. The `send` future (`wasip3::http::client::send` for all
  body kinds — buffered and streamed both go through the hand-built request, §4.4)
  fails with a `wasi:http` `ErrorCode`. **The match lists EVERY known variant explicitly and
  has NO `_` arm** — so a future SDK/WIT variant **breaks the build** and *forces* the
  implementer to classify it (fail-loud, the point of a security/behaviour-relevant
  classifier). This resolves the earlier waffle ("keep `_` only if reachable, otherwise
  drop"): with `-D warnings`, an `_` arm over an *exhaustive* enum is an
  `unreachable_patterns` error anyway, so the no-`_` exhaustive match is the only form that
  passes. The pinned `wasip3 = 0.6.0` generated enum is verified exhaustive and is not
  `#[non_exhaustive]`; dependency upgrades must update this match and its table in the same
  change. Mapping:
  - **Timeout variants — ALL FIVE** (verified against wasip3): `DnsTimeout`,
    `ConnectionTimeout`, `ConnectionReadTimeout`, `ConnectionWriteTimeout`,
    `HttpResponseTimeout` → **`gateway_timeout` (504)**. At/after the absolute deadline the
    result carries `budget.cause`; before it, the result carries
    `BudgetSource::Unspecified`. **None may fall through to the generic 502.** An exhaustive
    classifier unit test against the pinned SDK exercises every timeout before and after
    deadline expiry.
  - DNS resolution failure, connection refused, TLS/certificate establishment errors,
    destination-not-found/unavailable before a response head →
    **`bad_gateway_with_reason(.., Unreachable)` (502)**. Connection termination/read/write
    failure after connection progress uses **`Transport`**.
  - Provider-reported caller-controlled request size failures → **`bad_request` (400)**:
    `HttpRequestBodySize`, `HttpRequestUriTooLong`, `HttpRequestHeaderSectionSize`, and
    `HttpRequestHeaderSize`. These can be caused by limits exposed through the outbound API;
    reporting 500 would misclassify caller input as an EdgeZero invariant failure. These
    provider error codes do not prove an EdgeZero cap fired; its own upload counter returns
    typed 413 separately.
  - `HttpRequestDenied` → **`internal` (500)**: the destination is outside the component's
    `allowed_outbound_hosts`, a deployment-configuration gap in a request the handler built,
    not client input.
  - Adapter/core invariant failures → **`internal` (500)**:
    `HttpRequestLengthRequired` (the adapter owns framing),
    `HttpRequestMethodInvalid` / `HttpRequestUriInvalid` (core preflight must reject
    these), request-trailer size errors (EdgeZero emits no request trailers),
    and `ConfigurationError` (the adapter constructed the request options).
  - Upstream response framing/protocol variants →
    **`bad_gateway_with_reason(.., Protocol)` (502)**. Shared decoder/JSON failures use
    `Decode(Gzip)` / `Decode(Brotli)` / `Decode(Json)`; they do not enter this WASI
    classifier.
  - Host/runtime catch-all `InternalError` →
    **`bad_gateway_with_reason(.., Unspecified)` (502)**. WASI defines this as the fallback
    when no specific code fits; it is not evidence that an EdgeZero invariant failed. The
    locally generated default `InternalError` used by request/response
    completion writers is not reclassified through this arm: source/cap/deadline failures
    preserve and return their original typed `EdgeError` while the default only tells the
    host that completion was not clean.
  - **Future/unknown variant handling.** **Every variant in the pinned
    `wasi:http@0.3.0` `ErrorCode` is explicitly named** in one of four outcome buckets (504
    timeout / 502 upstream+transport+protocol+host catch-all / 400 caller-controlled /
    500 locally-invalid), so the match is
    exhaustive over the pinned enum with **NO `_`** — a future WIT variant then *breaks the
    build* and forces classification (the intended fail-loud behaviour). There is no `_`
    arm for the pinned exhaustive enum. If a future binding changes the enum to
    `#[non_exhaustive]`, that dependency upgrade must explicitly revise this contract rather
    than silently adding a wildcard. The pinned
    enum has ~30+ variants — `DNS-error`, `destination-{not-found,unavailable,IP-prohibited,
    IP-unroutable}`, `connection-{refused,terminated,timeout,read-timeout,write-timeout,
    limit-reached}`, the `TLS-*` errors, the `HTTP-request-*` / `HTTP-response-*` size/format
    errors, `HTTP-response-incomplete`, `HTTP-{upgrade-failed,protocol-error}`,
    `loop-detected`, `configuration-error`, `internal-error`, … Assignment rule: the five
    timeouts → 504; the explicitly named caller-controlled request variants → 400; the
    explicitly named adapter/core invariants → 500; **everything else
    upstream/transport/protocol** → 502. The **exhaustive classifier
    test enumerates every pinned variant** and asserts its bucket, so an added SDK variant
    that we forgot to map trips the test (via a `#[deny(unreachable_patterns)]`-style
    round-trip or an explicit variant list), not silently defaults.
  - The separate wasi-timer we race the exchange against (§4.4) also yields
    `gateway_timeout` on expiry. **request**-body over-cap → `payload_too_large` (413);
    **response**-body over-cap (decompressed) → `response_too_large` (distinct kind, 502, §3.4.1). Any
    completed exchange (incl. non-2xx) → `Ok`.
- Spin requires `allowed_outbound_hosts`; the adapter renders it from
  `[capabilities.outbound].hosts` per §3.5.4 when generating `spin.toml`.
- `capability()` per §3.5.2 reports the exact outbound-cell tuple (additional
  non-outbound capability variants are owned by their respective specifications):
  `outbound-http` = `Native`, `outbound-header-fidelity` = `BestEffort` (footnote 8),
  `outbound-complete-resource-accounting` = `Unsupported`,
  `outbound-deadlines` = `BestEffort` (footnote 8),
  `outbound-failure-diagnostics` = `Native` for available typed WASI causes and numeric fields,
  `outbound-flexible-phase-budget` = `BestEffort` (footnote 5: request-option setters may
  be unsupported and leave earlier host defaults), `outbound-batch-slot-isolation` = `Native`,
  `streamed-upload-deadlines` = `BestEffort` (footnote 8), and
  `lazy-streamed-response-passthrough` = `BestEffort` (footnote 7).
- **Response-out passthrough is lazy and coordinator-owned.** Spin returns the raw
  `SpinResponse`; one spawned coordinator owns the WASI response, body, and result writers through
  host handoff. It races pending source/write/result operations against the absolute response-write
  deadline, accounts accepted prefixes, and destroys the response on failure. Host teardown and
  end-client completion remain unproved, so the response-egress cells and this lazy-passthrough
  cell remain `BestEffort`. The hand-built **outbound streamed-upload** path above remains
  independently `BestEffort` per footnote 8.

## 5. Test plan

Tests are split by what they can actually prove. A core mock proves portable semantics; an
adapter seam proves conversion/classification; only a live runtime can prove host behavior.

### 5.1 Tier 1 — core contract, no platform runtime

Colocated `edgezero-core` tests use `MockOutboundClient`, scripted streams, and injected
monotonic instants. They must not claim platform cancellation or wire behavior.

Required coverage:

- Builder defaults and overrides, including buffered vs streamed mode, request and response
  caps, timeout, absolute deadline, all HTTP methods, and mutually exclusive body/json
  setters.
- Body constructors prove the non-overlapping error contract: `from_stream` preserves
  typed `bad_gateway`, `gateway_timeout`, and `response_too_large` chunks exactly;
  `from_external_stream` maps arbitrary source errors to `internal`; `stream` remains
  infallible; `Bytes` and the existing buffered input types convert to `Body::Once`.
- `OutboundRequest::from_request` preserves the supplied body and exact method, including
  DELETE and HEAD. Repeated normalization is idempotent and does not rewrite the method.
- URI preflight rejects unsupported schemes, missing authority, userinfo, fragments, and
  invalid method/URI combinations before any adapter work. WHATWG canonicalization covers
  dot segments, percent-encoded delimiters, numeric IPv4 aliases, IDNA, empty paths, and
  query characters in addition to DNS names, default/non-default ports, bracketed IPv6,
  and backend-target/Host/host-only/SNI/certificate values. App-visible and
  adapter-visible serializations are equal. Empty userinfo is rejected through both raw-string
  and typed-`Uri` constructors before WHATWG normalization can erase it.
- Request normalization strips standard hop-by-hop fields plus every field nominated by
  each visible `Connection` value, case-insensitively and across repeated field lines.
  Empty or invalid nomination tokens fail the whole request as 400; valid prefixes are not
  partially honored. Native-fidelity raw non-UTF-8 `Connection` is also a 400.
  Cloudflare's portable baseline is tested over the visible normalized strings. The fixed
  request and response strip sets include `Proxy-Connection`.
- Valid non-ASCII UTF-8 custom header values survive on Native-fidelity adapters;
  forbidden controls reject at construction, and invalid UTF-8 introduced through
  `headers_mut` is dropped except for the fail-closed `Connection` case.
- Response normalization performs the same hop-by-hop and nomination stripping before
  `Content-Encoding`/`Content-Length` interpretation. `Connection: content-encoding` and
  `Connection: content-length` cannot influence decode/cap logic. Every adapter classifies
  malformed visible nomination syntax as 502; Native adapters also classify malformed
  raw/non-UTF-8 `Connection` as 502. Cloudflare is tested only to its BestEffort raw-header
  fidelity contract. A non-UTF-8 `Content-Length` remains visible until strict framing parsing
  and is therefore a protocol 502 rather than a silently absent length.
- `OutboundResponse` construction and `into_parts` round-trip request method, status,
  normalized headers, body, and effective Content-Type provenance. The six-argument constructor
  requires the paired clock and explicit original evidence; the five-tuple never reconstructs
  provenance from normalized headers. Adapters apply bodyless handling for HEAD, every 1xx, 204,
  and 304 before content decoding or streaming. For 205, clean EOF completes normally while
  a positive `Content-Length` or non-empty body bytes abort the remaining native body;
  a visible empty stream item also aborts conservatively without a second read. Byte-read
  SDKs use their EOF result and do not attempt to reconstruct invisible frame boundaries.
  Spin's caller-result protocol never reports false clean completion. Output bodies are
  empty and framing metadata is normalized according to §3.4.1. `into_response` re-runs
  normalization idempotently rather than owning the first pass.
- `normalize_response_headers` returns `ResponseHeadNormalization` with independently asserted
  body disposition and pre-filter provenance. Cover missing, one textual value, valid non-ASCII
  UTF-8, identical/conflicting duplicates, a textual value plus invalid UTF-8, a lone invalid
  UTF-8 value, and `Connection: content-type` removal. Assert exact retained bytes, no trimming,
  no MIME validation, and no comma splitting: invalid MIME text, a known single comma-containing
  value, and a quoted comma can all remain `SingleTextUnchanged`. Dropping bad values never
  upgrades original multiplicity. No body polling or copying is needed for this metadata.
- Provenance ownership tests cover the accessor, five-tuple decomposition, and converted
  `Response` extension. Merely calling `headers_mut()`, an unrelated-field edit, Content-Type
  replacement, and restoring the original value all invalidate a formerly eligible result as
  `Ineligible(Modified)` without mutating private original evidence. Originally ineligible
  reasons and `Unknown` remain unchanged despite a now-valid normalized map. The final
  normalization cannot upgrade them. The converted extension is historical evidence only;
  later ordinary `http::Response` edits cannot be certified by it.
- Content decoding covers gzip, br, stacked/repeated encodings, mixed case, unknown
  encodings, and a repeated field set with one malformed raw value. Native-fidelity
  adapters preserve/pass through a malformed encoding set as specified; Cloudflare asserts
  only visible-value behavior.
- Completion tests cover two concatenated gzip members in one chunk and split across
  chunks, empty members, cumulative cap overflow in a later member, corrupt/truncated
  later members, and trailing garbage. Brotli trailing bytes/concatenated streams reject,
  including read-ahead bytes already held by the recovered buffered reader. For both
  codecs, a complete encoded payload followed by a typed source error preserves that
  error; a payload followed by a pending native EOF cannot report successful completion.
  Limiter, decoder, native-EOF, and framing errors release their source/native state before the
  terminal `Err` item becomes visible, without requiring a second poll or wrapper drop.
- Response resource tests cover exact-limit and first-byte/entry-over boundaries for raw
  encoded body bytes, decoded bytes, header bytes, and header count. They exercise repeated
  fields, checked-`u64` overflow/conversion, passthrough encodings, cleanup, deadline
  precedence, and exact `ResponseLimitReason` preservation. Before any body poll, a
  payload-bearing identity `Content-Length` is compared with both encoded and decoded caps;
  a compressed/passthrough-coded length is compared only with the encoded cap. Tests cover
  exact/over values, malformed/comma/conflicting lengths, no-poll rejection, and bodyless/205
  exclusions after nomination stripping. Brotli tests cover every
  standard WBITS encoding plus the large-window extension and its strict-decoder rejection,
  fragmented/empty prefixes,
  truncation, replay fidelity, and zero decoder-constructor calls when the window rejects.
- `OutboundRequest::into_parts` / `from_parts` round-trip every budget and response-resource
  setting without replacing configured values with defaults. Adapter conversion tests set
  all controls together and prove the post-dispatch response path receives each one; the
  Fastly batch test inspects the pending response policy after `OutboundRequest` is consumed.
- Rechunk tests cover disabled behavior, an oversized source chunk, bounded emitted items,
  lazy source pulls, error order, early drop, and deadline/fairness behavior. They explicitly
  retain the source-allocation term rather than claiming the wrapper caps RSS.
- The decoder error carrier restores the exact original `EdgeError` variant/status/kind.
  Raw decompressor failures become `bad_gateway` reason `Decode(Gzip)` or
  `Decode(Brotli)`; over-cap becomes `response_too_large`; no path stringifies a typed
  error.
- The deadline wrapper around **decoded output** covers: compressed input that stalls before
  first decoded output, stalls after output, stalls at terminal EOF/trailer validation, and
  yields an error concurrently with deadline expiry. It checks every yield and terminal
  result; deadline/cancellation wins the simultaneous terminal race.
- Pre-append accounting rejects a chunk that would exceed either request or decompressed
  response limits without first allocating/appending it. Exact-limit success and
  `u64`/platform-size conversion boundaries are covered.
- `dispatch_budget` covers timeout-only, deadline-only, both orders, equal bounds,
  already-expired deadline, synthetic default, overflow clamp, and one shared `now` for
  `send_all_until`. `BudgetSource` asserts only selected-input provenance, never timer phase
  or retry/abandonment semantics.
- Every timeout path carries `budget.cause`; bare inner/caller deadlines use
  `Unspecified`. JSON does not serialize the cause.
- Every `BadGateway` path carries the narrowest available `BadGatewayReason`; the bare
  constructor uses `Unspecified` only when no producer-specific origin is known.
  `ResponseTooLarge` also maps to 502 but carries `ResponseLimitReason`, not
  `BadGatewayReason`. Tests cover every reason and prove the JSON wire shape does not expose
  `reason` for either variant.
- `HttpClient::start_batch_until` delegates the complete input and observation cutoff to its injected client.
  `HttpClient::send_all_until` collects that same driver into index-aligned `Option` slots,
  including empty input, mixed success/error results, and slots unresolved at the observation cutoff. Tests assert
  `Completed` for complete and empty batches, `Cutoff` for explicit observation-cutoff termination, and
  `OutboundBatchFailure` carrying batch-level `Internal` plus previously collected slots for an
  explicit driver failure, premature EOF, or duplicate/out-of-range index. Successful-result
  `None` occurs only with `Cutoff`; failure-result `None` marks a slot not collected before the
  separate typed failure. These core/mock tests establish handle delegation and collection only;
  adapter batch behavior is required separately by the Tier 2 batch row.
- Shared preflight tests pin the GET/HEAD streamed-body diagnostic. Tier 2 verifies each
  adapter invokes that validator before its batch-only streamed-body rejection.
- Buffered and streamed response drains enforce caps and deadlines, recheck after EOF, and
  preserve typed 502/504/response-too-large outcomes.
- Manifest parsing rejects unknown/duplicate capability names, required/optional overlap,
  misplaced nested `capabilities` tables at every array/table depth, and every mixed-case
  spelling of the reserved key outside the exact lowercase top-level location. Runtime TOML
  and baked JSON run the same reserved-key policy before typed deserialization, then the same
  validation/finalization path. Invalid host grammar and non-canonicalizable ports/authorities
  also fail. Canonical rendering preserves the scheme of every atomic wildcard:
  the absent https-only default renders exactly `https://*:*`, while explicit bare `*`
  renders separate http and https entries. Baked JSON runs the same validate/finalize
  pipeline and distinguishes Absent from Malformed.

### 5.2 Tier 2 — adapter contracts, no external network

Each adapter crate tests its shipped conversion and classification seams.

| Surface | Required assertions |
| --- | --- |
| Capability metadata | All four adapters return the exact **outbound** matrix cells in §3.5.2, including completion order, cancellation, slot isolation, cache bypass, authority override, complete resource accounting = Unsupported everywhere, failure diagnostics = Native on Fastly/Spin and BestEffort on Axum/Cloudflare, Fastly outbound HTTP = BestEffort, Cloudflare header fidelity = BestEffort, and Spin deadline/upload/flexible-phase-budget = BestEffort. Tests do not assert a fixed global enum count; non-outbound cells belong to their own specs. A fixture adapter that relies on the trait default returns Unsupported. Because each adapter crate matches core's non-exhaustive `Capability` enum across a crate boundary, normal adapter compilation requires a wildcard; review asserts that its result is `_ => Unsupported`. A hypothetical future variant is a structural fail-closed invariant, not a value current Rust code can safely construct at runtime. |
| Request conversion | Method/body/headers/full canonical URI survive conversion; normalized hop-by-hop fields cannot reappear; EdgeZero-owned buffered and streamed request caps map to typed 413 with upload origin. Buffered overflow rejects before dispatch. Dot-segment/percent/numeric-host/IDNA cases use the exact core serialization rather than adapter reconstruction. Typed `EdgeError` request chunks retain their original category and origin through adapter conversion; in-tree paths never route them through `from_external_stream`. |
| Deadline anchoring and clock propagation | Every standard adapter installs its outbound client with the exact `App::monotonic_clock()` clone used by ingress; every low-level response constructor requires its caller to supply that clock explicitly. Every adapter captures one stored-clock snapshot as the first operation in `send`/`start_batch_until`, before normalization, preflight, or builder work. An injected clock advances during preparation and proves that elapsed time consumes the valid request's original budget; no path re-anchors or bypasses the client clock. Preflight slot elapsed, provider-error precedence, post-ready expiry, deferred upload/response streams, returned `OutboundResponse` bounded-until collection, and response-egress coordinator checks use that same handle. A backwards clock cannot enlarge `budget.duration`; a backwards terminal sample produces zero elapsed plus an internal invariant outcome. Invalid-request precedence remains the shared validator's result because validation still runs before budget selection. |
| `start_batch_until` / `send_all_until` on every adapter | Run the production batch orchestration with injected transport/clock seams for Axum, Cloudflare, Fastly, and Spin. Empty input returns empty without dispatch; mixed valid/invalid slots retain exact input indices; preflight failures dispatch no work for that slot and never poll rejected source streams; GET/HEAD body errors precede batch-only errors; transport errors, cap failures, timeouts, and non-2xx responses preserve sibling outcomes without cancelling siblings. Assert every emitted slot carries its own elapsed time from the one method-entry snapshot through that slot's terminal point; advance the injected clock during preflight to prove that time is included. A same-tick terminal result may legitimately report zero. A slow sibling's later completion must not overwrite an earlier slot's elapsed value. Valid one-slot buffered batches match single-send outcome semantics while elapsed is asserted independently. Script reverse completion order on concurrent adapters; assert every eligible exchange is polled before a stalled sibling finishes. Assert cancellation retains already emitted items, reports unresolved indices, and does not consume a ready item when a `next()` future is dropped. Fastly tests dispatch-before-selection, selected-handle identity reassociation, all three reassociation failure diagnostics, exact error-to-driver-event propagation with previously collected slots, bounded groups, and immediate elapsed sampling after each preflight/dispatch/selected-body terminal result while retaining its documented BestEffort timing caveats. Backwards injected time produces zero plus an internal outcome, distinguishable from legitimate zero by outcome. |
| Streamed fan-out usage | On Axum/Cloudflare/Spin, join per-request tasks containing both `send` and body consumption. Script a fast response whose body can finish before its deadline while a sibling's headers remain pending beyond it. Assert the fast body is consumed and succeeds before those sibling headers arrive. Joining only sends and delaying all body consumption must fail this regression. Fastly is excluded from this non-portable usage pattern. |
| Response conversion | Every adapter enforces adapter-visible upstream header limits before normalization, including fields normalization later strips, accounts the synthetic proxy marker after normalization, then applies body/decode caps, calls the shared four-state content-encoding classifier, passes the originating method and retained clock into `OutboundResponse`, and settles native body handles for framing-bodyless and 205 responses; repeated `Set-Cookie` survives. HEAD/304 malformed, conflicting, comma-list, and `u64`-overflow `Content-Length` fail as protocol 502 before body polling while valid representation lengths are retained; 1xx/204 remove the field. Effective identity includes absent or exactly one bare `identity`, and its decoded over-cap `Content-Length` rejects before body polling. Encoded, decoded, header-byte/count, and Brotli-window failures preserve typed reasons and cleanup. |
| Original Content-Type provenance | Drive actual response-conversion paths for buffered and streamed payloads plus HEAD/204/205/304. Axum/Fastly/Spin carry original normalization evidence through all constructor branches. Cover missing, textual, non-ASCII UTF-8, identical/conflicting duplicates, textual plus non-UTF-8, lone non-UTF-8, invalid MIME text, a known single comma-containing value, quoted commas, and connection-nominated removal; assert exact retained bytes and original reasons despite lossy filtering. An Axum local raw-TCP response with one textual and one non-UTF-8 Content-Type must retain `MultipleValues` even when the filtered map has one value. Cloudflare always supplies `Unknown`, even for absent/single/merged values, because its Fetch iterator cannot recover original bytes or field boundaries. Mutable header access never upgrades evidence. These tests establish conversion behavior, not MIME validity, debug safety, or a new capability. |
| 205 settlement | Test declared-body immediate abort, one in-budget clean EOF, observed non-empty bytes, read failure, and deadline precedence. Where the SDK exposes empty items, one empty item aborts without another read; on Fastly a non-empty read buffer returning zero is EOF. Cloudflare additionally tests null-body host suppression with absent/zero and positive visible lengths without claiming hidden-byte visibility. Assert native-handle cleanup and Spin completion signalling using observable results, never synthetic wire-frame visibility. |
| Header fidelity | Axum/Fastly/Spin preserve repeated outbound request field lines and exercise raw malformed response nomination/encoding lines. Cloudflare tests request list semantics and the visible response-string baseline without asserting unavailable octets/line boundaries. Cloudflare encoded passthrough uses `EncodeBody::Manual`; its streamed downstream `Content-Length` is asserted only to the documented BestEffort scope. |
| Decoder integration | Each adapter uses the shared decoder/carrier/deadline pipeline; gzip/deflate/br stalls before output, midstream, and after codec completion but before native EOF produce attributed 504 rather than hanging or degrading to 502/500. Exercise both Buffered and Streamed modes, multi-member gzip/cumulative caps, trailing data, and late typed source/completion errors. No guard disarm or Spin caller-result success occurs solely because a decoder reached its end marker. |
| Response-egress fallback | Every adapter uses the same live attempt for a bounded precommit fallback, preserves the original cause and fallback metadata, and never replaces a response after commit. |
| Axum response-out scheduling | A connection-local `LocalSet` drives the private non-`Send` Hyper body without a blocking bridge. Raw-socket tests prove lazy frames, a zero-read client's independent deadline close, disconnect/drop handling, and deterministic collateral HTTP/1 pipeline attribution. |
| Lazy response-out | Every adapter's local pump emits the first chunk before source EOF. Axum and Cloudflare have target-appropriate proof and report Native. Fastly and Spin remain BestEffort pending the production-runtime evidence in footnotes 6/7. |
| Axum timeout | Fake-time/transport seams prove the remaining budget is armed once and timeout errors preserve provenance. |
| Cloudflare raw fetch | The constructed Request has `RequestRedirect::Manual`; separately, the actual final fetch initializer contains `encodeResponseBody: "manual"` and the guard's abort signal together without resetting redirect. Property-set exception or false returns `internal` without dispatch. The helper uses the checked response conversion and absolute-deadline precedence from §4.2. Native tests assert the exact canonical string supplied to the Web request; they do not call it the final wire URL. WASM compilation verifies the worker 0.8.5 re-exported bindings; SDK tests inspect both boundaries. Effective origin-observed WHATWG target/Host behavior is a future Tier 3 promotion gate. |
| Cloudflare cancellation | The production guard's injected abort operation fires on timeout, buffered cap overflow (early length rejection and incremental decoded overflow), normalization/decode/read failure, early 205 disposition, send-future cancellation, streamed decode/read failure, and early consumer drop. Explicit abort plus drop fires once; normal completed bodies disarm; a streamed response transfers guard ownership. Preserve 502/504/response-too-large/empty-205 outcomes and absolute-deadline precedence. A bare dropped Rust future is insufficient. |
| Streamed request deadline boundary | Axum and Cloudflare check expiry before every pull and after every ready source result. Fake-time streams cover a chunk, EOF, and source error becoming ready exactly at expiry, plus always-ready empty chunks. Cloudflare's clock fixture remains frozen until the injected host-event yield completes: assert the ready-item quota is finite/nonzero and no greater than 64, survives polls/stream yields, counts empty items, and permits no next item before the quota-triggered host yield. Ready-only terminal success/error/cap paths also yield before their expiry decision. Assert attributed 504 without reanchoring the deadline. |
| Cloudflare decoder fairness | With the same frozen clock, test ready-empty raw input that never produces decoded output, continuously ready decoded output, and native-EOF validation after codec completion. Both input and output quotas force host-event progress; terminal EOF/error and adapter-owned cap decisions at expiry yield attributed 504. Generic streamed-consumer caps after a within-budget yield retain §3.4.1's narrower ownership rule. Dropping during a host yield cleans up the owned subrequest guard. An independently advancing fake clock alone cannot establish these invariants. |
| Timeout provenance | Each adapter's actual timed-out result covers timeout-wins, deadline-wins, and synthetic-default input selection in single send, buffered fan-out, and streamed error chunks; no adapter emits a bare un-attributed timeout **for an EdgeZero-owned budget timer**. Spin separately proves that an early WASI provider timeout is 504 with `BudgetSource::Unspecified`, while an error observed at/after absolute expiry is attributed to the selected budget. Fastly proves configured connection/response phase timers retain the selected cause, an early unconfigured DNS timeout is `Unspecified`, and absolute expiry wins every simultaneous result. |
| Fastly stages | Backend identity/canonical host/TLS/SNI inputs, true ceil-to-millisecond phase rounding, cold registration, dispatch-all-before-selection, selected-handle identity reassociation, bounded selection groups, and streamed-upload cooperative checks match §4.3. Heterogeneous-host/budget tests prove distinct backend identities; a scripted cold-registration test proves an over-slack later cache miss is rejected before another registration. Target-neutral tests prove selection metadata follows provider-returned handle identity, and the Fastly contract gate proves streamed-slot preflight failures do not poison eligible siblings. The feature-gated overhead seam proves the final arming guard. `SendFailure` distinguishes budgeted phase timeout from unconfigured provider timeout; both map to 504, with the exact provenance boundary above. Pre-response DNS/connect/TLS establishment -> 502 reason `Unreachable`, later transport -> 502 reason `Transport`, upstream protocol -> 502 reason `Protocol`, unknown/registration rejection -> 502 reason `Unspecified`, local invariants -> 500, and the separately named Fastly platform-internal class -> 500. SDK-gated in-crate tests construct every known `SendErrorCause` and assert both `cause_to_failure` and composed status/kind/reason, including before/at/after deadline provenance; the Fastly WASM `--lib` gate executes them. Only hypothetical future variants remain compile/review coverage. |
| Fastly upload finalization | Empty-source EOF and multi-chunk success call `finish()` exactly once before response wait. Source/cap failure and pre-finish expiry drop both handles without finishing; a typed source error is preserved. Write/flush/finish errors within budget are 502; success or failure returning at expiry is attributed 504. A finish failure or post-finish expiry never waits on `PendingRequest`, and dropping the send future settles its owned handles without successful finalization. Tests use the production upload driver with a scripted writer/pending-handle seam; they do not claim a finite host-write bound. |
| Spin request protocol | Exercise every `run_exchange` transition and ownership boundary: after full upload, `send` continues to be polled but a ready result is retained until `request_done` settles, and a retained response is converted only after it succeeds; a `request_done` error describing the request body, or following a stored response, wins over that stored result and is mapped, while any other `request_done` error defers to the stored or later send error, mapped as the `Send` failure; reader-gone retains but never polls `request_done` until `send` resolves, then drops it before response conversion; send-first drops all request handles; clean EOF/reader-gone writes `Ok(None)` trailers; source/cap/deadline failure leaves the default `Err`. Biased simultaneous readiness makes an already-ready pump failure beat `send`, while send ready before a later source failure remains authoritative. An always-ready empty-chunk source yields between chunks so send/timer polling cannot starve, and no request-side handle enters a streamed response wrapper. The injected RequestOptions suite covers accepted settings, advisory NotSupported for every setter, advisory Immutable/Other for Connect, and typed Immutable/Other errors for FirstByte/BetweenBytes. The local async Spin service additionally proves pending aggregate timer wakeup, expired-entry zero polling and guest-owner release after each connect outcome; the synchronous SDK command runner does not supply that timer evidence. The SDK-resource suite separately invokes each real setter and records the pinned host's actual result. |
| Spin response protocol | `consume_body` receives the caller-result reader; stream/trailer handles retain the writer; clean EOF/trailers writes `Ok`; body/decode/deadline failure writes or defaults to `Err`; no handle is dropped before its terminal branch. Ready-empty raw input and continuously ready decoded output hit finite input/output quotas, return `Pending`, poll the outer timer/siblings, and retain counters across calls. |
| Spin error classifier | Enumerate every pinned `ErrorCode` with no wildcard. The phase predicate `describes_request_body` is exempt: it names the three request-body codes with `matches!`, and every other `request_done` code defers to the send error as the Spin request protocol row describes. At/after absolute expiry every simultaneous SDK result -> attributed 504. Before expiry, the five provider timeout variants -> 504 with `BudgetSource::Unspecified`; caller-controlled request body/URI/header-size variants -> 400; host denial and demonstrated length/method/URI/trailer/config invariants -> 500; pre-response DNS/connect/TLS establishment -> 502 reason `Unreachable`; later connection/read/write failure -> 502 reason `Transport`; upstream response framing/protocol -> 502 reason `Protocol`; host `InternalError`/forced future fallback -> 502 reason `Unspecified`. Shared decode failures separately assert the exact coding reason. Test the three actual `ErrorCode` sites: `client::send`, `request_done`, and the response trailers/completion future. Test component-stream termination and caller-result `FutureWriteError` through their distinct policies; synthetic setter outcomes stay in the injected suite because the real host controls them. |
| Spin timer | Timer selection returns guest-visible 504 and drops owned guest handles. Tests do **not** claim bounded host teardown; that remains Tier 3 characterization and an upgrade criterion. |
| Simultaneous terminal race | For decoder, transport, and Spin exchange seams, a result becoming ready at the absolute deadline yields attributed 504 whether the competing result is success or error. |
| CLI runtime gates | Table-drive every constructible ladder state: required Native/BoundedCooperative succeeds; required BestEffort/Unsupported fails; optional degradation warns and proceeds. Cover missing-registry empty, optional-only, and required manifests; `ManifestContract::None` proceeds while Malformed fails closed. Normal CLI compilation matches core's non-exhaustive `CapabilitySupport` and `ManifestContract` across the crate boundary and therefore requires wildcard arms; review asserts that required-support and contract wildcards return errors, while the optional-support wildcard warns. Hypothetical future variants are not fabricated with unsafe runtime construction. Build/serve/deploy/`deploy --staging` gate before shell dispatch through both `execute_runtime` and `execute_capture_runtime`, and demo gates before startup. Auth/version/healthcheck/rollback remain on the existing exempt dispatcher and never construct `ResolvedRuntime`. Both outbound-scoped dispatchers derive adapter/action from the owned runtime, so no caller-supplied identity can diverge between gate and side effect. Provision/config commands are outside this spec and are not asserted. |
| Runtime resolver | Nested and descendant apps, competing targets, explicit relative/absolute `EDGEZERO_MANIFEST`, missing/malformed input, genuine manifestless targets, and containment/symlink failures resolve one adapter/action/target/contract unit for build/serve/deploy/`deploy --staging` only. Both outbound-scoped dispatchers gate that contract exactly once and execute that target without cwd/env mutation or rediscovery; shell overrides remain rooted at the selected manifest. Registry dispatch receives only typed `AdapterExecutionTarget`, never synthetic path args; conflicting cwd fixtures prove every in-tree `execute_target` honors the pinned app root/platform manifest/component and the default implementation fails closed. Fixture adapters prove the canonical adapter and action captured by the resolver are exactly those observed by capability lookup and final dispatch. Operational actions reject this resolver and retain their existing path. |
| Spin host drift | Build/serve/deploy resolve explicit/single/ambiguous component selection and compare only the selected component's canonicalized set before shell dispatch. Equivalent spelling/order passes; actual drift reports the manifest, component, and expected canonical list without writing files. Rendering `None`/`https://*:*` must not produce bare `*` or any `http` atomic; explicit input `*` produces the two scheme-specific entries. |

### 5.3 Tier 3 — live host behavior

- **Axum:** a loopback origin verifies real methods/bodies/headers, gzip/deflate/br decode stacks,
  bodyless responses, non-2xx pass-through, response stalls, upload stalls, cap errors,
  timeout provenance, and deterministic request/body/source future drop. HTTP/1 closure and
  HTTP/2 stream reset are tested separately; pooled-connection teardown and bounded origin
  observation are not portable promises. Deployed HTTP/2, and HTTP/3 when enabled, is
  optional characterization only.
- **Cloudflare future promotion fixture:** a pinned workerd-compatible harness executes real Worker SDK response
  conversion, including the Workers-only `Headers.getAll("set-cookie")` boundary and
  repeated `Set-Cookie`, then verifies AbortController cancellation
  from the origin's point of view on timer expiry, buffered over-cap/decode failure,
  send-future cancellation, and early streamed-body drop, plus lazy streamed-response
  delivery. Use origins that keep sending or stall after the triggering result so the
  test distinguishes cancellation from normal EOF. In both Buffered and Streamed modes,
  gzip/deflate/br decode exactly once and respect decompressed caps; unknown, parameterized,
  stacked, and repeated visible encodings preserve the original wire bytes and visible
  encoding/length metadata through the portable policy. Pin the harness version and
  compatibility settings, including the production template's exact compatibility date/flags
  and support for the final-fetch raw-response option; commit the standalone fixture's own
  Cargo lock and assert Worker 0.8.5 from that graph before building;
  verify encoded downstream passthrough separately from upstream raw-byte receipt. A
  runtime that ignores the raw-response option fails this acceptance gate. Passing this
  deployed fixture is required evidence before Cloudflare's deadline/cancellation cells can
  be promoted to `Native`; the fixture is not present evidence in this PR. Raw
  malformed-header fidelity is not asserted because workerd does not expose it.
  Exercise the selected production yield primitive with a frozen-clock injection matching
  deployed semantics for ready-only upload/raw/decode loops. Observe another host event and
  clock advancement before the next quota of items, then verify terminal timeout
  precedence. Run one deployed timing probe with the pinned compatibility settings. A
  zero-duration `worker::Delay` is accepted only if that probe proves the property; local
  workerd's freely advancing clock alone is not evidence.
- **Spin:** a pinned `spin up` harness and external origin record whether stalled upload
  and response work is eventually cancelled and whether any component work remains.
  Current capability values stay BestEffort regardless of a single passing run. Promotion
  to Native requires a documented finite bound, repeatable host-observed tests, and the
  corresponding matrix/spec update.
- **Fastly:** a protected manually dispatched job exercises one disposable service with
  dynamic backends enabled and one with them disabled. It proves arbitrary canonical
  destinations on the enabled service and the exact typed 502/no-origin-contact behavior on
  the disabled service, plus records timeout/upload/streaming observations. Phase 6 owns a
  standalone, independently locked probe crate because app-demo does not migrate until
  Phase 7. The protected workflow builds its fixed package before exposing secrets, and the
  driver can deploy only that package. The result
  characterizes the `BestEffort` cell; it cannot make the static capability gate aware of
  selected-service entitlement.

### 5.4 Required test-case index

The Tier 1 bullets, Tier 2 table, and Tier 3 runtime list above are the required test-case
matrix referenced throughout §§3–4. A reference to “the §5.4 row” means the matching
surface in those lists; implementation plans may split one surface into multiple focused
tests, but may not weaken its tier or substitute a mock for a host-observed claim.

### 5.5 Executable test seams and CI impact

Integration tests that need deterministic adapter states use a narrowly feature-gated
`test-utils` seam rather than `#[cfg(test)]`: external `tests/*.rs` crates do not see
the library's `cfg(test)` items. Seams inject clocks, transport results, or documented
adapter-stage delays; they do not duplicate the behavior being tested or expose platform
SDK types to core Tier 1 tests.

**Feature and target contract.** Each of the four adapter `Cargo.toml` files declares
`test-utils = []`. It exposes only the injection accessors and SDK-independent production
drivers needed by these tests; it does not enable `axum`, `cloudflare`, `fastly`, `spin`,
or `cli`, and does not change existing default features. Production adapters call those
same drivers with real clock/transport/handle operations. Tests inject below the behavior
under test; copied algorithms and a core mock client are not adapter contract coverage.
Platform SDK bindings remain behind their existing feature/target gates. Public test-only
callbacks retained by a `Send + Sync` client must preserve those bounds.

Add Axum's `tests/contract.rs`. In the existing Cloudflare, Fastly, and Spin contract files,
move the whole-file platform/WASM gate onto the SDK-test module and add a native
`test-utils` module. Otherwise the commands below can succeed while running zero tests.
Gate injection-dependent tests on `test-utils`; each native contract target must execute
the shared `send_all_until` cases and its applicable adapter-driver rows in §5.2. SDK-dependent
conversion tests run with a supported host harness, not by calling WASM imports on a native
host. Cloudflare's ordinary browser WASM runner is limited to portable Web APIs and bridge
construction because Worker 0.8.5's uncaught `Headers.getAll()` binding is Workers-only;
its real response conversion runs under workerd. Compile checks alone do not substitute for
test execution.

**Explicit execution gates**, added to `.github/workflows/test.yml` when each adapter is
implemented (after the existing locked dependency fetch):

```sh
scripts/run_test_nonzero.sh batch_preflight_precedence_and_indices cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features axum,test-utils --test contract
scripts/run_test_nonzero.sh batch_preflight_precedence_and_indices cargo test --offline --locked -p edgezero-adapter-cloudflare --no-default-features --features test-utils --test contract
scripts/run_test_nonzero.sh batch_preflight_rejects_streamed_slots_without_poisoning_siblings cargo test --offline --locked -p edgezero-adapter-fastly --no-default-features --features test-utils --test contract
scripts/run_test_nonzero.sh batch_preflight_precedence_and_indices cargo test --offline --locked -p edgezero-adapter-spin --no-default-features --features test-utils --test contract
```

These execute the no-network native seams; Axum's command explicitly enables its native
runtime. `scripts/run_test_nonzero.sh [--ignored] <sentinel> <command...>` lists the selected
suite first, requires the exact sentinel and at least one listed test, then runs the same
selection; every native/WASM/SDK-resource/CLI suite in CI uses it. Workerd/deployed probes
instead require exact probe IDs plus a positive summary count in their own driver. These
gates become runnable as the features and test modules land, not in the design/Phase 1a
change set. Extend the existing WASM contract matrix's feature argument to
`--features "${{ matrix.adapter }},test-utils"`. Retain the Cloudflare and Fastly target
and runner settings. **Spin's bare `wasmtime run` is not an SDK-resource execution gate.**
The validated runner is
[Wasmtime 48.0.2](https://github.com/bytecodealliance/wasmtime/releases/tag/v48.0.2) with
`-W component-model-async=y -S http=y -S p3=y`; CI reads that exact version from
`.tool-versions`. Spin SDK 7's stable WASI HTTP 0.3 imports do not link against the former
Wasmtime 44/45 runner line. The compatibility gate must execute the real contract and
SDK-resource suites, including `Fields` and `RequestOptions` construction/setters. A compile
check, native fake-resource tests, or zero-test success is not a substitute. Any runner-pin or
flag change must rerun both suites; this gate remains separate from Tier 3's
origin-cancellation characterization.
GitHub delivers `workflow_dispatch` only when the workflow file exists on the default
branch ([GitHub workflow syntax](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#onworkflow_dispatch)). Before adapter implementation starts, a standalone infrastructure bootstrap PR must
therefore land inert protected dispatchers for both Cloudflare and Fastly. They publish no
runtime/API/capability change, have no automatic secret-bearing trigger, and only check out a
maintainer-reviewed exact input SHA proven reachable from the fixed repository-owned
`refs/heads/outbound-probe-reviewed` ref before running that tree's probe driver. This bootstrap
is the sole permitted intermediate merge in the otherwise branch-only implementation series.
The reviewed ref is protected against force pushes and deletion; evidence commits advance it
only by fast-forward, and the protected run/job name displays the exact input SHA for the
environment reviewer.
Each provider dispatcher uses a fixed concurrency group with cancellation disabled. Fastly's
driver records and restores both services' prior active versions, removes only versions that
its own run created, and deletes only its own origin-observation namespace.

Cloudflare's deployed probe uses that default-branch `workflow_dispatch` workflow bound to a protected
`outbound-cloudflare-probe` environment, never `pull_request_target`. It verifies an exact
input commit SHA before exposing disposable-account secrets
`CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID`, `CLOUDFLARE_WORKERS_SUBDOMAIN`,
`OUTBOUND_PROBE_ORIGIN_URL`, and `OUTBOUND_PROBE_ORIGIN_TOKEN`. The driver creates a unique
Worker and origin-observation namespace per run, requires named probe IDs and a positive
count, and deletes both in `finally`; assertion and cleanup failures fail the job. The
observable origin exposes authenticated arm, case, observation, and delete endpoints for
raw bytes, stalls, EOF, and disconnect facts. Untrusted forks run workerd only; after review,
a maintainer reproduces the exact tree on `refs/heads/outbound-probe-reviewed` and dispatches the protected
job for that SHA. Phase 4 specifies the concrete commands and origin protocol.

Fastly WASM gates assert repository-pinned Viceroy 0.21.0 and run from the adapter crate so
its committed runner, including the demo `fastly.toml`, is used without an environment
override. Its default-branch deployed entitlement dispatcher follows the same exact-SHA,
protected-environment, disposable-resource, positive-probe, and cleanup rules in Phase 6.
It validates and builds Phase 6's independently locked fixture without secrets, then the
secret-bearing driver deploys only the fixed prebuilt package path. Keep ordinary production
feature/target checks and the Fastly WASM `--lib` gate. SDK
conversion checks and native fake-transport tests do not establish host cancellation;
the Tier 3 jobs still provide that evidence.

`#[non_exhaustive]` future variants are a special case: stable Rust cannot safely construct
a variant that does not exist in the pinned enum. Tests therefore exercise every known
state; normal cross-crate compilation forces the production wildcard arms, and review pins
their fail-closed result (`Unsupported` or an error). They must not use `unsafe` discriminant
fabrication or add test-only public enum variants, which would alter serialization and the
macro crate's textually included manifest definitions. The pinned Spin/WASI `ErrorCode` is
an exhaustive enum and is therefore the opposite case: its classifier has no wildcard, so
an SDK variant addition fails compilation and must be assigned explicitly. When a real variant is added, it
becomes a normal table-driven case in the same change.

Required gates for implementation changes:

1. Repository `CLAUDE.md` format, test, clippy, feature-combination, and Spin WASM checks.
2. Per-adapter WASM target checks and no-network contract tests.
3. Generated-project build and the excluded `examples/app-demo` build.
4. Published-doc link/navigation verification.
5. Cloudflare host-observed cancellation is a promotion gate for its current `BestEffort`
   deadline cells; it is not present evidence for a `Native` claim.
6. Fastly enabled/disabled dynamic-backend characterization for actual adapter behavior;
   the static cell remains BestEffort.
7. Spin host-observed characterization job when available; failure preserves BestEffort
   and blocks only a proposed promotion to Native.

Version-specific behavior is a manifest contract, not merely a property of whichever lockfile
was inspected. The implementation phases pin `async-compression = "=0.4.55"`,
`compression-codecs = "=0.4.50"`, `compression-core = "=0.4.34"`,
`flate2 = "=1.2.0"`, `miniz_oxide = "=0.9.1"`, `adler2 = "=2.0.1"`,
`crc32fast = "=1.5.6"`, and `simd-adler32 = "=0.3.10"` for the shared
gzip/deflate decoder graph. The fixed flate decoder charge and checksum/source contract are
recorded in `docs/audits/2026-09-29-flate-decoder-memory-accounting.md` and enforced by the
separate flate dependency audit.
`reqwest = "=0.13.4"`, `worker = "=0.8.5"`, `spin-sdk = "=8.0.0"`, `fastly = "=0.13.1"`,
`fastly-shared = "=0.13.1"`, `fastly-sys = "=0.13.1"`, and
`log-fastly = "=0.13.1"` in the workspace manifests that own those dependencies, refresh
both the root and excluded app-demo lockfiles, and assert both resolved graphs. Spin uses the
SDK's `wasip3` re-export rather than a second direct dependency. Registry SDK 8.0.0
includes the upstream eager-progress repair, selecting `wasip3 0.10.0+wasi-0.3.2` and the
corrected `wit-bindgen 0.63.0` executor. See the
[SDK dependency audit](../../audits/2026-10-27-spin-sdk-eager-progress.md) and
[upstream change](https://github.com/spinframework/spin-rust-sdk/pull/169).
Use `spawn_local` without a compatibility alias or another executor. Adapter manifests inherit the corresponding workspace dependency
rather than declaring a broader compatible range. Viceroy is pinned to 0.21.0 because older
repository/local releases reject imports emitted by Fastly SDK 0.13.1 before tests execute. An
SDK enum/table or raw bridge may not be published from a graph that can silently select a later
compatible release.

The spec and Phase 1a plan themselves are documentation changes, so review-time
verification is Markdown structure, internal-link/anchor consistency, scoped terminology,
and `git diff --check`; Rust builds are required when an implementation plan is executed.

## 6. Migration impact

No compatibility shims are introduced for the outbound API rename.

| Before | After |
| --- | --- |
| `crates/edgezero-core/src/proxy.rs` | `crates/edgezero-core/src/outbound.rs` |
| `ProxyClient` | `OutboundHttpClient` |
| `ProxyHandle` | `HttpClient` |
| `ProxyRequest` | `OutboundRequest` |
| `ProxyResponse` | `OutboundResponse` |
| `ProxyService<C>` | removed; use `HttpClient` |
| `RequestContext::proxy_handle()` | `RequestContext::http_client()` |
| adapter `*ProxyClient` | adapter `*OutboundClient` |

Current response APIs are a hard cut, including migrations from intermediate PR revisions:

| Retired outbound API                                                           | Required replacement                                                                                                                    |
| ------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------- |
| four- or five-argument `OutboundResponse::new`                                 | six-argument `new(method, status, headers, body, clock, content_type_provenance)` requiring the application clock and original evidence |
| four-element `OutboundResponse::into_parts()`                                  | five-tuple `(method, status, headers, body, provenance)` with effective `ContentTypeProvenance`                                         |
| `normalize_response_headers(..) -> Result<ResponseBodyDisposition, EdgeError>` | `Result<ResponseHeadNormalization, EdgeError>`; use `.body_disposition` and retain original `.content_type_provenance`                  |

Outbound-facing changes:

- `OutboundRequest` and `OutboundResponse` continue to use the unified core `Body`
  type. Buffered responses remain the default; `stream_response()` opts into a streamed
  response. `OutboundRequest::from_request` preserves the source method, normalized
  headers, and supplied body without requiring any inbound extractor or body-state
  redesign.
- `OutboundResponse` carries the originating request method through construction and
  `into_parts` so HEAD and other bodyless-response rules remain enforceable at the final
  conversion boundary. Construction now requires six arguments, including the paired clock
  and explicit `content_type_provenance`; decomposition returns five elements, ending in
  effective provenance. `normalize_response_headers` returns `ResponseHeadNormalization`,
  not just `ResponseBodyDisposition`. No compatibility signatures remain. Conversion carries
  the enum as a historical outbound-boundary response extension, not a guarantee about later
  ordinary `http::Response` edits.
- `ProxyHandle::client()`, outbound request/response `body_mut()`, and outbound
  `extensions()` / `extensions_mut()` are removed. `HttpClient` exposes only
  `send` / `send_all_until`; the new request and response values are builder-style and do
  not carry `Extensions`.
- `PROXY_HEADER` and the observable `x-edgezero-proxy: <adapter>` response header are
  preserved. The constant moves to `outbound.rs` without changing its value.
- `Body::Stream` changes its chunk error from `anyhow::Error` to `EdgeError` so
  deadline, gateway, and over-cap outcomes survive decoder and adapter boundaries.
  `Body::from_stream` now accepts only streams already returning `EdgeError`;
  callers with arbitrary external errors use `Body::from_external_stream`, which
  deliberately maps them to `internal`. `Body::into_stream` returns the exact typed
  stream. These signatures are public breaking changes. Every existing
  `Body::from_stream`, `Body::into_stream`, and direct `Body::Stream` call site must be
  audited: EdgeZero-owned outbound/decoder/deadline producers use the typed constructor;
  platform inbound-body sources that previously relied on the generic `anyhow` mapping
  use `from_external_stream` to preserve their existing behavior. That mechanical
  constructor migration is required for compilation but does not redesign inbound body
  extraction, caps, or state.
- `EdgeError` gains `BadGateway { reason: BadGatewayReason }`,
  `GatewayTimeout { cause: BudgetSource }`, and
  `ResponseTooLarge { reason: ResponseLimitReason }`. Their JSON wire shape remains the
  existing error envelope and does not serialize any reason/provenance field. Their wire
  messages, plus `Internal`, are fixed category strings; detailed provider diagnostics and
  request targets are not serialized.
- `Manifest` gains the outbound matrix capabilities and
  `[capabilities.outbound].hosts`. Existing non-outbound capability and store schemas are
  unchanged. The depth-independent misplaced-`capabilities` rejection is intentionally
  fail-closed.
- `Adapter` gains the defaulted `capability()` method. Each in-tree adapter returns all
  outbound matrix values and ends its non-exhaustive match with
  `_ => CapabilitySupport::Unsupported`.
- Capability enforcement uses outbound-scoped `execute_runtime(..)` and
  `execute_capture_runtime(..)`, which share one helper that gates `build` / `serve` / `deploy` /
  `deploy --staging` exactly once before shell or registry dispatch, and `run_demo` gates
  the Axum demo from its baked manifest. `auth *`, version emission, healthcheck,
  rollback, provision, and config commands are not changed by this outbound specification.
- Build/serve/deploy resolve one `ResolvedRuntime` containing the action, a pinned canonical
  adapter identity, a paired adapter target, and an optional `ResolvedManifest`. Dispatch
  accepts no separate adapter/action arguments: the selected contract is gated exactly once
  and the selected target is executed without reparsing, rediscovery, or process-wide
  cwd/env mutation.
- Scaffolding, `examples/app-demo`, and public proxying docs migrate to the renamed
  outbound types. Portable multi-adapter examples declare `optional = ["outbound-http"]`
  because Fastly's service entitlement is not statically provable; single-target apps may
  declare it required on an adapter whose matrix cell satisfies the gate.
  Spin's generated platform manifest consumes the canonical outbound host list.
- `docs/guide/capabilities.md` documents all outbound capabilities, the support
  matrix, and each BestEffort caveat, and is linked from the VitePress sidebar because
  runtime diagnostics point to that published page.

Repository-wide completion sweeps cover `ProxyClient`, `ProxyHandle`,
`ProxyRequest`, `ProxyResponse`, `ProxyService`, `proxy_handle`, and the four
adapter `*ProxyClient` names across Rust sources, examples, templates, and published
docs. A separate compile-driven sweep covers every `Body::from_stream`,
`Body::into_stream`, and direct `Body::Stream` construction/consumer so no typed
`EdgeError` is accidentally erased at the new explicit external-error boundary. A
generated-project build verifies that scaffold templates compile against the new outbound
API. Inbound body extraction/state and store/config lifecycle behavior remain owned by
their dedicated designs and are not migration prerequisites here.

## 7. File-by-file change summary

Exact filenames should follow the current tree at implementation time; function names are
the durable anchors.

**`crates/edgezero-core`**

- `src/lib.rs` exports `body`, `compression`, `outbound`, and `time`, plus root re-exports
  `BodyStream`, `ContentEncoding`, `ContentTypeIneligibility`, `ContentTypeProvenance`,
  `Deadline`, `DispatchBudget`, `HttpClient`, `OutboundHttpClient`,
  `OutboundRequest`, `OutboundResponse`, `OutboundSlotResult`, `ResponseBodyDisposition`,
  `ResponseHeadNormalization`, `ResponseHeaderLimiter`, `ResponseMode`, `BROTLI_DECODER_FIXED_CHARGE_BYTES`,
  `brotli_decoder_memory_charge`, `classify_content_encoding`, `collect_response_stream`,
  `decode_brotli_stream`, `decode_gzip_stream`,
  `dispatch_budget`,
  `enforce_payload_content_length`, `limit_decoded_stream`, `limit_encoded_stream`,
  `normalize_response_headers`,
  `rechunk_stream`, `validate_for_dispatch`, and the outbound capability types; remove proxy exports. Adapter crates
  use these root re-exports as their stable import surface.
- `src/proxy.rs` becomes `src/outbound.rs`. It owns request construction and
  validation, canonical URI accessors, the private `BudgetInputs` accessor consumed by
  `time.rs`, `HttpClient::send` / `send_all_until`, bounded response drains, hop-by-hop
  normalization, response-bodyless rules, and the preserved `PROXY_HEADER`.
  `OutboundResponse::new(method, status, headers, body, clock, content_type_provenance)`
  requires pre-filter evidence. `content_type_provenance()` accounts for separate header-dirty
  tracking without changing private original evidence, and `into_parts` returns
  `(method, status, headers, body, provenance)`. The normalization helper returns both body
  disposition and original provenance; `into_response` inserts effective provenance as a
  historical-boundary extension without upgrading original ineligible/unknown evidence.
- The root workspace and `edgezero-core` manifests add a direct pinned `url` dependency.
  URI construction canonicalizes once through `url::Url`, stores the resulting `http::Uri`,
  and adapters transmit that exact serialization rather than reparsing it.
- `src/body.rs` changes streamed chunk errors to `EdgeError`, adds
  `From<Bytes>`, and implements pre-append checked accounting.
  `Body::from_stream` is the typed `EdgeError` constructor used by adapters,
  decoders, and deadline wrappers; `Body::from_external_stream` is the explicit
  arbitrary-error boundary and maps every source error to `internal`.
- `src/compression.rs` keeps one shared gzip/deflate/br decoder implementation. An exact typed
  carrier crosses the `io::Error`-based decoder boundary and restores the original
  `EdgeError`. Extend the helpers for concatenated gzip members, strict Brotli/trailing
  data handling, and native-EOF validation without losing buffered read-ahead or late
  source errors. The absolute deadline/cancellation wrapper sits **outside decoded
  output and completion validation** and checks every yield plus terminal EOF/error.
- `src/error.rs` adds `BadGateway { message, reason }`,
  `GatewayTimeout { message, cause }`, `ResponseTooLarge { message, reason }`,
  `BadGatewayReason`, `BudgetSource`, and `ResponseLimitReason`; update every exhaustive
  match and preserve the current JSON envelope. Phase 1a is specified by
  `docs/superpowers/plans/2026-07-10-outbound-http-phase1a-error-time.md`.
- `src/time.rs` adds `Deadline` and the three budget constants with `web-time`.
  Phase 1b adds `DispatchBudget` and `dispatch_budget` here as the independently testable
  value/arithmetic layer; they consume `OutboundRequest::budget_inputs()` without owning
  request construction or platform behavior.
- `src/app.rs` adds the three-state baked-manifest accessor to `Hooks`; update both
  handwritten in-core `Hooks` implementations and the macro-generated implementation.
- `src/context.rs` performs only the outbound handle rename
  `proxy_handle()` -> `http_client()`. Inbound request/body state is unchanged by
  this specification; any local test fixture affected by the global `Body::from_stream`
  signature change switches to the appropriate explicit constructor without changing
  behavior.
- `src/manifest.rs` adds the outbound matrix capabilities,
  `ManifestCapabilities`, `ManifestOutboundCapability`, host validation, misplaced
  nested-`capabilities` rejection, and the three-state baked-manifest contract.
  Runtime and baked parse paths run the same validation/finalization logic.

**`crates/edgezero-macros`**

- `src/app.rs` bakes the validated manifest JSON and emits the per-app
  `manifest_json()` / `manifest()` accessors. A per-implementation `OnceLock`
  prevents cross-app cache sharing. Its raw TOML parse path runs the shared
  depth-independent `reject_misplaced_capabilities` scan before typed deserialization;
  compile-fail coverage rejects misplaced `capabilities` blocks at multiple depths.

**`crates/edgezero-adapter`**

- `Cargo.toml` adds `edgezero-core = { workspace = true }`. The registry trait's
  public `capability(Capability) -> CapabilitySupport` signature uses types owned and
  re-exported by core, so the adapter crate can no longer remain dependency-free from
  `edgezero-core`. This creates no cycle: core depends on macros, while neither core nor
  macros depends on `edgezero-adapter`.
- `src/registry.rs` adds the defaulted `Adapter::capability()` method. In-tree
  overrides return all outbound matrix cells and use a final
  `_ => Unsupported` arm for the non-exhaustive enum. Update the trait rustdoc that
  currently promises the crate remains dependency-free from core. No store/provision
  API changes belong to this spec.

**`crates/edgezero-adapter-{axum,cloudflare,fastly,spin}`**

- Each adapter imports EdgeZero-owned `MonotonicClock`/`MonotonicInstant` timing types from
  core and adds `test-utils = []` to `[features]`. Production outbound code does not take
  direct process-global snapshots. An adapter client's `Default` implementation may select
  the process source, but every response conversion must pass that client's retained clock
  explicitly into `OutboundResponse::new`. Keep the adapter test feature independent of
  runtime/CLI features and preserve current adapter-client defaults (§5.5).
- `tests/contract.rs` gains the native adapter-driver cases and SDK-specific test modules
  described in §5.5. `.github/workflows/test.yml` explicitly executes the native commands
  and enables `test-utils` in the existing WASM contract matrix in the same adapter phase.
- Rename each outbound provider module/client from `proxy` / `*ProxyClient` to
  `outbound` / `*OutboundClient`; implement both response modes, request preflight,
  method-aware `OutboundResponse` construction, request and response normalization,
  independent encoded/decoded/final-buffer caps, typed decoder errors, and the exact outbound-cell
  capability tuple. Before the native request consumes `OutboundRequestParts`, retain the
  originating method, response mode, and every response-resource setting in the owned
  response-conversion state; no adapter may reconstruct or default those values after send.
- Adapter outbound-response builders retain request method, status, headers, and body.
  They retain pre-filter Content-Type metadata separately (always `Unknown` on Cloudflare),
  use `ResponseHeadNormalization::body_disposition`, and pass explicit provenance as the
  sixth `OutboundResponse::new` argument on every path. They normalize raw upstream headers
  and settle bodyless responses before content
  decoding/capping and `OutboundResponse` construction, then reapply normalization
  idempotently before final platform conversion.
  Every response-egress coordinator preserves a forwarded `Body::Stream` lazily. Axum and
  Cloudflare are Native for that outbound capability; Fastly and Spin remain BestEffort pending
  their documented target-runtime evidence.
- Do not change inbound platform-request buffering or `RequestContext` construction;
  those are owned by the inbound-body design. The one allowed inbound-side edit is the
  compile-required, behavior-preserving constructor migration from generic
  `Body::from_stream` to `Body::from_external_stream` (or an explicit `EdgeError` map
  followed by typed `from_stream`) at existing platform-body conversion sites.

Adapter-specific work:

- **Axum:** use the remaining `DispatchBudget` for reqwest's whole-operation timeout;
  race every streamed request-source pull and apply the absolute post-ready deadline
  check before accepting chunk/EOF/error; disable reqwest auto gzip/deflate/br; use the shared
  decoder and normalization. Keep header fidelity Native.
- **Cloudflare:** add the private `fetch_raw_with_signal` bridge using worker's existing
  JS/Web API re-exports. Set `encodeResponseBody: "manual"` and the guard's signal on the
  final fetch options so the shared decoder receives raw bytes. Use an owning abort
  guard plus `worker::Delay` for send/body cancellation on every early exit; use the same
  pre-pull/post-ready absolute checks and bounded host-event yield quotas for request
  sources, raw decoder input, decoded output, and terminal decisions (§4.2); stream
  response output lazily; and classify header fidelity
  BestEffort because workerd exposes normalized strings rather than raw malformed field
  lines. Set `EncodeBody::Manual` when forwarding already encoded passthrough bytes so
  Workers does not transform the payload. Replace the crate-local stale Preview-1 Cargo
  config with `wasm32-unknown-unknown` plus `wasm-bindgen-test-runner`, and execute one
  crate-local nonzero WASM gate without target/runner overrides in CI.
- **Fastly:** derive stable versioned configuration names using the B31 checkpoint in §1;
  configure coupled host timers from the original timeout/duration anchor, not the later remainder; retain the
  documented service-entitlement, cold-registration, upload-write, pending-handle selection, and
  selected-body-drain
  BestEffort gaps. `outbound-http` remains BestEffort until a reviewed deployment
  prerequisite can prove dynamic-backend enablement for the selected service.
  Native tests cover `SendFailure`; SDK-gated tests construct every known public
  `SendErrorCause` and check the boundary mapping as well as composed status/kind and
  timeout provenance. Only `SendError`'s private wrapper and hypothetical future enum
  variants are not directly constructed. `PlatformInternal` is pinned separately from `LocalInvariant` even though both
  currently map to 500, so a future policy change cannot silently conflate their causes.
  Add an independently locked standalone deployed-probe crate under the adapter's test
  fixtures; build its fixed package before protected-workflow secrets are exposed, and make
  the live driver reject an absent or alternate package rather than compiling during deploy.
- **Spin:** use the hand-built WASI HTTP request for buffered and streamed uploads.
  Implement the biased `run_exchange` state machine and cooperative per-chunk yield;
  retain or consume `request_done` at the exact state boundaries in §4.4; explicitly
  resolve request trailers on clean EOF/reader-gone; use the response `consume_body`
  caller-result protocol; own every future/reader/writer until its terminal branch; and
  classify all three `ErrorCode` sites: `client::send`, `request_done`, and the response
  trailers/completion future. Component-stream termination and caller-result
  `FutureWriteError` follow their separately specified policies rather than entering that
  classifier.
  Provider-reported caller-controlled request policy/size variants map to 400 (EdgeZero's
  own upload-cap counter instead returns typed 413), core/adapter invariants to
  500, provider timeouts before absolute expiry to unattributed 504, errors observed at or
  after absolute expiry to attributed 504, and upstream failures to 502. The monotonic race
  returns a guest-visible timeout, while deadline and upload cancellation remain
  BestEffort until host-observed tests establish a finite bound.
  Replace the adapter-local buffered `src/decompress.rs` path with the shared core
  streaming decoder; remove direct production `brotli` / `flate2` dependencies if no
  remaining Spin-only use exists (retain only dependencies still required by tests).

**`crates/edgezero-cli`**

- The `run_build`, `run_serve`, and `run_deploy` command entry points capture the invocation
  directory, resolve one target/contract pair, and pass the resulting `ResolvedRuntime` to
  `src/adapter.rs::execute_runtime` or `execute_capture_runtime`. A shared private action gate runs exactly
  once at the start of both outbound-scoped dispatch functions and gates `Build` / `Serve` /
  `Deploy` / `DeployStaging` before either function's shell-command branch or registry
  lookup. It executes the pinned target without rediscovery or reparsing. Auth,
  `EmitVersion`, `Healthcheck`, and `Rollback` keep the existing dispatcher and resolution
  behavior; they do not construct `ResolvedRuntime`.
- `has_manifest_command` and pre-dispatch adapter-manifest selection are folded into the
  action-specific target resolver. Callers inspect the borrowed `ResolvedAdapterTarget`
  when deciding which built-in-only arguments to add; they do not repeat shell-command or
  platform-manifest discovery before handing the owned pair to the dispatcher.
- `src/manifest_source.rs` (or the existing manifest-loading module) adds the exact shell and
  registered `ResolvedAdapterTarget` variants, `ResolvedManifest { loader, path }`, and
  `ResolvedRuntime { action, adapter, contract, target }`. The registry crate adds the exact
  private-field `AdapterExecutionTarget { app_root, component, platform_manifest }` handoff
  plus `Adapter::execute_target`; every in-tree registered adapter uses it without cwd
  discovery, and the default fails instead of delegating to `execute`. The runtime pins the canonical adapter
  name and resolved action; outbound-scoped dispatcher signatures accept no
  duplicate identity arguments. Explicit `EDGEZERO_MANIFEST` is authoritative
  relative to the captured invocation directory. Default discovery applies the existing
  ancestor/workspace-descendant target domain to paired app candidates; malformed,
  ambiguous, mismatched, or containment-invalid candidates fail closed. Genuine
  target-associated contract absence alone yields `contract: None`. Deploy's version
  fallback remains on the existing operational dispatcher and is not part of this resolver.
- `src/demo_server.rs::run_demo` gates Axum against the baked manifest before startup.
- The Spin build/serve/deploy pre-dispatch path validates only the selected component's
  canonical `allowed_outbound_hosts` before shell overrides can bypass it. Drift is
  reported with the manifest/component/expected list and repaired manually; generation
  initializes new projects but does not rewrite existing user-owned `spin.toml` files.
- Provision and config command implementations are unchanged by this outbound spec.

**Templates, examples, and docs**

- Rename generated proxy APIs in Rust and Handlebars sources. The portable root scaffold
  and `examples/app-demo` declare `optional = ["outbound-http"]` so their shared manifest
  remains usable with Fastly's BestEffort service prerequisite; a single-target app can
  promote it to `required` when its selected adapter satisfies the matrix. Spin's generated
  platform manifest renders the canonical outbound host list.
- Update public proxying, handler, architecture, streaming, and adapter docs. Add
  `docs/guide/capabilities.md` with all outbound capabilities and sidebar
  navigation.
- Build one generated project and the excluded `examples/app-demo` workspace so
  template/example drift cannot hide behind the root workspace build. The generated
  project gate explicitly runs `cargo test -p scaffold-probe-core --lib`; a workspace
  build alone does not execute those core fixture tests.

**Tests and CI**

- Core colocated tests cover builders, URI validation, normalization, bodyless rules,
  typed versus external body-stream constructors, budget selection/provenance, bounded
  drains, typed decoder errors, decoded-output deadlines, and `send_all_until`
  index/partial-failure semantics.
- Each adapter has no-network contract tests for request conversion, response
  conversion, error classification, capability metadata, and platform-specific
  timeout mechanics.
- Axum loopback tests prove native wire behavior. Cloudflare's future deployed runtime
  cancellation fixture is the promotion gate for its current BestEffort deadline cells. Spin host-observed
  tests characterize cancellation and are the criterion for a later BestEffort ->
  Native upgrade; they are not a prerequisite for the current BestEffort claim.
  Fastly local runtime tests remain conditional on a supported harness, but the protected
  enabled/disabled deployed characterization is required before its BestEffort row is
  published.
- Required local gates are the repository `CLAUDE.md` commands, all adapter WASM
  target checks, the generated-project compile plus explicit nonzero core-test execution,
  and the app-demo build. Phase 7 adds deterministic legacy-API and published-capability
  document checks; the latter compares all outbound rows/support values and requires exactly
  one VitePress sidebar link. Documentation-only edits use Markdown/link/diff verification
  rather than rebuilding Rust.

## 8. Open questions / risks

1. **`DEFAULT_MAX_RESPONSE_BYTES` = 1 MiB.** Trivially overridable per request via
   `max_response_bytes`. Confirm the default suits expected target responses.
2. **Tier 3 CI runtimes.** Viceroy / `workerd` / `spin` jobs add CI cost and
   maintenance. The design degrades safely (Tier 1 + Tier 2 always run); the risk is
   schedule, not correctness.
3. **Cloudflare cancellation — IMPLEMENTED; DEPLOYED EVIDENCE OPEN.** A timed-out subrequest is cancelled via
   the guard's `worker::AbortController`, whose signal is included in the final options
   passed by `fetch_raw_with_signal` (§4.2). Dropping the underlying fetch future alone
   leaves the subrequest running; dropping the guarded send future aborts through the
   guard's `Drop`. The required Tier 3 fixture is not present in this PR, so the deadline
   capabilities remain `BestEffort`. Promotion to `Native` requires a deployed probe that keeps
   the origin active after timeout/cap/decode/drop triggers and observes cancellation with the
   pinned compatibility settings; an origin that already closed before a transport/completion
   error is not valid evidence.
4. **Fastly active response-drain overshoot.** Once an individual warm-path slot is
   actively draining its response, that read-phase overshoot is bounded by one
   between-bytes-timeout interval (§3.3.4). This does not bound cold backend registration,
   request-body writes, or time spent behind an earlier selected response-body drain; those
   gaps are owned by footnotes 1/2/4 and risks 7/8. If a stricter active-drain guarantee is
   ever required, the adapter would need to cap total body-read attempts — out of scope here.
5. **Naming.** `OutboundHttpClient` (trait) vs. `HttpClient` (handle) are close. They
   never co-occur in app code — handlers see only `HttpClient` — so the overlap is
   low-risk, but a rename of the handle is cheap if preferred.
6. **Axum transport-observed completion follow-up.** The connection-local Hyper body now
   preserves a non-`Send` `Body::Stream` lazily without a channel or whole-body collection.
   Frame acceptance still does not prove socket or client acceptance, and one expired response
   closes its HTTP/1 connection, affecting unsettled pipelined responses. Promotion from
   `BestEffort` requires a stronger attributable transport boundary or deployed evidence; the
   current implementation reports the limitation explicitly.
7. **Fastly streamed-upload write-phase has no SDK-configurable bound.**
   Fastly's `between_bytes_timeout` is documented as receive-side only — it
   bounds the gap between bytes received from origin, not the host-side write
   of guest-supplied bytes to origin (Fastly Backend API docs; round 50). No
   published Fastly backend-timeout field bounds the guest-to-origin write
   direction. Streamed-upload write-phase is therefore `BestEffort` on
   Fastly (alongside the source-stream-yield `BestEffort`); the cooperative
   `budget.deadline.is_expired()` check **between** chunks is the only
   adapter-side bound. Apps that need real-time enforcement against a slow
   origin on the write path must **target a different adapter**. (Passing a buffered
   `Body::Once` does *not* fix this: it removes the source-pull stall but the host still
   writes those bytes in the untimed `connect`→`first_byte` window. The write-side gap is
   a property of Fastly's timeout model, not of `StreamingBody`.) If a future
   Fastly platform release adds a documented guest-write timeout, it would close the
   write-side gap only; the capability would remain BestEffort until source-pull
   preemption also has a documented bound. Track Fastly host docs.
8. **Fastly buffered-body-drain serialization in batches.** `select_handles` removes input-order
   header blocking, but EdgeZero still drains each selected buffered body before selecting the
   next completion. Total guest work therefore includes the sum of selected body-drain times,
   while Axum/Cloudflare/Spin poll complete exchanges concurrently (§3.3.4).
   For small JSON bodies the response-drain term alone is usually negligible; cold backend
   registration and unresolved request writes remain separate gaps. For multi-MiB responses
   Fastly's serialized drain is suboptimal. **There is no current EdgeZero mitigation** — and
   Streamed mode is not the workaround (it is rejected by batch preflight
   per §3.1.1, and even via single `send` Fastly has no concurrent
   chunk-consumption primitive). Apps that need concurrent large-body fan-out on
   Fastly should (a) target a different adapter for that workload, (b) restructure
   the topology so parallel large-body drains aren't required, or (c) wait for the
   interleaved-drain follow-up. The follow-up — interleaved chunk reads across
   selected Fastly `Response` bodies, coordinated from one guest driver — is
   non-trivial without an async reactor and is **deferred**. The
   `outbound-batch-slot-isolation` capability (§3.5.1 footnote 4) lets apps declare the
   requirement explicitly and get a hard build failure on Fastly until this lands.
9. **Fastly independent idle policy and hosted connect proof.** Independent Connect is implemented
   under the supersession above. Independent idle limits and qualified host interruption remain
   separate work; do not infer those guarantees from the split-free aggregate timers or restore
   a ratio knob.
10. **Spin target documentation drift.** Implementation verification uses
    `wasm32-wasip2` for Spin SDK 7. Any remaining comment that associates Spin with
    `wasm32-wasip1` should be corrected when the implementation touches that file, but
    this documentation-only cleanup is not a prerequisite for the outbound design.
11. **Per-batch transient-memory cap against adversarial chunking — PARTIALLY
    RESOLVED.** §3.4.1's
    `current_chunk.len()` term is source-controlled — an upstream peer that
    yields one large `Bytes` produces a transient resident footprint equal to
    that chunk size plus the persistent buffer cap. The design now includes opt-in
    `OutboundRequest::max_chunk_bytes(NonZeroU64)` and a lazy consumer-side rechunker
    (§3.4.5), with no cost when unset. This bounds app-visible item size and preserves
    ordering, errors, deadlines, and cancellation. It does **not** bound transport-side
    source allocation or process RSS: splitting `Bytes` can retain the original backing
    allocation, and a copied slice may coexist with it. A true transport allocation cap
    would require an adapter/provider boundary that refuses an oversized frame before
    materialization; that remains unavailable on some targets and must not be inferred
    from `max_chunk_bytes`.
12. **Fastly send-owning response entrypoint — RESOLVED.** Generated and demo applications now
    use an undecorated no-request entrypoint. EdgeZero initializes the ABI, receives the request,
    commits with `stream_to_client`, and owns write/close/abandon. No response-returning scaffold or
    whole-body compatibility path remains. Synchronous source polls and hostcalls still prevent a
    Native capability claim; footnote 6 records that provider limitation.
13. **Spin streamable response surface — RESOLVED.** The old full-response alias and converter are
    removed. `run_app` returns `SpinResponse`, whose spawned coordinator owns the raw WASI response,
    body, and result writers and preserves lazy production. The generated project and demo use that
    hard-cut signature. The capability remains `BestEffort` only because finite host teardown and
    end-client completion are unproved, not because EdgeZero buffers the response. Spin's outbound
    request deadline remains independently `BestEffort` per footnote 8.
14. **`outbound-deadlines-exact` capability — not needed.** No adapter reports
    `BoundedCooperative` for `outbound-deadlines`; a plain required declaration is currently
    accepted only on Axum and hard-fails on Cloudflare, Fastly, and Spin. The support ladder
    already expresses the required distinction.
15. **Spin deadline promotion criterion.** The hand-built WASI protocol prevents an
    unowned detached pump and the monotonic timer can select a guest-visible 504, but
    Component Model cancellation and default `FutureWriter` completion remain
    cooperative. A Tier 2 test that observes dropped guest handles is insufficient for
    Native. Promotion requires repeatable live-runtime evidence of a documented finite
    teardown bound for stalled request upload, response body, and completion-future
    paths, followed by an explicit matrix and footnote update.
