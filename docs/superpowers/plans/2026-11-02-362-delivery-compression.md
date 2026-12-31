# Adapter delivery compression verification plan

[Design](../specs/2026-11-02-362-delivery-compression-design.md) ·
[EdgeZero #452](https://github.com/IABTechLab/edgezero/pull/452) ·
[Trusted Server #884](https://github.com/IABTechLab/trusted-server/pull/884)

## Framework checks

1. Test the portable request capability, unavailable default, checked identity
   marking, unchanged failures, intent removal, and lazy body ownership.
2. Test the Fastly helper with strong, weak, opaque, malformed, repeated and
   absent validators. Check literal repeated and wildcard Vary fields, late
   effects, cookie preservation, idempotence and zero body polls.
3. Exercise the real managed send path with an observing committer. Check
   buffered and streamed bytes, stale framing, synthesized and hop-by-hop
   fields, HEAD/204/205/304 suppression, unmarked ranges and gzip, fallback
   isolation, and post-commit errors without resend.
4. Run Fastly SDK contracts for raw conversion and managed dispatch. Run
   the reusable Fastly smoke fixture with the [repaired Viceroy](../../../patches/viceroy/README.md).
   Check buffered and streamed identity bytes and delivery headers across
   standard and custom variants. Retain the harness's gated origin abort
   and correlated downstream error checks.
5. Run the repository's workspace tests, core doctests, isolated harness,
   feature checks, strict Clippy, formatting and docs gates. Record exact
   revisions, commands, failures and any loader discrepancy in the PR.

## Consumer handoff and hosted verification

The consumer owns its dependency update, output selection and policy tests.
For joint review, pin one published EdgeZero commit across all declarations
and lockfile sources. Adapt to the current body ownership and send APIs;
do not restore the retired buffering converter. Install final identity output
before marking, invalidate stale origin validators, and keep late filter and
privacy effects before native finalization. Recheck buffered, lazy, template,
ordered EOF, negotiation fallback, range, trace and privacy cases. Replace the
temporary revision with a merged EdgeZero release before consumer merge readiness.

Viceroy does not establish actual CDN behavior. On an approved Fastly staging
service, compare identity, gzip and Brotli responses, decoded content,
validators and conditional requests, absent and identity-refusing preferences,
HTTP framing, progressive delivery, shielding and service chaining. Measure
browser bytes, origin bytes, TTFB and vCPU separately before claiming savings.
