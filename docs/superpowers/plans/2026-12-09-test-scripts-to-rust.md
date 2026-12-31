# Move Test Scripts Into Rust Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Move every test, check and test runner under `scripts/` into Rust, leaving only launch, install, setup and tool scripts there. Pin the file set of `scripts/` in a harness test, and make `scripts/run_tests.sh` run what the `host-tests` CI job runs.

**Architecture:** Repository-wide checks become selectors of the harness `check` command. Tests of the scripts that stay become harness Rust tests (`src/tooling/` and `tests/`). The app-demo smoke scripts become a demo-smoke phase of each adapter's `--suite ci`. Provider proofs and the Axum container Docker proofs move into the crates that own the code, sharing test support under `crates/edgezero-cli/tests/support/`. The Axum container setup helper moves next to the recipe it serves. Each converted unit is one commit, and the old script is deleted only after it is shown to reject every mutation the Rust tests use.

**Tech Stack:** Rust 1.100.1 (edition 2024), the standalone `edgezero-test-harness` workspace (`serde_yaml_ng`, `regex`, `sha2`, `tempfile`), `rustls`/`tokio-rustls` for test TLS, Bash and Node only where they are the code under test, GitHub Actions.

**Spec:** `docs/superpowers/specs/2026-12-09-test-scripts-to-rust-design.md` (revision based on `main` at `0e595df3`).

**Issue / PR:** #579 / #580 on IABTechLab/edgezero, branch `worktree-test-scripts-to-rust`.

## Global Constraints

- `H` means `crates/edgezero-test-harness`.
- **Base.** Line numbers are at `0e595df3`. Once an earlier task has edited a file, find the step, function or line by name or text. Tools at the base: Rust 1.100.1, Node 26.15.0, Viceroy 0.23.0 (the Fastly suite and `run_tests.sh` need the repaired `VICEROY_BIN`, see `patches/viceroy/README.md`), Spin 4.3.1, Fastly CLI 17.3.0.
- **No machine-local paths** in the plan, code, commit messages or PR text. Recorded evidence goes in the PR description; the plan names the step that produces it.
- **Baselines** (harness, workspace and Node pass counts) are recorded at execution start on the base (T1 Step 1), never copied from an earlier base. Counts marked "Expected" are static counts at `0e595df3`.
- **No production change.** No shipped crate's code or runtime behavior changes. The only edit under a shipped crate's `src/` is comment-only: `crates/edgezero-adapter-spin/src/cli/push_local.rs:69` (T12d) names the harness's pinned Spin tool check instead of `spin_version_guard.sh`. Test-file comments that name a retired script are reworded: `crates/edgezero-core/tests/canonical_form_pins.rs:4` (T2, comment only), `crates/edgezero-cli/tests/celld_generated_proof.rs` (T8: module doc, both ignore reasons, the line 792 comment) and `crates/edgezero-cli/tests/native_aws_emulator_proof.rs` (T10: module doc, the `Process` comment at lines 145-146, the `record_table_admin` comment at lines 1087-1089, both ignore reasons). Demo smoke seeds `demo_api_token` on every boot (T12b, change 4), a test setup change listed in the PR. No dependency is added to a shipped crate. Test-only dependencies of workspace crates may be added, preferring versions the root workspace pins. The harness may add `regex = "=1.13.2"` (T3), the version the root `Cargo.lock` resolves (the root workspace declares `regex = "1.13.1"`), and promote `syn` and `serde_yaml_ng` to normal dependencies only where a check needs them at runtime; `H/src/tooling/` keeps using dev-dependencies.
- **Static checks** start no provider runtime, create no fixture run and run no nested Cargo. The exceptions are `cargo tree` in the dependency checks and `cargo check` in `check feature-matrix`, as before.
- **Stable entry points.** `scripts/test_integration.sh` (219 inventory commands) and `scripts/run_test_nonzero.sh` (199) keep their paths and behavior. The inventory changes only in the `command` fields of `EZ-25/acceptance/01`, `02`, `03`, `05` and `05b` (T7).
- **Reviewed exceptions.** The PR description lists, for explicit review: the inventory-file sha256 pin in `H/src/evidence/cutover/reviewed_tests.rs` and the five inventory `command` edits (T7); the `reviewed_owners.json` fingerprint of `src/runners/ci.rs:run`, changed by T5 and again by T12b, which lands second and recomputes it; the fingerprints of `src/main.rs:parse_from` and `src/main.rs:run` (T12b); and the comment-only edits and `demo_api_token` seeding above.
- **CI.** Required job and check names do not change. Existing pins do not change, and no pin is added (`wasm-bindgen` is 0.2.130 in all four lockfiles, which CI already installs).
- **History.** `docs/superpowers/` is not edited, except the Task 3 checklist of the consolidation plan (T13).
- **Commit recipe.** One commit per task, except where a live run must sit between conversion and deletion: T8 and T14b land as two commits. Delete with `git rm <path>` before rerunning any check. Stage with directory pathspecs (`git add -A crates/edgezero-test-harness scripts .github docs`, plus any other directory or top-level file the task touched), never by naming a deleted path. Commit messages are imperative and sentence case, with no AI byline, `Co-Authored-By` trailer or "Generated with" footer.
- **Inventory and retired guard.** `H/src/tooling/scripts_inventory.rs` (T1) lists every tracked file under `scripts/`: `KEPT` (path, kind, reason) or `PENDING` (path, task id). A task that deletes or moves a file under `scripts/` does three things in the same commit: removes its `PENDING` entry, appends its old path to `RETIRED_SCRIPTS` (`H/src/tooling/workflows.rs`), and removes every live caller. `retired_scripts_have_no_live_callers` scans every tracked file except `docs/superpowers/**`, `docs/audits/**`, `CHANGELOG.md` and `H/src/tooling/**`. T13 asserts `PENDING` is empty.
- **Workflow assertions.** A task that edits `.github/workflows/*.yml` or `scripts/run_tests.sh` updates the matching assertion in `H/src/tooling/` in the same commit (list in T1).
- **Old-to-new evidence.** Before a script is deleted, the task records its rejected inputs (a mutation table). Each is a failing fixture or mutation of the Rust tests, and the old script is shown to reject it too. Results go in the PR description.
- **Live proofs.** Before `git rm` of an original that proves live behavior (Linux celld TLS, celld fleet, AWS emulators, geo KV, Axum container Docker smoke and Compose), the task records one green run of the replacement where the original ran: Linux, Docker, the official `celld 0.6.3`, or the `axum-container` native job on the branch. Without such a host the original stays and execution stops at that task: the PR says so and is not ready, and the requester decides whether to provide a host or to narrow the scope through an amended spec. Until then T13's `no_script_awaits_conversion` fails, so the PR cannot be completed.
- **Empty scans fail.** Every scanner and walk errors when its scan set is empty or a pathspec matches no tracked file, and each has a test for it.
- **Host-specific proofs** fail or report unverified on other hosts, never pass. macOS results for Linux- or Docker-only proofs are reported separately. A macOS failure caused by a fixture bug is a defect to report, not a skip.
- **Labels.** No process labels (task, phase, round, PR numbers) in code comments or test names; `PENDING`'s task ids are the one data exception, and T13 empties it. Keep a comment only for a non-obvious why.
- **Gates.** For the harness: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml`, `cargo clippy --locked --manifest-path crates/edgezero-test-harness/Cargo.toml --all-targets -- -D warnings`, `cargo fmt --manifest-path crates/edgezero-test-harness/Cargo.toml --all -- --check`. Tasks touching workspace crates also run the six CLAUDE.md gates. From T6 on, also `scripts/test_integration.sh check`.

## Task Order And Dependencies

Dependencies are direct: the tasks whose output a task's Consumes names. Run in table order.

| Task | Converts, moves and deletes | Depends on |
| --- | --- | --- |
| T1 | Ports `ci_tooling.test.mjs` (44 cases), `run_test_nonzero.test.mjs` (136) and `qualify_response_egress.test.mjs` (2) and deletes them. Creates the `scripts/` inventory and the retired-script guard. Leaves `scripts/package.json`, its lockfile and the Dependabot entry to T14a | – |
| T2 | `check_no_placeholder_pins.sh` → `check placeholder-pins` | T1 |
| T3 | `check_no_legacy_typed_reads.sh` → `check legacy-typed-reads`; adds `regex` | T1, T2 (`rust_sources`, `file_tree`, usage string) |
| T4 | `check_geo_dependency_contract.sh`, `check_native_store_dependency_contract.sh`, `portable_dependency_checks.sh` and its `.test.mjs` → `check geo-dependencies`, `check native-store-dependencies`; deletes `tooling::native_store_contract` | T1, T3 (`regex`, usage string) |
| T5 | `check_adapter_feature_matrix.sh` → `check feature-matrix` (not run by bare `check`); the CI runner calls Rust | T1, T4 (usage string) |
| T5b | `check_ci_gate_docs.sh` and `test_ci_gate_docs.sh` (14 cases) → `check ci-gate-docs`, run by bare `check`; deletes the "Local CI gate documentation agrees" step | T1, T2 (`file_tree`), T3 (`regex`), T5 (usage string) |
| T6 | `check_outbound_legacy_api.sh` and its `.test.mjs` → `check legacy-outbound-api`; adds `checks/text.rs` | T1, T3 (`regex`), T5b (usage string) |
| T7 | `check_outbound_docs_contract.mjs` → `check docs-contract`; edits the five inventory commands | T1 (`sha256_hex`), T3 (`regex`), T6 (`text.rs`, usage string) |
| T8 | `run_native_celld_integration.mjs` and its `.test.mjs`; Rust TLS proxy in `crates/edgezero-cli/tests/support/` | T1 |
| T9 | `run_celld_store_fleet_proof.mjs` and its `.test.mjs` → ignored Rust test; `owned_resources.rs` | T1 |
| T10 | AWS emulator administration and runner logic → Rust (`local_aws.rs`); deletes nothing | T1 (`workflow`, `steps`, `run_text`, `has_word`), T9 (`owned_resources.rs`) |
| T11 | `run_geo_kv_integration.mjs` and its `.test.mjs` → ignored Rust test; deletes `celld_store_tls_terminator.mjs`, `native_aws_test_admin.mjs`, `run_native_aws_integration.mjs` and their `.test.mjs` files; renames "Native provider integration runner tests" to "EdgeZero store service tests" | T1, T8, T9, T10 |
| T12a | `spin_version_guard.sh` logic → the pinned Spin tool check | – (its Consumes names only base items) |
| T12b | Demo smoke suite (kv, config, secrets, two invariants), run as the last phase of `--suite ci`; ends with a branch CI gate | T1 (`workflow`, `steps`, `run_text`), T5 (`ci.rs:run` and its fingerprint), T12a (`pinned_tool`) |
| T12c | Key-override, Fastly chunk-pointer and Spin Cloud legs; ends with a branch CI gate | T12b |
| T12d | Deletes the four `smoke_test_*.sh`, `spin_version_guard.sh` and the three `lib/` files; deletes the "Smoke backup helper unit tests" step; renames "ShellCheck smoke scripts" to "ShellCheck scripts" over `scripts/*.sh`; rewords the `push_local.rs:69` comment | T1, T12a, T12b, T12c |
| T14a | Moves `axum_container_helpers.mjs`, `tests/axum_container_tar.mjs`, `package.json` and `package-lock.json` (now `smol-toml` only) to `examples/container-publishing/`, with the recipe-module JavaScript cases; moves the Dependabot npm entry | T1 |
| T14b | Commit 1: the two Docker smoke scripts' logic and their Node cases → `crates/edgezero-cli/tests/axum_container_proof/`; handoff, workflow, pin and fixture cases → harness tests; the handoff runs the Rust proofs; deletes the six `scripts/tests/test_axum_container_*.test.mjs`. Commit 2, after a recorded green `axum-container` native run on amd64 and arm64: deletes `test_generated_axum_container.sh` and `test_axum_container_deployment.sh` | T1, T9 (`owned_resources.rs`), T10 (`published_endpoint`), T14a |
| T13 | `run_tests.sh` parity with `host-tests`; prints the allowlist and `DEMO_SMOKE_CI_EXCLUSIONS`; `PENDING` empty; README, SUITES, CLAUDE.md, consolidation checklist | every task: T1–T12d, T14a and T14b's second commit (copies the final `host-tests` job, needs `PENDING` empty, reads T12b's `DEMO_SMOKE_CI_EXCLUSIONS`) |

## Context Per Task

Every task reads Global Constraints and Review Focus. An implementer starting cold on a task also reads:

| Tasks | Shared section |
| --- | --- |
| T1, T13 | none |
| T2, T3, T4, T5, T5b | [Shared context for T2–T7: the `check` usage string and shared rules](2026-12-09-test-scripts-to-rust/static-checks-t2-t5b.md#shared-context-for-t2t7-the-check-usage-string-and-shared-rules) |
| T6, T7 | that section and [Shared context for T6 and T7: porting rules](2026-12-09-test-scripts-to-rust/outbound-scanners-t6-t7.md#shared-context-for-t6-and-t7-porting-rules) |
| T8, T9, T10, T11 | [Shared context for T8–T11: provider test support](2026-12-09-test-scripts-to-rust/provider-proofs-t8-t11.md#shared-context-for-t8t11-provider-test-support) |
| T12a, T12b, T12c, T12d | [Shared context for T12: demo smoke](2026-12-09-test-scripts-to-rust/demo-smoke-t12.md#shared-context-for-t12-demo-smoke) |
| T14a, T14b | [Shared context for T14: Axum container set](2026-12-09-test-scripts-to-rust/axum-container-t14.md#shared-context-for-t14-axum-container-set) |

## Review Focus

Seven conditions that no task's ordinary tests would catch, most likely first, each pinned by a named test or step.

- **A check that scans nothing passes.** A moved directory, wrong root or pathspec typo empties the scan set, and the check reports clean. Expected: an error naming the empty scan. Pinned by `scripts_directory_matches_the_inventory` and `retired_scripts_have_no_live_callers` (T1: both error on an empty `git ls-files`, and the guard asserts its walk reaches `test.yml`, `H/src/runners/ci.rs` and the inventory JSON). Also pinned by `placeholder_scan_with_no_pin_files_is_an_error` (T2), `legacy_typed_read_scan_with_no_sources_is_an_error` (T3), `every_pathspec_and_active_surface_matches_a_tracked_file` (T6) and `missing_guide_file_is_an_error` (T7).
- **A hand-ported docs-contract phrase drifts.** A mistyped or dropped phrase in the 2,988-line port weakens the check and stays green. Expected: the port is checked item by item. Pinned by T7's phrase lists, extracted mechanically from the Node checker and pinned by digest, and T7's generated differential: append each forbidden phrase and remove each required one, and both checkers fail with the same message group. Also by the sentinel `outbound_docs_checker_rejects_drift` (leg `05b`).
- **A ported scanner matches its own module.** A retired spelling in a new check module's literals, comments, test names or identifiers trips the legacy scanner, and a module that is not yet tracked hides it from the real check. Expected: every `.rs` file under `H/src/checks/` passes all 12 grep rules, the tuple scanner and the forms scanner. Pinned by `checks_sources_pass_every_legacy_rule` (T6; it covers T7's modules and every later check module) and by the `git add -N` before the real check in T6 and T7 Step 4.
- **An original is deleted before its replacement ran where the original ran.** An ignored proof that compiles, or a smoke phase wired into required checks, can be green without touching the provider. Expected: a recorded green run on the original's host before `git rm`, or the original stays and execution stops. Pinned by the recorded-run steps of T8 (Linux celld TLS), T9 (official `celld 0.6.3`), T10 and T11 (Docker emulators, geo KV) and T14b (the native job on amd64 and arm64, before commit 2). Also by the branch CI runs with per-adapter demo-smoke timings at T12b Step 8 and T12c Step 6, which come before T12d deletes the smoke scripts.
- **A demo-smoke leg that never ran in CI lands in a required check.** The phase is new in every adapter's `--suite ci`: Cloudflare, Fastly and Spin run it inside the required `adapter-wasm-tests` checks and Axum inside `host-tests`. Expected: green branch runs of all four, with each `demo-smoke` phase's `elapsed_ms` and the job's wall time recorded, before the next task starts. A leg that cannot go green becomes an issue-linked `DEMO_SMOKE_CI_EXCLUSIONS` entry that the CI phase records as `excluded` and `run_tests.sh` prints, never a silent skip, and T12d still needs a recorded green standalone run of that leg. Pinned by the gates at T12b Step 8 and T12c Step 6, `demo_smoke_ci_exclusions_name_an_issue_and_a_known_adapter` (T12b) and `run_tests_prints_every_demo_smoke_ci_exclusion` (T13).
- **An interrupted proof leaves containers, images, networks or celld processes behind.** Expected: everything is released after SIGKILL or Ctrl-C of the test process. Pinned by the reaper's end-to-end test `killed_owner_releases_everything_it_registered` and by `dropping_owned_resources_releases_groups_containers_networks_and_work` (T9), reused by T10, T11 and T14b. T14b adds `reaper_removes_owned_images_after_the_owner_dies` for images.
- **A local run reports a step that did not run, or a macOS fixture bug becomes a Linux-only exemption.** Expected: `run_tests.sh` prints every allowlisted step and reason, `NeedsLinux` covers only `cfg(target_os = "linux")` code or Linux-only binaries, and other OS failures are reported as defects. Pinned by `parity_requires_the_not_run_list_to_match_the_allowlist` and T13 Step 5.

## Where each task lives

Tasks are listed in execution order. Each group file starts with its shared context and ends with its verified facts.

| Task | Title | Group file |
| --- | --- | --- |
| T1 | Port the CI tooling, sentinel-guard and egress-collector tests, and pin `scripts/` | [tooling-t1-t13.md](2026-12-09-test-scripts-to-rust/tooling-t1-t13.md#task-t1-port-the-ci-tooling-sentinel-guard-and-egress-collector-tests-and-pin-scripts) |
| T2 | `check placeholder-pins` | [static-checks-t2-t5b.md](2026-12-09-test-scripts-to-rust/static-checks-t2-t5b.md#task-t2-check-placeholder-pins) |
| T3 | `check legacy-typed-reads` | [static-checks-t2-t5b.md](2026-12-09-test-scripts-to-rust/static-checks-t2-t5b.md#task-t3-check-legacy-typed-reads) |
| T4 | `check geo-dependencies` and `check native-store-dependencies` | [static-checks-t2-t5b.md](2026-12-09-test-scripts-to-rust/static-checks-t2-t5b.md#task-t4-check-geo-dependencies-and-check-native-store-dependencies) |
| T5 | `check feature-matrix` | [static-checks-t2-t5b.md](2026-12-09-test-scripts-to-rust/static-checks-t2-t5b.md#task-t5-check-feature-matrix) |
| T5b | `check ci-gate-docs` | [static-checks-t2-t5b.md](2026-12-09-test-scripts-to-rust/static-checks-t2-t5b.md#task-t5b-check-ci-gate-docs) |
| T6 | `check legacy-outbound-api` | [outbound-scanners-t6-t7.md](2026-12-09-test-scripts-to-rust/outbound-scanners-t6-t7.md#task-t6-check-legacy-outbound-api) |
| T7 | `check docs-contract` | [outbound-scanners-t6-t7.md](2026-12-09-test-scripts-to-rust/outbound-scanners-t6-t7.md#task-t7-check-docs-contract) |
| T8 | celld TLS proxy and official-release checks in the Rust proofs | [provider-proofs-t8-t11.md](2026-12-09-test-scripts-to-rust/provider-proofs-t8-t11.md#task-t8-celld-tls-proxy-and-official-release-checks-in-the-rust-proofs) |
| T9 | celld fleet proof as an ignored Rust test | [provider-proofs-t8-t11.md](2026-12-09-test-scripts-to-rust/provider-proofs-t8-t11.md#task-t9-celld-fleet-proof-as-an-ignored-rust-test) |
| T10 | AWS emulator administration and container lifecycle in Rust | [provider-proofs-t8-t11.md](2026-12-09-test-scripts-to-rust/provider-proofs-t8-t11.md#task-t10-aws-emulator-administration-and-container-lifecycle-in-rust) |
| T11 | Geo KV proof as an ignored Rust test, and the last provider script deletions | [provider-proofs-t8-t11.md](2026-12-09-test-scripts-to-rust/provider-proofs-t8-t11.md#task-t11-geo-kv-proof-as-an-ignored-rust-test-and-the-last-provider-script-deletions) |
| T12a | Spin version floor in the pinned Spin tool check | [demo-smoke-t12.md](2026-12-09-test-scripts-to-rust/demo-smoke-t12.md#task-t12a-spin-version-floor-in-the-pinned-spin-tool-check) |
| T12b | `--suite demo-smoke` (kv, config, secrets, invariants) in every adapter's CI suite | [demo-smoke-t12.md](2026-12-09-test-scripts-to-rust/demo-smoke-t12.md#task-t12b---suite-demo-smoke-kv-config-secrets-invariants-in-every-adapters-ci-suite) |
| T12c | Key-override rows, Fastly chunk-pointer leg and Spin Cloud leg | [demo-smoke-t12.md](2026-12-09-test-scripts-to-rust/demo-smoke-t12.md#task-t12c-key-override-rows-fastly-chunk-pointer-leg-and-spin-cloud-leg) |
| T12d | Differential, then delete the smoke scripts | [demo-smoke-t12.md](2026-12-09-test-scripts-to-rust/demo-smoke-t12.md#task-t12d-differential-then-delete-the-smoke-scripts) |
| T14a | Move the container helper, its package and the recipe's JavaScript tests next to the recipe | [axum-container-t14.md](2026-12-09-test-scripts-to-rust/axum-container-t14.md#task-t14a-move-the-container-helper-its-package-and-the-recipes-javascript-tests-next-to-the-recipe) |
| T14b | Rust container proofs, harness ports and handoff wiring | [axum-container-t14.md](2026-12-09-test-scripts-to-rust/axum-container-t14.md#task-t14b-rust-container-proofs-harness-ports-and-handoff-wiring) |
| T13 | Make the local runner reproduce the host-tests job | [tooling-t1-t13.md](2026-12-09-test-scripts-to-rust/tooling-t1-t13.md#task-t13-make-the-local-runner-reproduce-the-host-tests-job) |

## Appendix: Spec Deltas

What the plan adds to or changes from the spec, by task group. Deltas the revised spec now states itself are left out.

### T1 and T13

- **`run_test_nonzero` port (T1):** two integration targets, `H/tests/run_test_nonzero.rs` (135) and `H/tests/run_test_nonzero_streaming.rs` (1). Forty-one cases need `CARGO_BIN_EXE_edgezero-test-harness`, which Cargo sets only for integration targets. The streaming case has its own target so that no other guard run competes with its 3 s deadline.
- **Tooling package (T1, T14a):** T1 deletes the only `yaml` importer and the `host-tests` and local installs, but leaves the scripts package and its Dependabot entry for `smol-toml` until T14a moves them.
- **Replaced Node cases (T1):** "tooling dependencies are locked…" becomes `script_tooling_package_is_locked_and_no_longer_installed_by_host_tests`, keeping the package-set and lock assertions; T14a deletes it. "tooling install failure prevents…" becomes `tooling_guards_run_in_the_workspace_harness_tests_ci_and_locally`.
- **Egress collector test (T1):** calls `validateTarget` through an inline import shim. No network access is needed and the collector is not edited.
- **Scripts inventory (T1):** `kept_scripts_are_not_tests_or_checks` enforces the rule that no test or check is kept as a kept kind, by file name with three reviewed exceptions.
- **Retired-name guard (T1, extends):**
  - It covers every tracked file outside the exclusions.
  - From the inventory JSON it reads only `command` fields, because frozen criterion text names retired scripts.
  - It matches an entry by bare file name when that name is unique, otherwise by full path.
- **Parity (T13, extends):** `SETUP` is closed. Each step's lines must sit in their own section, in CI order. Steps that export `env` or set a working directory run in a subshell; a `$GITHUB_ENV` write becomes a top-level `export`. `run_tests.sh` no longer says "All tests completed successfully." Its last section also prints every `DEMO_SMOKE_CI_EXCLUSIONS` entry (T12b's fallback) as excluded.
- **Fetch and wasm targets (T13):** the fetch step is reproduced locally; the wasm-target install is allowlisted as needing the network.
- **Qualification runbook:** no edit. It names only `qualify_response_egress.mjs` and `test_integration.sh`, and both stay.

### T2–T5b

- **Deliberate strictness (T2, T3).** These inputs passed the old scripts and now fail:
  - a missing `crates/` or `examples/` root, or an unreadable directory, which `2>/dev/null || true`
    passed;
  - an empty scan set: zero pin files, or zero `.rs`/`.rs.hbs` sources. The old scripts exited 0,
    the pin script printing `no pin files found — OK`;
  - a symlinked file the scan would read. The old pin script followed it, and the typed-read
    script skipped it.

  Entries that vanish mid-walk are still skipped.
- **Native-store root anchoring (T4):** every native-store graph must contain its `-p` root line,
  as geo graphs already did. The old script accepted empty output. Three table rows record this,
  pinned by `only_root_anchoring_diverges_from_the_recorded_script_results`.
- **Recorded case files (T2–T4):** fixtures are committed tables replayed by both the Rust tests
  and the old-script drivers. T4's 107 graph cases (47 geo, 60 native-store) keep one named test
  per old failure condition.
- **`feature-matrix` outside `check all` (T5):** it runs 32 `cargo check` builds. CI and
  `run_tests.sh` call it explicitly.
- **Feature-matrix output (T5):** each CI feature set is its own phase and log. The CLI captures
  Cargo's output per set, where the old step streamed it, and prints the last 64 KiB on failure.

### T6 and T7

- **Scanner self-match (T6, T7, extends):**
  - Retired spellings are split with `concat!`, and comments and test names are reworded.
  - `checks_sources_pass_every_legacy_rule` runs all 12 patterns and both scanners over
    `H/src/checks/**/*.rs`. That includes rules 3 and 6, whose pathspecs never reached the harness,
    and it applies to every later check module. At `0e595df3` the existing check modules match none
    of the 12 patterns. A literal dump of the T6/T7 modules also passes `check_no_legacy_typed_reads.sh`
    and `check_no_placeholder_pins.sh`, whose Rust ports scan these modules from T2/T3 on.
  - Step 4 runs `git add -N`. No path exclusions are added.
- **Pathspec precheck (T6, extends "Empty scans fail"):** `run` lists `git ls-files -z` once and
  fails on any rule pathspec or active surface with no tracked file, or on a missing exclusion
  target. Empty tuple or forms listings are errors. `scan` keeps the retired 14 calls.
- **Docs-contract evidence (T7):** traced digests pin the phrase and regex lists. The old-to-new
  differential is generated from `RULES` (480 targets) plus 41 `DRIFT` rows, by an ignored test that
  needs the retired tree. The inventory sentinel `outbound_docs_checker_rejects_drift` runs both
  the `DRIFT` rows and the generated targets.
- **Retired-script guard (T6, T7):** the frozen criterion text of `EZ-25/acceptance/05`/`05b` names
  both scripts, so the guard must skip the inventory's `"expected"` values. The ignored old-script
  drivers take the script path from an environment variable, so no module under `H/src/checks/`
  names a retired path.
- **Dropped CLI flags (T7):** `--observation-cutoff-self-test` and `--redirect-self-test` had no callers.
- **Inventory command counts (T7):** 223 and 200 after the edits (the spec says 219 and 199).
  Nothing asserts either number.

### T8–T11

- **Shared provider support (T8–T11):** `owned_resources.rs` and `local_aws.rs` join `celld_tls_proxy.rs` in
  `crates/edgezero-cli/tests/support/`, and all three are included by `#[path]`.
- **Cleanup reaper and launch gate (T9, design addition):** replaces the runners' SIGINT/SIGTERM traps and adds SIGKILL;
  generated apps in the test's own process group are outside it. T14b adds `Owned::Image` and `docker_with`.
- **Records endpoint guard (T8):** `service_fixture` refuses `EDGEZERO_CELLD_RECORDS_ENDPOINT` when `CELLD_BIN` is set,
  replacing the runner's environment scrub. The fixture environment allowlist applies only to the two Linux proofs.
- **Deletion order (T8, T10, T11):** T8 deletes in a second commit after the branch CI ran the Rust TLS proof; T10
  deletes nothing; T11 deletes the AWS scripts with the geo runner.
- **AWS records suite (T10):** `dynamodb_records_local.rs` starts its own DynamoDB Local.
- **Emulator scope filter (T10):** the Rust replacements already match `crates/ ':(exclude)crates/edgezero-test-harness/'`,
  so T10 only removes the two script paths rather than naming the Rust files.
- **CI step changes (T8, T10, T11):** `timeout-minutes` 20 (TLS) and 40 (emulator); "Native provider integration runner
  tests" becomes "EdgeZero store service tests". Job and required check names are unchanged.
- **Docker environment (T9–T11):** `docker` keeps the inherited environment, unlike the geo runner's cleared `HOME`.

### T12a–T12d

- **Wiring (T12b).** `--suite demo-smoke` runs as `ci`'s last phase and can also run alone.
- **Demo-smoke builds (T12b).** Builds go into the absolute `<repo>/target/demo-smoke-build` and use the dev profile.
- **Launch (T12b).**
  - Fastly runs `VICEROY_BIN serve`.
  - Cloudflare runs the pinned request-fidelity `wrangler dev --local` with the generated `[build]`
    removed.
  - Artifacts are copied to the paths the generated manifests name.
  - Every boot seeds `demo_api_token`.
- **Assertions (T12c).** O8 also asserts that no `spin` call was made.
- **CI inputs (T12b).** `adapter-wasm-tests` fetches the app-demo lock. No cache path, cache step or
  pin is added. The issue-linked `DEMO_SMOKE_CI_EXCLUSIONS` entry exists only if the fallback is
  used.
- **ShellCheck step (T12d).** It is renamed "ShellCheck scripts" and runs `shellcheck -x --severity=warning scripts/*.sh`.
- **Edits outside the harness (T12d).** `crates/edgezero-adapter-spin/src/cli/push_local.rs:69` is a
  comment-only edit.
- **Reviewed owner fingerprints (T5, T12b).** `src/runners/ci.rs:run` changes in T5 and again in T12b, which lands
  second and recomputes it. T12b also changes `src/main.rs:parse_from` and `src/main.rs:run`. The PR flags each one.

### T14a and T14b

- **Split delivery.** The helper move (T14a) and the Rust ports (T14b) are separate tasks. T14b is two commits, so the
  recorded native run sits between the ports and the deletion of the Docker originals.
- **Workflow tests in T14a.** Publishing cases 436 and 447 move to the harness in T14a, because T14a edits the workflow
  they pin.
- **Trigger paths (deliberate strictness).** The trigger-path test checks the exact path set, where Node checked
  inclusion. It also fails if a path matches no tracked file.
- **Prepared-fixture cases.** They are `#[ignore]` harness tests, and the `prepare` job runs them through
  `run_test_nonzero.sh` with three sentinels. The other 23 harness ports run in host-tests on every PR, not only on
  container paths.
- **Proof layout.** The proofs use a directory target, `tests/axum_container_proof/`, with `context.Dockerfile` moved
  verbatim.
- **Runtime-tar reader.** The Rust proofs have their own minimal tar reader for the runtime tar (ustar, PAX, GNU,
  gzip). The recipe's `readTar` stays the recipe's for OCI archives.
- **HTTP client.** The proofs use an in-process HTTP client in place of `curl`, so the smoke no longer needs `curl`,
  `node` or `sha256sum`. `openssl`, `readelf` and `cp -a` remain subprocesses.
- **Evidence.**
  - `exit-status` records `0` or `1`. A failing command's own status is in the error text.
  - The smoke adds `inputs.log`, holding the digests and dependency lines that used to go to stdout.
- **Owned resources (extends T9).**
  - `Owned::Image` and `OwnedResources::docker_with` are added.
  - The Compose check owns its container and network by their Compose v2 names before `up`, and fails if Compose names
    them differently.
- **Port parsing (deliberate strictness).** Published ports go through T10's `published_endpoint`. That accepts exactly
  one `127.0.0.1:<port>` line, where the scripts took the last `:` field.
- **Native job.** It adds a per-arch cache and drops its npm install.
- **Prepare job.** It adds a cache. Both cache steps use `actions/cache@v5`, already used by `test.yml` and `format.yml`.
  The rest of `axum-container.yml` pins actions by SHA.
- **Package name.** The moved package is renamed `edgezero-container-fixture`, and `yaml` is dropped from it.
