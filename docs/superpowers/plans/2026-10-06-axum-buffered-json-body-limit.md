# Axum buffered JSON request-body limit implementation plan

Issue: [#393](https://github.com/IABTechLab/edgezero/issues/393).
Spec: [Axum configurable buffered JSON request-body limits](../specs/2026-10-06-axum-buffered-json-body-limit-design.md).
Review: [#407](https://github.com/IABTechLab/edgezero/pull/407).

## Review baseline

| Role | Revision inspected |
| --- | --- |
| #407 head before review fixes | `9750b0e3c7623b94a98cfa05960266450e7a60f2` |
| Immediate #406 base and merge base | `b67e78b9fd02b91855ee8ec09dcb89419f45f024` |
| Inherited #275 head at inspection | `0e2a58ae54860842c3490ff2ad2d79897bb06b37`, an ancestor of #406 |

Review the feature delta against #406, not `main`. At this inspected base, #275 already supplies admission before conversion, lazy streams and read deadlines, bounds fixed fallback input, checks chunks before append, and owns the cache, sticky failures, typed 413 and response egress. Its bounded HTTP/1 close drain is inherited, not a #407 change. #406 supplies production startup and bounded shutdown. #407 adds the validated per-run Axum ceiling, immutable classification, body-owned policy transfer, and acceptance coverage through those paths.

The pre-restack plan assumed a different `Body` and error model. The current branch keeps the `Body` struct and `BodyPayload` from #275. No public enum migration, second collector, or cross-provider status change belongs in this delta. The [historical plan at the review head](https://github.com/IABTechLab/edgezero/blob/9750b0e3c7623b94a98cfa05960266450e7a60f2/docs/superpowers/plans/2026-10-06-axum-buffered-json-body-limit.md) records the original sequencing, not acceptance of the current stack.

## Review fixes

1. Restore input-guard accounting for cached bodies entering a new protected dispatch. Share the buffered-input check with the existing path. Test fixed overflow and deadline handling, completed reads before fallback discard, transformed output, and non-poisoning caller-cap rechecks. Preserve the returned body when buffered `into_stream` conversion fails.
2. Recognize valid JSON media types with legal parameter whitespace and compare the full subtype or terminal suffix. Keep first-field classification and the existing malformed-header behavior. Share recognition of the JSON setting across dev and production without changing permissive dev handling for unrelated settings.
3. Add managed JSON dispatch evidence for source failure and pending cancellation, initial/cached reconstruction above 8 MiB with router state injection, and configured wire boundaries for both router-only constructors. Keep the existing read-while-uploading wire helper and its complete-response assertion.
4. Document the native config boundary, limit clamp, real compatibility changes, and the difference between reconstructing the original body and replacing a raw payload. Mark core policy attachment as an adapter hook; keep the existing first policy. No changes to neighboring PRs or publication are part of this pass.

## Acceptance evidence

| Contract | Check |
| --- | --- |
| Exact default and typed 413 on both HTTP/1 framings | `json_body_limit_wire_content_length_and_chunked`, with handler entry counts |
| Development/production/embedding overrides, media variants, explicit caps, malformed JSON and uncapped streams | `json_limit_overrides_helpers_generic_reads_and_taken_streams`, including an ordinary 9 MiB production override |
| Validation without leaking values or running app hooks | `json_body_limit_is_positive_decimal_and_representable` and `invalid_json_limits_fail_before_application_hooks_in_dev_and_production` |
| Classification and Form-family caller caps | `ingress_json_classifier_validates_media_type_syntax`, `ingress_json_classifier_uses_only_the_first_content_type` and the managed Form/JSON context tests |
| Lazy reassembly, immutable policy, cached reuse and raw handoff | `managed_routed_reconstruction_restores_initial_and_cache_after_head_mutation`, the fresh-context reconstructions, and `into_stream_returns_original_managed_buffered_body` |
| New input guard on restored cache | `restored_cache_*` tests for fixed limits, deadline, fallback discard and transformed output |
| Poll/drop counts and response lifecycle | `managed_json_overflow_drops_source_once_stops_polling_and_keeps_error_egress`, `managed_json_source_error_releases_partial_body_and_keeps_error_egress`, and `managed_json_cancelled_partial_read_releases_source_without_egress` |
| Router-only default and configured limit | `router_only_json_boundaries_for_both_constructors`, exact-cap/+1 on the wire through `AxumDevServer::new` and `AxumDevServer::with_config` |
| Admission ordering, owned egress and other adapters | Existing ingress, fallback, lifecycle, and shared provider suites; no new policy outside Axum |

The [hosted run for `9750b0e3`](https://github.com/IABTechLab/edgezero/actions/runs/45768458564) passed before the review fixes. The hosted merge commit had the same tree as that head. That run is evidence for the tested tree only. The historical local runs are not current-head evidence.

Use targeted core and Axum checks during iteration, then the repository's workspace, formatting, Clippy, feature and documentation checks on the combined patch. Use `test-utils` for the Axum subprocess suite. Record the commands, tested inputs and gaps at handoff; do not treat a filtered run as a full suite. For example:

```sh
cargo test --locked -p edgezero-core --lib restored_cache_
cargo test --locked -p edgezero-adapter-axum --lib managed_json_
cargo test --locked -p edgezero-adapter-axum --features test-utils --test production_hosting json_
cargo fmt --all -- --check
node scripts/check_outbound_docs_contract.mjs
```

### Local review verification

Linux, Rust 1.98.1. Tested working-tree changes over `9750b0e3` above. The SHA-256 of `git diff -- crates Cargo.toml Cargo.lock` was `e883f099f9e2bac86e3ab94a5be127be7d05fe1b4adcb1e60aca403c2081ed19`.

| Check | Result |
| --- | --- |
| `cargo test --locked -p edgezero-core --all-targets` and `--doc` | Passed, including all restored-cache, routed reconstruction, and body transfer regressions |
| `cargo test --locked -p edgezero-adapter-axum --all-targets --all-features` | Passed: 367 unit, 28 contract, and 16 subprocess tests; 1 ignored unit test |
| `router_only_json_boundaries_for_both_constructors` | Passed 30/30 consecutive Linux runs on the review patch; macOS not rerun |
| `cargo test --locked --workspace --all-targets` with non-TTY input | Parallel retry passed: 2,834 passed, 2 ignored. An earlier parallel run failed in the unchanged CLI `typed_push_envelope_sha_matches_hand_computed_hash` test with an invalid store selector. |
| Workspace format and strict Clippy, `cargo check --workspace --all-targets --features 'fastly cloudflare spin'` | Passed |
| Core `wasm32-unknown-unknown` check and Spin `wasm32-wasip2` check with `spin` | Passed |
| `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml` | 675 passed; 4 ignored |
| `npm run format`, `npm run lint`, `npm run build` from `docs/`, and `node scripts/check_outbound_docs_contract.mjs` from root | Passed |

The wire fixtures prove receipt of a complete response in the tested cases, not a guarantee of receipt for all peers or a new shutdown contract. Provider build checks do not qualify provider deployments or all provider runtime behavior.

## Merge-forward integration

The merge takes #407's reviewed head `64447b46` and #406's `48097ab1` as parents. It keeps #406's production and development runner lifecycles and store preparation, and passes #407's selected JSON ceiling with the prepared app into the shared service. The production hosting fixtures keep both sets of cases, including explicit embedding that ignores an invalid ambient JSON setting.

On Linux with Rust 1.98.1, the merged tree passed the all-feature Axum suite and the CI-shaped production-hosting run (23 subprocess tests), including 30/30 repeated router-only wire tests. Workspace tests passed (2,835 passed, 2 ignored), as did strict Clippy, formatting, feature compilation, portable production-handler checks on all three WASM targets, the Spin WASM check, and docs checks. This checks the current #406 integration, not the eventual accepted-stack gate below.

## Acceptance after prerequisites

- [ ] Record the accepted #275 revision and resulting #406 integration. The inspected ancestor is not evidence of acceptance.
- [ ] Re-audit admitted conversion, collection/cache, failure rendering, fallback discard, response egress and the hosting entry points. Check that the final stack still uses one collector and does not poll bodies before admission. Ordinary 404/405, refusals and aborts retain their no-read paths.
- [ ] Rerun affected core, Axum and hosting checks, including the real wire boundaries and interrupted/erroring reads. Attach results to the accepted inputs before treating #393 as complete.
