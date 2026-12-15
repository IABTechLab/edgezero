# Axum outbound destination filtering implementation plan

[Design](../specs/2026-12-15-axum-outbound-destination-filtering-design.md)

- [x] Add the per-request flag and shared IP predicate in
      `crates/edgezero-core/src/outbound.rs`. Carry the flag through request parts
      and redirect replay in `outbound/redirect.rs`. Add the payload-free error
      in `error.rs` and handle it in `context.rs` and `response_egress_framing.rs`.
      Check range boundaries, mapped IPs, request defaults, request parts and
      prepared redirects with `cargo test -p edgezero-core`.
- [x] Add the lazy filtered client and typed resolver in
      `crates/edgezero-adapter-axum/src/outbound.rs` and its submodule. Validate
      the normalized literal before dispatch and classify the DNS refusal without
      retaining the reqwest error. Share the proxy-free client across clones
      through the constructor used by the standard Axum service. Keep the
      existing transport builder intact and treat empty DNS answers as failures.
      Run `cargo test -p edgezero-adapter-axum` with local TCP witnesses,
      mixed DNS answers, isolated proxy environments, a synthetic redirect
      followed through Axum, and separate DNS, connect and timeout controls.
- [x] Reject the flag from the normal preflight in each of
      `crates/edgezero-adapter-{cloudflare,fastly,spin}/src/outbound.rs`. Add the
      capability to `crates/edgezero-core/src/manifest.rs`, report it
      as Native in the Axum CLI and add adapter capability tests. Update `docs/guide/capabilities.md`,
      `docs/guide/proxying.md`, the Spin guide and
      `scripts/check_outbound_docs_contract.mjs`. Run the adapter capability
      tests, managed preflight tests with `test-utils`, and
      `node scripts/check_outbound_docs_contract.mjs`.
- [x] Run the workspace format, clippy, test and feature checks, the isolated
      harness, the Spin WASM check, `scripts/run_tests.sh` with repaired Viceroy,
      and the docs format, lint and build commands. Exercise a disposable app
      served by Axum with real local origin and proxy witnesses.
- [ ] Review the diff and verification evidence, sign the commit and open
      a draft PR with `Closes #612` after the local gates complete.
