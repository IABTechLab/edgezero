# Move Test Scripts Into Rust

## Intent

Test logic in this repository is written in three languages. Bash and Node scripts under
`scripts/` hold checks, test runners and tests of other scripts, next to the native Rust
`edgezero-test-harness`. The local runner `scripts/run_tests.sh` has also drifted from CI.
The goal is consistency: a contributor should find every test and check in Rust, and a
green local run should mean the same checks passed that CI runs.

This finishes Task 3 of the [test tooling consolidation plan](../plans/2026-10-31-test-tooling-consolidation.md),
which moved dependency, forwarding and evidence checks into the harness and left the remaining
guards open.

## The Rule

1. A shell script whose job is to launch, install or set something up stays a shell script.
2. Every test or check moves to Rust.
   - Repository-wide checks, the demo smoke tests, and tests of the remaining shell scripts
     go into the harness.
   - Proofs of one provider's code go into the crate that owns that code, next to the Rust
     test support that already exists there.
3. JavaScript stays only where JavaScript is the code under test, or where the runtime under
   test ships only as a Node package.

## Goals

- No `.mjs` test, check or runner remains under `scripts/`. The hosted egress collector
  `qualify_response_egress.mjs` stays: it is a tool, not a test (Resolved Question 1).
- No shell script under `scripts/` contains assertion logic, except `run_test_nonzero.sh`
  (see Decisions).
- `run_tests.sh` runs every step of the `host-tests` job in `test.yml`, apart from an explicit
  allowlist. An allowlist entry must name its reason, and only three reasons are accepted:
  the step needs Linux, needs Docker, or needs network access or credentials (for example the
  `gh attestation verify` download). Steps that need Python or Node still run locally. A harness
  test enforces this. `format.yml` (fmt, Clippy, docs lint) stays outside `run_tests.sh`; CLAUDE.md
  lists those gates separately.
- The `scripts/package.json` tooling package and its lockfile are deleted.
- One pull request, with one commit per converted unit so a reviewer can step through it.

## Non-Goals

- Converting launchers, installers or setup scripts (listed below).
- Converting the celld-store service tests (`services/celld-store/test/`). They test
  JavaScript code with a controlled clock and access to internal helpers that Rust cannot reach.
- Converting `crates/edgezero-test-harness/fixtures/reusable-app/crates/fixture-cloudflare/serve.cjs`.
  Cloudflare's local runtime ships only as a Node package, and the `wrangler dev` CLI
  would bring back the compressed-body decoding problem the harness README records.
- Moving the `check_no_nested_app_config` binary out of `edgezero-cli`. It is already Rust,
  and moving it would remove the public `nested-app-config-check` feature.
- Anything under `.github/actions/*/tests/`.
- Any production code or runtime behavior change.

## Anti-Goals

The work fails, even if it compiles and CI is green, if:

- A converted check passes on an input the old script rejected.
- A behavioral check is replaced by a source-presence check (the consolidation plan's invariant).
- An old script survives as a compatibility wrapper, or a second implementation remains.
- A Linux- or Docker-only proof reports a pass on a host where it could not run.
- `run_tests.sh` can drift from CI again without a test failing.

## Constraints

- Harness invariants from its README and the consolidation plan hold: static checks start no
  provider runtime and create no fixture run, the harness is built once per CI job, and there
  is no nested Cargo invocation from a guard.
- The harness is a separate Cargo workspace with its own lockfile, and it is test tooling,
  not a shipped crate. Its normal dependencies are `toml`, `sha2`, `serde_json`, `rustls`,
  `rcgen`, `nix` and process/network crates; `syn`, `quote` and `serde_yaml_ng` are
  dev-dependencies only. Converted checks run inside the harness binary, so the builder may
  promote `syn` and `serde_yaml_ng` to normal dependencies and add `regex` (designer call, see
  below). No dependency is added to any shipped EdgeZero crate. Test-only dependencies of
  workspace crates may be added; prefer versions the root workspace already pins
  (`rustls`, `tokio-rustls`).
- `scripts/test_integration.sh` is named by 219 acceptance-inventory commands and
  `scripts/run_test_nonzero.sh` by 199. Both paths stay.
- Inventory identities, source and criterion digests, criterion text and planned/ready
  statuses do not change. The only inventory edits are the `command` fields of the five
  planned legs that name the Node docs checker (`EZ-25/acceptance/01`, `02`, `03`, `05`,
  `05b`). Leg `05b` binds sentinel `outbound_docs_checker_rejects_drift`, so a Rust test with
  that exact name must exist. Its command currently names a file that does not exist. The new
  commands keep today's scope: they run the docs-contract selector only, even though the frozen
  criterion text of `05`/`05b` also mentions the legacy-API scanner and the docs formatter.
  Changing `command` does not disturb the reviewed-leg digest, which hashes only leg keys
  (`src/evidence/cutover/catalog.rs`).
- Required CI job and check names do not change.
- Existing CI pins (toolchain, Viceroy, Spin, Wrangler, `celld 0.6.3`, Docker image digests) do not change.
  The demo smoke port adds one new pin, `wasm-bindgen-cli` 0.2.129, which app-demo's lockfile requires.
- Some proofs only run on Linux (the celld TLS proof) or need Docker (AWS emulators, celld fleet,
  geo KV). On other hosts they must fail or report unverified, never pass.
- Historical documents under `docs/superpowers/` are not rewritten. Live guides are updated.

## Approaches For Static Checks

**A. Subcommands of the harness `check` command (chosen).** `check dependencies`,
`check forwarding` and `check image-optimizer` already work this way. Each converted check is a
module under `src/checks/` with colocated tests and a selector. `check` with no selector runs all
of them, so CI and `run_tests.sh` call the same single command. Inventory legs get a command to name.

**B. Plain `#[test]` functions in the harness crate.** Less argument handling, but running a check
against the repository and testing the checker itself become the same test run, and inventory legs
would name test filters instead of commands. Rejected because it breaks the existing precedent.

**C. `#[test]` functions in workspace crates.** `cargo test --workspace` would run them for free,
but repository-wide scans have no owning crate, and parsers would leak into the production
workspace the harness was separated to protect. Rejected.

The requester asked to convert as much as reasonable and left this choice to the designer, who picked A.

## Disposition Of Every File In `scripts/`

### Stays As A Script

| File | Why it stays | Change |
| --- | --- | --- |
| `qualify_response_egress.mjs` | Hosted evidence collector whose wire behavior comes from Node (Resolved Question 1) | None. Its Node test moves to Rust |
| `test_integration.sh` | Builds and starts the harness | None |
| `run_tests.sh` | Local entry point named by CLAUDE.md and docs | Replace `node` lines with harness calls. Run every check through `scripts/test_integration.sh check`. Add the CI checks it skips today |
| `run_test_nonzero.sh` | Wraps cargo test with a nonzero-count guard. 199 inventory bindings | None. Its Node tests move to Rust |
| `check_shared_dep_pins.sh` | Only launches three existing Rust tests | None |
| `ci_viceroy.sh` | CI setup before the harness runs | None. Its Node tests move to Rust |
| `run_coverage.sh` | Wraps `cargo llvm-cov` | None |
| `install-actionlint.sh`, `install-yq.sh` | Run in the deploy-action workflow, which has no Rust toolchain | None |

### Becomes A Harness `check` Selector

| File | Notes |
| --- | --- |
| `check_no_placeholder_pins.sh` | grep gate over pin tests |
| `check_no_legacy_typed_reads.sh` | grep gate over handler usage and nested `AppConfig` |
| `check_outbound_legacy_api.sh` and `check_outbound_legacy_api.test.mjs` | 1,232-line `git grep` scanner. Keep `git grep` as the scan source so tracked-file scope is unchanged. The Node tests become colocated Rust tests |
| `check_outbound_docs_contract.mjs` | 2,979 lines, currently untested. The port adds tests, including `outbound_docs_checker_rejects_drift`. Use the `regex` crate so patterns port one for one; JavaScript `\b` and `\w` are ASCII, so use ASCII-mode classes where the JS relied on that |
| `check_geo_dependency_contract.sh`, `check_native_store_dependency_contract.sh`, `portable_dependency_checks.sh` and `portable_dependency_checks.test.mjs` | Fold into the existing dependency checks. They use `cargo tree` output on isolated graphs; keep that source and the offline/locked flags |
| `check_adapter_feature_matrix.sh` | Takes `<adapter> <native\|target>`. The harness CI runner already shells out to it (`src/runners/ci.rs`, `src/runners/ci/platforms.rs`); it calls the Rust function directly afterwards |

### Becomes Harness Rust Tests

| File | Notes |
| --- | --- |
| `ci_tooling.test.mjs` | Workflow YAML assertions, `run_tests.sh` behavior and `ci_viceroy.sh` cache/identity behavior. Parse workflows with `serde_yaml_ng`, keeping duplicate-key and malformed-YAML rejection. Drive the shell scripts as subprocesses with the same fakes. Extend the local/CI parity test to cover every check step in the `host-tests` job, with a reasoned allowlist for Linux/Docker-only steps |
| `run_test_nonzero.test.mjs` | Drive `run_test_nonzero.sh` as a subprocess, keeping every case |

### Becomes A Harness Suite

| File | Notes |
| --- | --- |
| `smoke_test_kv.sh`, `smoke_test_config.sh`, `smoke_test_secrets.sh`, `smoke_test_config_key_override.sh`, `spin_version_guard.sh` | A demo smoke phase against `examples/app-demo` for all four adapters, run in CI. Reuse the harness's existing runtime launchers rather than `fastly compute serve` or a global `wrangler`. Keep `app-demo-cli` (`config push`, `--key`, `--local`, `serve`) as real subprocesses: it is part of what is tested. The Spin version floor joins the harness's existing Spin tool checks. The Spin Cloud section (today gated by `SKIP_SPIN_CLOUD_SMOKE`) needs a Fermyon login, which CLAUDE.md forbids in tests. Port it with a fake `spin` executable on `PATH` that records the `spin cloud key-value set` call, so the Cloud dispatch is still asserted without credentials |
| `qualify_response_egress.test.mjs` | Decision 1: the collector `qualify_response_egress.mjs` stays in Node. Its test moves into the harness and drives the collector as a subprocess, like the shell scripts that stay |

### Moves To The Owning Crate

| File | New home |
| --- | --- |
| `celld_store_tls_terminator.mjs` | A Rust TLS proxy in `crates/edgezero-cli/tests/support/celld_tls_proxy.rs`, shared by the celld generated proof and the geo KV proof. Removes the Node prerequisite from both |
| `run_native_celld_integration.mjs` and its test | Binary checks (pinned `celld 0.6.3`, not a modified build, executable unchanged during the run) move into the Rust proofs. `stock_records_interop.rs` already checks the version. CI calls the cargo tests through `run_test_nonzero.sh` |
| `run_celld_store_fleet_proof.mjs` and its test | An ignored test in `crates/edgezero-store-celld/tests/`, beside `stock_records_interop.rs`. It reads `applyWindowMs` from `services/celld-store/src/index.js` rather than copying it. Local-only, as today |
| `native_aws_test_admin.mjs` and its test | Rust emulator administration used by `crates/edgezero-cli/tests/native_aws_emulator_proof.rs` and by the geo KV proof |
| `run_native_aws_integration.mjs` and its test | Container lifecycle (pinned image digests, loopback-only published ports) moves into the Rust proof. The advisory `native-aws-emulator` CI job calls cargo directly and drops Node |
| `run_geo_kv_integration.mjs` and its test | An ignored test in `examples/geo-kv-prototype/tests/` (a separate workspace). Local-only, as today |

### Deleted

`scripts/package.json` and `scripts/package-lock.json`. `ci_tooling.test.mjs` is the only
importer of the `yaml` package.

## CI And Docs Changes

- `host-tests`: individual check steps collapse into the existing
  `scripts/test_integration.sh check` step. Node stays in this job only for
  `services/celld-store/test`.
- `native-aws-emulator`: drops `setup-node`.
- `adapter-wasm-tests`: keeps Node for Cloudflare. Gains the demo smoke phase.
- Live guides that show `node scripts/...` commands (`docs/guide/native-celld-stores.md`,
  `docs/guide/native-aws-stores.md`, `docs/guide/native-geo.md`), the harness README, SUITES,
  the qualification runbook, CLAUDE.md and the consolidation plan's Task 3 checklist are updated.

## Verification

- Before deleting a script, record its failure cases. Each becomes a Rust test.
- Write one differential script for the static checks. It applies each recorded mutation to a
  scratch copy of the tree and runs the old and new check, requiring the same pass/fail result.
  Run it before deleting the old scripts and keep its output for the PR.
- Compare test counts per converted file: Node cases before, Rust cases after.
- Baseline on `main` at e0bf8402 (macOS, Rust 1.98.1): harness 694 passed / 4 ignored; workspace
  3,256 passed / 7 ignored; Node script tests 251 passed with `EDGEZERO_TEST_HARNESS_BIN` set
  (41 inventory-guard cases fail without it, as designed); `check` and all six standalone guards pass.
- Run the five CLAUDE.md gates, harness tests and strict Clippy, `scripts/test_integration.sh check`,
  and the full `scripts/run_tests.sh` with the repaired `VICEROY_BIN`.
- Linux- and Docker-only proofs are verified in CI. Local macOS results for them are reported
  separately and never counted as passes.

## Designer Calls For Review

- Option A for static checks.
- `run_test_nonzero.sh` keeps its shell logic. Rewriting it would touch 199 reviewed inventory commands.
- `check_shared_dep_pins.sh` stays, because it only launches Rust tests.
- The nested `AppConfig` checker stays in `edgezero-cli`.
- The demo smoke tests use the harness's runtime launchers.
- The harness may add `regex` and promote `syn` and `serde_yaml_ng` to normal dependencies.
- `run_tests.sh` parity excludes a `host-tests` step only for Linux, Docker, or network/credentials.
- The Spin Cloud smoke runs against a fake `spin` on `PATH`.
- The five inventory commands keep their current, narrow scope.

## Resolved Questions

Both were settled on 2026-12-09 in favor of the recommended option.

1. **Hosted egress collector (decided: keep in Node, move its test).** `qualify_response_egress.mjs` records how a deployed origin
   behaves when a client stops reading, reads slowly or disconnects. Its wire behavior comes
   from Node internals (`https.request` with `agent: false`, buffering before backpressure,
   chunk boundaries that set the pause count, and how `destroy()` closes the connection).
   The Rust validator only checks action, end state, result and a nonzero pause count. A Rust
   client that satisfies the validator could still change future hosted evidence. Options:
   - Keep the collector in Node and move its test into the harness as a subprocess test
     (recommended; consistent with "a script with a job stays").
   - Port it, after first characterizing the Node client against a local TLS server and
     proving the Rust client matches on the wire. That needs a root-certificate source the
     harness does not have today.
2. **Smoke scripts have drifted (decided: update stale assertions, list each change).** A run on e0bf8402 (macOS) passed 3 of 13 script/adapter
   combinations. The Fastly and Cloudflare failures came from the local tools (Fastly CLI
   16.0.0 instead of 17.2.0, no `wrangler` version set). The rest are stale assertions:
   - The secrets scripts expect the 500 body to contain "required secret is not configured";
     the app now sanitizes that body and only logs the text.
   - `config push` now requires `--yes` without a TTY; `smoke_test_config.sh spin` does not pass it.

   Options: update each assertion to today's intended behavior while porting, listing every
   change in the PR (recommended), or treat each mismatch as an app-demo defect and fix the app.

## Refinements From Planning

The implementation plan (`docs/superpowers/plans/2026-12-09-test-scripts-to-rust.md`) settles the
builder's choices and records every further refinement in its "Appendix: Spec Deltas". The ones
that change this document's statements:

- `check feature-matrix` stays out of `check` with no selector, because it runs 32 `cargo check`
  builds. CI and `run_tests.sh` call it explicitly.
- Changing the five inventory `command` fields also changes the inventory file hash pinned in
  `H/src/evidence/cutover/reviewed_tests.rs`, and two tasks change functions whose fingerprints are
  pinned in `reviewed_owners.json`. Both are reviewed updates, flagged in the PR.
- `host-tests` steps that only check out, cache, install toolchains, read pins or upload artifacts
  are a closed, named setup list. They run no test or check, so they need no allowlist reason.
- Demo smoke runs as `--suite demo-smoke`, the last phase of each adapter's `--suite ci`.
  Cloudflare runs on the pinned request-fidelity `wrangler dev`, because `serve.cjs` needs a
  Miniflare export that CI's Wrangler lacks.
- Porting the smoke tests found two product defects: Spin does not read the config that
  `config push --local` writes when the runtime config label has no `path` (D1), and
  `config diff` does not detect Spin Cloud (D2). By default the suite works around D1 in its own
  staged copy and drops the one D2 assertion; fixing either is an opt-in plan task.

## Left To The Builder

- Selector and module names.
- Whether the geo and native-store dependency checks join `check dependencies` or get their own selectors.
- Where the shared AWS emulator administration code lives so that both `edgezero-cli` tests
  and the geo-kv-prototype workspace can use it.
- Whether demo smoke is a phase of `--suite ci` or a separate suite with its own CI step. A phase
  inside `ci` gives local/CI parity without new steps.
