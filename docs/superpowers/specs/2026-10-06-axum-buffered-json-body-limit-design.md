# Axum configurable buffered JSON request-body limits

Initial design: 2026-10-06. Updated for the [#407 review](https://github.com/IABTechLab/edgezero/pull/407).

Issue: [#393](https://github.com/IABTechLab/edgezero/issues/393), under [#391](https://github.com/IABTechLab/edgezero/issues/391).
Prerequisites: [#275](https://github.com/IABTechLab/edgezero/pull/275) and the immediate hosting base, [#406](https://github.com/IABTechLab/edgezero/pull/406).
The [plan](../plans/2026-10-06-axum-buffered-json-body-limit.md) records the inspected revisions and remaining acceptance work. Review on this stack does not certify the eventual accepted prerequisites.

## Scope

The standard Axum service defaults framework-managed JSON buffering to **2 MiB, exactly 2,097,152 bytes**, in development and production. The default comes from [Axum's buffering-extractor limit](https://docs.rs/axum/0.8.9/axum/extract/struct.DefaultBodyLimit.html), not from workload measurements. Valid JSON at the effective limit succeeds. Overflow returns typed HTTP 413 through the existing error and response lifecycle. JSON syntax errors within the limit remain 400.

Keep conversion lazy and reuse the admitted read deadline, bounded collector, cache, and failure state inherited from #275. The collector checks actual bytes before append even without a declared length. It may reject a known oversized length earlier. No eager prebuffer, second collector, or buffer allocation based on the declared length is needed.

The new ceiling does not govern `take_body`, proxy forwarding, fallback discard, or application-owned manual collection. It does not change non-Axum defaults or error categories. This issue adds no concurrent request limit, queue, stream-size or lifetime limit, timeout, handler cancellation policy, or overload policy. Do not add Tokio or a blanket `Send` bound to portable core.

## Configuration

| Entry point | Configuration |
| --- | --- |
| Standalone development or production | `EDGEZERO__ADAPTER__JSON_BODY_LIMIT_BYTES` |
| Explicit production hosting | `AxumRunOptions::with_json_body_limit_bytes(limit)` |
| Router-only serving | `AxumDevServer::with_json_body_limit_bytes(limit)` with either constructor |
| Low-level `into_core_request` converter | Finite 2 MiB default, no environment lookup |

Standalone hosting captures the setting once, before application configuration and readiness. Omission uses the default. Explicit builders validate the limit when called. A supplied environment value is positive ASCII decimal bytes and must fit the collector's supported capacity. Reject zero, signs, whitespace, units, fractions, overflow, and non-Unicode values. Diagnostics identify the setting without echoing its value. No value disables the ceiling. The development runner still permits its existing unrelated omissions; explicit builders do not merge ambient settings. `AxumRunOptions::from_env` is the deliberate environment-driven choice. No manifest key, CLI flag, or reload behavior is added.

The setting stays separate from `EDGEZERO__ADAPTER__INGRESS__*` and `AxumIngressConfig`. Those govern HTTP/1 listener and request-head mechanics before admission. This ceiling governs framework buffering after admission, including when the caller does not use the standard listener. It is not a framing limit.

## Effective limit

| Read | Effective limit on Axum |
| --- | --- |
| Ordinary `Json` or `ValidatedJson` | Configured ceiling, including an override above the portable 8 MiB default |
| `json_within` or `ValidatedJsonWithin` | Lower of the caller cap and native ceiling, regardless of Content-Type |
| `body_bytes`, `form_within`, Form family, pre-dispatch buffered reads | Lower of the caller cap and native ceiling on JSON-classified ingress; otherwise the existing caller cap |

Ordinary Form still asks for at most 1 MiB. A ceiling above 1 MiB never raises that cap. Requests without an Axum policy use the existing portable defaults and explicit caps. The shared collector on the inspected base already returns typed 413 on body overflow, including for non-JSON generic reads and low-level bounded collection. #407 changes which cap applies on Axum, not how other overflows are classified.

At conversion, capture the original JSON classification without reading any body bytes. Recognize `application/json` and application subtypes with a terminal `+json` suffix, case-insensitively, with valid parameters allowed. Classify from the first Content-Type field value. A missing or malformed value is not JSON for generic reads. JSON helpers apply the ceiling regardless. Classification never rejects a request or changes what JSON the handler can parse.

```mermaid
flowchart TD
    A[Validate the run setting] --> B[Existing head checks and admission]
    B -->|Refused or aborted| C[Existing no-read path]
    B -->|Admitted| D[Attach policy during lazy conversion]
    D --> E{Body access}
    E -->|Managed buffering| F[Resolve effective cap]
    F --> G[Use existing collector or check cached bytes]
    G -->|Drain overflow| H[Drop source and retain typed 413]
    G -->|Success| I[Reuse cached bytes]
    E -->|Taken stream or forwarding| J[Preserve incremental transfer]
```

## Ownership, cache, and lifecycle

- Keep the existing `Body` struct and exhaustive `BodyPayload`. Private metadata carries the ceiling, ingress classification, and initial/cache provenance. The adapter attachment requires a validated host ceiling and never replaces an existing policy. Policy does not travel in a mutable header or extension.
- `RequestContext::into_request` followed by fresh or routed context construction preserves policy if the original body is retained. Changing headers, extensions or router state does not recapture the policy. Initial reconstruction does not poll the source. Cached reconstruction reuses the same allocation. Extracting raw bytes or a stream and building a replacement body deliberately sheds the metadata; a failed conversion that returns the original body does not.
- Where a reconstructed cache enters protected dispatch, the new dispatch's input guard still checks the deadline and fallback length and accounts for its original bytes once. A successful read completes that accounting before transforms. Repeat reads or later fallback discard do not charge output bytes or time out already completed input. The new dispatch does not inherit the old grant, guard, or completion.
- A failed initial drain keeps a sticky error. Preserve source-error categories, absolute deadline precedence, and the existing cancellation cleanup. Checking a tighter caller cap against intact cached bytes does not poison them. A fixed input guard failure is still sticky and must retain the existing application fallback outcome.
- `Body::into_parts` hands off the raw `BodyPayload` and exact optional egress owner without polling or copying. That raw handoff removes ingress metadata. No transport migration or change to response ownership is needed. Custom error rendering keeps the framework-mandated 413; cancellation before egress does not fabricate a response or completion report.

The ceiling bounds logical body bytes retained by framework buffering. It does not bound allocation capacity, a chunk already delivered by the host, host/Hyper buffers, parsed JSON, handler allocations, concurrent requests, or process memory. A response handoff does not prove client receipt or keep-alive reuse. Keep the bounded close behavior inherited from #275 rather than adding another drain strategy here.

## Compatibility and acceptance

Existing Axum applications that buffer more than 2 MiB of JSON need an explicit host override. Explicit-cap reads on JSON ingress may now return 413 earlier even when their caller cap is larger. `Body`'s private layout and debug output change; its public struct/payload contract and exact egress ownership do not require a source migration.

Prove the following against the actual hosting and dispatch paths where applicable. The plan maps these requirements to executable checks.

- Valid JSON at the limit and one byte over, with handler invocation counts, for declared-length and chunked HTTP/1 uploads. Cover JSON/+json media types, parameters and mixed case; JSON extractors also work without a matching header. Verify non-JSON and taken JSON streams remain incremental.
- Smaller and larger overrides, including ordinary extraction above 8 MiB and configured router-only wire boundaries through both constructors. Invalid settings fail before application hooks in development and production; explicit embedding ignores ambient settings.
- Caller caps below and above the selected ceiling, generic and Form reads, and immutable classification through head mutation and actual router state injection. Cover initial and cached reconstruction above 8 MiB, no eager read, and cache reuse/non-poisoning rechecks.
- Existing admission-before-read and no-read refusal, abort and ordinary fallback paths. Verify protected cached re-entry preserves fixed fallback overflow/timeout and does not account for a transformed output as raw input.
- Overflow, source failure, and cancellation through managed Axum dispatch, with exact source release and no extra poll. Preserve timeout precedence, typed errors, custom error rendering and existing egress ownership where a response exists.
- Re-audit #275's collector, admission, fallback and egress paths and #406's hosting paths once the prerequisite stack is accepted. Repeat affected checks on the accepted integration. Provider runtime qualification, real deployment, and keeping every connection reusable after rejection are not claims of this issue.
