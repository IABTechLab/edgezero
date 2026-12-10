# Move Test Scripts Into Rust Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Move every test, check and test runner under `scripts/` into Rust, leaving only launch, install and setup scripts, and make `scripts/run_tests.sh` run what the `host-tests` CI job runs.

**Architecture:** Repository-wide checks become selectors of the harness `check` command, script tests become Rust tests in the harness (`src/tooling/` and `tests/run_test_nonzero.rs`), and the app-demo smoke scripts become a `demo-smoke` suite run as the last phase of each adapter's `--suite ci`. Provider proofs move into the crates that own the code, sharing test support files under `crates/edgezero-cli/tests/support/`. Each converted unit is one commit, and the old script is deleted in that commit after it is shown to reject every mutation the Rust tests use.

**Tech Stack:** Rust 1.98.1 (edition 2024), the standalone `edgezero-test-harness` workspace (`serde_yaml_ng`, `regex`, `sha2`, `tempfile`), `rustls`/`tokio-rustls` for test TLS, Bash and Node only where they are the code under test, GitHub Actions.

**Spec:** `docs/superpowers/specs/2026-12-09-test-scripts-to-rust-design.md`

**Issue / PR:** #579 / #580 on IABTechLab/edgezero, branch `worktree-test-scripts-to-rust`.

## Global Constraints

- `H` means `crates/edgezero-test-harness` throughout this plan.
- Line numbers are at base e0bf8402 unless a task says otherwise. Once an earlier task has edited a file, find the step or line by its name or text, not its number.
- No normal dependency is added to a shipped EdgeZero crate. Test-only dependencies of workspace crates may be added, preferring versions the root workspace already pins (T8 and T10 add `edgezero-cli` dev-dependencies; T11 adds `geo-kv-prototype` dev-dependencies).
- The harness may add `regex` and promote `syn`/`serde_yaml_ng` to normal dependencies only where a check needs them at runtime. T3 alone adds `regex = "=1.13.1"`. Test-only modules keep using dev-dependencies.
- `scripts/test_integration.sh` (219 inventory commands) and `scripts/run_test_nonzero.sh` (199) keep their paths and behavior.
- Inventory identities, source and per-case digests, criterion text and planned/ready statuses do not change. The only inventory edits are the `command` fields of `EZ-25/acceptance/01`, `02`, `03`, `05` and `05b` (T7).
- Required CI job and check names do not change.
- Existing CI pins (toolchain, Viceroy, Spin, Wrangler, `celld 0.6.3`, Docker image digests) do not change. T12b adds one new pin, `wasm-bindgen-cli` 0.2.129, because app-demo's lockfile requires it.
- Linux- or Docker-only proofs fail or report unverified on other hosts, never pass. Local macOS results for them are reported separately and never counted as passes.
- No production code or runtime behavior changes, except opt-in T12e and T12f. T12d edits two comments only.
- Static checks start no provider runtime, create no fixture run and run no nested Cargo, except `cargo tree` in the dependency checks and `cargo check` in `check feature-matrix`, as the old scripts did.
- One commit per task. Messages are imperative and sentence case, with no AI byline, `Co-Authored-By` trailer or "Generated with" footer.
- No process labels (task, phase, round or PR numbers) in code comments or test names. Keep a comment only for a non-obvious why.
- Historical files under `docs/superpowers/` are not edited, except the Task 3 checklist of `docs/superpowers/plans/2026-10-31-test-tooling-consolidation.md` (T13).
- A task that edits `.github/workflows/*.yml` or `scripts/run_tests.sh` updates the matching Rust assertion in `H/src/tooling/` in the same commit. A task that deletes a script appends its path to `RETIRED_SCRIPTS` (`H/src/tooling/workflows.rs`, T1) and removes every live caller in the same commit.
- Before a script is deleted, a step records that the old script rejects each mutation the new Rust tests use as a failing fixture.
- Harness gates: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml`, `cargo clippy --locked --manifest-path crates/edgezero-test-harness/Cargo.toml --all-targets -- -D warnings` and `cargo fmt --manifest-path crates/edgezero-test-harness/Cargo.toml --all -- --check`. Tasks that touch workspace crates also run the CLAUDE.md gates. From T6 on, every task also runs `scripts/test_integration.sh check`, because the repository scanners read the new Rust and guide text.

## Task Order And Dependencies

| Task | Converts and deletes | Depends on |
| --- | --- | --- |
| T1 | Ports `ci_tooling.test.mjs`, `run_test_nonzero.test.mjs`, `qualify_response_egress.test.mjs`; deletes them, `scripts/package.json`, `scripts/package-lock.json` and the npm `/scripts` Dependabot entry | – |
| T2 | `check_no_placeholder_pins.sh` → `check placeholder-pins` | T1 |
| T3 | `check_no_legacy_typed_reads.sh` → `check legacy-typed-reads`; adds `regex` | T2 (`rust_sources`) |
| T4 | `check_geo_dependency_contract.sh`, `check_native_store_dependency_contract.sh`, `portable_dependency_checks.sh` and `.test.mjs` → `check geo-dependencies`, `check native-store-dependencies`; deletes `tooling::native_store_contract` | T1, T3 (`regex`) |
| T5 | `check_adapter_feature_matrix.sh` → `check feature-matrix` (not part of `check all`); the CI runner calls Rust | T1, T4 (usage string) |
| T6 | `check_outbound_legacy_api.sh` and `.test.mjs` → `check legacy-outbound-api`; adds `checks/text.rs` | T1, T3, T5 |
| T7 | `check_outbound_docs_contract.mjs` → `check docs-contract`; five inventory commands | T3, T6 (`text.rs`) |
| T8 | `run_native_celld_integration.mjs` and `.test.mjs`; Rust TLS proxy in `tests/support/` | T1 |
| T9 | `run_celld_store_fleet_proof.mjs` and `.test.mjs` → ignored Rust test; `owned_resources.rs` | T1, T8 |
| T10 | AWS emulator admin and runner logic into Rust (`local_aws.rs`); deletes nothing | T9 |
| T11 | `run_geo_kv_integration.mjs` and `.test.mjs` → ignored Rust test; deletes `celld_store_tls_terminator.mjs`, `native_aws_test_admin.mjs` and `.test.mjs`, `run_native_aws_integration.mjs` and `.test.mjs` | T8, T9, T10 |
| T12a | `spin_version_guard.sh` logic → the pinned Spin tool check | T1 |
| T12b | Demo smoke suite (kv, config, secrets), run as a phase of `--suite ci` | T5, T12a |
| T12c | Key-override, Fastly chunk-pointer and Spin Cloud legs | T12b |
| T12d | Deletes `smoke_test_kv.sh`, `smoke_test_config.sh`, `smoke_test_secrets.sh`, `smoke_test_config_key_override.sh`, `spin_version_guard.sh` | T12a–T12c |
| T12e | Opt-in, **pending the requester's decision (D2)**: `config diff` Spin Cloud fix and the O8 check | T12c |
| T12f | Opt-in, **pending the requester's decision (D1)**: persist app-demo's Spin config label; drop the staged workaround | T12b |
| T13 | `run_tests.sh` parity with `host-tests`; README, SUITES, CLAUDE.md and the consolidation checklist | every task above; runs last |

The default path for D1 and D2 is the one in T12b–T12d: the staged-root runtime-config workaround (change 10) and dropping O8, both listed in the PR. Any GitHub issue for D1 or D2 is drafted during execution and filed on IABTechLab/edgezero only with the requester's approval at that time.

## Review Focus

Five conditions no task's ordinary tests would catch, most likely first. Each is pinned by the named test or step.

- **A check that scans nothing passes.** A moved directory, wrong root or pathspec typo leaves the scan set empty, and a scanner reports clean. Expected: an error naming the empty scan. Pinned by `placeholder_scan_with_no_pin_files_is_an_error` (T2), `legacy_typed_read_scan_with_no_sources_is_an_error` (T3), `every_grep_rule_pathspec_matches_a_tracked_file` (T6) and `missing_guide_file_is_an_error` (T7).
- **`run_tests.sh` on macOS hits steps that cannot pass there** (loopback aliases such as 127.0.0.2/3, the Linux TLS proof). Expected: those steps are allowlisted as "needs Linux", not left to fail every local run. Pinned by T13 Step 5, which runs each step marked unverified on macOS before the allowlist is final.
- **An interrupted provider proof leaves Docker containers, networks or celld processes behind.** Expected: everything the test created is released even after Ctrl-C or SIGKILL of the test process. Pinned by `reaper_releases_owned_resources_after_the_owner_dies_without_unwinding` and `dropping_owned_resources_releases_groups_containers_networks_and_work` (T9).
- **A missing prerequisite turns into a skip.** `CELLD_BIN` unset, a modified celld, Docker not running or a non-Linux host must fail or report unverified, never pass. Pinned by `fleet_proof_requires_an_absolute_official_celld` (T9), the celld version, `--help` and digest assertions (T8) and the ignored-on-macOS counts in T8's expected output.
- **A scanner flags its own source.** The new modules under `crates/` contain retired spellings in patterns, fixtures and messages. Expected: they are split so the real check stays green. Pinned by running `scripts/test_integration.sh check` in every task from T6 on (Global Constraints).

## Tasks

### Task T1: Port CI tooling, sentinel-guard and egress-collector tests to the harness

**Files:**
- Create: `crates/edgezero-test-harness/src/tooling/mod.rs` (declares `mod egress_collector; mod local_runner; mod native_store_contract; mod viceroy; mod workflows;` and the shared helpers below)
- Create: `crates/edgezero-test-harness/src/tooling/workflows.rs` (16 tests and `RETIRED_SCRIPTS`)
- Create: `crates/edgezero-test-harness/src/tooling/local_runner.rs` (1 test; T13 adds parity)
- Create: `crates/edgezero-test-harness/src/tooling/native_store_contract.rs` (1 test; T4 deletes this module with the script it drives)
- Create: `crates/edgezero-test-harness/src/tooling/viceroy.rs` (24 tests)
- Create: `crates/edgezero-test-harness/src/tooling/egress_collector.rs` (2 tests)
- Create: `crates/edgezero-test-harness/tests/run_test_nonzero.rs` (135 tests)
- Modify: `crates/edgezero-test-harness/src/main.rs` (add `#[cfg(test)] mod tooling;` after `mod startup;`, line 6)
- Modify: `.github/workflows/test.yml`:
  - Delete the whole step "CI tooling regressions" (lines 105-109).
  - In "Lifecycle fixture host tests", delete line 151 (the `# Only hosted target/collector safety remains in Node…` comment) and line 152 (`node --test scripts/qualify_response_egress.test.mjs`).
  - In "Bundled demo logging and fallback TCP contracts", line 312 becomes `node --test scripts/check_outbound_legacy_api.test.mjs scripts/portable_dependency_checks.test.mjs`.
- Modify: `scripts/run_tests.sh`:
  - Delete the "CI Tooling Contracts" section (lines 40-42).
  - Line 63 becomes `run node --test scripts/check_outbound_legacy_api.test.mjs`.
- Modify: `.github/dependabot.yml` (delete the `package-ecosystem: "npm"` / `directory: "/scripts"` update, lines 37-42)
- Modify: `crates/edgezero-test-harness/README.md` (replace lines 152-161; add two layout lines; text in Step 5)
- Delete: `scripts/ci_tooling.test.mjs`, `scripts/run_test_nonzero.test.mjs`, `scripts/qualify_response_egress.test.mjs`, `scripts/package.json`, `scripts/package-lock.json`
- Leave untouched: `docs/audits/evidence/2026-10-21-generated-fallback.json:62`, which records a hash of `run_test_nonzero.test.mjs`. It is a frozen evidence record, and nothing validates it.
- Test: `tooling::` unit tests (44); `--test run_test_nonzero` (135)

**Interfaces:**
- Consumes:
  - `crate::repository_root() -> PathBuf` (`src/main.rs:160`)
  - normal deps `serde_json`, `sha2`, `tempfile`; dev-dep `serde_yaml_ng = "=0.10.0"`. No dependency changes.
  - `env!("CARGO_BIN_EXE_edgezero-test-harness")`, in the integration target only
- Produces, in `src/tooling/mod.rs`:
  ```rust
  pub(super) fn repository_file(relative: &str) -> String
  /// serde_yaml_ng -> serde_json; Err on malformed YAML or a duplicate key at any depth.
  pub(super) fn parse_yaml(source: &str) -> Result<serde_json::Value, String>
  /// parse_yaml, then Err unless the root and its `jobs` are mappings.
  pub(super) fn parse_workflow(source: &str) -> Result<serde_json::Value, String>
  pub(super) fn workflow(relative: &str) -> serde_json::Value          // parse_workflow(&repository_file(relative)).unwrap()
  pub(super) fn steps<'a>(workflow: &'a serde_json::Value, job: &str) -> &'a [serde_json::Value]
  pub(super) fn run_text(step: &serde_json::Value) -> &str               // step["run"] or ""
  /// True when `word` occurs with ASCII non-word characters (or text edges) on both sides, like JS `\b`.
  pub(super) fn has_word(text: &str, word: &str) -> bool
  pub(super) fn sha256_hex(bytes: &[u8]) -> String
  pub(super) struct Call { pub(super) tool: String, pub(super) cwd: PathBuf, pub(super) toolchain: String,
                           pub(super) cargo_home: String, pub(super) target_dir: String, pub(super) args: Vec<String> }
  /// Writes `bin/name` (mode 0o755): `#!/bin/bash`, then one record appended to "$TOOLING_CALLS",
  /// then `body`. A record is one line of U+001F-terminated fields: name, `pwd -P`, $RUSTUP_TOOLCHAIN,
  /// $CARGO_HOME, $CARGO_TARGET_DIR, then each argument (`printf '%s\x1f'`; bash 3.2 supports `\x1f`).
  pub(super) fn fake_tool(bin: &Path, name: &str, body: &str)
  pub(super) fn recorded_calls(log: &Path) -> Vec<Call>
  ```
  Pass environment through `Command::env`/`env_remove`, never `std::env::set_var`. That call is unsafe in edition 2024, and the harness has `unsafe_code = "deny"`.
  Because `tooling` is a `#[cfg(test)]` module of the crate root, these `pub(super)` helpers are visible to every test module in the crate; T6 and T7 use `crate::tooling::sha256_hex`.
- Produces, in `src/tooling/workflows.rs`:
  ```rust
  /// Repository-relative paths of deleted scripts. Every task that deletes a script appends its paths in the same commit.
  pub(super) const RETIRED_SCRIPTS: &[&str] = &["scripts/ci_tooling.test.mjs", "scripts/run_test_nonzero.test.mjs",
      "scripts/qualify_response_egress.test.mjs", "scripts/package.json", "scripts/package-lock.json"];
  ```
  and the test `retired_scripts_have_no_live_callers` (Step 1). Entries are full `scripts/…` paths, because the bare
  name `package.json` legitimately appears in other workflows.
- Produces: assertions that later tasks must update in the same commit when they change the file.

  | Rust test (module) | Pins | Task that must edit it |
  | --- | --- | --- |
  | `rustdoc_and_repository_audits_run_once_in_the_workspace_host` (workflows) | one workspace-host owner each for `cargo doc --offline --locked --workspace --all-features --no-deps`, `bash scripts/check_outbound_legacy_api.sh`, `node scripts/check_outbound_docs_contract.mjs`, `scripts/test_integration.sh check` | T5 matches the `check` token exactly and adds a second owner assertion for `check feature-matrix`; T6 drops the legacy-API token; T7 drops the docs token |
  | `consolidated_static_checks_follow_every_locked_dependency_fetch` (workflows) | first host step containing `scripts/test_integration.sh check` has `run == "CARGO_NET_OFFLINE=true scripts/test_integration.sh check"`; four fetch lines precede it; five removed `.mjs` checker names absent from `test.yml` | any task that edits that step |
  | `every_adapter_uses_the_same_ci_and_local_suite_entrypoint` (workflows) | `run_tests.sh` has no `check_adapter_feature_matrix.sh (cloudflare\|fastly\|spin) wasm32-` and has the four `scripts/test_integration.sh --adapter X --suite ci` lines; one adapter-job step, one axum host step | T5 (T12b adds no step, so it leaves this test unchanged) |
  | `acceptance_guards_reuse_one_native_harness_built_before_consumers` (workflows) | build step text; consumers "Outbound evidence tool contracts", "Shared outbound policy contracts", "Bundled demo logging and fallback TCP contracts" come after it | a task that deletes or renames a consumer step |
  | `native_store_dependency_contract_fails_closed_on_an_aws_only_graph_error` (native_store_contract) | drives `scripts/check_native_store_dependency_contract.sh` | T4: delete the module and carry the case into the native-store check's tests |
  | `local_suite_requires_the_repaired_viceroy_before_any_long_step` (local_runner) | last recorded call is `cargo test` | T13 (becomes `cargo fetch`), and any task that puts a different first command in `run_tests.sh` |
  | `tooling_guards_run_in_the_workspace_harness_tests_ci_and_locally` (workflows) | one workspace host line `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml`; `run_tests.sh` runs a `cargo test` with that manifest | none |
  | `viceroy_caches_are_isolated_exact_keyed_and_never_gate_readiness` (viceroy) | adapter-wasm-tests Viceroy steps, keys, and the three `VICEROY_*` pins | none (T12b edits other adapter-wasm-tests steps) |
  | `explicit_cargo_caches_are_the_sole_owners_in_both_workflows` (workflows) | every job with `setup-rust-toolchain` has `cache: "false"` and exactly one `actions/cache@v5` covering `~/.cargo/registry/` | none (T12b only adds a path to the existing caches; no task adds a job or cache step) |
  | `retired_scripts_have_no_live_callers` (workflows) | no `RETIRED_SCRIPTS` path exists or is named by a live caller | every task that deletes a script appends to `RETIRED_SCRIPTS`: T2–T9, T11, T12d |

- [ ] **Step 1: Write the tests**

  Each Node `test()` call becomes exactly one Rust `#[test]`. Families that Node generates in a loop use a local
  `macro_rules!` that emits one named `#[test]` per row. That keeps `--list` counts equal to the Node counts
  (41 / 135 / 2). Fixture strings, env values and expected codes are byte-identical to the cited Node lines
  unless the table says otherwise.

  **`src/tooling/workflows.rs`** (Node: `scripts/ci_tooling.test.mjs`)

  | Node test (line) | Rust test | Port |
  | --- | --- | --- |
  | CLI-only compilation is isolated from adapter feature unification (54) | `cli_only_compilation_is_isolated_from_adapter_feature_unification` | as is |
  | workflow YAML preserves trigger keys and scalar types (143) | `workflow_yaml_preserves_trigger_keys_and_scalar_types` | as is; `tests["on"] == json!({"push": {"branches": ["main"]}, "pull_request": null})`, `fail-fast == false`, `persist-credentials == false`, toolchain `cache == "false"` (string), concurrency group `"${{ github.workflow }}-${{ github.ref }}"`, fetch run starts with `"cargo fetch --locked\n"` and contains `"--manifest-path examples/app-demo/Cargo.toml\n"` |
  | workflow parsing runs without external tools in PATH (170) | `workflow_parsing_runs_without_external_tools_in_path` | re-run `std::env::current_exe()` with `["--exact", "tooling::workflows::workflow_yaml_preserves_trigger_keys_and_scalar_types"]` and `PATH` = an empty tempdir; assert success and stdout contains `"test result: ok. 1 passed"` |
  | workflow parsing rejects malformed YAML, duplicate keys and non-mappings (190) | `workflow_parsing_rejects_malformed_yaml_duplicate_keys_and_non_mappings` | `parse_workflow("jobs: {}\n") == Ok(json!({"jobs": {}}))`; `parse_workflow(s).is_err()` for each of `"jobs: [\n"`, `"jobs:\n  duplicate: {}\n  duplicate: {}\n"`, `"jobs: {}\njobs: {}\n"`, `"jobs: []\n"`, `"jobs: null\n"`, `"[]\n"`, `""` (in memory, no temp file) |
  | acceptance guards reuse one native harness built before workspace and CLI consumers (214) | `acceptance_guards_reuse_one_native_harness_built_before_consumers` | as is; the regexes become `contains` of the literal text; `doesNotMatch(/\bnode\b\|cargo run/)` becomes `!has_word(run, "node") && !run.contains("cargo run")` |
  | tooling dependencies are locked and installed before CI and local guards (255) | `script_tooling_package_and_its_install_steps_are_gone` | **replaced**: T1 deletes its subject (code below) |
  | tooling install failure prevents the Node guard from running (284) | `tooling_guards_run_in_the_workspace_harness_tests_ci_and_locally` | **replaced**: the install step no longer exists; the replacement asserts the Rust guards cannot be skipped in CI or locally (code below) |
  | cross-runtime fixtures and acceptance assets have one integration-test home (333) | `cross_runtime_fixtures_and_acceptance_assets_have_one_home` | as is |
  | every adapter uses the same CI and local integration suite entrypoint (351) | `every_adapter_uses_the_same_ci_and_local_suite_entrypoint` | as is; the `doesNotMatch` regex becomes a check that no line contains `check_adapter_feature_matrix.sh {a} wasm32-` for a in cloudflare, fastly, spin |
  | explicit Cargo caches are the sole owners in both workflows (381) | `explicit_cargo_caches_are_the_sole_owners_in_both_workflows` | as is |
  | identical rustdoc and outbound/dependency audits execute only in the workspace host (402) | `rustdoc_and_repository_audits_run_once_in_the_workspace_host` | as is, except the trailing assertion that a host step runs `node --test scripts/ci_tooling.test.mjs` is dropped (the replacement test above covers it) |
  | consolidated static checks follow every locked dependency fetch (428) | `consolidated_static_checks_follow_every_locked_dependency_fetch` | as is |
  | adapter Clippy caches cover both isolated fixture build roots (465) | `adapter_clippy_caches_cover_both_isolated_fixture_build_roots` | as is |
  | Fastly fixture Clippy lints every feature-gated binary and module (477) | `fastly_fixture_clippy_lints_every_feature_gated_target` | regex becomes three consecutive trimmed lines `if [[ "${ADAPTER}" == fastly ]]; then`, `feature_args=(--all-features)` (with leading whitespace), `fi`, plus `contains("\"${feature_args[@]}\" --all-targets -- -D warnings")` |
  | required host/check names stay intact and the aggregate fails closed (488) | `required_check_names_stay_intact_and_the_aggregate_fails_closed` | as is; `bash -euo pipefail -c <gate run>` with `HOST_TESTS_RESULT` in `["success","failure","cancelled","skipped",""]` → exit `0` for success, else `1` |
  | (new; no Node test) | `retired_scripts_have_no_live_callers` | code below; it also covers the deleted package files |

  ```rust
  #[test]
  fn script_tooling_package_and_its_install_steps_are_gone() {
      for flow in [".github/workflows/test.yml", ".github/workflows/format.yml"] {
          let flow = workflow(flow);
          for job in flow["jobs"].as_object().unwrap().values() {
              for step in job["steps"].as_array().unwrap() {
                  assert!(!run_text(step).contains("--prefix scripts"), "{step}");
              }
          }
      }
      assert!(!repository_file("scripts/run_tests.sh").contains("--prefix scripts"));
      let dependabot = parse_yaml(&repository_file(".github/dependabot.yml")).unwrap();
      assert!(dependabot["updates"].as_array().unwrap().iter().all(|update| update["directory"] != "/scripts"));
  }

  #[test]
  fn tooling_guards_run_in_the_workspace_harness_tests_ci_and_locally() {
      let tests = workflow(".github/workflows/test.yml");
      let harness = "cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml";
      let owners: Vec<_> = steps(&tests, "host-tests").iter()
          .filter(|step| run_text(step).lines().any(|line| line.trim() == harness)).collect();
      assert_eq!(owners.len(), 1);
      assert_eq!(owners[0]["if"], "matrix.suite == 'workspace'");
      assert!(owners[0].get("continue-on-error").is_none());
      let local = repository_file("scripts/run_tests.sh");
      assert!(local.lines().any(|line| line.contains("cargo test")
          && line.contains("--manifest-path crates/edgezero-test-harness/Cargo.toml")));
  }

  #[test]
  fn retired_scripts_have_no_live_callers() {
      let root = crate::repository_root();
      // live: (relative path, text) for every `.github/workflows/*.yml`, `scripts/run_tests.sh`,
      // `H/README.md`, `H/SUITES.md`, `CLAUDE.md` and every `*.md` under `docs/guide/`, recursively.
      let paths: Vec<&str> = live.iter().map(|(path, _)| path.as_str()).collect();
      assert!(paths.contains(&".github/workflows/test.yml") && paths.contains(&"docs/guide/adapters/fastly.md"),
          "the live-file walk is incomplete: {paths:?}");
      for retired in RETIRED_SCRIPTS {
          assert!(!root.join(retired).exists(), "{retired} still exists");
          for (path, text) in &live {
              assert!(!text.contains(retired), "{path} still names {retired}");
          }
      }
  }
  ```

  **`src/tooling/local_runner.rs`**

  | Node test (line) | Rust test |
  | --- | --- |
  | complete local suite requires the repaired Viceroy before any long step (94) | `local_suite_requires_the_repaired_viceroy_before_any_long_step` |

  The Node test used `npm ci` exiting 41 as its stop sentinel. After T1 the first long command in
  `run_tests.sh` is `cargo test --workspace --all-targets`, so every non-`rustup` fake exits 41:
  ```rust
  fake_tool(bin, "rustup", "printf 'wasm32-unknown-unknown\\nwasm32-wasip1\\nwasm32-wasip2\\n'");
  for tool in ["cargo", "node", "npm"] { fake_tool(bin, tool, "exit 41"); }
  // viceroy-readiness = "#!/bin/sh\n", 0o755
  // for VICEROY_BIN in [unset (env_remove), bin/"missing", viceroy-readiness]:
  //   /bin/bash <root>/scripts/run_tests.sh with PATH = "{bin}:/usr/bin:/bin", TOOLING_CALLS = log (truncated first)
  // missing/unset:
  assert_eq!(output.status.code(), Some(1));
  assert!(stderr.contains("VICEROY_BIN must name the repaired Viceroy"));
  assert!(calls.iter().all(|call| call.tool == "rustup"));
  // executable:
  assert_eq!(output.status.code(), Some(41));
  let (last, earlier) = calls.split_last().unwrap();
  assert!(earlier.iter().all(|call| call.tool == "rustup"));
  assert_eq!((last.tool.as_str(), last.args.first().map(String::as_str)), ("cargo", Some("test")));
  ```

  **`src/tooling/native_store_contract.rs`**

  | Node test (line) | Rust test |
  | --- | --- |
  | native store dependency contract fails closed on an AWS-only graph error (60) | `native_store_dependency_contract_fails_closed_on_an_aws_only_graph_error` |

  Write the fake `cargo` verbatim from lines 63-80. It is already POSIX `sh`. Run `bash scripts/check_native_store_dependency_contract.sh` with `PATH` = `{dir}:$PATH`:
  - `FAIL_AWS_GRAPH=0` → exit 0.
  - `FAIL_AWS_GRAPH=1` → exit 1, stderr contains `injected AWS-only graph failure`, stdout does not contain `isolation graphs passed`.

  **`src/tooling/viceroy.rs`**

  Fixture (port of Node lines 569-705):
  ```rust
  struct ViceroyFixture { _directory: tempfile::TempDir, workspace: PathBuf, temp: PathBuf, output: PathBuf,
                          github_path: PathBuf, log: PathBuf, stock: PathBuf, env: Vec<(String, OsString)> }
  impl ViceroyFixture {
      fn new() -> Self
      fn run(&self, mode: &str, extra: &[(&str, &str)]) -> std::process::Output  // truncates GITHUB_OUTPUT, runs `bash <root>/scripts/ci_viceroy.sh mode`
      fn ok(&self, mode: &str, extra: &[(&str, &str)]) -> String                // asserts exit 0 (stdout+stderr on failure), returns GITHUB_OUTPUT
      fn calls(&self) -> Vec<Call>
  }
  ```
  - Workspace, upstream git repo (tag `v0.22.0`, gpgSign off), patch, `.tool-versions` and the copied `scripts/run_test_nonzero.sh` are as in Node lines 591-624.
  - Env is as in Node lines 674-688, with `TOOLING_CALLS` in place of `CARGO_LOG`.
  - Also `env_remove` `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_INCREMENTAL` and every inherited `CARGO_PROFILE_*`, so the key-change assertions start from a known baseline.
  - `rustc` and `uname` fakes: verbatim from lines 625-634.
  - `rustup` and `cargo` fakes: `fake_tool` bodies with the behavior of lines 635-673:
    - `rustup` exits 37 when `FAIL_COMMAND=rustup`.
    - `cargo`:
      - exits 37 when `FAIL_COMMAND == $1` and (`FAIL_FILTER` is empty or among the args)
      - `--version` → `cargo 1.98.1 fixture`
      - `install` → writes `<--root>/bin/viceroy` that echoes `viceroy ${INSTALLED_VERSION:-0.22.0}`
      - `test` → prints the five regression names (with `: test` on `--list`), their `test NAME ... ok` lines (minus `MISSING_NAME`, none under `MISSING_PASS`), and `test result: ok. N passed; 0 failed; 0 ignored;` with N = 0 under `ZERO_TESTS`, else 5, and no names under `ZERO_TESTS`
      - `build` → writes `$CARGO_TARGET_DIR/debug/viceroy` (0o755) and, under `MUTATE_STOCK`, appends `# mutated\n` to the stock binary
      - `fetch` → nothing
      - anything else → exit 99
  - The rustup `cwd` comparison uses `temp.canonicalize()?.join("viceroy-readiness-source")`.

  | Node test (line) | Rust test |
  | --- | --- |
  | Viceroy caches are isolated, exact-keyed, and never gate readiness execution (512) | `viceroy_caches_are_isolated_exact_keyed_and_never_gate_readiness` (YAML only; patch digest via `sha256_hex(fs::read("patches/viceroy/0.22.0-body-readiness.patch"))`) |
  | stock cache miss installs locked pin; verified hit preserves the exact binary (707) | `stock_cache_miss_installs_locked_pin_and_hit_preserves_binary` |
  | stock cache revalidates binary / version / identity / compiler rather than trusting a cache hit (724, x4) | `stock_cache_revalidates_binary`, `stock_cache_revalidates_version`, `stock_cache_revalidates_identity`, `stock_cache_revalidates_compiler` |
  | repair refuses a pre-existing source directory and leaves it untouched (747) | `repair_refuses_a_pre_existing_source_directory` |
  | stock install failure or wrong installed version cannot publish a usable runtime (759) | `stock_install_failure_or_wrong_version_publishes_nothing` |
  | cache keys bind compiler/platform/upstream/lock/patch/profile, not test results (767) | `cache_keys_bind_toolchain_platform_upstream_lock_patch_and_profile` (keys: `^[a-f0-9]{64}$` checked as `len()==64 && all hex lowercase`) |
  | cache keys reject incomplete toolchain/platform identity `{FAIL_RUSTC:1}` / `{FAIL_COMMAND:--version}` / `{FAIL_UNAME:1}` (813, x3) | `cache_keys_reject_failed_rustc` (39), `cache_keys_reject_failed_cargo_version` (37), `cache_keys_reject_failed_uname` (40); each also asserts an empty `GITHUB_OUTPUT` |
  | repair miss and hit both execute guarded regressions and build without changing stock (825) | `repair_miss_and_hit_both_run_guarded_regressions_without_changing_stock` |
  | warm repair fails closed for `rustup` / `fetch` / `test --lib` / `build` / `ZERO_TESTS` / `MISSING_PASS` / `MISSING_NAME=config::backends::timeout_tests::configured_timeout_readback_preserves_values_and_rejects_absence_or_overflow` / `MUTATE_STOCK` (868, x8) | `warm_repair_fails_closed_for_rustup_failure`, `…_fetch_failure`, `…_lib_test_failure`, `…_build_failure`, `…_zero_tests`, `…_missing_passes`, `…_missing_timeout_regression`, `…_mutated_stock`; exit 37 when `FAIL_COMMAND` is set, else 1; `GITHUB_OUTPUT` empty |
  | repair rejects mismatched VICEROY_REVISION / VICEROY_LOCK_SHA256 / VICEROY_PATCH_SHA256 before testing or publishing (896, x3) | `repair_rejects_mismatched_viceroy_revision`, `repair_rejects_mismatched_viceroy_lock_sha256`, `repair_rejects_mismatched_viceroy_patch_sha256` (value `"0".repeat(64)`; zero `cargo test` calls; empty `GITHUB_OUTPUT`) |

  **`src/tooling/egress_collector.rs`** (Node: `scripts/qualify_response_egress.test.mjs`)

  The collector does not change. Its CLI (`--execute-hosted TARGET CLIENTS`) calls `validateTarget` before
  any request, so rejections never reach the network there. A valid target, though, goes on to make 26 HTTPS
  requests, so the CLI cannot carry the positive control. The module already exports `validateTarget`
  (`qualify_response_egress.mjs:46`), and its `main` runs only when `argv[1]` is the module itself (line 142).
  An inline ES-module shim reaches it with no network and no collector edit. Verified:
  - valid target → exit 0, stdout `https://isolated.example.com`
  - `http:` origin → exit 2, `rejected: An explicitly allowlisted HTTPS origin…`
  - missing module → exit 3
  ```rust
  const VALIDATE: &str = "let collector; try { collector = await import(process.env.EGRESS_COLLECTOR); } catch (error) { process.stderr.write(`import failed: ${error.message}`); process.exit(3); } try { process.stdout.write(collector.validateTarget(JSON.parse(process.env.EGRESS_TARGET)).origin); } catch (error) { process.stderr.write(`rejected: ${error.message}`); process.exit(2); }";
  /// `node --input-type=module -e VALIDATE` with EGRESS_COLLECTOR = "file://<root>/scripts/qualify_response_egress.mjs"
  /// and EGRESS_TARGET = target JSON. A missing `node` panics (test fails), it never skips.
  fn validate_target(target: &serde_json::Value) -> std::process::Output

  #[test]
  fn hosted_collection_requires_allowlisting_finite_budgets_and_no_private_fields() {
      let target = json!({"origin": "https://isolated.example.com", "allowed_origin": "https://isolated.example.com",
          "isolated_nonproduction": true, "max_probe_ms": 2000, "run": "run-1", "revision": "a".repeat(40),
          "artifact": "b".repeat(64), "binary_sha256": "c".repeat(64), "adapter": "cloudflare", "sdk": "worker 0.8.5",
          "runtime": {"unknown": "provider-unpublished"}, "compatibility": {"date": "2026-10-07", "flags": []},
          "deployment": "isolated-test-deployment"});
      let accepted = validate_target(&target);
      assert_eq!(accepted.status.code(), Some(0), "{}", String::from_utf8_lossy(&accepted.stderr));
      assert_eq!(accepted.stdout, b"https://isolated.example.com");
      for (field, value) in [("origin", json!("http://isolated.example.com")),
          ("origin", json!("https://token@isolated.example.com")), ("allowed_origin", json!("https://another.example.com")),
          ("isolated_nonproduction", json!(false)), ("max_probe_ms", json!(0)),
          ("private_token", json!("do-not-persist")), ("adapter", json!("fastly"))] {
          let mut changed = target.clone();
          changed[field] = value;
          let rejected = validate_target(&changed);
          assert_eq!(rejected.status.code(), Some(2), "{field}");
          assert!(rejected.stderr.starts_with(b"rejected: "), "{field}");
      }
  }

  #[test]
  fn hosted_collector_shares_the_canonical_schedule_and_cannot_validate_evidence() {
      // schedule = crates/edgezero-test-harness/acceptance/response-egress-schedule.json
      assert_eq!(probes.len(), 26);
      assert_eq!(probes.iter().map(|probe| probe["probe"].as_str().unwrap()).collect::<BTreeSet<_>>().len(), 26);
      // node <root>/scripts/qualify_response_egress.mjs --validate unused-clients.json unused-events.json
      assert_eq!(output.status.code(), Some(1));
      assert!(String::from_utf8_lossy(&output.stderr).contains("Hosted lifecycle qualification failed"));
  }
  ```

  **`tests/run_test_nonzero.rs`** (Node: `scripts/run_test_nonzero.test.mjs`; self-contained)

  ```rust
  const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/run_test_nonzero.sh");
  const HARNESS: &str = env!("CARGO_BIN_EXE_edgezero-test-harness");
  const VICEROY_DIAGNOSTIC: &str = "2026-10-30T04:54:37.540446Z ERROR Backend connection error for 'ez_b31v1_b9a7c76e3ec6916758e259f8dc3e932c30f858c644a3c8cef480baa258e2606b' (http://127.0.0.1:9/): error trying to connect: tcp connect error: Connection refused (os error 111)";
  const FASTLY_BODYLESS_SENTINEL: &str = "outbound::fastly_impl::tests::native_bodyless_disposition_precedes_caps_and_sdk_reads";
  fn summary(passed: usize) -> String           // "test result: ok. {passed} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
  fn passed_output(names: &[&str]) -> String    // "test {name} ... ok\n" per name, then summary(names.len())
  fn split_viceroy_pass(name: &str) -> String   // "test {name} ... {DIAG}\nok\n"
  fn suffixed_viceroy_pass(name: &str) -> String  // "test {name} ... ok{DIAG}\n"
  fn split_suffixed_viceroy_pass(name: &str) -> String  // "test {name} ... {DIAG}\n{DIAG}\nok{DIAG}\n"
  fn interrupted_sentinel() -> String           // "test tests::sentinel ... {DIAG}\n"
  struct Guard { mode: Option<&'static str>, listed: Vec<String>, exit: i32, required: Vec<String>,
                 inventory: Option<&'static str>, output: Option<String>, stderr: String, list_exit: i32,
                 path_prefix: Option<PathBuf>, harness_bin: OsString }
  impl Default for Guard   // listed ["tests::sentinel"], exit 0, required ["sentinel"], inventory None, output None (= passed_output(listed)),
                           // stderr "", list_exit 0, path_prefix None, harness_bin HARNESS
  struct Outcome { status: i32, stdout: String, stderr: String }
  fn run(guard: &Guard) -> Outcome
  fn inventory_command(environment: &str) -> String       // first ready case whose environment is in the comma list and whose command contains " cargo test "
  fn inventory_sentinels(environment: &str) -> Vec<String> // sentinel + additional_sentinels of ready cases with that exact command; asserts non-empty
  ```
  How `run` builds the fixture:
  - It writes a temp-dir fixture (bash, `#!/bin/bash`) plus data files: rendered `name: test` lines, stdout, stderr, list exit, exit, and the exact expected argv for listing and for execution.
  - The fixture exits 87 unless its argv equals the expected argv. That is `-- [mode] --list` for listing and `[-- mode]` for execution, after the inventory cargo prefix when `inventory` is set; bash passes the `--` that Node consumed.
  - On listing it prints the names and exits with the list exit.
  - On execution it prints `executed\n`, the stdout then the stderr data, and exits with the exit code.
  - Without `inventory`, the guard command is `bash <fixture>`.
  - With `inventory`, the fixture is named `cargo` on a `PATH` prefix, and the guard runs `[mode] --inventory ENV cargo <args of inventory_command after " cargo ">`.
  - `EDGEZERO_TEST_HARNESS_BIN` = `harness_bin` always.

  Inventory values today (from `crates/edgezero-test-harness/acceptance/outbound-cutover-cases.json`):

  | Environment | Mode | Sentinels |
  | --- | --- | --- |
  | `axum/native-tcp,unit/axum,axum/http1,axum` | none | 48 |
  | `axum/http1-chunked` | `--include-ignored` | 3 |
  | `unit/core` | none | 118 |
  | `unit/cloudflare` | none | 15 |
  | `unit/fastly` | none | 51 |

  | Node tests (lines) | Rust tests |
  | --- | --- |
  | guard forwards {default, --ignored, --include-ignored} selection to listing and execution; guard preserves {…} execution failure (110-120, x6) | `forwards_default_selection`, `forwards_ignored_selection`, `forwards_include_ignored_selection`, `preserves_default_execution_failure`, `preserves_ignored_execution_failure`, `preserves_include_ignored_execution_failure` |
  | guard rejects zero or missing sentinel tests before execution (122) | `rejects_zero_or_missing_sentinel_tests_before_execution` |
  | guard rejects empty sentinel names rather than accepting an unnamed summary (130) | `rejects_empty_sentinel_names` (`""`, `" "`, `"\nsentinel"`, `"sentinel\n\nother"` → exit 2, no `executed`) |
  | shared dependency helper explicitly invokes the Bash guard (140) | `shared_dependency_helper_invokes_the_bash_guard` (line-wise `trim_start().starts_with("bash scripts/run_test_nonzero.sh ")`; none starting `sh scripts/run_test_nonzero.sh `) |
  | guard preserves listing failure without executing (149) | `preserves_listing_failure_without_executing` (list exit 128 → 128) |
  | guard rejects X despite a successful exit (157-204, x17) | `success_exit_rejects_` + `empty_execution`, `zero_passed_tests`, `only_ignored_tests`, `named_pass_without_summary`, `failed_summary`, `failed_binary_after_passing_binary`, `success_summary_with_failed_tests`, `unnamed_positive_summary`, `quiet_output`, `terse_output_without_names`, `unrelated_pass`, `suffixed_name`, `prefixed_name`, `ignored_sentinel`, `failed_sentinel`, `listed_but_not_passed_sentinel`, `passed_sentinel_without_name_boundary` (exit 1, stdout has `executed`) |
  | guard rejects {default, --ignored, --include-ignored} zero execution after a nonempty listing (206, x3) | `rejects_default_zero_execution_after_listing`, `rejects_ignored_zero_execution_after_listing`, `rejects_include_ignored_zero_execution_after_listing` |
  | guard preserves execution failure even without a summary (215) | `preserves_execution_failure_without_summary` (43) |
  | guard accepts default WASM named output without measured counts or format flags (222) | `accepts_default_wasm_named_output` |
  | guard accepts zero-test binaries around a passing binary (229) | `accepts_zero_test_binaries_around_a_passing_binary` (`executed` exactly once) |
  | guard accepts named results and summaries written to stderr (236) | `accepts_named_results_and_summaries_on_stderr` |
  | guard accepts … (245-309, x9) | `accepts_` + `pass_followed_by_viceroy_diagnostic`, `split_pass_with_diagnostic_suffix`, `colored_split_should_panic_with_diagnostic_suffix`, `colored_should_panic_pass_with_diagnostic_and_crlf`, `actual_split_viceroy_ci_record`, `colored_viceroy_diagnostics_and_completion`, `multiple_timestamped_viceroy_lines`, `viceroy_diagnostic_on_its_own_line`, `interrupted_should_panic_pass` |
  | guard rejects … (311-435, x43) | 14: `rejects_suffixed_pass_with_` and `rejects_split_suffixed_pass_with_` + each of `okay_instead_of_ok`, `extra_text_after_ok`, `missing_timestamp`, `malformed_timestamp`, `unrelated_diagnostic`, `failed_status`, `ignored_status`; 3: `rejects_split_suffixed_pass_with_no_summary`, `…_with_zero_test_summary`, `…_with_failed_summary`; 3: `rejects_suffixed_pass_without_summary`, `rejects_suffixed_pass_with_zero_passed_tests`, `rejects_suffixed_pass_with_failed_summary`; 3: `rejects_wrong_split_name`, `rejects_suffixed_split_name`, `rejects_prefixed_split_name`; 7: `rejects_split_test_` + `failed`, `ignored`, `without_ok`, `without_summary`, `with_zero_passed_tests`, `with_failed_summary`, `with_failed_tests_in_success_summary`; 6: `rejects_pending_record_reset_by_` + `test_start`, `test_pass`, `summary`, `unrecognized_log`, `timestamped_non_host_log`, `blank_line`; 7: `rejects_unrecognized_inline_interruption_before_host_log`, `rejects_host_interruption_without_timestamp`, `rejects_forged_multiline_pass`, `rejects_host_diagnostic_without_test_record`, `rejects_non_standalone_ok`, `rejects_indented_ok`, `rejects_summary_and_standalone_ok_only` (all exit 1) |
  | a diagnostic-suffixed pass preserves command failure (437) | `suffixed_pass_preserves_command_failure` (42) |
  | a split suffixed completion requires an uninterrupted pending test association (446) | `split_suffixed_completion_requires_uninterrupted_pending_test` (10 prefixes, each exit 1) |
  | split passes preserve literal suffix boundaries and require every sentinel (466) | `split_passes_keep_literal_suffix_boundaries_and_require_every_sentinel` |
  | guard requires every newline-separated sentinel to pass (479) | `requires_every_newline_separated_sentinel` (stderr contains `required sentinel test not passed: {last segment}`) |
  | guard matches explicit sentinel suffixes literally, not as regular expressions (496) | `matches_sentinel_suffixes_literally` |
  | guard preserves command and tee failures independently (507) | `preserves_command_and_tee_failures_independently` (fake `tee`: `#!/usr/bin/env bash\ncat >/dev/null\nexit 73\n`; 0 → 73, 42 → 42) |
  | guard streams stdout and stderr before execution finishes (528) | `streams_stdout_and_stderr_before_execution_finishes` (piped child; a reader thread feeds a channel; ack file written once stdout has both `streamed stdout` and `streamed stderr`; fixture polls 300 x `sleep 0.01` then exits 88; overall 10 s deadline; exit 0 and streamed) |
  | inventory selection requires the prebuilt harness before starting Cargo (593) | `inventory_requires_the_prebuilt_harness_before_cargo` (`harness_bin = ""`, inventory `unit/core` → exit 2, stderr contains `requires an executable EDGEZERO_TEST_HARNESS_BIN`, no `executed`; script contains `"$EDGEZERO_TEST_HARNESS_BIN" acceptance --sentinels` and none of `check_outbound_cutover_evidence`, `test_integration.sh`, `cargo run`) |
  | {env} inventory guard … (610-703, 5 envs x 8) | `{slug}_inventory_executes_the_whole_suite_once`, `…_rejects_every_missing_required_test`, `…_preserves_suite_failure`, `…_requires_exact_passed_names`, `…_requires_exact_split_names`, `…_requires_exact_suffix_names`, `…_requires_exact_split_suffix_names`, `…_rejects_nonexact_listed_names`; slugs `axum_native`, `axum_chunked`, `unit_core`, `unit_cloudflare`, `unit_fastly` (one macro invocation per environment) |
  | inventory guard rejects unknown environments (705) | `inventory_rejects_unknown_environments` (exit 1, stderr `no ready test sentinels`, no `executed`) |

- [ ] **Step 2: Run the tests to see which fail before the callers change**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml tooling::`
  Expected: 44 tests run. Exactly three fail:
  - `script_tooling_package_and_its_install_steps_are_gone` (`test.yml` and `run_tests.sh` still run `npm ci --prefix scripts`)
  - `retired_scripts_have_no_live_callers` (`scripts/ci_tooling.test.mjs` exists and `test.yml` names it)
  - `local_suite_requires_the_repaired_viceroy_before_any_long_step` (last recorded call is still `npm ci`)

  The other 41 pass against the unchanged tree.
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml --test run_test_nonzero`
  Expected: `test result: ok. 135 passed`.

- [ ] **Step 3: Record the Node baseline and the Node side of the subject-mutation differential**
  This runs on the unedited tree, before Step 4 deletes the Node tests. The Rust side of the same table runs in Step 6, after the edits.
  ```sh
  cargo build --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml
  export EDGEZERO_TEST_HARNESS_BIN="$PWD/crates/edgezero-test-harness/target/debug/edgezero-test-harness"
  node --test --test-reporter=tap scripts/ci_tooling.test.mjs | tail -8                 # "# tests 41", "# pass 41"
  node --test --test-reporter=tap scripts/run_test_nonzero.test.mjs | tail -8           # "# tests 135", "# pass 135"
  node --test --test-reporter=tap scripts/qualify_response_egress.test.mjs | tail -8    # "# tests 2", "# pass 2"
  ```
  For each mutation:
  - Copy the file aside.
  - Apply the edit.
  - Run the Node test via `--test-name-pattern`. Record the exit code; it must be nonzero.
  - Restore the copy.

  Finish with `git diff --exit-code` on the five files.

  | ID | Temporary edit | Node pattern | Rust test |
  | --- | --- | --- | --- |
  | M1 | `scripts/ci_viceroy.sh`: delete line 90 (`test "$(sha256 "$stock")" = "$stock_identity"`) | `MUTATE_STOCK` | `tooling::viceroy::warm_repair_fails_closed_for_mutated_stock` |
  | M2 | `scripts/run_test_nonzero.sh` line 118: `0 failed;` → `[0-9]+ failed;` | `a success summary with failed tests` | `--test run_test_nonzero success_exit_rejects_success_summary_with_failed_tests` |
  | M3 | `.github/workflows/test.yml` line 20: `fail-fast: false` → `fail-fast: true` | `preserves trigger keys` | `tooling::workflows::workflow_yaml_preserves_trigger_keys_and_scalar_types` |
  | M4 | `scripts/qualify_response_egress.mjs` line 51: delete `!url.username && !url.password && ` | `requires allowlisting` | `tooling::egress_collector::hosted_collection_requires_allowlisting_finite_budgets_and_no_private_fields` (the `https://token@…` target is then accepted: `URL.origin` drops userinfo. Verified on a scratch copy: exit 0 vs 2) |
  | M5 | `scripts/run_tests.sh`: delete lines 25-28 (the `VICEROY_BIN` check) | `repaired Viceroy` | `tooling::local_runner::local_suite_requires_the_repaired_viceroy_before_any_long_step` |
  | M6 | `scripts/run_test_nonzero.sh` line 30: `exact=1` → `exact=0` | `unit/core inventory guard requires exact passed` | `--test run_test_nonzero unit_core_inventory_requires_exact_passed_names` |

  Keep the Node exit codes. Step 6 adds the Rust exit codes, and the 6x2 table goes in the PR description.

- [ ] **Step 4: Remove the Node tests, the tooling package and every caller** (edits listed under Files)
  Then: `git grep -n -E "ci_tooling\.test|run_test_nonzero\.test|qualify_response_egress\.test|--prefix scripts|scripts/package" -- ':!docs/superpowers' ':!docs/audits'`
  Expected: no hits outside `crates/edgezero-test-harness/src/tooling/` (the `RETIRED_SCRIPTS` entries and the
  `--prefix scripts` assertion are the only ones, once those files are tracked).

- [ ] **Step 5: Update the harness README**
  Replace README lines 152-161 with:
  ```markdown
  Workflow and tooling guards are Rust tests in `src/tooling/` and `tests/run_test_nonzero.rs`, run by
  the harness test command below. They parse `.github/workflows/*.yml` and reject malformed YAML and
  duplicate keys. They drive `scripts/run_tests.sh`, `scripts/ci_viceroy.sh`, `scripts/run_test_nonzero.sh`
  and the hosted egress collector as subprocesses, with fake tools on `PATH`. They need `bash`, `git`,
  `sha256sum` and `node` on `PATH`; a missing tool fails the test.
  ```
  In the layout block, after the `src/checks/` line, add:
  ```text
  src/tooling/                 workflow, local-runner and script-behavior tests (test-only)
  tests/run_test_nonzero.rs    sentinel-guard tests against the built harness binary
  ```

- [ ] **Step 6: Run everything to verify**
  - Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml`
    Expected: all pass. The count grows by 44 unit tests plus 135 in `run_test_nonzero`: on the 694 baseline, 738 unit + 135 integration.
  - Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml -- --list tooling:: | grep -c ': test$'` Expected: `44`.
  - Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml --test run_test_nonzero -- --list | grep -c ': test$'` Expected: `135`.
  - Show that the test build does not rebuild the harness bin, so it is still built once per CI job:
    ```sh
    bin=crates/edgezero-test-harness/target/debug/edgezero-test-harness
    cargo build --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml
    before=$(stat -f %m "$bin" 2>/dev/null || stat -c %Y "$bin")
    cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml --no-run
    after=$(stat -f %m "$bin" 2>/dev/null || stat -c %Y "$bin")
    test "$before" = "$after" && echo unchanged
    ```
    Expected: `unchanged`.
  - Run: `cargo clippy --locked --manifest-path crates/edgezero-test-harness/Cargo.toml --all-targets -- -D warnings` and `cargo fmt --manifest-path crates/edgezero-test-harness/Cargo.toml --all -- --check`. Expected: clean.
  - Run: `scripts/test_integration.sh check` Expected: pass (unchanged).
  - Rust side of the Step 3 differential: apply M1-M6 one at a time, in the same copy-aside, edit, restore way. Run the Rust test named in the table (`cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml <filter> -- --exact` for unit tests; `--test run_test_nonzero <name> -- --exact` for the guard tests). Expected: each exits nonzero, and passes again after restore. Finish with `git diff --exit-code` on the five files.

- [ ] **Step 7: Commit**
  ```sh
  git add crates/edgezero-test-harness/src/main.rs crates/edgezero-test-harness/src/tooling \
    crates/edgezero-test-harness/tests/run_test_nonzero.rs crates/edgezero-test-harness/README.md \
    .github/workflows/test.yml .github/dependabot.yml scripts/run_tests.sh \
    scripts/ci_tooling.test.mjs scripts/run_test_nonzero.test.mjs scripts/qualify_response_egress.test.mjs \
    scripts/package.json scripts/package-lock.json
  git commit -m "Port CI tooling and guard script tests to the Rust harness"
  ```

**Open points:**
- The streaming test keeps Node's 3 s in-fixture deadline while hundreds of guard runs execute in parallel. Do not lengthen it unless a flake is seen.
- After T1 no cli-suite step visibly reads `EDGEZERO_TEST_HARNESS_BIN`, yet "Build native test harness" still runs for `cli`. The plan leaves that CI text alone; dropping `|| matrix.suite == 'cli'` together with the consumer assertion is a possible follow-up.
- `.claude/commands/check-ci.md` stays accurate apart from the harness gate now needing `node` on `PATH`; it is left unchanged.

---

### Shared context for T2–T7: the `check` usage string

The `check` usage string grows by one selector per task. The cumulative value after each task
is used in three places:
- `select()`'s two error messages;
- the `run()` help line;
- the assertion in the `H/src/main.rs` test
  `static_check_help_runs_without_provider_tools_or_fixture_output` (base line 1301).

The `\|` is table escaping; the real strings contain a plain `|`.

| After | Usage string |
| --- | --- |
| base | `check [all\|dependencies\|forwarding\|image-optimizer]` |
| T2 | `check [all\|dependencies\|forwarding\|image-optimizer\|placeholder-pins]` |
| T3 | `check [all\|dependencies\|forwarding\|image-optimizer\|placeholder-pins\|legacy-typed-reads]` |
| T4 | `check [all\|dependencies\|forwarding\|image-optimizer\|placeholder-pins\|legacy-typed-reads\|geo-dependencies\|native-store-dependencies]` |
| T5 | `check [all\|dependencies\|forwarding\|image-optimizer\|placeholder-pins\|legacy-typed-reads\|geo-dependencies\|native-store-dependencies\|feature-matrix]` |
| T6 | `check [all\|dependencies\|forwarding\|image-optimizer\|placeholder-pins\|legacy-typed-reads\|geo-dependencies\|native-store-dependencies\|feature-matrix\|legacy-outbound-api]` |
| T7 | `check [all\|dependencies\|forwarding\|image-optimizer\|placeholder-pins\|legacy-typed-reads\|geo-dependencies\|native-store-dependencies\|feature-matrix\|legacy-outbound-api\|docs-contract]` |

From T5 on, the help text has a second line saying that `all` excludes `feature-matrix`.

---

### Task T2: `check placeholder-pins`

**Files:**
- Create: `H/src/checks/placeholders.rs`. The name must not contain `pin`, because the check
  scans every `*pin*.rs` and would scan its own fixtures.
- Modify: `H/src/checks.rs`. Add `mod placeholders;`, `Selection::PlaceholderPins`, the
  `"placeholder-pins"` arm in `select()`, the usage strings, and the branch in `run_at()`
  (after `image_optimizer::invalidate`, before `dependencies::run`). Add `rust_sources`.
  Extend the selection test.
- Modify: `H/src/main.rs`, test `static_check_help_runs_without_provider_tools_or_fixture_output`. Use the T2 usage string.
- Modify: `crates/edgezero-core/tests/canonical_form_pins.rs:4`. Change the doc line to
  ``//! `scripts/test_integration.sh check placeholder-pins` (per spec section 13.1) which``.
  This file is scanned, so the new line contains none of the seven placeholder forms.
- Modify: `.github/workflows/test.yml`. Delete the step `No placeholder pins`.
- Modify: `H/README.md`:
  - Add `scripts/test_integration.sh check placeholder-pins` to the code block under
    "Static repository checks".
  - After the "compiles the actual forwarding guide example." sentence, add:
    "`placeholder-pins` rejects placeholder hashes in `*pin*.rs` files under `crates/` and
    `examples/`, `target/` included."
  - In the layout block, change `static dependency audits and forwarding doctest` to
    `static repository checks`.
- Modify: `H/src/tooling/workflows.rs`. Append `scripts/check_no_placeholder_pins.sh` to
  `RETIRED_SCRIPTS`. No other T1 assertion names the deleted step.
- Delete: `scripts/check_no_placeholder_pins.sh`
- Test: `H/src/checks/placeholders.rs` (`mod tests`), `H/src/checks.rs` (`mod tests`)

**Interfaces:**
- Consumes: `crate::evidence::{Result, require}`; `RETIRED_SCRIPTS` (T1).
- Produces:
  - `pub(super) fn rust_sources(root: &Path, keep: fn(&Path) -> bool) -> Result<Vec<(String, String)>>`
    in `H/src/checks.rs`. T3 consumes it. It returns `(root-relative path, text)` for every
    regular `*.rs` file under `crates/` and `examples/` that passes `keep`, sorted by path.
    Specifically:
    - it descends into `target/` and does not follow symlinks;
    - it reads text lossily;
    - it skips entries that vanish mid-walk or before reading (`NotFound` below a root);
    - it returns `Err` if either root is missing, or on any other I/O error.
  - `Selection::PlaceholderPins`, included in `All`.

- [ ] **Step 1: Write the failing tests**

  In `placeholders.rs` `mod tests` (`use std::path::Path;`):
  ```rust
  #[test]
  fn pin_scope_is_the_case_sensitive_find_glob() {
      for path in ["crates/edgezero-core/tests/canonical_form_pins.rs", "crates/x/src/spin.rs",
                   "examples/b/target/debug/out/pin.rs", "crates/x/.pin.rs"] {
          assert!(is_pin_file(Path::new(path)), "{path}");
      }
      for path in ["crates/x/src/lib.rs", "crates/x/src/PIN.rs", "crates/x/src/pins.txt",
                   "crates/x/pin/lib.rs", "crates/edgezero-test-harness/src/checks/placeholders.rs"] {
          assert!(!is_pin_file(Path::new(path)), "{path}");
      }
  }

  #[test]
  fn every_placeholder_form_is_one_violation() {
      for (line, label) in [
          (r#"const SHA: &str = "...";"#, "..."),
          (r#"const SHA: &str = "…";"#, "ellipsis (…)"),
          (r#"const SHA: &str = "fixed-hex-value";"#, "fixed-hex-value"),
          (r#"const SHA: &str = "FIXME_SHA";"#, "FIXME_SHA"),
          (r#"const SHA: &str = "deadbeef";"#, "deadbeef placeholder"),
          (r#"const SHA: &str = "<hex>";"#, "<hex> placeholder"),
          (r#"const SHA: &str = "0000000000000000";"#, "all-zero placeholder"),
      ] {
          assert_eq!(
              violations("crates/a/tests/pins.rs", &format!("// ok\n{line}\n")),
              vec![format!("crates/a/tests/pins.rs:2:{line}: violation: placeholder pin — {label}")]
          );
      }
  }

  #[test]
  fn each_matching_form_on_a_line_counts_separately() {
      assert_eq!(violations("p.rs", r#"const SHA: &str = "deadbeef0000000000000000";"#).len(), 2);
  }

  #[test]
  fn exempt_comments_need_a_marker_after_a_double_slash() {
      for line in [r#"const SHA: &str = "deadbeef"; // placeholder until computed"#,
                   "// refuses deadbeef", "// Phase A: deadbeef", "// spec section 13.1 deadbeef"] {
          assert!(violations("p.rs", line).is_empty(), "{line}");
      }
      for line in [r#"/* placeholder */ const SHA: &str = "deadbeef";"#, r#"placeholder: "deadbeef""#,
                   r#"const SHA: &str = "deadbeef"; // TODO"#] {
          assert_eq!(violations("p.rs", line).len(), 1, "{line}");
      }
  }

  #[test]
  fn near_misses_are_not_placeholders() {
      for line in [r#"const SHA: &str = "000000000000000";"#, r#"const SHA: &str = "DEADBEEF";"#,
                   "let r = 0..=9;", "fn f(a: Vec<u8>) {}"] {
          assert!(violations("p.rs", line).is_empty(), "{line}");
      }
  }

  #[test]
  fn run_scans_only_pin_files_including_target_directories() {
      // tempdir with crates/ and examples/ only
      assert!(super::run(root).is_ok()); // zero pin files passes, as before
      // add crates/a/src/lib.rs = `const SHA: &str = "deadbeef";` (not a pin file)
      assert!(super::run(root).is_ok());
      // add examples/b/target/debug/out/pin.rs with the same line
      let error = super::run(root).unwrap_err().to_string();
      assert!(error.contains("1 placeholder pin(s) found. Replace with the real computed SHA."), "{error}");
      assert!(error.contains("examples/b/target/debug/out/pin.rs:1:"), "{error}");
  }
  ```
  In `checks.rs` `mod tests`:
  ```rust
  #[test]
  fn rust_sources_walk_crates_and_examples_including_target_without_symlinks() {
      // tempdir: crates/a/src/lib.rs ("lib"), crates/a/target/debug/out/gen.rs (bytes b"gen\xff"),
      //          examples/b/src/pin.rs, crates/a/README.md, scripts/x.rs,
      //          and on unix a symlink crates/a/src/link.rs -> lib.rs
      let sources = super::rust_sources(root, |_| true).unwrap();
      assert_eq!(sources.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(),
                 ["crates/a/src/lib.rs", "crates/a/target/debug/out/gen.rs", "examples/b/src/pin.rs"]);
      assert_eq!(sources[1].1, "gen\u{fffd}");
      assert_eq!(super::rust_sources(root, |path| path.ends_with("pin.rs")).unwrap().len(), 1);
      // remove examples/
      assert!(super::rust_sources(root, |_| true).is_err());
  }
  ```
  Add `"placeholder-pins"` to the name list in
  `static_checks_have_one_explicit_selection_without_runtime_arguments`.
  Add `placeholder_scan_with_no_pin_files_is_an_error`: an empty `crates/` and `examples/` tree
  makes `run` return `Err` containing `no pin files found`, so a moved directory cannot pass vacuously.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml checks::`
  Expected: compile errors `cannot find function \`is_pin_file\`` / `violations` / `rust_sources`.

- [ ] **Step 3: Implement**
  - `fn is_pin_file(path: &Path) -> bool` in `placeholders.rs`: the file name ends in `.rs` and
    the part before `.rs` contains `pin`. Case-sensitive, basename only, like
    `find -name "*pin*.rs"`.
  - `fn violations(path: &str, text: &str) -> Vec<String>`: for each of the seven
    `(label, needle)` pairs, in the order above, and each line (1-based) containing the
    needle, emit `{path}:{line}:{content}: violation: placeholder pin — {label}`. Skip the
    line if, after its first `//`, it contains `refuses`, `placeholder`, `Phase A` or
    `spec section`. This is the old `grep -v "//.*refuses\|…"` filter. The all-zero needle is
    16 `0` characters, which equals `0\{16,\}`.
  - `pub(super) fn run(root: &Path) -> Result<()>`: take
    `super::rust_sources(root, is_pin_file)?`. On violations, return
    `Err("{n} placeholder pin(s) found. Replace with the real computed SHA.\n{lines}")`.
    Otherwise print `placeholder pins: {n} pin files clean`.
  - `rust_sources` in `checks.rs`:
    - Recursive `fs::read_dir` over `root/crates` and `root/examples`.
    - Use `DirEntry::file_type()`, which does not follow symlinks, and skip symlinks, as
      `grep -r` does.
    - Read with `String::from_utf8_lossy`: grep reads bytes, so a non-UTF-8 file must not
      abort the scan.
    - Treat `NotFound` below a root as a vanished entry and skip it; the old
      `2>/dev/null || true` tolerated it too.
    - Return paths with `/` separators.

- [ ] **Step 4: Run tests to verify they pass**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml`
  Expected: all pass. Then `scripts/test_integration.sh check placeholder-pins` prints
  `placeholder pins: 2 pin files clean` (`canonical_form_pins.rs` and
  `fixtures/request-fidelity/src/spin.rs`). `scripts/test_integration.sh check` exits 0.
  Run the harness Clippy and fmt gates (Global Constraints).

- [ ] **Step 5: Confirm the old script rejects every recorded mutation, then delete it and its callers**
  1. `bash scripts/check_no_placeholder_pins.sh` on the real tree, with `placeholders.rs`
     present. Expected: exit 0.
  2. Save outside the repository and run with `R=$(git rev-parse --show-toplevel) S=$(mktemp -d) bash t2.sh`:
     ```bash
     #!/usr/bin/env bash
     set -u
     mkdir -p "$S/scripts" "$S/crates/edgezero-core/tests"
     cp "$R/scripts/check_no_placeholder_pins.sh" "$S/scripts/"
     pins="$S/crates/edgezero-core/tests/canonical_form_pins.rs"
     while IFS= read -r line; do
       cp "$R/crates/edgezero-core/tests/canonical_form_pins.rs" "$pins"; printf '%s\n' "$line" >> "$pins"
       bash "$S/scripts/check_no_placeholder_pins.sh" > /dev/null 2>&1; echo "$? <= $line"
     done <<'EOF'
     const SHA: &str = "...";
     const SHA: &str = "…";
     const SHA: &str = "fixed-hex-value";
     const SHA: &str = "FIXME_SHA";
     const SHA: &str = "deadbeef";
     const SHA: &str = "<hex>";
     const SHA: &str = "0000000000000000";
     /* placeholder */ const SHA: &str = "deadbeef";
     placeholder: "deadbeef"
     const SHA: &str = "deadbeef"; // TODO
     const SHA: &str = "deadbeef0000000000000000";
     const SHA: &str = "000000000000000";
     const SHA: &str = "DEADBEEF";
     const SHA: &str = "deadbeef"; // placeholder until computed
     // refuses deadbeef
     // Phase A: deadbeef
     // spec section 13.1 deadbeef
     EOF
     cp "$R/crates/edgezero-core/tests/canonical_form_pins.rs" "$pins"
     for file in crates/a/src/lib.rs examples/b/target/debug/out/pin.rs crates/a/src/PIN.rs crates/a/src/spin.rs; do
       mkdir -p "$S/$(dirname "$file")"; printf 'const SHA: &str = "deadbeef";\n' > "$S/$file"
       bash "$S/scripts/check_no_placeholder_pins.sh" > /dev/null 2>&1; echo "$? <= $file"; rm "$S/$file"
     done
     ```
     Expected, recorded on base e0bf8402: the first 11 lines exit `1` (the 11th line has two
     violations), the next 6 exit `0`, then `lib.rs 0`, `target/…/pin.rs 1`, `PIN.rs 0`,
     `spin.rs 1`. These outcomes match the Rust fixtures.
  3. `git rm scripts/check_no_placeholder_pins.sh`. Apply the `test.yml`, README,
     `canonical_form_pins.rs` and `RETIRED_SCRIPTS` edits listed under Files. `run_tests.sh` needs
     no edit: it already runs `scripts/test_integration.sh check`, so the check now also
     runs locally, where it did not before.
  4. `grep -rn check_no_placeholder_pins --exclude-dir=target --exclude-dir=superpowers --exclude-dir=node_modules .`
     prints only the `RETIRED_SCRIPTS` entry in `H/src/tooling/workflows.rs`.
  5. Rerun the harness tests.

- [ ] **Step 6: Commit**
  `git add -A crates/edgezero-test-harness crates/edgezero-core/tests/canonical_form_pins.rs .github/workflows/test.yml scripts/check_no_placeholder_pins.sh`
  `git commit -m "Move the placeholder pin check into the harness"`

---

### Task T3: `check legacy-typed-reads`

**Files:**
- Create: `H/src/checks/legacy_typed_reads.rs`
- Modify: `H/Cargo.toml`. Add `regex = "=1.13.1"` to `[dependencies]`; the root workspace
  pins the same version.
- Modify: `H/Cargo.lock`. Add exactly four packages: `aho-corasick 1.1.5`, `regex 1.13.1`,
  `regex-automata 0.4.18`, `regex-syntax 0.8.11`. `memchr` stays at 2.8.1.
- Modify: `H/src/checks.rs`. Add `mod legacy_typed_reads;`,
  `Selection::LegacyTypedReads`, `"legacy-typed-reads"`, the usage strings, and the
  `run_at()` branch right after placeholder-pins. Extend the selection test.
- Modify: `H/src/main.rs`, test `static_check_help_runs_without_provider_tools_or_fixture_output`. Use the T3 usage string.
- Modify: `.github/workflows/test.yml`. Delete the step `No legacy typed reads`.
- Modify: `H/README.md`:
  - Add `scripts/test_integration.sh check legacy-typed-reads`.
  - Add the sentence "`legacy-typed-reads` rejects legacy per-leaf config and secret reads,
    nested `AppConfig` extractors and the superseded serde constructor in `.rs` files there."
- Modify: `H/src/tooling/workflows.rs`. Append `scripts/check_no_legacy_typed_reads.sh` to
  `RETIRED_SCRIPTS`.
- Delete: `scripts/check_no_legacy_typed_reads.sh`
- Test: `H/src/checks/legacy_typed_reads.rs` (`mod tests`)

**Interfaces:**
- Consumes: `super::rust_sources` (T2); `RETIRED_SCRIPTS` (T1).
- Produces:
  - The harness's normal `regex` dependency. T4, T6 and T7 use it and must not add it again.
  - `Selection::LegacyTypedReads`, included in `All`.

**Self-scan rule.** This module lives under `crates/`, so the check scans it. No single
source line in it, including tests, messages and the regexes, may match any of the four
rules. Build positive fixtures and the two literal-bearing strings from split pieces,
breaking inside the forbidden shape. For example:
- `["AppConfig<Option<App", "Config<T>>>"].concat()`
- `concat!("config_out_of_date", "_from_serde")`
- the nested message as
  `concat!("nested AppConfig extractor — AppConfig<App", "Config<…>> is illegal per spec 3.3")`

Note that `["AppConfig<Option<", "AppConfig<T>>>"]` still matches, because `[^>]*` spans
`", "`. Do not add a path exclusion; the test `module_source_passes_its_own_scan` enforces
the rule.

- [ ] **Step 1: Write the failing tests** (fixtures below are shown unsplit for readability;
  write them split per the rule above)
  ```rust
  const CONFIG: &str = "legacy per-leaf config read — use AppConfig<C> extractor instead";
  const SECRET: &str = "legacy per-leaf secret read — use AppConfig<C> extractor instead";
  const NESTED: &str = /* "nested AppConfig extractor — AppConfig<AppConfig<…>> is illegal per spec 3.3", split */;
  const SERDE: &str = "superseded config serde constructor — use store_deserialization_from_serde";
  fn rules(path: &str, line: &str) -> Vec<String> // the suffix after ": violation: " of each violation

  #[test]
  fn legacy_config_reads_are_rejected_with_optional_whitespace() {
      for line in [r#"let v = config_store_default()?.get("k");"#,
                   r#"let v = config_store_default()? . get("k");"#,
                   "let v = config_store_default()?\t.\tget(\"k\");"] {
          assert_eq!(rules("crates/a/src/lib.rs", line), [CONFIG], "{line}");
      }
      for line in [r#"config_store_default().get("k")"#, r#"config_store_default()?.get_all("k")"#] {
          assert!(rules("crates/a/src/lib.rs", line).is_empty(), "{line}");
      }
  }

  #[test]
  fn legacy_secret_reads_are_rejected() {
      assert_eq!(rules("crates/a/src/lib.rs", "let s = secret_store.require_str(&cfg.api_key);"), [SECRET]);
      for line in ["secret_store.require_str( &cfg.api_key)", "secret_store.require_str(&config.api_key)"] {
          assert!(rules("crates/a/src/lib.rs", line).is_empty(), "{line}");
      }
  }

  #[test]
  fn nested_app_config_is_rejected_outside_target_and_the_ast_gate() {
      let nested = "fn h(c: AppConfig<Option<AppConfig<T>>>) {}";
      assert_eq!(rules("examples/app-demo/src/handlers.rs", nested), [NESTED]);
      for path in ["crates/a/target/debug/gen.rs", "crates/edgezero-cli/src/bin/check_no_nested_app_config.rs"] {
          assert!(rules(path, nested).is_empty(), "{path}");
      }
      assert!(rules("examples/app-demo/src/handlers.rs", "fn h(a: AppConfig<T>, b: AppConfig<U>) {}").is_empty());
  }

  #[test]
  fn superseded_serde_constructor_is_rejected_outside_target() {
      let line = "let e = x::config_out_of_date_from_serde(err);";
      assert_eq!(rules("crates/a/src/lib.rs", line), [SERDE]);
      assert_eq!(rules("crates/edgezero-cli/src/bin/check_no_nested_app_config.rs", line), [SERDE]);
      assert!(rules("examples/b/target/debug/build/x/out/gen.rs", line).is_empty());
  }

  #[test]
  fn per_leaf_reads_are_rejected_inside_target_and_the_ast_gate() {
      assert_eq!(rules("crates/a/target/gen.rs", r#"let v = config_store_default()?.get("k");"#), [CONFIG]);
      assert_eq!(rules("crates/a/target/gen.rs", "let s = secret_store.require_str(&cfg.api_key);"), [SECRET]);
      assert_eq!(rules("crates/edgezero-cli/src/bin/check_no_nested_app_config.rs",
                       r#"let v = config_store_default()?.get("k");"#), [CONFIG]);
  }

  #[test]
  fn violations_name_path_line_and_rule() {
      let line = "let s = secret_store.require_str(&cfg.api_key);";
      assert_eq!(violations("crates/a/src/lib.rs", &format!("fn a() {{}}\n{line}\n")),
                 [format!("crates/a/src/lib.rs:2:{line}: violation: {SECRET}")]);
  }

  #[test]
  fn module_source_passes_its_own_scan() {
      assert_eq!(violations("crates/edgezero-test-harness/src/checks/legacy_typed_reads.rs",
                            include_str!("legacy_typed_reads.rs")), Vec::<String>::new());
  }

  #[test]
  fn run_reads_only_rust_files_and_reports_a_count() {
      // tempdir with crates/ and examples/; crates/a/src/lib.md holds the secret fixture
      assert!(super::run(root).is_ok());
      // add crates/a/src/lib.rs with the same line
      let error = super::run(root).unwrap_err().to_string();
      assert!(error.contains("1 violation(s) found. Migrate to the AppConfig<C> blob-model extractor."), "{error}");
  }
  ```
  Add `"legacy-typed-reads"` to the selection test.
  Add `legacy_typed_read_scan_with_no_sources_is_an_error`: a root with no `.rs` sources under the
  scanned roots makes `run` return `Err` containing `no Rust sources found`.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml legacy_typed_reads`
  Expected: compile errors (`violations`, `run` and `regex` are missing).

- [ ] **Step 3: Add `regex` and implement**
  - Edit `H/Cargo.toml`, then run
    `cargo metadata --offline --manifest-path crates/edgezero-test-harness/Cargo.toml --format-version 1 > /dev/null`.
    If the resolver picks newer `regex-automata`/`regex-syntax`, run
    `cargo update --offline --manifest-path crates/edgezero-test-harness/Cargo.toml -p regex-automata --precise 0.4.18`
    and the same for `-p regex-syntax --precise 0.8.11`.
  - `git diff crates/edgezero-test-harness/Cargo.lock` must show only the four additions.
    This sequence was verified offline in a scratch copy of the harness.
  - `fn violations(path: &str, text: &str) -> Vec<String>`. Apply four rules per line,
    emitting `{path}:{line}:{content}: violation: {message}`. Compile each regex once with
    `std::sync::LazyLock`. The rules, in this order:

    | Rule | Regex | Skips |
    | --- | --- | --- |
    | 1 | `config_store_default\(\)\?\s*\.\s*get\(` | none |
    | 2 | `secret_store\.require_str\(&cfg\.` | none |
    | 3 | `AppConfig<[^>]*AppConfig<` | paths with a `target` directory component; basename `check_no_nested_app_config.rs` |
    | 4 | the split literal `config_out_of_date_from_serde` | paths with a `target` directory component |

    These are the old `grep` BRE patterns, ported one for one; BRE `(`, `)` and `?` are
    literals. The skips mirror `--exclude-dir=target` and `--exclude=`.
  - `pub(super) fn run(root: &Path) -> Result<()>`: apply `violations` to every entry of
    `super::rust_sources(root, |_| true)?`, then:
    - on violations, return
      `Err("{n} violation(s) found. Migrate to the AppConfig<C> blob-model extractor.\n{lines}")`;
    - otherwise print `legacy typed reads: {files} Rust files clean`.

- [ ] **Step 4: Run tests to verify they pass**
  - Run the full harness tests, clippy and fmt.
  - `scripts/test_integration.sh check legacy-typed-reads` exits 0.
  - `scripts/test_integration.sh check` exits 0.

- [ ] **Step 5: Confirm the old script rejects every recorded mutation, then delete it and its callers**
  1. `bash scripts/check_no_legacy_typed_reads.sh` on the real tree, with
     `legacy_typed_reads.rs` present. Expected: exit 0. This is the independent proof of the
     self-scan rule.
  2. Save outside the repository and run with `R=$(git rev-parse --show-toplevel) S=$(mktemp -d) bash t3.sh`:
     ```bash
     #!/usr/bin/env bash
     set -u
     while IFS=$'\t' read -r path line; do
       rm -rf "$S/t"; mkdir -p "$S/t/scripts" "$S/t/crates" "$S/t/examples" "$(dirname "$S/t/$path")"
       cp "$R/scripts/check_no_legacy_typed_reads.sh" "$S/t/scripts/"; printf '%s\n' "$line" > "$S/t/$path"
       bash "$S/t/scripts/check_no_legacy_typed_reads.sh" > /dev/null 2>&1; echo "$? <= $path | $line"
     done <<'EOF'
     crates/a/src/lib.rs	let v = config_store_default()?.get("k");
     crates/a/src/lib.rs	let v = config_store_default()? . get("k");
     crates/a/src/lib.rs	let v = config_store_default()?	.	get("k");
     crates/a/src/lib.rs	let s = secret_store.require_str(&cfg.api_key);
     examples/app-demo/src/handlers.rs	fn h(c: AppConfig<Option<AppConfig<T>>>) {}
     crates/a/src/lib.rs	let e = x::config_out_of_date_from_serde(err);
     crates/a/target/gen.rs	let v = config_store_default()?.get("k");
     crates/a/target/gen.rs	let s = secret_store.require_str(&cfg.api_key);
     crates/edgezero-cli/src/bin/check_no_nested_app_config.rs	let e = x::config_out_of_date_from_serde(err);
     crates/edgezero-cli/src/bin/check_no_nested_app_config.rs	let v = config_store_default()?.get("k");
     crates/a/src/lib.rs	let v = config_store_default().get("k");
     crates/a/src/lib.rs	let v = config_store_default()?.get_all("k");
     crates/a/src/lib.rs	let s = secret_store.require_str( &cfg.api_key);
     crates/a/src/lib.rs	let s = secret_store.require_str(&config.api_key);
     examples/app-demo/src/handlers.rs	fn h(a: AppConfig<T>, b: AppConfig<U>) {}
     crates/a/target/debug/gen.rs	fn h(c: AppConfig<Option<AppConfig<T>>>) {}
     crates/edgezero-cli/src/bin/check_no_nested_app_config.rs	fn h(c: AppConfig<Option<AppConfig<T>>>) {}
     examples/b/target/debug/build/x/out/gen.rs	let e = x::config_out_of_date_from_serde(err);
     crates/a/src/lib.md	let v = config_store_default()?.get("k");
     EOF
     ```
     The separator in the heredoc is a TAB. Expected, recorded on base: the first 10 rows
     exit `1` and the last 9 exit `0`, matching the Rust fixtures one for one.
  3. `git rm scripts/check_no_legacy_typed_reads.sh`. Apply the `test.yml`, README and
     `RETIRED_SCRIPTS` edits. `run_tests.sh` needs no edit, as in T2.
  4. `grep -rn check_no_legacy_typed_reads --exclude-dir=target --exclude-dir=superpowers --exclude-dir=node_modules .`
     prints only the `RETIRED_SCRIPTS` entry in `H/src/tooling/workflows.rs`.
  5. Rerun the harness tests.

- [ ] **Step 6: Commit**
  `git add -A crates/edgezero-test-harness .github/workflows/test.yml scripts/check_no_legacy_typed_reads.sh`
  `git commit -m "Move the legacy typed read check into the harness"`

---

### Task T4: `check geo-dependencies` and `check native-store-dependencies`

**Files:**
- Create: `H/src/checks/geo_dependencies.rs`
- Create: `H/src/checks/native_store_dependencies.rs`
- Create: `H/src/checks/dependency_graph_mutations.txt`. These are the recorded cases (content
  in Step 1). Both the Rust tests and the old-script driver read this file.
- Modify: `H/src/checks/dependencies.rs`. Add the shared graph helpers and the test-only replay
  helpers below. Leave `audit` and `audit_map_features` unchanged.
- Modify: `H/src/checks.rs`. Add both modules, `Selection::{GeoDependencies,
  NativeStoreDependencies}`, the selectors, the usage strings, and `run_at()` branches right
  after `dependencies::run`. Extend the selection test.
- Modify: `H/src/main.rs`, test `static_check_help_runs_without_provider_tools_or_fixture_output`. Use the T4 usage string.
- Modify: `.github/workflows/test.yml`:
  - Delete the steps `Native store dependency isolation` and `Geo dependency isolation`.
  - In the step `Bundled demo logging and fallback TCP contracts`, remove the
    `scripts/portable_dependency_checks.test.mjs` token from the `node --test` line. If no
    file remains on that line, delete the line.
- Modify: `H/src/tooling/`:
  - Delete `native_store_contract.rs` and its `mod native_store_contract;` line in `mod.rs`. Its
    test `native_store_dependency_contract_fails_closed_on_an_aws_only_graph_error` runs the
    deleted script under a fake `cargo`. Its replacement is
    `native_store_dependencies::tests::aws_only_graph_error_fails_closed`.
  - In `workflows.rs`, append `scripts/check_geo_dependency_contract.sh`,
    `scripts/check_native_store_dependency_contract.sh`, `scripts/portable_dependency_checks.sh`
    and `scripts/portable_dependency_checks.test.mjs` to `RETIRED_SCRIPTS`.
- Modify: `H/README.md`:
  - Add `scripts/test_integration.sh check geo-dependencies` and
    `scripts/test_integration.sh check native-store-dependencies`.
  - Add the sentence: "`geo-dependencies` and `native-store-dependencies` read isolated
    normal `cargo tree --offline --locked` graphs. Geo stays default-off and adds no
    dependency, and native runtimes, stores, SDKs and Tokio runtime features stay out of
    core and WASM graphs."
- Delete: `scripts/check_geo_dependency_contract.sh`,
  `scripts/check_native_store_dependency_contract.sh`,
  `scripts/portable_dependency_checks.sh`, `scripts/portable_dependency_checks.test.mjs`
- Test: `mod tests` in `dependencies.rs`, `geo_dependencies.rs` and `native_store_dependencies.rs`

**Interfaces:**
- Consumes: `regex` (T3), `super::output`, `crate::evidence::require`; `RETIRED_SCRIPTS` and
  `tooling::native_store_contract` (T1).
- What `dependencies.rs` offers for reuse:
  - The helpers that fit are `super::output` (output cap, deadline, cancellation, nonzero
    exit carrying diagnostics) and the `CARGO`-env/`"cargo"` resolution with the 16 MiB cap
    used by `dependencies::run`.
  - `audit` and `audit_map_features` do not fit. They read `cargo metadata` JSON and an
    inverted feature tree, not `{p}|{f}` normal graphs.
- Produces (in `dependencies.rs`, `pub(super)`):
  - `fn tree_command(root: &Path, args: &[&str]) -> Command`. A pure builder for
    `cargo tree --offline --locked --edges normal --prefix none --format "{p}|{f}" <args>` in
    `root`, with the program taken from the `CARGO` env var, falling back to `cargo`.
    - Every query uses `--format "{p}|{f}"`, including those the native-store script ran
      without it. All of that script's package patterns are prefix-anchored on `^name v`, so
      the extra `|features` suffix changes no match.
  - `fn normal_graph(root: &Path, args: &[&str]) -> Result<String>`. Runs
    `super::output(&mut tree_command(root, args), 16 * 1024 * 1024)`.
  - `fn has_line(graph: &str, pattern: &str) -> bool`. Per-line `Regex` match, equal to
    `grep -Eq`. Never match across the whole text: `[^ ]` would span newlines.
  - `fn package_features(graph: &str, package: &str) -> String`. Takes the first line whose
    part before `|` starts with `"{package} v"`, returns the part after `|` minus a trailing
    ` (*)`, and returns `""` if there is no such line (the awk helpers).
  - `fn has_feature(features: &str, feature: &str) -> bool`. Exact comma-token match, i.e.
    `(^|,)f(,|$)`.
  - `fn wasm_tokio_violations(graph: &str) -> Vec<String>`. The port of
    `assert_wasm_tokio_features`.
  - Test-only (`#[cfg(test)]`):
    - `#[derive(Debug)] struct GraphMutation { query: Option<String>, passes: bool, message: String, graph: Option<String> }`,
      with `fn edit(&self) -> Option<(&str, Option<&str>)>` returning
      `query.map(|q| (q, graph))`. A query of `-` becomes `None`, and a graph of `FAIL`
      becomes `None`.
    - `fn graph_mutations(check: &str) -> Vec<GraphMutation>` and
    `fn replay(check: fn(&mut dyn FnMut(&[&str]) -> Result<String>) -> Result<()>, healthy: fn(&str) -> Option<String>, edit: Option<(&str, Option<&str>)>) -> (Result<()>, Vec<String>)`.
    The fake keys on `args.join(" ")` and records every query. The edited query returns
    the edit, or `Err("injected graph failure")` for `None`. Any other query returns
    `healthy(query)`, and `None` becomes `Err("unexpected cargo tree query: {query}")`.
  - `pub(super) fn check(tree: &mut dyn FnMut(&[&str]) -> Result<String>) -> Result<()>` and
    `pub(super) fn run(root: &Path) -> Result<()>` in each new module.
  - `Selection::{GeoDependencies, NativeStoreDependencies}`, both included in `All`.

- [ ] **Step 1: Write the failing tests and the recorded-case file**

  `H/src/checks/dependency_graph_mutations.txt`. This is exactly the table below; every row
  was recorded against the old scripts on base e0bf8402 with the Step 5 driver, giving
  `mismatches: 0`. Columns: check;query (`-` = none);old exit;expected message (`ok` =
  passes);graph (`\n` escapes, `FAIL` = cargo failure, `-` = empty output). One row ends its
  message with a space: `...failed: kv: ;`.
  ```text
  # check;query;old exit;message;graph
  geo;-;0;ok;-
  geo;-p edgezero-adapter-axum --no-default-features --features axum;42;injected graph failure;FAIL
  geo;-p edgezero-adapter-axum;1;Geo dependency contract: missing expected root package in native-default;edgezero-core v0.1.0|\n
  geo;-p edgezero-adapter-axum;1;Geo dependency contract: missing expected root package in native-default;edgezero-adapter-axum v0.1.0 (/p)\nedgezero-core v0.1.0|\n
  geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;1;Geo dependency contract: missing portable core in native-on;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront\n
  geo;-p edgezero-adapter-axum --no-default-features --features axum;1;Geo dependency contract: axum missing in native-off;edgezero-adapter-axum v0.1.0|\nedgezero-core v0.1.0|\n
  geo;-p edgezero-adapter-axum;1;Geo dependency contract: AWS SDK leaked into native-default;edgezero-adapter-axum v0.1.0|axum,default\nedgezero-core v0.1.0|\naws-config v1.0.0|\n
  geo;-p edgezero-adapter-axum;1;Geo dependency contract: AWS SDK leaked into native-default;edgezero-adapter-axum v0.1.0|axum,default\nedgezero-core v0.1.0|\naws-sdk-s3 v1.0.0|\n
  geo;-p edgezero-adapter-axum;1;Geo dependency contract: geo-cloudfront unexpectedly selected in native-default;edgezero-adapter-axum v0.1.0|axum,default,geo-cloudfront\nedgezero-core v0.1.0|\n
  geo;-p edgezero-adapter-axum;0;ok;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront-extra\nedgezero-core v0.1.0|\n
  geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;1;Geo dependency contract: geo-cloudfront missing in native-on;edgezero-adapter-axum v0.1.0|axum\nedgezero-core v0.1.0|\n
  geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;1;Geo dependency contract: geo-cloudfront changed the isolated normal dependency set;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront\nedgezero-core v0.1.0|\nhyper v1.0.0|\n
  geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;1;Geo dependency contract: geo-cloudfront changed the isolated normal dependency set;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront\nedgezero-core v0.1.1|\n
  geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;0;ok;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront\nedgezero-core v0.1.0|x (*)\nedgezero-core v0.1.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nedgezero-adapter-axum v1.0.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nedgezero-store-aws v1.0.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nedgezero-store-celld v1.0.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\naxum v1.0.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\naxum-core v1.0.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nreqwest v1.0.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nhyper v1.0.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nhyper-util v1.0.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nmio v1.0.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nsocket2 v1.0.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nipnet v1.0.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\naws-config v1.0.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\naws-sdk-dynamodb v1.0.0|\n
  geo;-p edgezero-core --no-default-features;1;Geo dependency contract: Tokio dependency leaked into portable core;edgezero-core v0.1.0|\ntokio v1.52.3|\n
  geo;-p edgezero-core --no-default-features;1;Geo dependency contract: Tokio dependency leaked into portable core;edgezero-core v0.1.0|\ntokio-util v0.7.0|\n
  geo;-p edgezero-adapter-cloudflare --no-default-features --features cloudflare --target wasm32-unknown-unknown;1;Geo dependency contract: Tokio runtime/native-I/O features leaked into cloudflare;edgezero-adapter-cloudflare v0.1.0|cloudflare\nedgezero-core v0.1.0|\nworker v0.8.5|http\ntokio v1.53.1|rt\n
  geo;-p edgezero-adapter-cloudflare --no-default-features --features cloudflare --target wasm32-unknown-unknown;1;Geo dependency contract: missing selected platform SDK in cloudflare;edgezero-adapter-cloudflare v0.1.0|cloudflare\nedgezero-core v0.1.0|\nworker-build v0.1.0|\n
  geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: missing selected platform SDK in fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\n
  geo;-p edgezero-adapter-spin --no-default-features --features spin --target wasm32-wasip2;1;Geo dependency contract: missing selected platform SDK in spin;edgezero-adapter-spin v0.1.0|spin\nedgezero-core v0.1.0|\n
  native-store;-;0;ok;-
  native-store;-p edgezero-adapter-axum --no-default-features --features aws-stores,aws-dynamodb;1;injected graph failure;FAIL
  native-store;-p edgezero-core --all-features;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-core --all-features;edgezero-core v0.1.0|\ntokio v1.52.3|\n
  native-store;-p edgezero-core --all-features;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-core --all-features;edgezero-core v0.1.0|\naws-sdk-dynamodb v1.0.0|\n
  native-store;-p edgezero-adapter-fastly --target wasm32-wasip1 --features fastly;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-adapter-fastly --target wasm32-wasip1 --features fastly;edgezero-adapter-fastly v0.1.0|\nreqwest v1.0.0|\n
  native-store;-p edgezero-adapter-spin --target wasm32-wasip2 --features spin;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-adapter-spin --target wasm32-wasip2 --features spin;edgezero-adapter-spin v0.1.0|\ncelld v1.0.0|\n
  native-store;-p edgezero-adapter-cloudflare --target wasm32-unknown-unknown --features cloudflare;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-adapter-cloudflare --target wasm32-unknown-unknown --features cloudflare;edgezero-adapter-cloudflare v0.1.0|\nv8 v1.0.0|\n
  native-store;-p edgezero-store-celld --target wasm32-wasip1 --no-default-features --features records;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-store-celld --target wasm32-wasip1 --no-default-features --features records;edgezero-store-celld v0.1.0|\ncelld-core v1.0.0|\n
  native-store;-p edgezero-store-aws --target wasm32-wasip1 --no-default-features --features dynamodb-records;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-store-aws --target wasm32-wasip1 --no-default-features --features dynamodb-records;edgezero-store-aws v0.1.0|\naws-config v1.0.0|\n
  native-store;-p edgezero-adapter-spin --target wasm32-wasip2 --features spin;0;ok;edgezero-adapter-spin v0.1.0|spin\ntokio-util v0.7.0|\n
  native-store;-p edgezero-adapter-spin --target wasm32-wasip2 --features spin;1;Tokio runtime/native-I/O features leaked into WASM: -p edgezero-adapter-spin --target wasm32-wasip2 --features spin;edgezero-adapter-spin v0.1.0|spin\ntokio v1.53.1|net\n
  native-store;-p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum;1;AWS SDK leaked into isolated graph: -p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum;edgezero-cli v0.1.0|\naws-sdk-sts v1.0.0|\n
  native-store;-p edgezero-store-aws --no-default-features;1;AWS SDK leaked into isolated graph: -p edgezero-store-aws --no-default-features;edgezero-store-aws v0.1.0|\naws-sdk-sts v1.0.0|\n
  native-store;-p edgezero-store-aws --no-default-features --features appconfig-agent;1;AWS SDK leaked into isolated graph: -p edgezero-store-aws --no-default-features --features appconfig-agent;edgezero-store-aws v0.1.0|\naws-sdk-sts v1.0.0|\n
  native-store;-p edgezero-adapter-axum --no-default-features --features axum;1;AWS SDK leaked into isolated graph: -p edgezero-adapter-axum --no-default-features --features axum;edgezero-adapter-axum v0.1.0|\naws-sdk-sts v1.0.0|\n
  native-store;-p edgezero-adapter-axum --no-default-features --features celld-records;1;AWS SDK leaked into isolated graph: -p edgezero-adapter-axum --no-default-features --features celld-records;edgezero-adapter-axum v0.1.0|\naws-sdk-sts v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features kv;1;AWS SDK leaked into isolated graph: -p edgezero-store-celld --no-default-features --features kv;edgezero-store-celld v0.1.0|\naws-sdk-sts v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features records;1;AWS SDK leaked into isolated graph: -p edgezero-store-celld --no-default-features --features records;edgezero-store-celld v0.1.0|\naws-sdk-sts v1.0.0|\n
  native-store;-p edgezero-store-aws --no-default-features --features dynamodb-kv;1;Selected AWS service SDK is missing.;edgezero-store-aws v0.1.0|dynamodb-kv\n
  native-store;-p edgezero-store-aws --no-default-features --features dynamodb-records;1;Selected AWS service SDK is missing.;edgezero-store-aws v0.1.0|dynamodb-records\n
  native-store;-p edgezero-store-aws --no-default-features --features secrets-manager;1;Selected AWS service SDK is missing.;edgezero-store-aws v0.1.0|secrets-manager\n
  native-store;-p edgezero-store-aws --no-default-features --features dynamodb-kv;1;AWS service SDK leaked into an independently selected provider.;edgezero-store-aws v0.1.0|dynamodb-kv\naws-sdk-dynamodb v1.0.0|\naws-sdk-secretsmanager v1.0.0|\n
  native-store;-p edgezero-store-aws --no-default-features --features dynamodb-records;1;AWS service SDK leaked into an independently selected provider.;edgezero-store-aws v0.1.0|dynamodb-records\naws-sdk-dynamodb v1.0.0|\naws-sdk-secretsmanager v1.0.0|\n
  native-store;-p edgezero-store-aws --no-default-features --features secrets-manager;1;AWS service SDK leaked into an independently selected provider.;edgezero-store-aws v0.1.0|secrets-manager\naws-sdk-secretsmanager v1.0.0|\naws-sdk-dynamodb v1.0.0|\n
  native-store;-p edgezero-adapter-axum --no-default-features --features aws-stores;1;AWS service SDK leaked into an independently selected provider.;edgezero-adapter-axum v0.1.0|aws-stores\naws-sdk-dynamodb v1.0.0|\n
  native-store;-p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum;1;Live celld features leaked into isolated graph: -p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum: kv;edgezero-cli v0.1.0|\nedgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\nedgezero-store-celld v0.1.0|kv\n
  native-store;-p edgezero-adapter-axum --no-default-features --features axum;1;Live celld features leaked into isolated graph: -p edgezero-adapter-axum --no-default-features --features axum: kv;edgezero-adapter-axum v0.1.0|\nedgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\nedgezero-store-celld v0.1.0|kv\n
  native-store;-p edgezero-adapter-axum --no-default-features --features aws-stores,aws-dynamodb;1;Live celld features leaked into isolated graph: -p edgezero-adapter-axum --no-default-features --features aws-stores,aws-dynamodb: kv;edgezero-adapter-axum v0.1.0|\nedgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\nedgezero-store-celld v0.1.0|kv\n
  native-store;-p edgezero-adapter-axum --no-default-features --features aws-dynamodb-records;1;Live celld features leaked into isolated graph: -p edgezero-adapter-axum --no-default-features --features aws-dynamodb-records: kv;edgezero-adapter-axum v0.1.0|\nedgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\nedgezero-store-celld v0.1.0|kv\n
  native-store;-p edgezero-adapter-axum --no-default-features --features axum;0;ok;edgezero-adapter-axum v0.1.0|axum\nedgezero-store-celld v0.1.0|\n
  native-store;-p edgezero-adapter-axum --no-default-features --features axum;0;ok;edgezero-adapter-axum v0.1.0|axum\nedgezero-store-celld v0.1.0| (*)\n
  native-store;-p edgezero-adapter-axum --no-default-features --features aws-dynamodb;1;Explicit DynamoDB record feature forwarding failed.;edgezero-adapter-axum v0.1.0|aws-dynamodb\nedgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\n
  native-store;-p edgezero-adapter-axum --no-default-features --features aws-dynamodb-records;1;Explicit DynamoDB record feature forwarding failed.;edgezero-adapter-axum v0.1.0|aws-dynamodb-records\nedgezero-store-aws v0.1.0|dynamodb-kv\n
  native-store;-p edgezero-adapter-axum --no-default-features --features celld-kv;1;Explicit celld record feature forwarding failed.;edgezero-adapter-axum v0.1.0|celld-kv\nedgezero-store-celld v0.1.0|kv,records\n
  native-store;-p edgezero-adapter-axum --no-default-features --features celld-records;1;Explicit celld record feature forwarding failed.;edgezero-adapter-axum v0.1.0|celld-records\nedgezero-store-celld v0.1.0|kv\n
  native-store;-p edgezero-store-celld --no-default-features;1;Runtime/client dependency leaked into settings-only celld.;edgezero-store-celld v0.1.0|\nreqwest v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features;1;Runtime/client dependency leaked into settings-only celld.;edgezero-store-celld v0.1.0|\ntokio v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features;1;Runtime/client dependency leaked into settings-only celld.;edgezero-store-celld v0.1.0|\nedgezero-core v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features;1;Runtime/client dependency leaked into settings-only celld.;edgezero-store-celld v0.1.0|\naws-config v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features;1;Runtime/client dependency leaked into settings-only celld.;edgezero-store-celld v0.1.0|\naws-sdk-s3 v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features;0;ok;edgezero-store-celld v0.1.0|\ntokio-util v0.7.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features kv;1;Server/Worker/adapter dependency leaked into celld provider: kv;edgezero-store-celld v0.1.0|kv\ncelld v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features kv;1;Server/Worker/adapter dependency leaked into celld provider: kv;edgezero-store-celld v0.1.0|kv\ncelld-core v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features kv;1;Server/Worker/adapter dependency leaked into celld provider: kv;edgezero-store-celld v0.1.0|kv\nv8 v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features kv;1;Server/Worker/adapter dependency leaked into celld provider: kv;edgezero-store-celld v0.1.0|kv\nworker v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features kv;1;Server/Worker/adapter dependency leaked into celld provider: kv;edgezero-store-celld v0.1.0|kv\nworker-build v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features kv;1;Server/Worker/adapter dependency leaked into celld provider: kv;edgezero-store-celld v0.1.0|kv\nedgezero-adapter-axum v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features records;1;Server/Worker/adapter dependency leaked into celld provider: records;edgezero-store-celld v0.1.0|records\ncelld v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features records;1;Server/Worker/adapter dependency leaked into celld provider: records;edgezero-store-celld v0.1.0|records\ncelld-core v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features records;1;Server/Worker/adapter dependency leaked into celld provider: records;edgezero-store-celld v0.1.0|records\nv8 v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features records;1;Server/Worker/adapter dependency leaked into celld provider: records;edgezero-store-celld v0.1.0|records\nworker v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features records;1;Server/Worker/adapter dependency leaked into celld provider: records;edgezero-store-celld v0.1.0|records\nworker-build v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features records;1;Server/Worker/adapter dependency leaked into celld provider: records;edgezero-store-celld v0.1.0|records\nedgezero-adapter-axum v1.0.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features kv;1;Celld service feature isolation failed: kv: ;edgezero-store-celld v0.1.0|\n
  native-store;-p edgezero-store-celld --no-default-features --features kv;1;Celld service feature isolation failed: kv: kv,config;edgezero-store-celld v0.1.0|kv,config\n
  native-store;-p edgezero-store-celld --no-default-features --features records;1;Celld service feature isolation failed: records: records,records-v2;edgezero-store-celld v0.1.0|records,records-v2\n
  native-store;-p edgezero-store-celld --no-default-features --features records;0;ok;edgezero-store-celld v0.1.0|records (*)\n
  native-store;-p edgezero-store-aws --no-default-features;0;ok;-
  ```

  **Healthy graphs.** Each test module defines `fn healthy(query: &str) -> Option<String>`,
  mirroring the Step 5 driver's `healthy` function and default rule:
  - It returns `None` for a query outside the module's `QUERIES`.
  - For a query listed in the driver's `put` lines, it returns that graph.
  - Otherwise it returns `"{p} v0.1.0|{f}\n"`, where `p` is the value after `-p` and `f` the
    value after `--features` (or empty). For geo only, when `p != "edgezero-core"`, it then
    appends `"edgezero-core v0.1.0|\n"`.

  Geo `QUERIES` (7, the old script's order):
  ```text
  -p edgezero-adapter-axum
  -p edgezero-adapter-axum --no-default-features --features axum
  -p edgezero-adapter-axum --no-default-features --features geo-cloudfront
  -p edgezero-core --no-default-features
  -p edgezero-adapter-cloudflare --no-default-features --features cloudflare --target wasm32-unknown-unknown
  -p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1
  -p edgezero-adapter-spin --no-default-features --features spin --target wasm32-wasip2
  ```
  Native-store `QUERIES` (22 distinct, in first-use order; the script makes 33 calls):
  ```text
  -p edgezero-core --all-features
  -p edgezero-adapter-cloudflare --target wasm32-unknown-unknown --features cloudflare
  -p edgezero-adapter-fastly --target wasm32-wasip1 --features fastly
  -p edgezero-adapter-spin --target wasm32-wasip2 --features spin
  -p edgezero-store-aws --target wasm32-wasip1 --no-default-features --features dynamodb-records
  -p edgezero-store-celld --target wasm32-wasip1 --no-default-features --features records
  -p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum
  -p edgezero-store-aws --no-default-features
  -p edgezero-store-aws --no-default-features --features appconfig-agent
  -p edgezero-adapter-axum --no-default-features --features axum
  -p edgezero-store-aws --no-default-features --features dynamodb-kv
  -p edgezero-store-aws --no-default-features --features dynamodb-records
  -p edgezero-store-aws --no-default-features --features secrets-manager
  -p edgezero-adapter-axum --no-default-features --features aws-stores
  -p edgezero-adapter-axum --no-default-features --features aws-stores,aws-dynamodb
  -p edgezero-adapter-axum --no-default-features --features aws-dynamodb-records
  -p edgezero-adapter-axum --no-default-features --features celld-records
  -p edgezero-adapter-axum --no-default-features --features aws-dynamodb
  -p edgezero-adapter-axum --no-default-features --features celld-kv
  -p edgezero-store-celld --no-default-features
  -p edgezero-store-celld --no-default-features --features kv
  -p edgezero-store-celld --no-default-features --features records
  ```

  Tests in `geo_dependencies.rs`. `native_store_dependencies.rs` gets the first two with
  `native_store` names and `native-store` rows, plus `aws_only_graph_error_fails_closed` in
  place of the third:
  ```rust
  #[test]
  fn geo_queries_the_scripted_graphs_in_order() {
      let (result, calls) = replay(check, healthy, None);
      result.unwrap();
      let mut distinct = Vec::new();
      for call in calls { if !distinct.contains(&call) { distinct.push(call); } }
      assert_eq!(distinct, QUERIES);
  }

  #[test]
  fn geo_graph_mutations_match_the_recorded_script_results() {
      let rows = graph_mutations("geo");
      assert_eq!(rows.len(), 33);
      for row in rows {
          let (result, _) = replay(check, healthy, row.edit());
          match (row.passes, result) {
              (true, Ok(())) => {}
              (false, Err(error)) => assert!(error.to_string().contains(&row.message), "{row:?}: {error}"),
              (_, result) => panic!("{row:?}: {result:?}"),
          }
      }
  }

  #[test]
  fn geo_real_graph_error_is_not_reported_as_success() {
      let (result, calls) = replay(check, healthy, Some((QUERIES[1], None)));
      assert!(result.unwrap_err().to_string().contains("injected graph failure"));
      assert_eq!(calls.last().map(String::as_str), Some(QUERIES[1]));
  }
  ```
  `native_store_graph_mutations_match_the_recorded_script_results` asserts `rows.len() == 58`.

  **One named test per old failure condition.** Each module adds
  `fn replay_rows(prefix: &str)` to its tests. It runs the module's table rows whose message
  starts with `prefix` through `replay`, asserting at least one row and the same outcome
  rule as above. Each named test below is the single line `replay_rows("<prefix>")`.

  | Module | Test | Message prefix (old failure) |
  | --- | --- | --- |
  | geo | `graph_without_its_root_package_fails` | `Geo dependency contract: missing expected root package` |
  | geo | `graph_without_portable_core_fails` | `Geo dependency contract: missing portable core` |
  | geo | `native_graph_without_axum_fails` | `Geo dependency contract: axum missing` |
  | geo | `aws_sdk_in_a_native_graph_fails` | `Geo dependency contract: AWS SDK leaked` |
  | geo | `default_on_geo_cloudfront_fails` | `Geo dependency contract: geo-cloudfront unexpectedly selected` |
  | geo | `requested_geo_cloudfront_missing_fails` | `Geo dependency contract: geo-cloudfront missing` |
  | geo | `geo_cloudfront_changing_the_package_set_fails` | `Geo dependency contract: geo-cloudfront changed` |
  | geo | `native_runtime_in_a_portable_graph_fails` | `Geo dependency contract: native runtime/store/SDK leaked` |
  | geo | `tokio_package_in_portable_core_fails` | `Geo dependency contract: Tokio dependency leaked` |
  | geo | `tokio_runtime_feature_on_wasm_fails` | `Geo dependency contract: Tokio runtime/native-I/O` |
  | geo | `missing_platform_sdk_fails` | `Geo dependency contract: missing selected platform SDK` |
  | geo | `graph_rows_that_the_script_accepted_pass` | `ok` |
  | native-store | `native_runtime_in_core_or_wasm_fails` | `Native runtime/client dependency leaked` |
  | native-store | `tokio_runtime_feature_on_wasm_fails` | `Tokio runtime/native-I/O features leaked into WASM` |
  | native-store | `aws_sdk_in_an_isolated_graph_fails` | `AWS SDK leaked into isolated graph` |
  | native-store | `selected_aws_service_sdk_must_be_present` | `Selected AWS service SDK is missing.` |
  | native-store | `aws_service_sdk_must_not_cross_providers` | `AWS service SDK leaked into an independently` |
  | native-store | `live_celld_features_must_stay_off` | `Live celld features leaked` |
  | native-store | `dynamodb_record_forwarding_must_be_explicit` | `Explicit DynamoDB record feature forwarding failed.` |
  | native-store | `celld_record_forwarding_must_be_explicit` | `Explicit celld record feature forwarding failed.` |
  | native-store | `settings_only_celld_rejects_runtime_dependencies` | `Runtime/client dependency leaked into settings-only celld.` |
  | native-store | `celld_provider_rejects_server_worker_and_adapter_dependencies` | `Server/Worker/adapter dependency leaked` |
  | native-store | `celld_service_features_are_isolated` | `Celld service feature isolation failed` |
  | native-store | `graph_rows_that_the_script_accepted_pass` | `ok` |

  These 24 prefixes, plus `injected graph failure`, cover every row in the table.
  `native_store_dependencies.rs` also gets the port of the ci_tooling Node test:
  ```rust
  #[test]
  fn aws_only_graph_error_fails_closed() {
      const AWS_ONLY: &str = "-p edgezero-adapter-axum --no-default-features --features aws-stores,aws-dynamodb";
      let (result, calls) = replay(check, healthy, Some((AWS_ONLY, None)));
      assert!(result.unwrap_err().to_string().contains("injected graph failure"));
      assert_eq!(calls.last().map(String::as_str), Some(AWS_ONLY));
  }
  ```
  Tests in `dependencies.rs`. The first pins the `cargo tree` argument vector that the
  replay tests bypass. The rest port `portable_dependency_checks.test.mjs`'s helper cases.
  ```rust
  #[test]
  fn normal_graphs_are_offline_locked_normal_edge_trees() {
      let command = tree_command(Path::new("/repository"), &["-p", "edgezero-core", "--all-features"]);
      assert_eq!(command.get_args().map(|arg| arg.to_str().unwrap()).collect::<Vec<_>>(),
                 ["tree", "--offline", "--locked", "--edges", "normal", "--prefix", "none",
                  "--format", "{p}|{f}", "-p", "edgezero-core", "--all-features"]);
      assert_eq!(command.get_current_dir(), Some(Path::new("/repository")));
  }

  #[test]
  fn portable_graphs_have_no_tokio_violations() {
      for graph in ["edgezero-core v0.1.0|\n", "worker v0.8.5|\ntokio v1.52.3|\n", "worker v0.9.0|\ntokio v1.53.0|\n",
                    "tokio v1.52.3|io-util,macros,sync\n", "tokio v1.52.3| (*)\ntokio v1.53.0|sync (*)\n",
                    "tokio-util v0.7.16|rt\n"] {
          assert_eq!(wasm_tokio_violations(graph), Vec::<String>::new(), "{graph:?}");
      }
  }

  #[test]
  fn every_tokio_runtime_feature_is_rejected() {
      for feature in ["fs", "full", "io-std", "io-uring", "net", "process", "rt", "rt-multi-thread", "signal", "time"] {
          assert_eq!(wasm_tokio_violations(&format!("tokio v1.52.3|io-util,{feature},sync\n")),
                     [format!("Tokio runtime/native-I/O feature in tokio v1.52.3: {feature}")]);
      }
  }

  #[test]
  fn every_tokio_version_is_checked_including_duplicate_markers() {
      assert_eq!(wasm_tokio_violations("tokio v1.52.3|\ntokio v1.53.0|rt (*)\n"),
                 ["Tokio runtime/native-I/O feature in tokio v1.53.0: rt"]);
  }

  #[test]
  fn missing_or_malformed_tokio_feature_data_is_rejected() {
      for line in ["tokio v1.52.3", "tokio v1.52.3|rt|extra"] {
          assert_eq!(wasm_tokio_violations(&format!("{line}\n")),
                     [format!("missing or malformed Tokio feature data: {line}")]);
      }
  }
  ```
  Case accounting: `portable_dependency_checks.test.mjs` has 21 Node cases.
  - 5 accept cases → `portable_graphs_have_no_tokio_violations` (plus one `tokio-util`
    near miss).
  - 10 feature cases → `every_tokio_runtime_feature_is_rejected`.
  - 1 version case → `every_tokio_version_is_checked_including_duplicate_markers`.
  - 2 malformed cases → `missing_or_malformed_tokio_feature_data_is_rejected`.
  - 3 "still rejects … in core" cases → the table rows `geo;-p edgezero-core
    --no-default-features;…tokio v1.52.3` and the two `native-store;-p edgezero-core
    --all-features` rows.

  The ci_tooling Node case is ported as `aws_only_graph_error_fails_closed`.

  Add `"geo-dependencies"` and `"native-store-dependencies"` to the selection test.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml dependencies`
  Expected: compile errors for the missing `check`, `replay`, `graph_mutations`,
  `tree_command` and `wasm_tokio_violations`.

- [ ] **Step 3: Implement**
  - `geo_dependencies::check` follows `check_geo_dependency_contract.sh` line by line, with
    the queries in `QUERIES` order. Wrap every check failure as
    `Geo dependency contract: {message}`; graph-source errors propagate unchanged.
    Specific checks:
    - Root anchor: `^{regex::escape(root)} v[^|]+[|]`, plus `^edgezero-core v[^|]+[|]`.
    - Package equality: compare the sets of the part before `|` of each line of native-off
      and native-on. On a difference, append the added and removed lines.
    - Platform SDK: `^{sdk} v[^|]+[|]`.
  - `native_store_dependencies::check` follows `check_native_store_dependency_contract.sh`
    line by line, keeping the old messages verbatim:
    - `{args}` is the query text.
    - Tokio failures append `wasm_tokio_violations` lines.
    - No root anchoring: the old script accepted an empty graph, and the last table row pins
      that.
  - Each `run(root)` calls `check(&mut |args| dependencies::normal_graph(root, args))` and then
    prints the old success line verbatim:
    - geo: `Geo default-off, native dependency equality, and portable isolation graphs passed.`
    - native store: `Native store SDK, WASM runtime features and celld feature isolation graphs passed.`
  - `graph_mutations` reads the table file with `include_str!` and skips `#` lines. It splits
    each row into 5 fields with `splitn(5, ';')`:
    - `passes = exit == "0"`;
    - query `-` → `None`;
    - graph `FAIL` → `None`, `-` → `""`, and otherwise `\n` escapes are unescaped.
  - The geo check must stay out of `Selection::Dependencies`. The test
    `dependency_checks_share_one_metadata_snapshot_per_workspace` asserts that
    `check dependencies` makes exactly 4 cargo calls. The same holds for native store.

- [ ] **Step 4: Run tests to verify they pass**
  - Run the full harness tests, clippy and fmt.
  - Then run these, each exiting 0 and printing the success line above:
    - `scripts/test_integration.sh check geo-dependencies`
    - `scripts/test_integration.sh check native-store-dependencies`
  - Then `CARGO_NET_OFFLINE=true scripts/test_integration.sh check` exits 0. Locally the old
    scripts took about 5 s each.

- [ ] **Step 5: Confirm the old script rejects every recorded mutation, then delete it and its callers**
  1. Save this driver outside the repository and run it:
     `R=$(git rev-parse --show-toplevel) S=$(mktemp -d) bash t4.sh < crates/edgezero-test-harness/src/checks/dependency_graph_mutations.txt`.
     Expected: the last line is `mismatches: 0` (recorded on base). This proves both the
     table and the Rust tests that consume it match the old scripts.
     ```bash
     #!/usr/bin/env bash
     set -u
     mkdir -p "$S/bin"
     cat > "$S/bin/cargo" <<'FAKE'
     #!/usr/bin/env bash
     shift
     while [[ $# -gt 0 ]]; do
       case "$1" in --offline|--locked) shift ;; --edges|--prefix|--format) shift 2 ;; *) break ;; esac
     done
     key="$*" package='' features=''
     while [[ $# -gt 0 ]]; do
       case "$1" in -p) package="$2"; shift 2 ;; --features) features="$2"; shift 2 ;; *) shift ;; esac
     done
     file="$GRAPHS/${key// /_}"
     if [[ -f "$file" ]]; then
       [[ "$(cat "$file")" == FAIL ]] && { echo 'injected graph failure' >&2; exit 42; }
       cat "$file"; exit 0
     fi
     printf '%s v0.1.0|%s\n' "$package" "$features"
     [[ "$GEO" == 1 && "$package" != edgezero-core ]] && printf 'edgezero-core v0.1.0|\n'
     exit 0
     FAKE
     chmod +x "$S/bin/cargo"
     put() { printf '%b' "$2" > "$GRAPHS/${1// /_}"; }
     healthy() {
       GRAPHS="$S/graphs"; rm -rf "$GRAPHS"; mkdir -p "$GRAPHS"
       if [[ "$1" == geo ]]; then
         GEO=1
         put '-p edgezero-adapter-axum' 'edgezero-adapter-axum v0.1.0|axum,default\nedgezero-core v0.1.0|\n'
         put '-p edgezero-adapter-axum --no-default-features --features geo-cloudfront' 'edgezero-adapter-axum v0.1.0|axum,geo-cloudfront\nedgezero-core v0.1.0|\n'
         put '-p edgezero-adapter-cloudflare --no-default-features --features cloudflare --target wasm32-unknown-unknown' 'edgezero-adapter-cloudflare v0.1.0|cloudflare\nedgezero-core v0.1.0|\nworker v0.8.5|http\ntokio v1.53.1|\n'
         put '-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1' 'edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\n'
         put '-p edgezero-adapter-spin --no-default-features --features spin --target wasm32-wasip2' 'edgezero-adapter-spin v0.1.0|spin\nedgezero-core v0.1.0|\nspin-sdk v5.0.0|\n'
       else
         GEO=0
         put '-p edgezero-store-aws --no-default-features --features dynamodb-kv' 'edgezero-store-aws v0.1.0|dynamodb-kv\naws-sdk-dynamodb v1.0.0|\n'
         put '-p edgezero-store-aws --no-default-features --features dynamodb-records' 'edgezero-store-aws v0.1.0|dynamodb-records\naws-sdk-dynamodb v1.0.0|\n'
         put '-p edgezero-store-aws --no-default-features --features secrets-manager' 'edgezero-store-aws v0.1.0|secrets-manager\naws-sdk-secretsmanager v1.0.0|\n'
         put '-p edgezero-adapter-axum --no-default-features --features aws-dynamodb' 'edgezero-adapter-axum v0.1.0|aws-dynamodb\nedgezero-store-aws v0.1.0|dynamodb-kv\n'
         put '-p edgezero-adapter-axum --no-default-features --features aws-dynamodb-records' 'edgezero-adapter-axum v0.1.0|aws-dynamodb-records\nedgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\n'
         put '-p edgezero-adapter-axum --no-default-features --features celld-kv' 'edgezero-adapter-axum v0.1.0|celld-kv\nedgezero-store-celld v0.1.0|kv\n'
         put '-p edgezero-adapter-axum --no-default-features --features celld-records' 'edgezero-adapter-axum v0.1.0|celld-records\nedgezero-store-celld v0.1.0|kv,records\n'
       fi
     }
     failures=0
     while IFS=';' read -r check query want message graph; do
       [[ -z "$check" || "$check" == \#* ]] && continue
       healthy "$check"
       [[ "$graph" == - ]] && graph=''
       [[ "$query" != - ]] && put "$query" "$graph"
       PATH="$S/bin:$PATH" GRAPHS="$GRAPHS" GEO="$GEO" bash "$R/scripts/check_${check//-/_}_dependency_contract.sh" >/dev/null 2>"$S/stderr"
       code=$?
       stderr=$(grep -v '^[-+@ ]' "$S/stderr" | tail -1); stderr=${stderr:-ok}
       [[ "$code" != "$want" || "$stderr" != "$message" ]] && { failures=$((failures + 1)); echo "MISMATCH $check;$query;$code;$stderr"; }
     done
     echo "mismatches: $failures"
     ```
  2. Run `node --test scripts/portable_dependency_checks.test.mjs` once and record
     `# pass 21`, for the case-count comparison.
  3. `git rm` the four scripts. Apply the `test.yml`, `H/src/tooling/` and README edits.
     `run_tests.sh` needs no edit: `scripts/test_integration.sh check` now covers both
     graphs, which the local run never checked before.
  4. `grep -rnE 'check_(geo|native_store)_dependency_contract|portable_dependency_checks' --exclude-dir=target --exclude-dir=superpowers --exclude-dir=node_modules .`
     prints only the `RETIRED_SCRIPTS` entries in `H/src/tooling/workflows.rs`.
  5. Rerun the harness tests.

- [ ] **Step 6: Commit**
  `git add -A crates/edgezero-test-harness .github/workflows/test.yml scripts/check_geo_dependency_contract.sh scripts/check_native_store_dependency_contract.sh scripts/portable_dependency_checks.sh scripts/portable_dependency_checks.test.mjs`
  `git commit -m "Move the Geo and native store dependency checks into the harness"`

---

### Task T5: `check feature-matrix`

**Files:**
- Create: `H/src/checks/feature_matrix.rs`
- Modify: `H/src/checks.rs`:
  - Add `pub(crate) mod feature_matrix;` (the CI runner needs it) and
    `Selection::FeatureMatrix`.
  - Add `"feature-matrix"` to `select()` and the usage strings, with a second help line:
    `` `all` excludes feature-matrix, which runs cargo check over every adapter's native feature sets.``
  - In `run_at()`, add a branch for `Selection::FeatureMatrix` only (not `All`) at the end.
  - Extend the selection test.
- Modify: `H/src/main.rs`, test `static_check_help_runs_without_provider_tools_or_fixture_output`. Use the T5 usage string.
- Modify: `H/src/runners/ci.rs`. The Spin `feature-matrix` phase (base lines 291–302) becomes
  a loop that calls the Rust function directly:
  ```rust
  for (label, mut command) in crate::checks::feature_matrix::commands("spin", "wasm32-wasip2")? {
      phase("spin", &format!("feature-matrix-{label}"), &mut command, &repo, run, records)?;
  }
  ```
- Modify: `H/src/runners/ci/platforms.rs`. Make the same change to the `feature-matrix` phase
  (base lines 399–406), using `adapter, target` and the run directory variable `output`.
- Modify: `H/src/evidence/cutover/reviewed_owners.json`. The Spin phase edit is inside the fingerprinted
  `src/runners/ci.rs:run`, so `registered_executable_selectors_dispatch_and_controllers_retain_reviewed_ownership`
  fails until this entry holds the new hash. Take the value from that test's failure output, change only that
  entry, and list it in the PR as an executable-owner change that needs explicit review.
- Modify: `.github/workflows/test.yml`. In the step `Check native adapter feature matrices`,
  set `run:` to `CARGO_NET_OFFLINE=true scripts/test_integration.sh check feature-matrix`.
  Keep the step's name and position: it stays after the existing
  `Repository dependency and forwarding checks` step.
- Modify: `scripts/run_tests.sh`. The section `Adapter Native Feature Matrices` becomes the
  single line `run env CARGO_NET_OFFLINE=true scripts/test_integration.sh check feature-matrix`.
  This is the CI line in the form T13's parity test compares (`run ` and `env ` stripped), so
  T13 does not touch it.
- Modify: `H/src/tooling/workflows.rs`:
  - In `rustdoc_and_repository_audits_run_once_in_the_workspace_host`, the owner of the token
    `scripts/test_integration.sh check` must match on the exact
    `run == "CARGO_NET_OFFLINE=true scripts/test_integration.sh check"`, not substring.
    Add a separate assertion that exactly one step, in `host-tests` with
    `if: matrix.suite == 'workspace'`, has
    `run == "CARGO_NET_OFFLINE=true scripts/test_integration.sh check feature-matrix"`.
  - In `every_adapter_uses_the_same_ci_and_local_suite_entrypoint`, replace the check that no
    line contains `check_adapter_feature_matrix.sh {a} wasm32-` with two:
    - `run_tests.sh` has a line equal to
      `run env CARGO_NET_OFFLINE=true scripts/test_integration.sh check feature-matrix`.
    - The behavioral part, that no CLI path runs a wasm-target matrix locally, is
      `checks::tests::static_checks_have_one_explicit_selection_without_runtime_arguments`
      rejecting `["feature-matrix", "spin", "wasm32-wasip2"]`.
  - Append `scripts/check_adapter_feature_matrix.sh` to `RETIRED_SCRIPTS`.
  - `consolidated_static_checks_follow_every_locked_dependency_fetch` needs no edit: the first
    host step containing `scripts/test_integration.sh check` is still the main check step.
- Modify: `H/README.md`:
  - Add `scripts/test_integration.sh check feature-matrix`.
  - Add the sentence: "`check feature-matrix` runs `cargo check` over eight feature sets for
    each adapter's native build; it compiles, so plain `check` does not run it. The CI suite
    runs the Cloudflare, Fastly and Spin target matrices as `feature-matrix-*` phases."
- Delete: `scripts/check_adapter_feature_matrix.sh`
- Test: `H/src/checks/feature_matrix.rs` (`mod tests`), `H/src/checks.rs` (`mod tests`)

**Decision: `check` with no selector excludes `feature-matrix`.**
- It runs 32 `cargo check --all-targets` invocations (4 adapters × 8 feature sets), takes
  minutes, and writes `target/`.
- Every other selector takes seconds: placeholder and legacy scans under 1 s, the
  dependency graphs about 5 s each, measured locally.
- CI already runs it as its own workspace step after `Check feature compilation`.

**CLI shape.** `check feature-matrix` takes no arguments and runs the four native matrices,
as `test.yml` and `run_tests.sh` did in a loop. The wasm-target matrices run only inside
`--suite ci` through `commands()`.

**Interfaces:**
- Consumes: `super::output_until`, `crate::evidence::require`, and the CI runner's `phase()`;
  from T1, `rustdoc_and_repository_audits_run_once_in_the_workspace_host`,
  `every_adapter_uses_the_same_ci_and_local_suite_entrypoint` and `RETIRED_SCRIPTS`.
- Produces:
  - `pub(crate) fn commands(adapter: &str, target: &str) -> Result<Vec<(String, Command)>>`.
    The label is `"none"` or the feature list; each command is a `cargo` command (`cargo`
    from `PATH`, like `ci_cargo_command`).
  - `fn run_with(root: &Path, exec: &mut dyn FnMut(&mut Command) -> Result<()>) -> Result<()>`
  - `pub(super) fn run(root: &Path) -> Result<()>`
  - `Selection::FeatureMatrix`, not in `All`.

- [ ] **Step 1: Write the failing tests**
  ```rust
  fn args(command: &Command) -> Vec<String> // get_args() as Strings

  #[test]
  fn feature_matrix_accepts_only_supported_adapter_target_pairs() {
      for (adapter, target) in [("axum", "native"), ("cloudflare", "native"), ("fastly", "native"), ("spin", "native"),
                                ("cloudflare", "wasm32-unknown-unknown"), ("fastly", "wasm32-wasip1"), ("spin", "wasm32-wasip2")] {
          assert!(commands(adapter, target).is_ok(), "{adapter}:{target}");
      }
      for (adapter, target) in [("axum", "wasm32-wasip1"), ("cloudflare", "wasm32-wasip1"), ("fastly", "wasm32-unknown-unknown"),
                                ("spin", "wasm32-wasip1"), ("unknown", "native"), ("axum", ""), ("", "native")] {
          let error = commands(adapter, target).err().unwrap().to_string();
          assert_eq!(error, format!("unsupported adapter/target pair: {adapter}:{target}"));
      }
  }

  #[test]
  fn feature_matrix_checks_eight_feature_sets_in_script_order() {
      let commands = commands("spin", "wasm32-wasip2").unwrap();
      assert_eq!(commands.iter().map(|(label, _)| label.as_str()).collect::<Vec<_>>(),
                 ["none", "spin", "cli", "test-utils", "spin,cli", "spin,test-utils", "cli,test-utils", "spin,cli,test-utils"]);
      assert!(commands.iter().all(|(_, command)| command.get_program() == "cargo"));
  }

  #[test]
  fn feature_matrix_arguments_match_the_script() {
      let base = ["check", "--offline", "--locked", "--package", "edgezero-adapter-spin", "--no-default-features", "--all-targets"];
      let spin = commands("spin", "wasm32-wasip2").unwrap();
      assert_eq!(args(&spin[0].1), [&base[..], &["--target", "wasm32-wasip2"]].concat());
      assert_eq!(args(&spin[7].1), [&base[..], &["--target", "wasm32-wasip2", "--features", "spin,cli,test-utils"]].concat());
      let axum = commands("axum", "native").unwrap();
      assert_eq!(args(&axum[0].1), ["check", "--offline", "--locked", "--package", "edgezero-adapter-axum", "--no-default-features", "--all-targets"]);
      assert_eq!(args(&axum[1].1), ["check", "--offline", "--locked", "--package", "edgezero-adapter-axum", "--no-default-features", "--all-targets", "--features", "axum"]);
  }

  #[test]
  fn native_matrix_covers_four_adapters_and_stops_at_the_first_failure() {
      let root = Path::new("/repository");
      let mut seen = Vec::new();
      run_with(root, &mut |command| { seen.push((args(command), command.get_current_dir().map(Path::to_owned))); Ok(()) }).unwrap();
      assert_eq!(seen.len(), 32);
      for (index, adapter) in ["axum", "cloudflare", "fastly", "spin"].iter().enumerate() {
          assert_eq!(seen[index * 8].0[4], format!("edgezero-adapter-{adapter}"));
      }
      assert!(seen.iter().all(|(args, dir)| !args.contains(&"--target".to_owned()) && dir.as_deref() == Some(root)));
      let mut calls = 0;
      let error = run_with(root, &mut |_| { calls += 1; if calls == 2 { Err("cargo failed".into()) } else { Ok(()) } })
          .unwrap_err().to_string();
      assert_eq!(calls, 2);
      assert!(error.contains("edgezero-adapter-axum native features=[axum]"), "{error}");
  }
  ```
  In `checks.rs`, add `"feature-matrix"` to the accepted names. Add
  `vec!["feature-matrix".into(), "spin".into(), "wasm32-wasip2".into()]` to the rejected
  argument lists.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml feature_matrix`
  Expected: compile errors for the missing `commands` and `run_with`.

- [ ] **Step 3: Implement** in `feature_matrix.rs`:
  - `commands` accepts exactly the seven pairs, with the error
    `unsupported adapter/target pair: {adapter}:{target}`. The feature sets, in order: `""`,
    `{a}`, `cli`, `test-utils`, `{a},cli`, `{a},test-utils`, `cli,test-utils`,
    `{a},cli,test-utils`. The arguments are as in the test, with `--target` before
    `--features` and `--target` omitted for `native`.
  - `run_with` iterates `["axum", "cloudflare", "fastly", "spin"]` with target `native`. For
    each command it:
    - prints `==> edgezero-adapter-{a} native features=[{label}]` (the script's header);
    - sets `current_dir(root)`;
    - calls `exec`, mapping an error to
      `feature matrix edgezero-adapter-{a} native features=[{label}]: {error}` and returning
      it at once (fail-fast, as recorded below).
    On success it prints `feature matrices: axum, cloudflare, fastly and spin native feature sets passed`.
  - `run` calls `run_with` with an `exec` that runs
    `super::output_until(command, 16 * 1024 * 1024, Instant::now() + Duration::from_secs(3600))`
    and drops the output. This keeps harness supervision: Ctrl-C/SIGTERM cancellation, a
    process-group kill, and retained logs on failure. Cargo's progress goes to the captured
    stderr, not the terminal.
  - Change the CI runner call sites as shown under Files. Each feature set becomes its own
    supervised `phase` with log `feature-matrix-{label}.log` and its own `ci-phase` record.
    No reader of `ci-phase` records exists, and the top-level CI `Records` has no cap.

- [ ] **Step 4: Run tests to verify they pass**
  - Run the full harness tests, clippy and fmt.
  - `scripts/test_integration.sh check feature-matrix` exits 0 and prints 32 `==>` headers.
  - `scripts/test_integration.sh check` still finishes in seconds and runs no `cargo check`.
  - If Wasmtime and Spin are installed, `scripts/test_integration.sh --adapter spin --suite ci`
    writes eight `feature-matrix-*.log` files in its run directory. Otherwise the
    `spin/fastly/cloudflare wasm tests` CI jobs prove the runner path.

- [ ] **Step 5: Confirm the old script rejects every recorded mutation, then delete it and its callers**
  1. Save outside the repository and run with `R=$(git rev-parse --show-toplevel) S=$(mktemp -d) bash t5.sh`:
     ```bash
     #!/usr/bin/env bash
     set -u
     mkdir -p "$S/bin"
     printf '#!/bin/sh\nprintf "%%s\\n" "$*" >> "$CALLS"\nexit "${CARGO_STATUS:-0}"\n' > "$S/bin/cargo"; chmod +x "$S/bin/cargo"
     for pair in 'spin wasm32-wasip2' 'axum native'; do
       : > "$S/calls"; PATH="$S/bin:$PATH" CALLS="$S/calls" bash "$R/scripts/check_adapter_feature_matrix.sh" $pair; echo "exit=$?"; cat "$S/calls"
     done
     : > "$S/calls"; PATH="$S/bin:$PATH" CALLS="$S/calls" CARGO_STATUS=101 bash "$R/scripts/check_adapter_feature_matrix.sh" fastly native > /dev/null
     echo "failing cargo exit=$? calls=$(wc -l < "$S/calls")"
     for args in 'axum wasm32-wasip1' 'cloudflare wasm32-wasip1' 'fastly wasm32-unknown-unknown' 'spin wasm32-wasip1' 'unknown native' 'spin' 'spin native extra'; do
       PATH="$S/bin:$PATH" CALLS="$S/calls" bash "$R/scripts/check_adapter_feature_matrix.sh" $args; echo "exit=$? <= $args"
     done
     ```
     Expected, recorded on base:
     - Both pairs exit 0. Their eight argument lines and `==>` headers equal the test
       expectations: `check --offline --locked --package edgezero-adapter-spin
       --no-default-features --all-targets --target wasm32-wasip2[ --features …]`, and
       axum without `--target`.
     - The failing cargo gives `exit=101 calls=1` (fail-fast).
     - Every listed bad input exits 2: the unsupported pairs with
       `unsupported adapter/target pair: …`, and `spin` and `spin native extra` with
       `usage: …`.
     - In Rust, the unsupported pairs are `commands` errors. The argument-count cases have no
       CLI equivalent, because `check feature-matrix` accepts no arguments, and the selection
       test rejects extras.
  2. `git rm scripts/check_adapter_feature_matrix.sh`. Apply the `ci.rs`, `platforms.rs`,
     `test.yml`, `run_tests.sh`, `H/src/tooling/workflows.rs` and README edits.
  3. `grep -rn check_adapter_feature_matrix --exclude-dir=target --exclude-dir=superpowers --exclude-dir=node_modules .`
     prints only the `RETIRED_SCRIPTS` entry in `H/src/tooling/workflows.rs`.
  4. Rerun the harness tests.

- [ ] **Step 6: Commit**
  `git add -A crates/edgezero-test-harness .github/workflows/test.yml scripts/run_tests.sh scripts/check_adapter_feature_matrix.sh`
  `git commit -m "Move the adapter feature matrix into the harness"`

---

### Shared context for T6 and T7: porting rules

Both tasks share one porting discipline, stated once here and referenced by both.

**Porting rules (both tasks)**

1. **JavaScript regex semantics.** Every JavaScript regex is copied verbatim and compiled through
   `text::js_regex(pattern, flags)`. That function rewrites escapes outside and inside character
   classes:
   - `\b` becomes `(?-u:\b)` and `\B` becomes `(?-u:\B)`.
   - `\w` becomes `[0-9A-Za-z_]`, `\W` becomes `[^0-9A-Za-z_]`, `\d` becomes `[0-9]` and `\D` becomes `[^0-9]`.
   - `\s`/`\S` become `[JS_SPACE]`/`[^JS_SPACE]`. `JS_SPACE` is exactly the ECMAScript set:
     `\t \n \x0B \x0C \r`, space, `\u{A0} \u{1680} \u{2000}-\u{200A} \u{2028} \u{2029} \u{202F} \u{205F} \u{3000} \u{FEFF}`.
   - An unescaped `.` outside a class becomes `[^\n\r\u{2028}\u{2029}]`.
   - Flag `i` becomes `(?i)` and flag `m` becomes `(?mR)`. Flags `g` and `u` are ignored.

   Rust nests classes (`[[0-9A-Za-z_]-]`), so a translated escape inside a class stays valid. Rust
   rejects `(?-u:\W)` in a `&str` regex, so the negated forms must be written out as above. Use the
   same set for trimming, `\s+` collapsing and per-character whitespace tests: `is_js_space`,
   `js_trim` and `collapse_js_space`. The three lookaheads (`mjs:542`, `:843`, `:848`) are not
   regex-portable; T7 says how each one is replaced.
2. **Text and offsets.** Read every scanned file as `String::from_utf8_lossy(&fs::read(path)?)`.
   The forms scanner reads `crates/.../reviewed_cases.json.gz`, which is not UTF-8. Masking
   replaces each byte of a masked character with one ASCII space, so byte offsets stay aligned
   with the original. When a match slices the original text, widen `end` to the next char
   boundary. A line number is the count of `\n` before the match start, plus 1. Reported text is
   `collapse_js_space(matched)`.
3. **No retired spelling in a module's own raw text.** Ten of the twelve `git grep` rules and the
   tuple scanner read `crates/` as raw text. Only the forms scanner masks `.rs` literals. Every
   retired spelling in a T6 or T7 module must therefore be split with `concat!`; that covers patterns,
   fixtures, phrase tables, drift tables, comments and test names. Verified on the scratch tree:
   - A probe module under `crates/edgezero-test-harness/src/checks/` with unsplit literals fails
     the old scanner on rules 1, 2, 4, 5, 8, 10, 11 and 12 and on the tuple scanner.
   - The same module with `concat!` splits passes. It needs splits even where they are not obvious:
     `16 MiB downstream conver|sion fallback` in rule 2 and `ResponseEgress|Envelope[^…` in rule 8.
   - The fixtures `fn configure(app: &mut |App) {` and `fn build_app|() -> App` also need splits.

   The real check run in each task's Step 4 enforces this rule. Do not add `:(exclude)` pathspecs,
   because the scan scope must not change.

---

### Task T6: `check legacy-outbound-api`

The old scanner holds **14 pattern groups**:

- **12 `git grep -nE` rules** with **43 alternatives** between them. They forbid retired proxy
  types (1), adapter-owned response delivery (2), `#[fastly::main]` (3), `send_all` and the request-extension
  lifecycle (4), stream-EOF batch termination (5), direct Fastly transmission (6), infallible `configure` (7),
  `build_app`/`Refuse`/envelope escape (8), completion stored in extensions (9), the completion factory (10),
  the ambiguous response deadline (11) and the staging command names (12).
- **One trivia-aware tuple scanner** for `DetachedResponseEgressDecision::Send(…)`. It reads raw text
  and lists files with `git ls-files -z`.
- **One Rust- and Markdown-aware forms scanner** with **16 rule families**. It masks Rust comments
  and literals, scans Markdown prose plus Rust fences only, and lists files with
  `git ls-files --cached --others --exclude-standard -z`. Its families are:
  - outbound regex forms;
  - dispatch-slack symbols;
  - `from_driver`/`cutoff` arity;
  - public fields on the 7 protected types;
  - public constructors on the 7 protected types;
  - legacy `OutboundHttpClient` impls;
  - the retired memory source;
  - the adapter method;
  - accessor declarations;
  - the clock constructor;
  - accessor calls;
  - cutoff-typed parameters;
  - `let cutoff` bindings;
  - 1-argument `PlatformMetadata::new`;
  - 4-argument `MemoryCeiling::new`;
  - a final cutoff argument.

The rules become data. Twelve `GrepRule { pattern, pathspecs, fixture }` rows and the 17-entry
`ACTIVE_SURFACES` list feed one `git grep` loop. The two scanners become pure functions.

The Node tests contain **5 cases**, mapped one to one below. The script also embeds **~276
self-test assertions**, which become `#[cfg(test)]` fixtures.

**Files:**
- Create: `crates/edgezero-test-harness/src/checks/text.rs`. It holds the JavaScript-semantics
  helpers and the Markdown views shared with T7.
- Create: `crates/edgezero-test-harness/src/checks/legacy_outbound_api.rs`. It holds
  `GREP_RULES`, `ACTIVE_SURFACES`, the tuple scanner, `scan` and `run`.
- Create: `crates/edgezero-test-harness/src/checks/legacy_outbound_api/forms.rs`, the forms scanner.
- Modify: `crates/edgezero-test-harness/src/checks.rs`. Declare `mod text; mod legacy_outbound_api;`
  and add `Selection::LegacyOutboundApi` with selector `legacy-outbound-api`. Add it to the help
  text and to the selector lists in `select()`'s errors. Add a `run_at` branch placed **before**
  the `image_optimizer::run` branch, so a failing static check never leaves a focus-success
  artifact. Add the name to `static_checks_have_one_explicit_selection_without_runtime_arguments`.
- Modify: `crates/edgezero-test-harness/src/main.rs:1301`. Use the T6 usage string in the help
  assertion.
- Modify: `crates/edgezero-test-harness/README.md`. Add `scripts/test_integration.sh check legacy-outbound-api`
  to the "Static repository checks" code block.
- No `Cargo.toml` or `Cargo.lock` change: T3 already added `regex = "=1.13.1"`.
- Modify: `.github/workflows/test.yml`. Delete the step `No legacy outbound API` together with its
  two comment lines (`:94-99`). Remove `scripts/check_outbound_legacy_api.test.mjs` from the `node --test`
  line in `Bundled demo logging and fallback TCP contracts` (`:312`), and delete the line if no file
  remains. The existing `CARGO_NET_OFFLINE=true scripts/test_integration.sh check` step now runs
  the check.
- Modify: `scripts/run_tests.sh`. Delete `run bash scripts/check_outbound_legacy_api.sh` (`:108`).
  Remove `scripts/check_outbound_legacy_api.test.mjs` from the `node --test` line (`:63`). Delete
  that line and its `section "Outbound Contract Tests"` header if they become empty.
- Modify: `crates/edgezero-test-harness/src/tooling/workflows.rs`:
  - In `rustdoc_and_repository_audits_run_once_in_the_workspace_host`, drop the token
    `bash scripts/check_outbound_legacy_api.sh`.
  - Append `scripts/check_outbound_legacy_api.sh` and `scripts/check_outbound_legacy_api.test.mjs`
    to `RETIRED_SCRIPTS`.
- Delete: `scripts/check_outbound_legacy_api.sh`, `scripts/check_outbound_legacy_api.test.mjs`
- Test: colocated `#[cfg(test)] mod tests` in each of the three new files.

**Interfaces:**
- Consumes:
  - `crate::evidence::{Result, require}`.
  - The harness's normal `regex` dependency (T3).
  - `crate::tooling::sha256_hex` (T1, test-only), for the two digest guards.
  - The `Selection`/`select`/`run_at` shape in `checks.rs`, which already carries the T2–T5 variants.
  - `rustdoc_and_repository_audits_run_once_in_the_workspace_host` and `RETIRED_SCRIPTS` (T1).
- Produces (T7 relies on these, in `src/checks/text.rs`):
  - `pub(super) const JS_SPACE: &str`
  - `pub(super) fn js_regex(pattern: &str, flags: &str) -> Result<regex::Regex>`
  - `pub(super) fn is_js_space(character: char) -> bool`
  - `pub(super) fn js_trim(text: &str) -> &str`
  - `pub(super) fn collapse_js_space(text: &str) -> String`
  - `pub(super) struct MarkdownViews { pub prose: String, pub rust: String }`
  - `pub(super) fn markdown_views(source: &str) -> MarkdownViews`, a byte-for-byte port of
    `markdownViews`/`fenceOpening`/`isFenceClosing` (`sh:684-746`, identical to `mjs:725-793`).

  These are local to T6 and not shared: the forms scanner's masker, `closingDelimiter` and
  `topLevelArguments` (`sh:191-489`). They skip literals and closures. T7's versions with the same
  names (`mjs:668-826`) do not, so each task ports its own.

- [ ] **Step 1: Write the failing tests**

  `text.rs`:
  ```rust
  #[test] fn js_regex_keeps_ascii_word_and_digit_classes() {
      assert!(js_regex(r"\bfoo\b", "u").unwrap().is_match("éfoo"));        // Unicode \b would not match
      assert_eq!(js_regex(r"\w+", "u").unwrap().find("é_a1").unwrap().as_str(), "_a1");
      assert!(!js_regex(r"\d", "u").unwrap().is_match("٣"));
      assert!(js_regex(r"[\w-]+$", "u").unwrap().is_match("a-b"));
  }
  #[test] fn js_regex_uses_ecmascript_space_dot_and_flags() {
      assert!(js_regex(r"a\sb", "u").unwrap().is_match("a\u{FEFF}b"));
      assert!(!js_regex(r"a\sb", "u").unwrap().is_match("a\u{85}b"));
      assert!(js_regex(r"[\s\S]", "u").unwrap().is_match("\u{2028}"));
      assert!(!js_regex(r"a.b", "u").unwrap().is_match("a\u{2028}b"));
      assert!(js_regex(r"^B", "mu").unwrap().is_match("a\rB"));
      assert!(js_regex(r"pending", "iu").unwrap().is_match("PENDING"));
      assert_eq!(js_trim("\u{FEFF} x \u{A0}"), "x");
      assert_eq!(collapse_js_space("a \n\t b"), "a b");
  }
  ```

  `legacy_outbound_api.rs`. These map the 5 Node cases (`test.mjs:16-65`) one to one:
  ```rust
  #[test] fn git_grep_status_zero_reports_its_matches() {
      assert_eq!(grep_result(Some(0), "fixture.rs:1:match\n", "").unwrap(), vec!["fixture.rs:1:match"]);
  }
  #[test] fn git_grep_status_one_is_clean() { assert!(grep_result(Some(1), "", "").unwrap().is_empty()); }
  #[test] fn git_grep_status_two_fails_closed() {
      assert!(grep_result(Some(2), "", "bad pattern").unwrap_err().to_string().contains("bad pattern"));
  }
  #[test] fn git_grep_status_128_fails_closed() {
      assert!(grep_result(Some(128), "", "fatal").unwrap_err().to_string().contains("fatal"));
      assert!(grep_result(None, "", "").is_err());
  }
  #[cfg(unix)] #[test] fn scan_fails_closed_when_git_grep_fails_but_file_listing_succeeds() {
      // fake git written to a tempdir and run as `sh <file>`, never exec'd directly (avoids ETXTBSY).
      // Body: case "$1" in grep) echo 'fixture git grep failure' >&2; exit 128;; ls-files) exit 0;; *) exit 99;; esac
      let error = scan(&fake_git(FAILING_GREP), dir.path()).unwrap_err().to_string();
      assert!(error.contains("fixture git grep failure"), "{error}");
  }
  ```
  New guards on the scope and on the copied data:
  ```rust
  #[test] fn grep_rule_patterns_are_the_retired_scanner_patterns() {
      let joined = GREP_RULES.iter().map(|rule| rule.pattern).collect::<Vec<_>>().join("\n");
      assert_eq!(GREP_RULES.len(), 12);
      assert_eq!(sha256_hex(joined.as_bytes()),
          "5d4a3e02ec36879b1ac4ae9fa691aa5a75bd64079dfbc7b83bc7dbe934f0d913");
  }
  #[cfg(unix)] #[test] fn scan_issues_exactly_the_retired_git_invocations() {
      // fake git (run via `sh`) appends `(IFS=$(printf '\037'); printf '%s\n' "$*")` to a log whose
      // absolute path is written into the script; exits 1 for grep, 0 with no output for ls-files.
      assert!(scan(&fake_git(RECORDING), dir.path()).unwrap().is_empty());
      let mut calls = fs::read_to_string(&log).unwrap().lines().map(str::to_owned).collect::<Vec<_>>();
      calls.sort();
      assert_eq!(calls.len(), 14);
      assert_eq!(sha256_hex(calls.join("\n").as_bytes()),
          "4b9c20b2c3046d78cef320bb49427ab044502313d2666caf98cad34e64d18baa");
  }
  #[test] fn every_grep_rule_rejects_its_fixture() {
      // per rule: write rule.fixture to <tempdir>/fixture.txt;
      // `git grep --no-index -nE <pattern> -- fixture.txt` in the tempdir must exit 0.
      assert!(ACTIVE_SURFACES.contains(&"docs/index.md"));   // bash assert_active_surface_fixture_rejected
  }
  #[test] fn detached_send_tuples_match_trivia_forms_only() {
      // 8 positive sources at sh:104-129 → exactly 1 match each; 2 negatives at sh:130-138 → 0.
  }
  ```
  `forms.rs` holds the embedded self-tests from `sh:777-1065`, copied verbatim. Rewrite each
  `${…}` interpolation as a `concat!` split.
  ```rust
  #[test] fn legacy_forms_reject_every_retired_fixture() { /* 41 cases sh:847-889: forms(f, true).len() > 0 */ }
  #[test] fn legacy_forms_accept_every_supported_fixture() { /* 32 cases sh:890-923: forms(f, true).is_empty() */ }
  #[test] fn prepared_producer_paths_exempt_only_cutoff_spellings() { /* 2 paths × 3 asserts, sh:778-791 */ }
  #[test] fn historical_specs_and_plans_skip_outbound_forms() { /* 2 paths × 2 asserts, sh:792-802 */ }
  #[test] fn dispatch_slack_symbols_are_rejected_only_as_code() { /* 5 symbols × 5 paths × 5 + 5 × 4, sh:804-843 */ }
  #[test] fn markdown_prose_and_rust_fences_are_scanned() {
      // 3 prose fixtures > 0 (sh:937-946); 6 fences: len == 1 && start == fixture.find(expected) (sh:947-984)
  }
  #[test] fn markdown_non_rust_and_invalid_fences_follow_fence_rules() {
      // text fences → 0 (2); "```rust`bad" → > 0; Rust-fence comments/literals → 0; duplicate → exactly 1 (sh:985-1016)
  }
  #[test] fn active_surfaces_cover_the_plan_and_reject_a_fixture_in_every_root() {
      // ACTIVE_SURFACES covers docs/superpowers/plans/2026-09-28-platform-resource-metadata.md (and
      // stops covering it without that entry); every non-allowlisted root rejects the retired source
      // at `root` (if it contains '.') or `root/legacy-fixture.rs`; ALLOWLIST.len() == 2 and
      // "<entry>.active" is not allowlisted (sh:1018-1065).
  }
  ```
  `forms(source, rust)` and `forms_for_path(path, source)` return `Vec<Match { start: usize, text: String }>`.
  Each mutation row in the table below whose kind is `tuple` or `forms` also gets an assertion
  that `forms_for_path` or `detached_send_tuples` returns at least one match for the row's text at
  the row's path.
  Add `every_grep_rule_pathspec_matches_a_tracked_file`: for each `GrepRule`, `git ls-files -- <pathspecs>`
  on the real tree lists at least one file, so a renamed directory cannot turn a rule into a no-op.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml checks::`
  Expected: compile errors for the missing `text`, `legacy_outbound_api`, `grep_result`, `scan`,
  `GREP_RULES` and `forms` items.

- [ ] **Step 3: Implement**
  In `text.rs`, write the signatures listed under Interfaces.
  In `legacy_outbound_api.rs`, write:
  - `struct GrepRule { pattern: &'static str, pathspecs: &'static [&'static str], fixture: &'static str }`
  - `const GREP_RULES: [GrepRule; 12]`, with patterns and pathspecs copied in order from `sh:1135-1197`
    and `sh:1208-1230`; rules 11 and 12 use `ACTIVE_SURFACES`.
  - `const ACTIVE_SURFACES: [&str; 17]` (`sh:1093-1111`)
  - `fn grep_result(status: Option<i32>, stdout: &str, stderr: &str) -> Result<Vec<String>>`: 0
    returns the stdout lines, 1 returns an empty list, anything else is `Err` carrying stderr.
  - `fn detached_send_tuples(source: &str) -> Vec<Match>`
  - `fn scan(git: &dyn Fn() -> Command, root: &Path) -> Result<Vec<String>>`. It returns the 12
    grep results plus the two `ls-files` scans, with violations formatted `path:line:text`.
  - `pub(super) fn run(root: &Path) -> Result<()>`. It calls `scan(&|| Command::new("git"), root)`
    and requires an empty result, listing every violation in the error.

  Run `git` through `Command::output()` with `current_dir(root)`, not through `checks::output`,
  which treats exit 1 as a failure.

  In `forms.rs`, write:
  - `const ALLOWLIST: [&str; 2]` (`sh:184-187`)
  - `const PROTECTED_TYPES: [&str; 7]` (`sh:595-598`)
  - `struct Forms`, which holds the compiled `js_regex`es and is built once per run with `Forms::new() -> Result<Forms>`
  - `fn forms(&self, source: &str, rust: bool, original: &str, outbound: bool) -> Vec<Match>`
  - `fn forms_for_path(&self, path: &str, source: &str) -> Vec<Match>`

  These follow `sh:499-776`. Keep the prepared-producer filter, skip outbound forms under
  `docs/superpowers/`, and deduplicate by `(start, text)`.

  The three new modules must follow porting rule 3.

  The modules need these split points, all verified against the old scanner:
  - rule 1: `proxy|_handle|edgezero_core::pro|xy|crate::pro|xy|pub mod pro|xy`
  - rule 2: `Response|Returned`, `begin|_owned`, `SpinFull|Response`, `EdgeZeroAxum|Service`,
    `dispatch_for|_test`, `16 MiB downstream conver|sion fallback`
  - rule 4: `SendAll|SlotIsolation`, `send-all-slot|-isolation`
  - rule 5: `OutboundBatch::from|_stream`
  - rule 8: `ResponseEgress|Envelope`
  - rule 10: `DetachedResponseEgressCompletion|Factory`, `…_completion|_factory`
  - rule 11: the bash split (`ResponseEgressDeadline::ne|w…`, `…::dead|line`, `fn[[:space:]]+dead|line\(self\)`)
  - rule 12: `DeploySta|ged|deploy_sta|ged|deploy-sta|ged|--sta|ged`
  - the tuple fixtures: split before `::Send` or after `::`.

- [ ] **Step 4: Run tests and the real check to verify they pass**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml`
  Expected: all pass, including the 5 Node mappings and the two digest guards.

  Run: `scripts/test_integration.sh check legacy-outbound-api`
  Expected: exit 0 on the tree that contains the three new modules. This proves porting rule 3.

  Run: `cargo clippy --locked --manifest-path crates/edgezero-test-harness/Cargo.toml --all-targets -- -D warnings`
  and `cargo fmt --manifest-path crates/edgezero-test-harness/Cargo.toml --all -- --check`
  Expected: clean.

- [ ] **Step 5: Confirm the old script rejects every recorded mutation, then delete it and its callers**

  **Procedure.**
  1. Before deleting, extract `git archive HEAD` into a scratch directory and run `git init -q`
     and `git add -A` there. The old scanner needs an index.
  2. For each row below, append `\n<text>\n` to the path and run
     `bash scripts/check_outbound_legacy_api.sh` from the scratch root.
  3. Record the exit status, then restore the file. Row 30 creates an untracked, unstaged file and
     deletes it afterwards.

  Baseline: exit 0. Every row must exit 1 and print a `path:line:` violation for the row's path.
  All 30 rows were run on 2bf40217 with exactly that result. That is one row per grep rule, one
  for the tuple scanner, one per forms family and one for the `--others` scope.

  | # | kind | path | appended text |
  | - | - | - | - |
  | 1 | grep 1 | `README.md` | `ProxyClient` |
  | 2 | grep 2 | `README.md` | `ResponseReturned` |
  | 3 | grep 3 | `docs/guide/handlers.md` | `#[fastly::main]` |
  | 4 | grep 4 | `docs/guide/handlers.md` | `client.send_all(requests)` |
  | 5 | grep 5 | `docs/guide/handlers.md` | `OutboundBatch::from_stream` |
  | 6 | grep 6 | `examples/app-demo/crates/app-demo-adapter-fastly/src/main.rs` | `stream_to_client` |
  | 7 | grep 7 | `docs/guide/handlers.md` | `fn configure(app: &mut App) {` |
  | 8 | grep 8 | `docs/guide/handlers.md` | `fn build_app() -> App` |
  | 9 | grep 9 | `docs/guide/handlers.md` | `response.extensions_mut().insert(ResponseEgressCompletion::empty())` |
  | 10 | grep 10 | `docs/guide/handlers.md` | `DetachedResponseEgressCompletionFactory` |
  | 11 | grep 11 | `docs/index.md` | `ResponseEgressDeadline::new(deadline)` |
  | 12 | grep 12 | `docs/index.md` | `deploy-staged` |
  | 13 | tuple | `docs/index.md` | `DetachedResponseEgressDecision::Send /* legacy */ (completion)` |
  | 14 | forms: outbound regex | `crates/edgezero-core/src/lib.rs` | `fn a() { OutboundBatch::from_futures(slots, work); }` |
  | 15 | forms: dispatch slack | same | `fn b() { BATCH_DISPATCH_SLACK_MAX(); }` |
  | 16 | forms: batch arity | same | `fn c() { OutboundBatch::cutoff(3); }` |
  | 17 | forms: protected field | same | `pub struct OutboundBatchItem { pub index: usize, result: Slot }` |
  | 18 | forms: protected constructor | same | `impl OutboundBatchItem { pub fn new(index: usize) -> Self {} }` |
  | 19 | forms: client impl | same | `impl OutboundHttpClient for Script { async fn send(&self, request: OutboundRequest) {} }` |
  | 20 | forms: retired source | same | `type X = MemoryCeilingSource;` |
  | 21 | forms: adapter method | same | `fn d() { Adapter::memory_ceiling(); }` |
  | 22 | forms: accessor declaration | same | `pub const fn memory_ceiling(self) -> Option<MemoryCeiling> {}` |
  | 23 | forms: clock constructor | same | `fn e() { new_with_monotonic_clock(); }` |
  | 24 | forms: accessor call | same | `fn f() -> PlatformMetadata::memory_ceiling() -> Option<MemoryCeiling> {}` |
  | 25 | forms: cutoff parameter | same | `fn issue(cutoff: Deadline) {}` |
  | 26 | forms: cutoff binding | same | `fn g() { let batch_cutoff = deadline(); }` |
  | 27 | forms: metadata arity | same | `fn h() { PlatformMetadata::new(memory); }` |
  | 28 | forms: ceiling arity | same | `fn i() { MemoryCeiling::new(total, scope, stack, source); }` |
  | 29 | forms: final cutoff argument | same | `fn j() { client.send_all_until(requests, cutoff); }` |
  | 30 | `--others` scope | `crates/legacy-untracked-fixture.rs` (new, untracked) | `type X = MemoryCeilingSource;` |

  The Rust side of each row is covered as follows:
  - rows 1–12: `every_grep_rule_rejects_its_fixture`
  - rows 13–29: the per-row assertion from Step 1
  - row 30: the `ls-files --cached --others --exclude-standard` argv pinned by
    `scan_issues_exactly_the_retired_git_invocations`

  Then delete both scripts and apply the caller edits in Files. Confirm nothing live still names them:
  `git grep -n check_outbound_legacy_api -- ':!docs/superpowers' ':!docs/audits'`.
  Expected hits, and nothing else:
  - the frozen criterion text of `EZ-25/acceptance/05`/`05b` in
    `crates/edgezero-test-harness/acceptance/outbound-cutover-cases.json`;
  - the two `RETIRED_SCRIPTS` entries in `src/tooling/workflows.rs`.

  Rerun Step 4.

- [ ] **Step 6: Commit**
  `git add crates/edgezero-test-harness .github/workflows/test.yml scripts/run_tests.sh scripts/check_outbound_legacy_api.sh scripts/check_outbound_legacy_api.test.mjs`
  `git commit -m "Port the legacy outbound API scanner into the harness check command"`

---

### Task T7: `check docs-contract`

**Inventory.** The checker makes **517 assertions** against **51 files**, plus **177 embedded
self-test cases**.

By kind:
- **290** required phrases (raw, whitespace-collapsed, section-, bullet- or scaffold-tree-scoped)
- **188** forbidden phrases
- **19** regex assertions (match, no-match, or exact count)
- **10** table shapes
- **3** derived cross-file values (Rust default constants against the documented limits)
- **7** Rust code-shape contracts

By file:

| File | Assertions | Breakdown |
| - | - | - |
| `docs/guide/capabilities.md` | 65 | 7 tables (memory 5×9, ingress 6, config 2, egress 5, after-response 1, outbound 21, limits 10); 22 collapsed-required; 7 raw-required; 16 section/bullet; 9 forbidden; 1 regex; 3 derived |
| `docs/guide/proxying.md` | 63 | redirect table (6 rows); 35 section fragments; 4 connect; 16 required; 5 forbidden; 1 regex; 1 example-cutoff contract |
| `docs/guide/handlers.md` | 29 | 24 required, of which 8 are checked here despite the "routing" label (`mjs:2065-2080`); 5 forbidden |
| `docs/guide/adapters/fastly.md` | 16 | 10 required; 5 forbidden; 1 regex |
| `docs/guide/adapters/axum.md` | 8 | 6 required; 2 forbidden |
| `docs/guide/adapters/cloudflare.md` | 7 | 4 required; 3 forbidden |
| `docs/guide/adapters/spin.md` | 2 | 1 required; 1 forbidden |
| `docs/guide/routing.md` | 2 | 1 required; 1 forbidden |
| Migration guidance: `overview` (2+1), `getting-started` scaffold trees (6+1), `manifest-store-migration` (4+1), `cli-reference` (2+2), `deploy-action-adoption` (1+1), `cli-walkthrough` (1+1) | 23 | required + forbidden, per guide |
| `crates/edgezero-cli/src/templates/root/README.md.hbs` | 4 | forbidden |
| `CHANGELOG.md` vs `specs/2026-09-28-platform-resource-metadata-design.md` | 1 | table equality, 8 rows |
| `specs/2026-05-21-outbound-http-design.md` | 84 | 33 required; 35 forbidden; 13 stale versions; 3 regex |
| `specs/2026-08-22-inbound-body-design.md` | 22 | 18 required; 4 forbidden |
| `specs/2026-09-08-response-egress-design.md` | 29 | 28 required; 1 forbidden |
| Plans: implementation index 20, batch termination 15, phase4 18, phase5 14, phase6 14, phase7 16, review hardening 2 | 99 | 13 stale versions per plan, plus markers and rows |
| `docs/audits/2026-09-27-brotli-decoder-memory-accounting.md` + `acceptance/dependencies/brotli.json` | 12 | 1 table vs JSON; 11 collapsed-required |
| Core Rust (`compression.rs`, the 9 `outbound*.rs` production files + `outbound/tests.rs`, `head.rs`, `time.rs`, `batch.rs`/`scope.rs`/`body.rs`) | 26 | 7 + 12 required, 1 forbidden, 4 regex, live contract, `dispatch_budget` signature |
| 4 adapter `outbound.rs` (+ Spin `outbound/head.rs`, `fixture-spin-support/src/lib.rs`) | 20 | per adapter: paired-time regex, no `with_clock`, `time.wait_until(`, head-normalization contract, clock test name |
| Demo and template `handlers` | 4 | required |
| `docs/.vitepress/config.mts` | 1 | regex count == 1 |

**Structure.** A table plus a small engine.

- `rules.rs` holds `RULES: &[Rule]`. Every phrase and regex assertion (497 of 517) is one row of
  `{ source, view, expect, items, message }`. `TABLES: [Table; 7]` holds the capability-guide tables.
- `docs_contract.rs` holds the engine:
  - `load` and `check`;
  - four small bespoke checks: the redirect table, the CHANGELOG/design table, the brotli
    table-vs-JSON check and the documented defaults;
  - the wiring of the code-shape contracts.
- `rust_shape.rs` holds the code-shape contracts. They are 1:1 ports of `mjs:638-1308` and are not
  data-drivable.
- `check` evaluates in the old order and returns the first failure, like `fail()`.

The CLI flags `--observation-cutoff-self-test` and `--redirect-self-test` have no callers. They are
dropped; the Rust tests replace them.

**Files:**
- Create: `crates/edgezero-test-harness/src/checks/docs_contract.rs`
- Create: `crates/edgezero-test-harness/src/checks/docs_contract/rules.rs` (data only)
- Create: `crates/edgezero-test-harness/src/checks/docs_contract/rust_shape.rs`
- Modify: `crates/edgezero-test-harness/src/checks.rs`. Declare `mod docs_contract;` and add
  `Selection::DocsContract` with selector `docs-contract`. Update the help text and the error
  lists, add a `run_at` branch before `image_optimizer::run`, and add the name to the selection test.
- Modify: `crates/edgezero-test-harness/src/main.rs:1301`. Use the T7 usage string in the help assertion.
- Modify: `crates/edgezero-test-harness/README.md`. Add `scripts/test_integration.sh check docs-contract`
  to the "Static repository checks" code block.
- Modify: `crates/edgezero-test-harness/acceptance/outbound-cutover-cases.json`, the `command`
  field only:
  - `EZ-25/acceptance/01`, `02`, `03`, `05` (4 lines `"command": "node scripts/check_outbound_docs_contract.mjs",`)
    become `"command": "scripts/test_integration.sh check docs-contract",`
  - `EZ-25/acceptance/05b` (`"command": "node --test scripts/check_outbound_docs_contract.test.mjs",`)
    becomes `"command": "scripts/run_test_nonzero.sh outbound_docs_checker_rejects_drift cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml outbound_docs_checker_rejects_drift",`

  Edit as text, not by re-serializing the JSON.
- Modify: `crates/edgezero-test-harness/src/evidence/cutover/reviewed_tests.rs:103`, the pinned
  inventory-file sha256 literal. Its `assert_eq!` starts at `:101`. It changes from `fc89bb75c4b22b6c4c0304a220f0460a0a16c5f957f4b9661006fb5490e6201d`
  to `63841e293b4062328671d3c0f5f05330ade4f792c6c72e3a11e3750bd05b63c6`. Check it with
  `shasum -a 256 crates/edgezero-test-harness/acceptance/outbound-cutover-cases.json`.
  Nothing else in that file changes: `pre_separation_inventory` needs no mapping.
- Modify: `.github/workflows/test.yml`. Delete the step `Outbound documentation contract` (`:101-103`).
- Modify: `scripts/run_tests.sh`. Delete `run node scripts/check_outbound_docs_contract.mjs` (`:109`)
  and its `section "Outbound Documentation Contracts"` header, which is now empty.
- Modify: `crates/edgezero-test-harness/src/tooling/workflows.rs`:
  - In `rustdoc_and_repository_audits_run_once_in_the_workspace_host`, drop the token
    `node scripts/check_outbound_docs_contract.mjs`.
  - Append `scripts/check_outbound_docs_contract.mjs` to `RETIRED_SCRIPTS`.
- Delete: `scripts/check_outbound_docs_contract.mjs`
- Test: colocated `#[cfg(test)] mod tests` in `docs_contract.rs` and `rust_shape.rs`.

**Interfaces:**
- Consumes:
  - `text::{js_regex, JS_SPACE, is_js_space, js_trim, collapse_js_space, markdown_views}` from T6.
  - The harness's normal `regex` dependency (T3). T7 adds no dependency.
  - `crate::tooling::sha256_hex` (T1, test-only) and `crate::repository_root()`.
  - `rustdoc_and_repository_audits_run_once_in_the_workspace_host` and `RETIRED_SCRIPTS` (T1).
- Produces:
  - `pub(super) fn run(root: &Path) -> Result<()>`, which is `check(&load(root)?)`.
  - `type Files = BTreeMap<&'static str, String>`
  - `fn paths() -> BTreeSet<&'static str>`
  - `fn load(root: &Path) -> Result<Files>` (lossy UTF-8)
  - `fn check(files: &Files) -> Result<()>`
  - `pub(super) enum Source { One(&'static str), Each(&'static [&'static str]), Joined(&'static [&'static str]) }`.
    `Joined` joins the per-file views with `\n`.
  - `pub(super) enum View`:
    - `Raw`
    - `Collapsed`, which applies `collapse_js_space`.
    - `Section(&'static str)`. It starts at the first line whose `js_trim` equals the heading,
      includes that line, and ends before the next line starting with `## `.
    - `RedirectSection`. It starts after the exact line `## Following Redirects` (a trailing `\r`
      is allowed) and ends before the next line starting with `## `, or at EOF; the result is collapsed.
      This replaces the lookahead at `mjs:542`.
    - `Bullet(&'static str)`, following `mjs:2613-2633`.
    - `ScaffoldTree(&'static str)`, following `mjs:1593-1603`.
    - `Production`, which applies `rust_shape::production_code` to each file before any join.
  - `pub(super) enum Expect { Contains, Absent, Matches(&'static str), NotMatches(&'static str), Count(usize, &'static str) }`.
    The `&str` is the JavaScript flags argument.
  - `pub(super) struct Rule { source: Source, view: View, expect: Expect, items: &'static [&'static str], message: &'static str }`
  - `pub(super) struct Table { path, heading, header, rows, first_cell: Cells, rows_bounded: bool, name }`,
    where `Cells` is `Exact`, `Capability` or `Matrix`. `Matrix` strips backticks from the first
    cell, and from the other cells strips a footnote `[^…]` and then trailing `¹²³⁴⁵⁶⁷⁸⁹` before
    `js_trim`. Rows of the 5 matrices and the limits table are not section-bounded
    (`mjs:1880`, `:2725`); memory rows are (`mjs:1738`).
  - In `rust_shape.rs`:
    - `mask_non_code(&str) -> String` (`mjs:668-723`)
    - `production_code(&str) -> Result<String>` (`mjs:1027-1069`)
    - `signature_error(source, name, count, Shape::{Plain, Optional}, unused) -> Result<Option<String>>`.
      The `(?=,|\))` lookaheads at `mjs:843/848` become the consuming `(?:,|\))`, which is
      equivalent under `is_match`.
    - `example_error(path, source) -> Result<Option<&'static str>>`
    - `live_outbound_error(core, batch, runtime, body) -> Result<Option<&'static str>>`
    - `header_normalization_error(source, fidelity, head: Option<&str>) -> Result<Option<&'static str>>`
    - `closing_delimiter` and `top_level_arguments` in the simple unmasked forms at `mjs:795-826`

- [ ] **Step 1: Write the failing tests**

  `docs_contract.rs`:
  ```rust
  const DRIFT: &[(&str, &str, &str)] = &[ /* the 37 rows of the table in Step 5, retired spellings concat!-split */ ];

  #[test]
  fn outbound_docs_checker_rejects_drift() {
      let files = load(&crate::repository_root()).unwrap();
      check(&files).unwrap();
      for (path, find, replace) in DRIFT {
          let mut mutated = files.clone();
          let source = mutated.get_mut(path).unwrap();
          *source = if find.is_empty() {
              format!("{source}{replace}")
          } else {
              assert!(source.contains(find), "{path}: {find}");
              source.replace(find, replace)
          };
          assert!(check(&mutated).is_err(), "{path}: {find} -> {replace}");
      }
  }
  #[test]
  fn docs_contract_reads_exactly_the_retired_checker_files() {
      let paths = paths().into_iter().collect::<Vec<_>>();
      assert_eq!(paths.len(), 51);
      assert_eq!(sha256_hex(paths.join("\n").as_bytes()),
          "2ae0597ee3434d924712bd068165d97dc13cd437695c0398278b93fbeda6b579");
  }
  #[test]
  fn docs_contract_rules_keep_every_retired_phrase() {
      // One and Joined are one assertion target each; Each asserts once per listed file.
      let targets = |source: &Source| match source { Source::Each(paths) => paths.len(), _ => 1 };
      let count = |want: fn(&Expect) -> bool| RULES.iter().filter(|rule| want(&rule.expect))
          .map(|rule| rule.items.len() * targets(&rule.source)).sum::<usize>();
      assert_eq!(count(|e| matches!(e, Expect::Contains)), 290);
      assert_eq!(count(|e| matches!(e, Expect::Absent)), 188);
      assert_eq!(TABLES.len(), 7);
      for rule in RULES { if let Expect::Matches(f) | Expect::NotMatches(f) | Expect::Count(_, f) = rule.expect {
          for item in rule.items { js_regex(item, f).unwrap(); } } }
  }
  #[test] fn connect_timeout_documentation_rejects_each_weakened_boundary() { /* 1 valid + 6 invalid, mjs:490-538 */ }
  #[test] fn redirect_documentation_rejects_each_missing_fragment_row_and_pending_claim() { /* 51 cases, mjs:587-636 */ }
  #[test] fn migration_guidance_rejects_each_missing_or_stale_phrase() { /* 21 cases, mjs:1638-1681 */ }
  #[test] fn fastly_delivery_caveat_requires_close_accounting_wording() { /* 2 cases, mjs:2675-2687 */ }
  #[test] fn outbound_limit_rows_must_match_exactly() { /* 1 valid + 4 altered, mjs:2736-2747 */ }
  ```

  The 290/188 constants are a hand tally from the `mjs` list ranges in the inventory table above.
  If the finished `RULES` table disagrees, reconcile it against the cited ranges first. Never edit
  the constants to fit.

  The self-test ports drive the same `Rule`/view code the run uses. Each builds an in-memory
  `Files` with only the paths it needs, plus a helper `fn rule_errors(files, filter) -> Vec<String>`.
  Each case asserts `(errors.is_empty()) == valid`.

  `rust_shape.rs`, copied verbatim from the cited cases:
  ```rust
  #[test] fn observation_cutoff_signatures_and_examples_match_the_retired_cases() { /* 31 cases, mjs:890-1025 */ }
  #[test] fn header_normalization_requires_one_shared_head_finalizer() { /* 18 cases mjs:1244-1308 + 2 at mjs:1540-1551 */ }
  #[test] fn live_outbound_contract_rejects_each_retired_shape() { /* 23 core/batch + 7 runtime + 10 body, mjs:1310-1539 */ }
  ```
  Each case asserts `(error == None) == valid`.
  Add `missing_guide_file_is_an_error`: a contract whose guide path does not exist makes the check
  return `Err` naming that path, never a pass.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml checks::docs_contract`
  Expected: compile errors for the missing module items.

  Run: `scripts/run_test_nonzero.sh outbound_docs_checker_rejects_drift cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml outbound_docs_checker_rejects_drift`
  Expected on the current tree: `selected test suite contains zero tests`, nonzero. This was
  observed in a scratch copy.

- [ ] **Step 3: Implement** the signatures above.
  - Ordering: `RULES` follows the evaluation order of `mjs:1683-2979`.
  - Messages: copy the `fail()` texts and interpolate `{path}`/`{item}`.
  - Special cases outside the generic engine:
    - The two `findIndex` cases that use `lines.length` as the section end, which is
      `limitsSectionEnd === -1`.
    - The `JSON.parse(brotli.json)` triples, matched against the table rows that
      `^\| \`([^\`]+)\`\s+\| \`([^\`]+)\`\s+\| \`([0-9a-f]{64})\` \|$` (flags `gmu`) extracts.
    - `readRustU64Constant`: multiply the `_`-stripped factors in `u128`, which fails on
      overflow, then call `formatBinaryBytes`.
  - Porting rule 3: split `.send_all(`, `send-all-slot-isolation`, `run_app_with_request_extensions`,
    `OutboundBatch::from_stream`, `Result<OutboundBatchResults, EdgeError>` and the `DRIFT` text
    `run_app_with_request_extensions` with `concat!`.

- [ ] **Step 4: Run tests and the real checks to verify they pass**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml`
  Expected: all pass, including `evidence::cutover::reviewed_tests::reviewed_catalog_scenarios_preserve_all_parser_policy_and_selection_outcomes`
  with the new pin.

  Run: `scripts/test_integration.sh check docs-contract` and
  `scripts/test_integration.sh check legacy-outbound-api`
  Expected: both exit 0. The second proves porting rule 3 for the new module.

  Run: `scripts/run_test_nonzero.sh outbound_docs_checker_rejects_drift cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml outbound_docs_checker_rejects_drift`
  Expected: exit 0, with `checks::docs_contract::tests::outbound_docs_checker_rejects_drift ... ok`.

  Run: `cargo run --quiet --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml -- acceptance --manifest`
  Expected: `{"criteria":255,"legs":514,"planned":215,…,"status":"valid-inventory"}`.

  Then run `… -- acceptance --coverage`. Expected: exit 0 and `local_bindings_complete: true`.
  Both results were observed in a scratch copy with the five edits and the new pin.

  Run clippy and fmt as in T6.

- [ ] **Step 5: Confirm the old script rejects every recorded mutation, then delete it and its callers**

  **Procedure.**
  1. Before deleting, extract `git archive HEAD` into a scratch directory.
  2. For each row, replace every occurrence of `find` with `replace`. An empty `find` means append
     `replace`.
  3. Run `node scripts/check_outbound_docs_contract.mjs` from the scratch root, record the exit
     status, then restore the file.

  Baseline: exit 0. Every row must exit 1 with the `fail()` message of its group.
  All 37 rows were run on 2bf40217 with exactly that result. They cover 20 groups, with at least
  one row per file family and assertion kind. `\n` in a cell is a newline.

  | # | group | path | find | replace |
  | - | - | - | - | - |
  | 1 | capability tables | `docs/guide/capabilities.md` | `\| 1000000 bytes (1 MB) \|` | `\| 2000000 bytes (2 MB) \|` |
  | 2 | capability tables | same | `` `outbound-cache-bypass`                 \| `` | `` `outbound-cache-bypass-x`               \| `` |
  | 3 | capability tables | same | `\| 8 MiB                    \|` | `\| 9 MiB                    \|` |
  | 4 | capability phrases | same | `six simultaneous outbound connections` | `several simultaneous outbound connections` |
  | 5 | capability phrases | same | `races request abort/deadline signals` | `races request abort signals` |
  | 6 | capability phrases | same | (append) | `\nharvests responses in input order\n` |
  | 7 | proxy redirect | `docs/guide/proxying.md` | `\| 303      \| HEAD                    \| HEAD                              \| empty     \|` | same with the third cell `GET                              ` |
  | 8 | proxy redirect | same | (append) | `\nredirect following remains pending\n` |
  | 9 | proxy batch | same | `re-polled at most 64 times` | `re-polled at most 65 times` |
  | 10 | proxy batch | same | (append) | ``\n```rust\nlet cutoff = deadline();\n```\n`` |
  | 11 | handlers guide | `docs/guide/handlers.md` | ``Every `Send` deadline is mandatory and absolute`` | ``Every `Send` deadline is optional`` |
  | 12 | adapter guides | `docs/guide/adapters/fastly.md` | (append) | `\nResult<Option<State>, fastly::Error>\n` |
  | 13 | adapter guides | `docs/guide/adapters/axum.md` | (append) | `\nbuild_app\n` |
  | 14 | routing guide | `docs/guide/routing.md` | `App::build::<A>(platform)` | `App::build(platform)` |
  | 15 | migration guidance | `docs/guide/getting-started.md` | `│       ├── runtime-config.toml\n` | (empty) |
  | 16 | migration guidance | `docs/guide/cli-walkthrough.md` | (append) | `\nKV is in-memory\n` |
  | 17 | scaffold readme | `crates/edgezero-cli/src/templates/root/README.md.hbs` | (append) | `\nrun_app_with_request_extensions\n` |
  | 18 | changelog table | `CHANGELOG.md` | ``\| `MemoryCeilingSource`                                       \|`` | ``\| `MemoryCeilingSourceX`                                      \|`` |
  | 19 | outbound spec | `docs/superpowers/specs/2026-05-21-outbound-http-design.md` | (append) | `\nordered harvest\n` |
  | 20 | outbound spec | same | (append) | `\npub enum BudgetSource {\n` |
  | 21 | inbound spec | `docs/superpowers/specs/2026-08-22-inbound-body-design.md` | `make no transport-observed reset claim` | `make a transport-observed reset claim` |
  | 22 | response egress spec | `docs/superpowers/specs/2026-09-08-response-egress-design.md` | (append) | `\nNormalized pre-admission validation obtains exactly one completion\n` |
  | 23 | historical plans | `docs/superpowers/plans/2026-09-06-outbound-http-phase6-fastly.md` | (append) | `\nViceroy 0.17.0\n` |
  | 24 | historical plans | `docs/superpowers/plans/2026-09-06-outbound-http-phase5-spin.md` | `**Superseded batch/lifecycle API:**` | `**Batch/lifecycle API:**` |
  | 25 | historical plans | `docs/superpowers/plans/2026-07-10-outbound-http-implementation.md` | (append) | `\n\| Executable: yes \|\n` |
  | 26 | brotli audit | `docs/audits/2026-09-27-brotli-decoder-memory-accounting.md` | `5cc91aac060a7a1e25823bdccbfb6af1875b88f17c6daac97894eed8207166b3` | the same with the first `5` changed to `0` |
  | 27 | core contracts | `crates/edgezero-core/src/compression.rs` | `pub fn decode_deflate_stream(` | `pub fn decode_deflate_body(` |
  | 28 | core contracts | `crates/edgezero-core/src/outbound/batch.rs` | `pub struct OutboundBatchItem {\n    identity: Rc<BatchIdentity>,\n    index: usize,` | the same with `pub index: usize,` |
  | 29 | core contracts | `crates/edgezero-core/src/outbound/head.rs` | (append) | `\nfn duplicate() { OutboundResponse::new(); }\n` |
  | 30 | core contracts | same | `normalized.content_type_provenance = ContentTypeProvenance::Unknown;` | `…::Known;` |
  | 31 | core contracts | `crates/edgezero-core/src/time.rs` | `observation_cutoff: Option<Deadline>,\n) -> Result<DispatchBudget` | `cutoff: Option<Deadline>,\n) -> Result<DispatchBudget` |
  | 32 | core contracts | `crates/edgezero-core/src/outbound.rs` | `        requests: Vec<OutboundRequest>,\n        observation_cutoff: Deadline,\n    ) -> OutboundBatch {` | the same with `deadline: Deadline,` |
  | 33 | adapter contracts | `crates/edgezero-adapter-cloudflare/src/outbound.rs` | (append) | `\nfn with_clock() {}\n` |
  | 34 | adapter contracts | `crates/edgezero-adapter-axum/src/outbound.rs` | (append) | `\nfn extra() { headers.normalize(limiter); }\n` |
  | 35 | relay handlers | `examples/app-demo/crates/app-demo-core/src/handlers.rs` | `.with_proxy_marker(false)` | `.with_proxy_marker(true)` |
  | 36 | documented defaults | `crates/edgezero-core/src/outbound.rs` | `pub const DEFAULT_MAX_RESPONSE_BYTES: u64 = 1024 * 1024;` | `… = 2 * 1024 * 1024;` |
  | 37 | sidebar | `docs/.vitepress/config.mts` | `{ text: 'Capabilities', link: '/guide/capabilities' },` | that line twice, joined by `\n          ` |

  The Rust side of every row is `outbound_docs_checker_rejects_drift`, which uses the same 37 rows.

  Then delete the script and apply the caller edits. Confirm with
  `git grep -n check_outbound_docs_contract -- ':!docs/superpowers' ':!docs/audits'`.
  Expected hits, and nothing else:
  - the frozen `expected` text of `EZ-25/acceptance/05`/`05b`, which is not a command;
  - the `RETIRED_SCRIPTS` entry in `src/tooling/workflows.rs`.

  Leave `docs/audits/*` unchanged: they are historical records, and
  `docs/audits/evidence/2026-10-23-buffered-response-framing.json:344` is read by no code.

  Rerun Step 4.

- [ ] **Step 6: Commit**
  `git add crates/edgezero-test-harness .github/workflows/test.yml scripts/run_tests.sh scripts/check_outbound_docs_contract.mjs`
  `git commit -m "Port the outbound docs contract into the harness check command"`

**Open points (T6 and T7):**
- If any of `EZ-25/acceptance/01`–`05` is later set to `ready`, the ownership test's `runtime_owner` panics with "unregistered" on `scripts/test_integration.sh check docs-contract` (`ownership_tests.rs:644-650`). The legs stay planned here; promotion needs an owner rule then.
- `outbound_docs_checker_rejects_drift` is coupled to prose: a docs rewrite that removes a row's `find` text fails with `"{path}: {find}"`, and the row must be re-pointed.
- The eight "routing" assembly fragments stay checked against the handlers guide (`mjs:2065-2080`), as the JavaScript did.
- Residual JavaScript/Rust gaps after `js_regex` (`(?mR)` `^` after U+2028/2029, empty-match advance) are unreachable on the current tree.
- The forms scanner keeps `--others --exclude-standard`, so an untracked scratch file under an active root fails the check locally.

---

### Shared context for T8–T11: provider test support

These four tasks move the Node provider runners into the Rust tests of the crates that own the code.
The spec section is "Moves To The Owning Crate". Three findings change the spec's literal text:

1. The TLS terminator is not "only" called by `celld_generated_proof.rs`. `scripts/run_geo_kv_integration.mjs:19`
   imports its `start`, and `scripts/run_celld_store_fleet_proof.test.mjs:12,285-295` tests its `parseArgs`.
   So the Rust proxy goes in a support file that T11 can also include. It does not live inline in the proof.
2. The geo runner imports `fixtureClient` (`native_aws_test_admin.mjs`) and `publishedEndpoint`
   (`run_native_aws_integration.mjs`) at `run_geo_kv_integration.mjs:19-21`. CI runs that runner's test until T11.
   Each `.mjs` is therefore deleted by the task that removes its last importer:

   | File | Deleted in |
   | --- | --- |
   | `run_native_celld_integration.mjs`, `.test.mjs` | T8 |
   | `run_celld_store_fleet_proof.mjs`, `.test.mjs` | T9 |
   | `celld_store_tls_terminator.mjs` | T11 |
   | `native_aws_test_admin.mjs`, `.test.mjs` | T11 |
   | `run_native_aws_integration.mjs`, `.test.mjs` | T11 |
   | `run_geo_kv_integration.mjs`, `.test.mjs` | T11 |

   T10 replaces every runner and doc caller of the two AWS scripts but deletes no `.mjs`. Their Node tests keep
   running in CI until T11 deletes the scripts and tests together.
3. The AWS runner's second suite is `crates/edgezero-store-aws/tests/dynamodb_records_local.rs`. Its only endpoint
   source is the runner. In T10 it starts DynamoDB Local itself.

#### Shared test support (decision)

All shared code lives in `crates/edgezero-cli/tests/support/`. The existing precedent is
`#[cfg(test)] #[path = "support/fallback_tcp.rs"] mod fallback_tcp;` at `crates/edgezero-cli/tests/demo_logging.rs:4-6`.
Each consumer includes the file by `#[path]` with `#[cfg(test)]`, so Clippy's in-test allowances apply.

| File | Created in | Included by |
| --- | --- | --- |
| `celld_tls_proxy.rs` | T8 | `celld_generated_proof.rs`, geo test (T11) |
| `owned_resources.rs` | T9 | `celld_fleet_proof.rs`, `native_aws_emulator_proof.rs`, `dynamodb_records_local.rs`, geo test |
| `local_aws.rs` | T10 | `native_aws_emulator_proof.rs`, `dynamodb_records_local.rs`, geo test |

Including the same files from three Cargo workspaces is why this beats the alternatives:

- **No shipped crate gains a dependency.** That meets the spec's rule.
- **Dev-only crate rejected.** A dev-only crate under `crates/edgezero-test-harness/` would be a non-member path
  dependency inside an excluded directory. It would also add entries to two more lockfiles.
- **`test-utils` feature rejected.** A `test-utils` feature on `edgezero-store-aws` would compile Docker and admin code
  into a production crate. It would also give `edgezero-cli` a new edge to that crate.

Rules for the shared files:

- **Lints.** Use only inner `#![allow(<lint>, reason = "…")]` attributes, never `#[expect]`. `examples/geo-kv-prototype`
  has no `[lints]` table, so a root-workspace `#[expect(clippy::<restriction>)]` would be unfulfilled there and fail
  `-D warnings`. Clippy's `allow_attributes` lint ignores inner attributes. Precedent:
  `crates/edgezero-adapter-spin/tests/support/request.rs:1-4`, which uses `#![allow(dead_code, reason = …)]`.
- **Dead code.** All three files start with
  `#![allow(dead_code, reason = "each proof uses the part it needs")]`. On macOS the Linux-only celld proofs do not
  compile, so `certificate` and `pem_identity` have no caller in `celld_generated_proof.rs` there.
- **TLS fixtures.** The `celld_tls_proxy.rs` tests embed the committed fixtures with
  `include_bytes!("../../../edgezero-store-celld/src/fixtures/<name>.der")`. The path is relative to the support file,
  so every includer resolves the same files, and no includer's ordinary `cargo test` needs `openssl`.
- **Sibling references.** `local_aws.rs` refers to `super::owned_resources::OwnedResources`, so every includer names the
  modules exactly `owned_resources` and `local_aws`.
- **Colocated tests.** Each shared file carries its own `#[cfg(test)] mod tests` and runs in every includer.
  The tests are cheap: loopback sockets, `sh` and `sleep`.
- **Std-only shared tests.** The `owned_resources.rs` and `local_aws.rs` tests must use only `std` and `serde_json`. `edgezero-store-aws` has no `tempfile`
  dev-dependency, so scratch directories are
  `env::temp_dir().join(format!("<name>-{}-{nanos}", process::id()))`, removed at the end of each test.

#### Interrupt cleanup (decision)

The Node runners spawned children in their own process groups (`detached: true`). That is why they trapped
SIGINT and SIGTERM to clean up. In the Rust proofs, processes in the test's own process group receive a terminal
interrupt directly, and `Drop` guards run on unwind. Three things still need an owner:

- Docker containers and networks, which belong to the daemon.
- Process groups the proof creates on purpose.
- The work tree.

`OwnedResources` (T9) records each of these in a manifest before creating it. It starts one detached reaper:
`sh -c …` in its own process group. The reaper waits for the test process to exit, then releases whatever the
manifest still lists. A normal or unwinding `Drop` releases everything, deletes the manifest and stops the reaper.
This covers SIGINT, SIGTERM and SIGKILL, which is more than the runners covered. It replaces their signal plumbing.
The runner signal tests map to the `OwnedResources` tests in T9.

---

### Task T8: celld TLS proxy and official-release checks in the Rust proofs

**Files:**
- Create: `crates/edgezero-cli/tests/support/celld_tls_proxy.rs` (TLS proxy, the proofs' OpenSSL certificate helper, PEM loading, rustls client config; colocated tests on the committed DER fixtures)
- Modify: `crates/edgezero-cli/Cargo.toml` (`[dev-dependencies]` add `rustls = { workspace = true }`, `tokio = { workspace = true }`, `tokio-rustls = { workspace = true }`)
- Modify: `Cargo.lock` (new edges in the `edgezero-cli` entry only; all three packages are already locked)
- Modify: `crates/edgezero-cli/tests/celld_generated_proof.rs`. Changes:
  - include the proxy module;
  - `StoreService` uses `TlsProxy`;
  - add the official-release checks, the digest check, the serialization lock and the fixture environment;
  - update the module doc (lines 1-7), the stale "Inherit the runner's process group…" comment (line 787) and the `#[ignore]` reasons (lines 844, 905).
- Modify: `crates/edgezero-store-celld/tests/stock_records_interop.rs`. Changes:
  - `verify_official_binary` (lines 67-85) adds the `--help` check;
  - `LocalService` keeps `binary: PathBuf`;
  - re-verify at the end of the test.
- Modify: `.github/workflows/test.yml`. Changes:
  - TLS step (lines 395-399) calls cargo;
  - drop `scripts/run_native_celld_integration.test.mjs` from the "Native provider integration runner tests" step (line 375).
- Modify: `crates/edgezero-test-harness/src/tooling/workflows.rs` (the new test below; append to `RETIRED_SCRIPTS`)
- Modify: `docs/guide/native-celld-stores.md` (lines 259-265)
- Delete: `scripts/run_native_celld_integration.mjs`, `scripts/run_native_celld_integration.test.mjs`
- Test: `celld_tls_proxy.rs` `mod tests`; `celld_generated_proof.rs` `mod tests`; `tooling::workflows`

**Interfaces:**
- Consumes: workspace pins `rustls =0.23.46` (`Cargo.toml:107`), `tokio` (`:131`), `tokio-rustls =0.26.4` (`:132`);
  `rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, pem::PemObject}` (pki-types 1.15.1 in `Cargo.lock`);
  the committed fixtures `crates/edgezero-store-celld/src/fixtures/{tls-ca,tls-valid,tls-key}.der` (leaf SAN `127.0.0.1`,
  signed by `tls-ca.der`, P-256 PKCS#8 key; see the README there); `scripts/run_test_nonzero.sh` (unchanged);
  from T1, `workflow`, `steps`, `run_text` and `RETIRED_SCRIPTS`.
- Produces (in `crates/edgezero-cli/tests/support/celld_tls_proxy.rs`, used again by T11):
  ```rust
  pub fn certificate(dir: &Path, common_name: &str) -> (PathBuf, PathBuf); // proofs only: (dir/cert.pem, dir/key.pem) via openssl
  pub fn pem_identity(cert: &Path, key: &Path) -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>);
  pub fn client_config(root: CertificateDer<'static>) -> Arc<rustls::ClientConfig>; // trusts only `root`
  pub struct TlsProxy { address: SocketAddr, runtime: Option<tokio::runtime::Runtime> }
  impl TlsProxy {
      pub fn start(chain: Vec<CertificateDer<'static>>, key: PrivateKeyDer<'static>, target: SocketAddr) -> Self; // bound before it returns
      pub fn address(&self) -> SocketAddr;
  }
  impl Drop for TlsProxy { /* self.runtime.take() then .shutdown_timeout(Duration::from_secs(1)) */ }
  ```
  `Drop` waits for the listener and every relay to close before returning. It does not use `shutdown_background`,
  which returns before the listener closes, so the `ConnectionRefused` assertion below would race.

  Both `ServerConfig` and `ClientConfig` use
  `builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider())).with_safe_default_protocol_versions()`,
  never the default builder. The geo lockfile also contains `ring`, and the default builder panics when both
  provider features are unified. `client_config` builds a `RootCertStore` that holds only `root`, then calls
  `with_no_client_auth()`.
- Produces (private to `celld_generated_proof.rs`):
  ```rust
  const PINNED_CELLD: &str = "celld 0.6.3";
  const FIXTURE_ENVIRONMENT: [&str; 12] = ["PATH", "HOME", "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "RUSTC",
      "RUSTDOC", "RUSTFLAGS", "CARGO_BUILD_JOBS", "CARGO_TARGET_DIR", "EDGEZERO_GENERATED_TEST_TARGET_DIR", "TMPDIR"];
  fn selected_celld(value: Option<OsString>) -> Result<PathBuf, String>;
  fn release_output(binary: &Path) -> Result<(String, String), String>;    // (--version stdout, --help stdout)
  fn check_release(version: &str, help: &str) -> Result<(), String>;
  fn sha256_file(path: &Path) -> String;                                     // lowercase hex
  fn unchanged(path: &Path, expected: &str) -> Result<(), String>;
  fn fixture_environment(source: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)>;
  #[cfg(target_os = "linux")] fn official_celld() -> (PathBuf, String);     // panics with the Err text
  #[cfg(target_os = "linux")] static OFFICIAL_CELLD: Mutex<()>;
  ```

- [ ] **Step 1: Write the failing tests**

  In `celld_tls_proxy.rs`, test module. The tests need no `openssl` and no scratch directory:
  ```rust
  const CA: &[u8] = include_bytes!("../../../edgezero-store-celld/src/fixtures/tls-ca.der");
  const LEAF: &[u8] = include_bytes!("../../../edgezero-store-celld/src/fixtures/tls-valid.der");
  const KEY: &[u8] = include_bytes!("../../../edgezero-store-celld/src/fixtures/tls-key.der");
  fn fixture_proxy(target: SocketAddr) -> TlsProxy // TlsProxy::start(vec![LEAF.to_vec().into()], PrivatePkcs8KeyDer::from(KEY.to_vec()).into(), target)
  ```
  Add a test-local `exchange(address, request) -> Vec<u8>`. It uses a rustls `StreamOwned` client with
  `client_config(CA.to_vec().into())` and `ServerName` `127.0.0.1` (the fixture leaf's SAN). It writes `request` and
  collects bytes until EOF, `close_notify` or any I/O error, such as `UnexpectedEof` or a connection reset. It then
  returns whatever it received; an error never panics the helper.
  ```rust
  #[test]
  fn tls_proxy_listens_on_loopback_and_relays_one_exchange() {
      // target: std TcpListener on 127.0.0.1:0; each accept increments `accepted`, reads once, writes b"reply:" + bytes, closes
      let proxy = fixture_proxy(target);
      assert_eq!(proxy.address().ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
      assert_eq!(exchange(proxy.address(), b"ping"), b"reply:ping");
      assert_eq!(accepted.load(Ordering::SeqCst), 1);
  }
  #[test]
  fn tls_proxy_closes_the_client_and_never_retries_a_closed_upstream() {
      // target: each accept increments `accepted` and drops the stream unread
      assert_eq!(exchange(proxy.address(), b"ping"), b"");
      thread::sleep(Duration::from_millis(200));
      assert_eq!(accepted.load(Ordering::SeqCst), 1, "one upstream connection per client, no retry");
      let address = proxy.address();
      drop(proxy);
      assert_eq!(TcpStream::connect(address).unwrap_err().kind(), ErrorKind::ConnectionRefused);
  }
  ```
  In `celld_generated_proof.rs` `mod tests`. These are not ignored and are `cfg(unix)` like the module:
  ```rust
  #[test]
  fn official_celld_must_be_explicit_and_absolute() {
      let message = "CELLD_BIN must explicitly select an absolute official celld executable; no passing skip";
      assert_eq!(selected_celld(None), Err(message.to_owned()));
      assert_eq!(selected_celld(Some("fixture-celld".into())), Err(message.to_owned()));
      assert_eq!(selected_celld(Some("/fixture/celld".into())), Ok(PathBuf::from("/fixture/celld")));
  }
  #[test]
  fn unexecutable_celld_fails_before_any_proof_step() {
      // NamedTempFile with mode 0o644
      assert!(release_output(file.path()).is_err());
  }
  #[test]
  fn official_celld_release_checks_reject_other_and_modified_builds() {
      assert_eq!(check_release("celld 0.6.3\n", "celld — self-hosted, distributed Durable Objects\n"), Ok(()));
      assert_eq!(check_release("celld 0.6.2\n", ""),
          Err("selected celld reports \"celld 0.6.2\", not the pinned \"celld 0.6.3\"".to_owned()));
      assert_eq!(check_release("celld 0.6.3", "--store-api-config PATH"),
          Err("selected celld is a modified build; this proof requires the official release".to_owned()));
  }
  #[test]
  fn changed_celld_executable_invalidates_the_proof() {
      // NamedTempFile containing b"a"
      let digest = sha256_file(file.path());
      assert_eq!(digest.len(), 64);
      assert_eq!(unchanged(file.path(), &digest), Ok(()));
      // overwrite with b"b"
      assert_eq!(unchanged(file.path(), &digest), Err("celld executable changed during proof".to_owned()));
  }
  #[test]
  fn fixture_environment_excludes_credentials_proxies_and_trust_inputs() {
      let source = [("PATH", "path"), ("HOME", "home"), ("CARGO_HOME", "cargo"), ("RUSTUP_TOOLCHAIN", "1.95.0"),
          ("CELLD_BIN", "ignored"), ("TMPDIR", "/fixture/tmp"), ("RUST_TEST_THREADS", "8"),
          ("AWS_ACCESS_KEY_ID", "secret"), ("CELLD_APP_TOKEN", "secret"), ("ALL_PROXY", "proxy"), ("SSL_CERT_FILE", "ca")]
          .map(|(name, value)| (OsString::from(name), OsString::from(value)));
      let mut kept = fixture_environment(source);
      kept.sort();
      assert_eq!(kept, [("CARGO_HOME", "cargo"), ("HOME", "home"), ("PATH", "path"), ("RUSTUP_TOOLCHAIN", "1.95.0"),
          ("TMPDIR", "/fixture/tmp")].map(|(name, value)| (OsString::from(name), OsString::from(value))));
  }
  ```
  In `H/src/tooling/workflows.rs`:
  - Add `official_celld_tls_step_runs_both_proofs_through_the_nonzero_guard`, on
    `let step = steps(&workflow(".github/workflows/test.yml"), "host-tests").iter().find(|step| step["name"] == "Generated native celld KV on the official release (TLS)").unwrap();`
    and `let run = run_text(step);`:
    ```rust
    assert_eq!(step["timeout-minutes"], 20);
    assert_eq!(step["env"]["EDGEZERO_CELLD_STORE_SERVICE"], "${{ github.workspace }}/services/celld-store");
    assert!(run.contains("sentinels=$'generated_native_consumer_uses_stock_celld_store_service\\ngenerated_native_consumer_uses_stock_celld_store_records'"));
    assert!(run.contains("scripts/run_test_nonzero.sh --ignored \"$sentinels\" cargo test --offline --locked -p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum --test celld_generated_proof generated_native_consumer_uses_stock_celld_store_"));
    assert!(run.contains("scripts/run_test_nonzero.sh --ignored stock_celld_public_contract_races_and_lost_acknowledgement cargo test --offline --locked -p edgezero-store-celld --no-default-features --features records --test stock_records_interop"));
    assert!(!run.contains("records-v2") && !run.contains("node"));
    // the step comes after "Verify the pinned official celld release", which exports CELLD_BIN
    ```
  - Append `scripts/run_native_celld_integration.mjs` and `scripts/run_native_celld_integration.test.mjs` to
    `RETIRED_SCRIPTS`.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked -p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum --test celld_generated_proof`
  Expected: compile errors, either `file not found for module celld_tls_proxy` or unresolved `check_release` / `selected_celld`.
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml tooling::workflows`
  Expected: `official_celld_tls_step_runs_both_proofs_through_the_nonzero_guard` panics, because the step still runs
  `node scripts/run_native_celld_integration.mjs`, and `retired_scripts_have_no_live_callers` fails until Step 5 deletes the scripts.

- [ ] **Step 3: Implement the proxy and checks**

  `TlsProxy::start` in `celld_tls_proxy.rs`:
  - **Runtime and config.** It owns a Tokio multi-thread runtime with one worker. It builds
    `ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))`, never the
    process default, from the given chain and key. `pem_identity` loads a PEM chain with
    `CertificateDer::pem_file_iter` and the key with `PrivateKeyDer::from_pem_file`; only the proofs call it.
  - **Listen and connect.** It binds `127.0.0.1:0` synchronously, which replaces the `"listening on "` log handshake.
    Per accepted client it completes the TLS handshake, then makes one `TcpStream::connect(target)`. A failed connect
    drops the client. It never reconnects, retries or replays.
  - **Relay and close.** Relay both directions until the first one ends. EOF on one side shuts down the other
    writer, which sends `close_notify` toward the client. Any error drops both sockets. This matches the Node
    handlers that destroy both sockets on `close`/`error` (`celld_store_tls_terminator.mjs:34-46`).

  `certificate` runs exactly the `openssl req` arguments at `celld_generated_proof.rs:707-729`, with
  `/CN=<common_name>`. It panics `"explicit OpenSSL prerequisite"` when `openssl` is missing.

  `celld_generated_proof.rs`:
  - **Include.** Add `#[cfg(all(test, unix))] #[path = "support/celld_tls_proxy.rs"] mod celld_tls_proxy;`.
  - **`StoreService`.** `prepare` calls `certificate(root, "celld-proof")`. `start(root, service, binary)` takes the
    binary from `official_celld()` and no longer reads `CELLD_BIN`. It replaces the `node` child (lines 800-823) with
    `_terminator: TlsProxy`, started as `let (chain, key) = pem_identity(&cert, &key); TlsProxy::start(chain, key, target)`.
    The app keeps trusting the PEM certificate through `SSL_CERT_FILE`.
  - **`official_celld()`.** Calls `selected_celld(env::var_os("CELLD_BIN"))`, asserts `is_file()`, then
    `release_output` → `check_release`. Returns `(binary, sha256_file(&binary))`.
  - **Both Linux proofs.** Each begins with
    `let _serial = OFFICIAL_CELLD.lock().unwrap_or_else(PoisonError::into_inner);` and
    `let (binary, digest) = official_celld();`. Each ends with `assert_eq!(unchanged(&binary, &digest), Ok(()));`.
  - **Env allowlist.** `generate()` and `build()` call `.env_clear().envs(fixture_environment(env::vars_os()))` before
    their own `.env(..)`.
  - **Docs and comments.** Module doc lines 4-7 and both ignore reasons now read: "requires Linux, OpenSSL, an official
    celld 0.6.3 `CELLD_BIN` and `EDGEZERO_CELLD_STORE_SERVICE`; run through `scripts/run_test_nonzero.sh` as
    `docs/guide/native-celld-stores.md` shows". The line 787 comment becomes "Inherit the test's process group so a
    terminal interrupt reaches celld too."

  `stock_records_interop.rs`:
  - **`verify_official_binary`.** Also runs `--help` and asserts that it does not contain `--store-api-config`, with
    message `"selected celld is a modified build; this proof requires the official release"`.
  - **End-of-test check.** `LocalService` gains `binary: PathBuf`. The test binds `let (endpoint, service) = …` and ends
    with `if let Some(service) = &service { verify_official_binary(&service.binary); }`, which re-checks the pinned digest.

  `.github/workflows/test.yml` TLS step:
  ```yaml
  - name: Generated native celld KV on the official release (TLS)
    if: matrix.suite == 'cli'
    timeout-minutes: 20
    env:
      EDGEZERO_GENERATED_TEST_TARGET_DIR: ${{ github.workspace }}/target
      EDGEZERO_CELLD_STORE_SERVICE: ${{ github.workspace }}/services/celld-store
    run: |
      sentinels=$'generated_native_consumer_uses_stock_celld_store_service\ngenerated_native_consumer_uses_stock_celld_store_records'
      scripts/run_test_nonzero.sh --ignored "$sentinels" cargo test --offline --locked -p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum --test celld_generated_proof generated_native_consumer_uses_stock_celld_store_
      scripts/run_test_nonzero.sh --ignored stock_celld_public_contract_races_and_lost_acknowledgement cargo test --offline --locked -p edgezero-store-celld --no-default-features --features records --test stock_records_interop
  ```
  The 20 minutes equal the runner's two 600 s command deadlines (`run_native_celld_integration.mjs:119,124`).

  `docs/guide/native-celld-stores.md:259-265`: drop "Node.js". The command becomes:
  - exports of `CELLD_BIN`, `EDGEZERO_CELLD_STORE_SERVICE="$PWD/services/celld-store"` and
    `EDGEZERO_GENERATED_TEST_TARGET_DIR`;
  - the same two `scripts/run_test_nonzero.sh` lines as the step.

- [ ] **Step 4: Record the lock edges, then run tests to verify they pass**
  Run: `cargo metadata --offline --format-version 1 > /dev/null`. Leave out `--locked`, so the new dev edges are
  written. Then run `git diff Cargo.lock`.
  Expected: only `"rustls"`, `"tokio"` and `"tokio-rustls"` are added to the `edgezero-cli` entry's `dependencies`.
  No package is added or changes version.
  Run: `cargo test --offline --locked -p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum --test celld_generated_proof`
  Expected: `test result: ok. 7 passed; 0 failed; 1 ignored` on macOS. On Linux it is `7 passed; 0 failed; 3 ignored`.
  Run: `cargo test --offline --locked -p edgezero-store-celld --no-default-features --features records --test stock_records_interop`
  Expected: `0 passed; 0 failed; 1 ignored`.
  Run: `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `cargo fmt --all -- --check`
  Expected: clean.
  Run: the harness gates (Global Constraints).
  Expected: green.

- [ ] **Step 5: Confirm the old script rejects every recorded mutation, then delete it and its callers**
  Run: `node --test scripts/run_native_celld_integration.test.mjs`
  Expected: `tests 9`, `pass 9`. Cases 2-5 and 7 reject the fixtures that the new Rust tests use:
  - missing `CELLD_BIN`;
  - non-executable binary;
  - `celld 0.6.2`;
  - `--store-api-config`;
  - digest a→b.

  Run:
  `node --input-type=module -e 'import { runIntegration } from "./scripts/run_native_celld_integration.mjs"; await runIntegration({ env: { CELLD_BIN: "fixture-celld" }, log() {} })'; echo "exit=$?"`
  Expected: the error `CELLD_BIN must explicitly select …` and `exit=1`. This is the relative-path fixture.

  Then delete both files and remove `scripts/run_native_celld_integration.test.mjs` from `test.yml:375`.
  `scripts/celld_store_tls_terminator.mjs` stays until T11.

- [ ] **Step 6: Commit**
  `git add crates/edgezero-cli crates/edgezero-store-celld/tests/stock_records_interop.rs Cargo.lock .github/workflows/test.yml crates/edgezero-test-harness/src/tooling docs/guide/native-celld-stores.md scripts/run_native_celld_integration.mjs scripts/run_native_celld_integration.test.mjs`
  `git commit -m "Move the celld TLS terminator and release checks into the Rust proofs"`

**Old case → Rust (Node 9 cases, plus 1 terminator case in the fleet test file)**

| Old case | Rust |
| --- | --- |
| fixture environment excludes credentials, proxies, trust inputs | `fixture_environment_excludes_credentials_proxies_and_trust_inputs`. The Node injection of `CELLD_BIN`, `EDGEZERO_CELLD_STORE_SERVICE` and `RUST_TEST_THREADS=1` into the child no longer applies: the test process reads the first two itself, and `OFFICIAL_CELLD` replaces the third. celld and the app already start from `env_clear` (`celld_generated_proof.rs:272,789`). |
| missing binary is a failed prerequisite | `official_celld_must_be_explicit_and_absolute` |
| unavailable executable stops before any command | `unexecutable_celld_fails_before_any_proof_step` |
| a different release is not the pinned proof | `official_celld_release_checks_reject_other_and_modified_builds` |
| a modified celld cannot masquerade | same test; `stock_records_interop` also gets the help check, beyond its pinned digest |
| checks precede the exact nonzero proof (sentinels, filter, `records` not `records-v2`, `--offline`, service path, scrubbed env) | the checks run at the start of each Linux proof. `official_celld_tls_step_runs_both_proofs_through_the_nonzero_guard` asserts the sentinels, filter, features and service path. |
| changing the tested executable invalidates acceptance | `changed_celld_executable_invalidates_the_proof`, plus the end-of-proof `unchanged` and `verify_official_binary` |
| command failure is observable | no runner wrapper is left. The CI step fails with `run_test_nonzero.sh`'s status; T1 ports that script's own tests. |
| command timeout terminates and reaps its owned descendant | CI `timeout-minutes: 20`. Inner deadlines are `wait_for_line` (2 min) and the app's `WAIT`. celld and the apps are direct children in the test's process group, and `StoreProcess`/`App` `Drop` sends TERM, waits 15 s, then KILL on unwind. Locally there is no outer deadline. |
| TLS terminator requires explicit cert, key and target (`run_celld_store_fleet_proof.test.mjs:285`) | no longer applies: `TlsProxy::start(chain, key, target)` takes all three as required parameters, and the listen address is fixed at `127.0.0.1:0` |

**Platform and prerequisites.**
- **Linux-only proofs.** The two official proofs stay `#[cfg(target_os = "linux")]`. The app trusts the fixture CA
  through `SSL_CERT_FILE`, and `rustls-platform-verifier` (in `Cargo.lock`) honors that only on Linux. On other hosts
  the proofs do not exist. Both CI and the guide run them through `run_test_nonzero.sh`, which fails with
  `required sentinel test not listed`.
- **Missing prerequisites.** A missing `CELLD_BIN`, service directory or OpenSSL (the Linux proofs' `certificate`), or a
  wrong or modified release, panics.
- **Proxy tests.** These run on every Unix host on the committed DER fixtures. They need no `openssl`, so
  `cargo test --workspace --all-targets` and `cargo test -p edgezero-cli` gain no new tool requirement.

**Open point:** `fixture_environment` also changes `generated_celld_default_off_kv_restart`'s `edgezero new` and
`edgezero build`, which now get the allowlist rather than the full environment. On a developer machine that depends on
unlisted variables (for example asdf `ASDF_*`, `SDKROOT` or `RUSTC_WRAPPER`), the generated build could fail. If that
shows up, apply the allowlist only in the two Linux proofs.

---

### Task T9: celld fleet proof as an ignored Rust test

**Files:**
- Create: `crates/edgezero-cli/tests/support/owned_resources.rs` (manifest-backed ownership, `Drop` release, detached reaper, bounded `docker`; colocated tests)
- Create: `crates/edgezero-store-celld/tests/celld_fleet_proof.rs`
- Modify: `.github/workflows/test.yml`. Changes:
  - add one line to "Native celld independent provider and startup contracts (loopback only)" (lines 298-307);
  - drop `scripts/run_celld_store_fleet_proof.test.mjs` from line 375.
- Modify: `crates/edgezero-test-harness/src/tooling/workflows.rs` (append to `RETIRED_SCRIPTS`; new assertion)
- Modify: `docs/guide/native-celld-stores.md:266-270`; `services/celld-store/README.md:103`
- Delete: `scripts/run_celld_store_fleet_proof.mjs`, `scripts/run_celld_store_fleet_proof.test.mjs`
- Test: `owned_resources.rs` `mod tests`; `celld_fleet_proof.rs` `mod tests`

No manifest changes. The `records` feature enables the optional `tokio`, `reqwest`, `sha2`, `base64` and `getrandom`
dependencies (`crates/edgezero-store-celld/Cargo.toml:15-27`). `serde_json` and `tempfile` are already dev-dependencies.

**Interfaces:**
- Consumes: `services/celld-store/src/index.js` (`LIMITS` at lines 29-45, `applyWindowMs` at line 38; mutation ID
  regex `^[A-Za-z0-9_-]{22}$` at line 497); from T1, `workflow`, `steps`, `run_text` and `RETIRED_SCRIPTS`.
- Produces (`owned_resources.rs`, used by T10 and T11):
  ```rust
  pub enum Owned { ProcessGroup(u32), Container(String), Network(String) }
  pub struct OwnedResources { /* docker program, work, manifest, records, reaper: Child */ }
  impl OwnedResources {
      pub fn new(prefix: &str) -> Self;                       // docker = "docker"
      pub fn with_docker(prefix: &str, docker: &Path) -> Self;
      pub fn work(&self) -> &Path;                             // temp_dir()/<prefix>-<pid>-<nanos>, created
      pub fn manifest(&self) -> &Path;
      pub fn own(&mut self, resource: Owned);                  // appended to the manifest before returning
      pub fn release(&mut self, resource: &Owned);             // release it now and rewrite the manifest without it
      pub fn docker(&self, args: &[&str], timeout: Duration) -> Result<String, String>;
  }
  impl Drop for OwnedResources { /* KILL groups, rm -f containers, network rm, remove work + manifest, stop reaper; never panics */ }
  pub fn reaper(owner: u32, manifest: &Path, work: &Path, docker: &Path) -> Child;
  ```
  A caller records a container or network name before the `docker` command that creates it.

  Short commands get their own process group: `celld deploy` and `diagnose`, the `curl` polls, `docker`, and
  tool runs. Each group is owned right after spawn. When the command exits, or misses its deadline, the caller calls
  `release(&Owned::ProcessGroup(pgid))`. That sends `kill -KILL -- -<pgid>` to any process left in the group, as the
  Node `killGroup` on `close` did, and drops the group from the manifest. Only long-lived groups stay in the manifest:
  the celld nodes and the managed hosts. So neither `Drop` nor the reaper signals a process-group ID that the OS may
  have reused.

  `docker` returns trimmed stdout. For `logs` it returns stdout followed by stderr. It kills the command at `timeout`.
  An `Err` names the arguments and status, and carries stderr. A missing program is an `Err`.

  The reaper runs `sh -c '<script>' sh <owner> <manifest> <work> <docker>` in its own process group with null stdio.
  It polls `kill -0 <owner>` every second. It reads the manifest in three passes: process groups (`kill -KILL -- -<pgid>`),
  then containers (`rm -f`), then networks (`network rm`). Then it runs `rm -rf <work> <manifest>`.
- Produces (private to `celld_fleet_proof.rs`):
  ```rust
  fn service_root() -> PathBuf;   // Path::new(env!("CARGO_MANIFEST_DIR")).join("../../services/celld-store")
  fn selected_celld(value: Option<OsString>) -> Result<PathBuf, String>;
  fn apply_window_ms(source: &str) -> Result<u64, String>;
  fn service_config() -> serde_json::Value;          // run_celld_store_fleet_proof.mjs:34-50
  struct FaultProxy { /* address, state: Arc<Mutex<FaultState>>, task, sockets */ }
  #[derive(Default)] struct FaultState {
      drop_next: Option<String>, dropped_after_reply: HashSet<String>, forwarded: HashMap<String, u32>,
      hold_delivery: HashMap<String, u32>, hold_until: HashMap<String, Instant>, release: Option<oneshot::Sender<()>>,
  }
  impl FaultProxy {
      async fn start(target: SocketAddr) -> Self;        // binds 127.0.0.1:0
      fn address(&self) -> SocketAddr;
      fn state(&self) -> MutexGuard<'_, FaultState>;
      fn release(&self) -> bool;                          // true if a held delivery was released
      async fn close(self);                               // listener and every live client/upstream socket
  }
  ```
  `FaultProxy` ports `faultProxy` (`run_celld_store_fleet_proof.mjs:117-211`) chunk for chunk:
  - **Marker counting.** Markers are matched on latin-1 text. Each match increments `forwarded`.
  - **Held delivery.** A match whose new count equals `hold_delivery` holds that chunk, and every later chunk on the
    connection, until `release()`.
  - **Delayed delivery.** `hold_until` delays writes until the latest matching deadline.
  - **Dropped reply.** `drop_next` forwards the chunk. On the target's first reply bytes it records
    `dropped_after_reply` and closes the client. A target that does not answer within 10 s closes the client.

- [ ] **Step 1: Write the failing tests**

  `owned_resources.rs` `mod tests` is std-only. It uses a fake docker, `#!/bin/sh` + `printf '%s\n' "$*" >> <log>`,
  with an optional `exit 5`. The script lives in an `env::temp_dir()` scratch directory.

  Each group's leader is spawned with `process_group(0)` as
  `sh -c 'trap "" TERM; sleep 60 & echo $!; wait'`. The test keeps the leader's `Child` and reads the grandchild PID
  from its stdout. The leader is the test's own child, so after SIGKILL it remains a zombie until waited, and
  `kill -0` still succeeds on it. The tests therefore `wait()` the leader `Child` and assert `signal() == Some(9)`
  through `ExitStatusExt`. For the TERM-ignoring grandchild, which is reparented to init and reaped there, they poll
  `kill -0 <grandchild>` for up to 5 s until it fails.
  ```rust
  #[test]
  fn dropping_owned_resources_releases_groups_containers_networks_and_work() {
      let mut owned = OwnedResources::with_docker("edgezero-owned-test", &fake);
      owned.own(Owned::ProcessGroup(leader.id())); owned.own(Owned::Network("net".into())); owned.own(Owned::Container("box".into()));
      let work = owned.work().to_owned();
      drop(owned);
      assert_eq!(leader.wait().unwrap().signal(), Some(9));
      assert!(gone_within(grandchild, Duration::from_secs(5)));
      assert_eq!(log_lines(), ["rm -f box", "network rm net"]);
      assert!(!work.exists());
  }
  #[test]
  fn reaper_releases_owned_resources_after_the_owner_dies_without_unwinding() {
      // owner = `sleep 0.3` child; manifest lists "group <leader pgid>", "network net", "container box"
      let mut reaper = reaper(owner.id(), &manifest, &work, &fake);
      owner.wait().unwrap();
      // wait up to 5 s for reaper exit
      assert_eq!(leader.wait().unwrap().signal(), Some(9));
      assert!(gone_within(grandchild, Duration::from_secs(5)));
      assert_eq!(log_lines(), ["rm -f box", "network rm net"]);
      assert!(!work.exists() && !manifest.exists());
  }
  #[test]
  fn released_groups_leave_the_manifest_before_drop() {
      let mut owned = OwnedResources::with_docker("edgezero-owned-test", &fake);
      owned.own(Owned::ProcessGroup(leader.id()));
      owned.release(&Owned::ProcessGroup(leader.id()));
      assert_eq!(leader.wait().unwrap().signal(), Some(9));
      assert!(!fs::read_to_string(owned.manifest()).unwrap().contains(&format!("group {}", leader.id())));
  }
  #[test]
  fn failed_cleanup_commands_do_not_panic() { /* fake exits 5; own Container("box"); drop(owned) returns */ }
  #[test]
  fn missing_docker_is_an_error_not_a_skip() {
      let owned = OwnedResources::with_docker("edgezero-owned-test", Path::new("/nonexistent/docker"));
      assert!(owned.docker(&["info"], Duration::from_secs(5)).is_err());
  }
  ```
  `celld_fleet_proof.rs` is `#![cfg(all(not(target_arch = "wasm32"), feature = "records", unix))]` and includes
  `#[cfg(test)] #[path = "../../edgezero-cli/tests/support/owned_resources.rs"] mod owned_resources;`.

  `exchange(port, payload) -> String` is a test-local helper. It writes the payload, reads until close or a 2 s
  timeout, and returns lossy UTF-8. Targets run on `127.0.0.1:0`.
  ```rust
  #[test]
  fn fleet_service_config_carries_the_trusted_network_policy() {
      let config = service_config();
      assert_eq!(config["name"], "edgezero-store");
      assert_eq!(config["no_bundle"], true);
      assert_eq!(config["migrations"], json!([{"tag": "v1", "new_sqlite_classes": ["EdgeZeroStore"]}]));
      let policy: Value = serde_json::from_str(config["vars"]["EDGEZERO_STORE_POLICY"].as_str().unwrap()).unwrap();
      assert_eq!(policy, json!({"version": 1, "stores": [{"alias": "state", "namespace": "fleet-proof-state"}],
          "access": {"mode": "trusted-network", "grants": [{"store": "state", "operations": ["read", "write", "delete", "list"]}]}}));
  }
  #[test]
  fn fleet_proof_requires_an_absolute_official_celld() {
      let message = "CELLD_BIN must select an absolute official celld executable; no passing skip";
      assert_eq!(selected_celld(None), Err(message.to_owned()));
      assert_eq!(selected_celld(Some("relative/celld".into())), Err(message.to_owned()));
  }
  #[test]
  fn apply_window_is_read_from_the_service_limits() {
      let limits = "const LIMITS = Object.freeze({\n  maxValueBytes: 1_048_576,\n  applyWindowMs: 2_500,\n});\n";
      assert_eq!(apply_window_ms(limits), Ok(2_500));
      assert!(apply_window_ms("const OTHER = { applyWindowMs: 10 };\n").unwrap_err().contains("const LIMITS = Object.freeze({ not found"));
      assert!(apply_window_ms("const LIMITS = Object.freeze({\n  maxValueBytes: 1,\n});\nconst X = { applyWindowMs: 10 };\n").unwrap_err().contains("LIMITS.applyWindowMs not found"));
      assert!(apply_window_ms("const LIMITS = Object.freeze({\n  applyWindowMs: 5 * 1000,\n});\n").unwrap_err().contains("is not a decimal literal: 5 * 1000"));
      assert!(apply_window_ms("const LIMITS = Object.freeze({\n  applyWindowMs: 1,\n  applyWindowMs: 2,\n});\n").unwrap_err().contains("defined more than once"));
      let source = fs::read_to_string(service_root().join("src/index.js")).unwrap();
      assert!(apply_window_ms(&source).is_ok_and(|window| window > 0));
  }
  #[tokio::test]
  async fn closing_the_fault_proxy_releases_live_client_and_upstream_sockets() {
      // target accepts and keeps its socket; client connects through the proxy; wait until the target accepted
      timeout(Duration::from_secs(1), proxy.close()).await.unwrap();
      // client read returns Ok(0) within 1 s; the target-side socket read returns Ok(0) within 1 s
  }
  #[tokio::test]
  async fn fault_proxy_forwards_a_marked_request_once_drops_its_reply_then_passes_traffic() {
      // target records each chunk and replies "reply:<chunk>" then closes
      proxy.state().forwarded.insert("marker".into(), 0);
      proxy.state().drop_next = Some("marker".into());
      assert_eq!(exchange(proxy.address(), "request-with-marker").await, "");
      assert_eq!(*seen.lock().unwrap(), ["request-with-marker"], "the target ran the request");
      assert_eq!(proxy.state().forwarded["marker"], 1);
      assert!(proxy.state().dropped_after_reply.contains("marker"), "the drop followed the target's answer");
      assert_eq!(exchange(proxy.address(), "plain").await, "reply:plain");
  }
  #[tokio::test]
  async fn fault_proxy_can_hold_delivery_before_the_target_runs_it() {
      let until = Instant::now() + Duration::from_millis(100);
      proxy.state().hold_until.insert("held-marker".into(), until);
      assert_eq!(exchange(proxy.address(), "held-marker").await, "reply:held-marker");
      assert!(Instant::now() >= until, "delivery was not released before the selected deadline");
  }
  #[tokio::test]
  async fn fault_proxy_waits_for_a_slow_target_answer_before_dropping_it() {
      // target sleeps 500 ms, records answered_at, then replies
      proxy.state().drop_next = Some("marker".into());
      assert_eq!(exchange(proxy.address(), "slow-marker").await, "");
      assert!(answered_at.lock().unwrap().is_some_and(|at| Instant::now() >= at), "the client lost its connection before the target answered");
      assert!(proxy.state().dropped_after_reply.contains("marker"));
  }
  #[tokio::test]
  async fn fault_proxy_holds_a_selected_delivery_until_released() {
      proxy.state().forwarded.insert("marker".into(), 0);
      proxy.state().drop_next = Some("marker".into());
      proxy.state().hold_delivery.insert("marker".into(), 2);
      assert_eq!(exchange(proxy.address(), "first-marker").await, "");
      assert!(proxy.state().dropped_after_reply.contains("marker"));
      assert!(proxy.state().release.is_none());
      let resent = tokio::spawn(exchange(proxy.address(), "second-marker"));
      // poll until proxy.state().release.is_some(), then sleep 100 ms
      assert_eq!(*seen.lock().unwrap(), ["first-marker"], "the held delivery has not reached the target");
      assert!(proxy.release());
      assert_eq!(resent.await.unwrap(), "reply:second-marker");
      assert_eq!(*seen.lock().unwrap(), ["first-marker", "second-marker"]);
      assert_eq!(proxy.state().forwarded["marker"], 2);
      assert_eq!(exchange(proxy.address(), "third-marker").await, "reply:third-marker", "only the selected delivery is held");
  }
  ```
  Ignored proof:
  `#[tokio::test(flavor = "multi_thread")] #[ignore = "requires an official celld 0.6.3 CELLD_BIN, Docker and curl; local fleet evidence only"] async fn stock_celld_fleet_neutralizes_lost_replies_and_survives_owner_loss()`.

  In `H/src/tooling/workflows.rs`:
  - append `scripts/run_celld_store_fleet_proof.mjs` and `scripts/run_celld_store_fleet_proof.test.mjs` to
    `RETIRED_SCRIPTS`;
  - add `celld_fleet_unit_contracts_run_in_the_workspace_host`. It finds the host-tests step named
    "Native celld independent provider and startup contracts (loopback only)" with `steps` and asserts that its
    `run_text` has a line equal to each of the two lines below (the `fleet_sentinels=` assignment and the cargo line).

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked -p edgezero-store-celld --no-default-features --features records --test celld_fleet_proof`
  Expected: `error: couldn't read …/owned_resources.rs` or unresolved `FaultProxy` / `apply_window_ms`.
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml tooling::workflows`
  Expected: `celld_fleet_unit_contracts_run_in_the_workspace_host` and `retired_scripts_have_no_live_callers` fail.

- [ ] **Step 3: Implement the support module and the proof**

  `apply_window_ms(source)`:
  - **Find the block.** Find the first `const LIMITS = Object.freeze({`. The block ends at the next line equal to `});`.
  - **Find the key.** Inside the block, exactly one trimmed line starts with `applyWindowMs:`. The value is the rest
    of that line, trimmed, with one trailing `,` removed.
  - **Parse the value.** The value must be ASCII digits and `_`. Remove the `_` and parse it as a `u64` greater than 0.
  - **Errors.** Every message is prefixed `services/celld-store/src/index.js: `:
    - `const LIMITS = Object.freeze({ not found`;
    - `LIMITS.applyWindowMs not found`;
    - `LIMITS.applyWindowMs defined more than once`;
    - `LIMITS.applyWindowMs is not a decimal literal: <value>`.
  - **At proof time.** The proof reads `service_root().join("src/index.js")` and
    `.unwrap_or_else(|error| panic!("{error}"))`, before any celld or Docker command runs.

  Port `runFleetProof` (`run_celld_store_fleet_proof.mjs:258-455`) statement by statement:
  - **Ownership.** `OwnedResources::new("edgezero-fleet-proof")` owns these:
    - the container `edgezero-fleet-proof-<pid>`, recorded before `docker run`;
    - the two celld node process groups, spawned with `process_group(0)` and owned until drop;
    - each command's process group, owned while it runs and released when it exits;
    - the work tree.
  - **Fault proxy.** `FaultProxy` replaces the Node proxy and dies with the test process.
  - **HTTP client.** Calls go through `reqwest::Client::builder().no_proxy().redirect(Policy::none())`.
  - **Mutation IDs.** 16 `getrandom` bytes, encoded `URL_SAFE_NO_PAD` (22 characters).
  - **Bucket creation.** It stays a `curl --aws-sigv4 aws:amz:us-east-1:s3` subprocess.
  - **Environment.** celld `diagnose`, `deploy` and the nodes use `env_clear()` with `PATH`, `HOME=<work>/home`,
    `AWS_ACCESS_KEY_ID=fleetproofaccess`, `AWS_SECRET_ACCESS_KEY=fleetproofsecret0123`, `AWS_REGION=us-east-1` and
    `NO_COLOR=1`. Each node adds `CELLD_NODE` and `CELLD_WATCH`.
  - **Deadlines.** Commands keep 600 s; readiness keeps 60 s; takeover keeps 90 s.
  - **Configuration.** `CELLD_PROOF_BUCKET_IMAGE` overrides `rustfs/rustfs:1.0.1`.
  - **Copy the service source.** The proof copies `services/celld-store/src` from `service_root()`.
  - **Fault-proxy wiring.** Node B's advertised address is `FaultProxy::start(<bInternal>)`'s address. This removes
    the Node `freePort` race for that port.

  Every Node `throw new Error(..)` becomes a `panic!`/`assert!` with identical text, as in the table below.

  CI, workspace celld step (lines 298-307), appended:
  ```sh
  fleet_sentinels=$'fault_proxy_holds_a_selected_delivery_until_released\napply_window_is_read_from_the_service_limits\ndropping_owned_resources_releases_groups_containers_networks_and_work'
  scripts/run_test_nonzero.sh "$fleet_sentinels" cargo test --offline --locked -p edgezero-store-celld --no-default-features --features records --test celld_fleet_proof
  ```

  Docs:
  - **`native-celld-stores.md:270`.** The command becomes
    `CELLD_BIN=/absolute/path/to/official/celld RUST_TEST_NOCAPTURE=1 scripts/run_test_nonzero.sh --ignored stock_celld_fleet_neutralizes_lost_replies_and_survives_owner_loss cargo test --offline --locked -p edgezero-store-celld --no-default-features --features records --test celld_fleet_proof`.
    `run_test_nonzero.sh` makes a missing `--features records` fail with zero tests. `RUST_TEST_NOCAPTURE=1` shows
    the log lines; a scratch check confirmed that `run_test_nonzero.sh` still exits 0 with it set.
  - **`services/celld-store/README.md:103`.** It becomes: "Real-service proofs are ignored Rust tests in
    `crates/edgezero-cli/tests/celld_generated_proof.rs`, `crates/edgezero-store-celld/tests/stock_records_interop.rs`
    and `crates/edgezero-store-celld/tests/celld_fleet_proof.rs`. See the guide for the exact commands."

- [ ] **Step 4: Run tests to verify they pass**
  Run: the Step 2 command.
  Expected: `test result: ok. 13 passed; 0 failed; 1 ignored`. That is 8 fleet tests and 5 `owned_resources` tests.
  Run: the workspace Clippy and fmt gates, plus the harness gates.
  Expected: clean.

- [ ] **Step 5: Confirm the old script rejects every recorded mutation, then delete it and its callers**
  Run: `TMPDIR=<scratch> node --test scripts/run_celld_store_fleet_proof.test.mjs`
  Expected: `tests 12`, `pass 12`. These cases record:
  - the rejections the Rust fixtures reuse: missing binary, the proxy drop/hold cases, and the failure-phase cleanup;
  - the terminator argument case that T8 mapped.

  Run:
  `node --input-type=module -e 'import { runFleetProof } from "./scripts/run_celld_store_fleet_proof.mjs"; await runFleetProof({ env: { CELLD_BIN: "relative/celld" }, log() {} })'; echo "exit=$?"`
  Expected: `exit=1`.

  The `apply_window_ms` fixtures have no old equivalent. Node imported the module, and a missing key only surfaced
  as a later held-delivery failure.

  Delete both files, remove the `test.yml:375` entry, and rerun the harness tests.

- [ ] **Step 6: Commit**
  `git add crates/edgezero-cli/tests/support/owned_resources.rs crates/edgezero-store-celld/tests/celld_fleet_proof.rs .github/workflows/test.yml crates/edgezero-test-harness/src/tooling docs/guide/native-celld-stores.md services/celld-store/README.md scripts/run_celld_store_fleet_proof.mjs scripts/run_celld_store_fleet_proof.test.mjs`
  `git commit -m "Move the celld fleet proof into an ignored Rust test"`

**Old case → Rust (Node 12 cases)**

| Old case | Rust |
| --- | --- |
| deployed configuration carries a policy the service accepts | `fleet_service_config_carries_the_trusted_network_policy`. Rust cannot call `parsePolicy`. The service's acceptance is shown live by `celld deploy` and the first 204 write in the proof. |
| missing official binary fails before any command | `fleet_proof_requires_an_absolute_official_celld` |
| cleans owned resources after deploy SIGINT | `dropping_owned_resources_…` (group with a TERM-ignoring descendant) and `reaper_releases_…` |
| cleans after active SIGTERM, including the proxy port | `reaper_releases_…`. The proxy is in-process and its port closes with the test process. |
| cleans after a second signal during cleanup | the reaper runs in its own process group, which a terminal signal to the test cannot reach, and finishes the manifest |
| cleans after failure (deploy exit 7, `docker rm` exit 5) | `failed_cleanup_commands_do_not_panic` + `dropping_owned_resources_…`; the proof's panic is the failure. The deploy command's group is released on exit, as Node's `killGroup` on `close` did: `released_groups_leave_the_manifest_before_drop`. |
| closing the proxy releases live sockets | `closing_the_fault_proxy_releases_live_client_and_upstream_sockets` |
| forwards a marked request once, drops reply, passes traffic | `fault_proxy_forwards_a_marked_request_once_drops_its_reply_then_passes_traffic` |
| can hold delivery before the target runs it | `fault_proxy_can_hold_delivery_before_the_target_runs_it` |
| waits for a slow target's answer | `fault_proxy_waits_for_a_slow_target_answer_before_dropping_it` |
| holds a selected delivery until released | `fault_proxy_holds_a_selected_delivery_until_released` |
| TLS terminator argument parsing | mapped in T8 |

**Proof checks kept verbatim (message → condition)**
- `expected official celld 0.6.3, got <v>` → `--version` mismatch.
- `CELLD_BIN is a modified celld; this proof requires an official release` → `--help` contains `--store-api-config`.
- `timeout waiting for <label>`:
  - bucket creation, node A or node B (60 s);
  - `the resend of the lost call` (60 s);
  - `takeover by node A` (90 s).
- Lost-reply resend:
  - `activation through B failed`;
  - `forwarded write failed`;
  - `forwarded read failed`;
  - `stock celld did not resend the lost call; the fault was not exercised`;
  - `node B did not answer the first delivery before the proxy dropped it`;
  - `node B did not run the first delivery`;
  - `interleaved write through B failed`;
  - `a resent mutation must return its first outcome, got <status>`;
  - `the resent mutation applied again over a later write`.
- Record operations:
  - `record preparation failed`;
  - `missing prepared instance`;
  - `record baseline failed`;
  - `record <mode> fault not neutralized: <n> deliveries, status <s>`;
  - `record <mode>: the target did not answer the first delivery before the proxy dropped it`;
  - `record <mode> did not apply exactly once`.
- Late delivery and rejection ledger:
  - `late delivery did not reach the object's deadline check: <json>`. The hold is `now + apply_window_ms + 1 s`.
  - `late mutation applied`;
  - `expected initial Add rejection`;
  - `record delete failed`;
  - `replayed rejection changed into a write`;
  - `replayed rejection created a row`;
  - `record recreation failed`;
  - `delete reused generation`.
- Takeover:
  - `write takeover-<i> failed`;
  - `acknowledged write takeover-<i> lost after takeover`;
  - `lost-reply value changed after takeover`;
  - `acknowledged record changed after takeover`;
  - `stale generation accepted after takeover`;
  - `remembered rejection lost after takeover`;
  - `post-takeover write failed`;
  - `allocator moved backward after takeover`.
- `tested executable changed` → the SHA-256 at the end differs from the start.
- Logged lines:
  - `celld version: …; executable SHA-256 …`;
  - `service src/index.js SHA-256 …`;
  - `lost-reply mutation: …`;
  - `record <mode>: …`;
  - `Fleet proof passed: …`.

**Platform and prerequisites.** The proof runs on any Unix host. It needs `CELLD_BIN`, Docker, curl and network
access for the image pull. Linux is not required, since the proof has no TLS leg and checks the version, not a
platform digest. A missing prerequisite panics: `docker` and `curl` return `Err` from spawn, and a missing
`CELLD_BIN` returns the `selected_celld` error. It stays local-only, as today.

**Open points:**
- The fleet proof was never run while drafting (no `celld` binary locally), and whether an official macOS celld 0.6.3 exists is unknown.
- The shared files may need more inner `#![allow(clippy::…, reason = …)]` attributes for restriction lints such as `missing_trait_methods` on `Drop` or `print_stderr`. Never `#[expect]`, since geo compiles them without those lints.

---

### Task T10: AWS emulator administration and container lifecycle in Rust

**Files:**
- Create: `crates/edgezero-cli/tests/support/local_aws.rs` (pinned images, `FixtureClient`, DynamoDB Local start; colocated tests and `FakeEmulator`)
- Modify: `crates/edgezero-cli/tests/support/owned_resources.rs` (add `published_endpoint` and `OwnedResources::published_endpoint` + test)
- Modify: `crates/edgezero-cli/tests/native_aws_emulator_proof.rs`. Changes:
  - `Services::required` → `Services::start`;
  - in-process admin;
  - `record_table_admin` uses `FixtureClient`;
  - serialization lock;
  - docs (lines 1-4, 140-141, 1087-1089) and ignore reasons (lines 1119, 1190).
- Modify: `crates/edgezero-store-aws/tests/dynamodb_records_local.rs`. Changes:
  - the parent starts DynamoDB Local;
  - add `unix` to the file `cfg`;
  - update the doc (lines 1-3) and ignore reasons (lines 268, 449).
- Modify: `crates/edgezero-cli/Cargo.toml` (`[dev-dependencies]` add `base64 = { workspace = true }`), `Cargo.lock` (edge only; `base64 0.22.1` is locked)
- Modify: `.github/workflows/test.yml` `native-aws-emulator` job (lines 460-475)
- Modify: `crates/edgezero-test-harness/src/tooling/workflows.rs` (the new assertion below; `RETIRED_SCRIPTS` is unchanged because nothing is deleted)
- Modify: `docs/guide/native-aws-stores.md:251-271`
- Delete: none. `native_aws_test_admin.mjs` and `run_native_aws_integration.mjs` are still imported by
  `run_geo_kv_integration.mjs:20-21`, so T11 deletes them with their tests.
- Test: `local_aws.rs` `mod tests`; `owned_resources.rs` `mod tests`; `native_aws_emulator_proof.rs` `mod tests`

**Interfaces:**
- Consumes: `OwnedResources`, `Owned` (T9); from T1, `workflow`, `steps` and `run_text`.
- Produces (`local_aws.rs`, used by T11):
  ```rust
  pub const DYNAMODB_LOCAL_IMAGE: &str = "amazon/dynamodb-local@sha256:ff89bd48ff32cd8d9be5fee8873b65b8854dc408f1afe881be6eb00247bc0dab";
  pub const MOTO_IMAGE: &str = "ghcr.io/getmoto/motoserver@sha256:d8ae5edc2bf080e7e4c13f9bd4b29b53ac3b4427e92956318db3dbe23ec43eb7";
  pub const AGENT_IMAGE: &str = "public.ecr.aws/aws-appconfig/aws-appconfig-agent@sha256:cd604064652c56d9d6dc8435aa0d4bf3e90aa348830fa3b8a7b8650e3500ec3e";
  #[derive(Clone, Copy)] pub enum Service { DynamoDb, SecretsManager }
  pub struct FixtureClient { address: SocketAddr, service: Service }
  impl FixtureClient {
      pub fn new(endpoint: &str, service: Service) -> Result<Self, String>; // Err("Fixture endpoint must be literal http://127.0.0.1:<port>")
      pub fn call(&self, operation: &str, payload: &Value) -> Result<Value, String>;
  }
  pub fn amz_date(now: SystemTime) -> String;  // %Y%m%dT%H%M%SZ, UTC
  pub fn run_dynamodb_local(owned: &mut OwnedResources, network: &str, name: &str) -> Result<String, String>;
  pub struct FakeEmulator { /* endpoint, calls */ }   // test support
  pub struct EmulatorCall { pub method: String, pub target: String, pub authorization: String, pub payload: Value }
  impl FakeEmulator {
      pub fn start(reply: impl Fn(&EmulatorCall) -> (u16, String) + Send + Sync + 'static) -> Self;
      pub fn endpoint(&self) -> &str;
      pub fn calls(&self) -> Vec<EmulatorCall>;
  }
  ```
  `call` sends one `POST /` on a fresh `TcpStream`. It sends no proxy and follows no redirect: 302 is just non-200.
  It never retries. The headers are:
  - `Content-Type: application/x-amz-json-1.0` for DynamoDB, or `application/x-amz-json-1.1` for Secrets Manager;
  - `X-Amz-Target: DynamoDB_20120810.<op>` or `secretsmanager.<op>`;
  - `X-Amz-Date: amz_date(now)`;
  - `Authorization: AWS4-HMAC-SHA256 Credential=DUMMYLOCAL/<yyyymmdd>/us-east-1/<dynamodb|secretsmanager>/aws4_request, SignedHeaders=host;x-amz-date, Signature=<64 zeros>`;
  - `Content-Length`;
  - `Connection: close`.

  Errors and limits:
  - the whole exchange has a 3 s deadline, `Fixture request timeout`;
  - a body over 1 MiB is `Oversized fixture response`;
  - a non-200 status is `<dynamodb|secretsmanager>.<op> failed: HTTP <status> <body>`;
  - a body that is not JSON is an `Err`;
  - a chunked body is decoded.

  `run_dynamodb_local` records the container, then runs:
  `docker run -d --pull=never --name <name> --network <network> --network-alias dynamodb --publish 127.0.0.1::8000 <DYNAMODB_LOCAL_IMAGE> -jar DynamoDBLocal.jar -inMemory -sharedDb -disableTelemetry`.
  It returns `owned.published_endpoint(name, 8000)`. The caller pulls first (AWS, records-local) or runs
  `docker image inspect` (geo).
- Produces (`owned_resources.rs`):
  ```rust
  pub fn published_endpoint(address: &str) -> Result<String, String>; // one line "127.0.0.1:<1..65535>" -> "http://127.0.0.1:<port>"
  impl OwnedResources { pub fn published_endpoint(&self, container: &str, port: u16) -> Result<String, String>; } // `docker port <c> <port>/tcp`
  ```
  The `Err` text is `Expected one exclusively loopback-published port, got: <address>`.
- Produces (private to `native_aws_emulator_proof.rs`):
  ```rust
  fn start_services(owned: OwnedResources) -> Result<Services, String>; // on Err: container logs appended, resources dropped inside
  fn container_logs(owned: &OwnedResources, containers: &[String]) -> String; // "--- <name> logs ---\n<stdout+stderr>" per container
  impl Services { fn start() -> Self; fn work(&self) -> &Path; fn admin(&self, action: &str, input: &Value) -> Value; }
  fn fixture_action(action: &str, payload: &Value, dynamo: &FixtureClient, secrets: &FixtureClient) -> Result<Value, String>;
  fn admin_result(result: Result<Value, String>) -> Value; // Err -> panic!("native AWS fixture administration failed")
  fn agent_ready(endpoint: &str, token: &str) -> Result<bool, String>;
  static AWS_SERVICES: Mutex<()>;
  ```

- [ ] **Step 1: Write the failing tests**

  `owned_resources.rs`:
  ```rust
  #[test]
  fn published_ports_must_be_one_literal_ipv4_loopback_address() {
      assert_eq!(published_endpoint("127.0.0.1:8000\n"), Ok("http://127.0.0.1:8000".to_owned()));
      for address in ["0.0.0.0:8000", "localhost:8000", "[::1]:8000", "127.0.0.1:0", "127.0.0.1:65536",
          "127.0.0.1:8000\n0.0.0.0:8000", "127.0.0.1:8000/path", ""] {
          assert!(published_endpoint(address).is_err_and(|error| error.contains("exclusively loopback")), "{address:?}");
      }
  }
  ```
  `local_aws.rs`:
  ```rust
  #[test]
  fn fixture_client_requires_a_literal_loopback_endpoint() {
      for endpoint in ["", "https://127.0.0.1:8000", "http://localhost:8000", "http://127.0.0.1:0", "http://127.0.0.1:65536",
          "http://127.0.0.1:8000/", "http://127.0.0.1:8000@aws.example", "https://dynamodb.us-east-1.amazonaws.com"] {
          for service in [Service::DynamoDb, Service::SecretsManager] {
              assert!(FixtureClient::new(endpoint, service).is_err_and(|error| error.contains("literal")), "{endpoint}");
          }
      }
  }
  #[test]
  fn fixture_client_fails_on_status_redirect_and_malformed_json_without_retry() {
      for (status, body) in [(500, "{}"), (302, "{}"), (200, "not JSON")] {
          let fake = FakeEmulator::start(move |_| (status, body.to_owned()));
          let client = FixtureClient::new(fake.endpoint(), Service::DynamoDb).unwrap();
          assert!(client.call("ListTables", &json!({})).is_err());
          assert_eq!(fake.calls().len(), 1);
      }
  }
  #[test]
  fn amz_date_is_utc_seconds() {
      assert_eq!(amz_date(UNIX_EPOCH + Duration::from_secs(1_767_225_600)), "20260101T000000Z");
  }
  #[test]
  fn pinned_images_are_digest_references() {
      for image in [DYNAMODB_LOCAL_IMAGE, MOTO_IMAGE, AGENT_IMAGE] {
          let (_, digest) = image.split_once("@sha256:").unwrap();
          assert!(digest.len() == 64 && digest.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')), "{image}");
      }
  }
  ```
  `native_aws_emulator_proof.rs` `mod tests`. Each `fixture_action` test points both clients at one `FakeEmulator`.
  ```rust
  #[test]
  fn readiness_checks_both_emulator_apis_with_dummy_credentials() {
      assert_eq!(fixture_action("ready", &json!({}), &dynamo, &secrets), Ok(json!({})));
      assert_eq!(targets(&fake), ["DynamoDB_20120810.ListTables", "secretsmanager.ListSecrets"]);
      for call in fake.calls() {
          assert_eq!(call.method, "POST");
          assert_eq!(call.payload, json!({}));
          // authorization: "Credential=DUMMYLOCAL/" + 8 ASCII digits + "/us-east-1/"
      }
  }
  #[test]
  fn seed_preserves_schemas_expiry_rows_secret_bytes_and_version_ids() {
      // reply: {"ARN": payload.Name ?? payload.SecretId, "VersionId": payload.ClientRequestToken}
      // CreateTable KeySchema lengths == [2, 1, 2]; tables[2].GlobalSecondaryIndexes[0].IndexName == "unsupported-index"
      // result.table / wrong_table / indexed_table == the three CreateTable TableName values
      // PutItem v decodes to ["expired", "live", "old"]; expires_at_ms.N == [Some("1"), None, Some("1")]; ttl_epoch_s.N same
      // CreateSecret[1].SecretString == " { \"answer\": 42 }\n"; CreateSecret[2].SecretBinary decodes to [0, 255, 10, 34]
      // every ClientRequestToken.len() >= 32
      // result.secrets.text.version_a == "a".repeat(32); version_b == "b".repeat(32)
  }
  #[test]
  fn rotation_moves_pinned_before_adoption_and_checks_selectors() {
      // reply: {"VersionId": payload.ClientRequestToken, "SecretString": if payload.VersionId { "secret-A" } else { "secret-B" }}
      assert_eq!(fixture_action("rotate", &json!({}), &dynamo, &secrets), Ok(json!({"version_current": "c".repeat(32)})));
      // targets == [UpdateSecretVersionStage, PutSecretValue, GetSecretValue, GetSecretValue, GetSecretValue] (secretsmanager.*)
      // calls[0].MoveToVersionId == "b"*32, RemoveFromVersionId == "a"*32; calls[3].VersionStage == "PINNED"; calls[4].VersionId == "a"*32
  }
  #[test]
  fn rotation_fails_when_independent_reads_do_not_confirm_adoption() {
      // reply: {"SecretString": "secret-A"}
      let error = fixture_action("rotate", &json!({}), &dynamo, &secrets).unwrap_err();
      assert!(error.contains("secret-A") && error.contains("secret-B"), "{error}");
  }
  #[test]
  fn item_readback_decodes_binary_values_and_preserves_ttl_and_absence() {
      // reply cycles: {} ; {"Item": {"v": {"B": base64([0,255,10,34])}, "expires_at_ms": {"N": "1234"}, "ttl_epoch_s": {"N": "2"}}} ; same without expiry fields
      // results: {"present": false}; {"present": true, "value": [0,255,10,34], "expires_at_ms": 1234, "ttl_epoch_s": 2}; {..., "expires_at_ms": null, "ttl_epoch_s": null}
      // calls[0].payload.Key == {"pk": {"S": "primary"}, "sk": {"S": "key"}}; ConsistentRead == true
  }
  #[test]
  fn unknown_fixture_actions_fail_before_any_request_and_delete_secret_is_exact() {
      assert_eq!(fixture_action("unknown", &json!({}), &dynamo, &secrets), Err("unknown fixture action: unknown".to_owned()));
      assert!(fake.calls().is_empty());
      assert_eq!(fixture_action("delete_secret", &json!({}), &dynamo, &secrets), Ok(json!({})));
      assert_eq!(fake.calls()[0].payload, json!({"SecretId": "edgezero-emulator-text", "ForceDeleteWithoutRecovery": true}));
  }
  #[test]
  fn fixture_administration_failures_do_not_echo_endpoint_or_response() {
      let marker = "fixture-private-value";
      let panic = std::panic::catch_unwind(|| admin_result(Err(format!("secretsmanager.ListSecrets failed: HTTP 500 {marker} http://user:{marker}@origin.example.com"))))
          .unwrap_err();
      assert_eq!(panic.downcast_ref::<&str>(), Some(&"native AWS fixture administration failed"));
  }
  #[test]
  fn failed_image_pull_still_releases_containers_network_and_work() {
      // fake docker logs "$*"; `info` exits 0, `pull` exits 1, `logs` prints "synthetic-service-log" to stderr
      let owned = OwnedResources::with_docker("edgezero-aws", &fake);
      let work = owned.work().to_owned();
      let error = start_services(owned).unwrap_err(); // the resources are dropped inside
      assert!(error.contains("synthetic-service-log"), "service logs survive into the failure");
      // log has a line matching "pull amazon/dynamodb-local@sha256:" + 64 hex, lines starting "rm -f edgezero-aws-" (3) and "network rm edgezero-aws-"
      assert!(!work.exists());
  }
  #[test]
  fn service_logs_are_collected_before_cleanup() {
      // fake docker: `logs` prints "synthetic-service-log" to stderr
      let owned = OwnedResources::with_docker("edgezero-aws", &fake);
      let logs = container_logs(&owned, &["edgezero-aws-x-dynamo".to_owned()]);
      assert!(logs.contains("--- edgezero-aws-x-dynamo logs ---") && logs.contains("synthetic-service-log"));
  }
  ```
  In `H/src/tooling/workflows.rs`, add `native_aws_emulator_job_runs_both_local_suites_without_node`. On
  `steps(&workflow(".github/workflows/test.yml"), "native-aws-emulator")`:
  - no step `uses` starts with `actions/setup-node@`;
  - no step has `has_word(run_text(step), "node")`;
  - step "Generated native AWS independent service contracts" has `timeout-minutes == 40` and
    `env.EDGEZERO_GENERATED_TEST_TARGET_DIR == "${{ github.workspace }}/target"`;
  - its `run` contains the four exact lines below;
  - the job `name` stays `Native AWS emulator contracts (advisory)`.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked -p edgezero-cli --test native_aws_emulator_proof`
  Expected: compile errors, either an unreadable `local_aws.rs` or unresolved `fixture_action` / `published_endpoint`.
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml native_aws_emulator_job`
  Expected: the new test fails, because the job still sets up Node and runs `node scripts/run_native_aws_integration.mjs`.

- [ ] **Step 3: Implement**

  `fixture_action` ports `native_aws_test_admin.mjs:61-164` literally, with the same names, payloads and stage moves.
  The `rotate` check fails with `rotation <selector> read <actual>, expected <expected>`.

  `start_services(owned)` ports `run_native_aws_integration.mjs:63-140`:
  1. **Docker.** `docker info` (20 s). Then names `edgezero-aws-<work basename>-{dynamo,moto,agent}` and network `…-network`.
     All four are recorded **before** any pull, so a failed pull still releases them, as the Node runner did.
  2. **Images.** Pull the three images (180 s each). Write `<work>/configs/probe:test:ready` = `agent-ready\n`.
  3. **Containers.** `network create`, then `run_dynamodb_local(…, "<prefix>-dynamo")`. Moto runs with
     `--publish 127.0.0.1::5000`. The Agent runs with the exact `--publish 127.0.0.1::2772 --mount … --env …` list
     from lines 116-123.
  4. **Ports.** Each port goes through `owned.published_endpoint`.
  5. **Readiness.** Poll every 200 ms for 60 s. Readiness is `fixture_action("ready")` and `agent_ready`. `agent_ready`
     is a GET to `/applications/probe/environments/test/configurations/ready` with `Authorization: Bearer local-agent-token`.
     It needs a 200 and the body `agent-ready\n`, with a 4 KiB cap and a 3 s deadline. Without both it fails with
     `Local AWS services did not become ready within 60 seconds: <last error>`.

  `Services`:
  - **Fields.** `Services::start()` panics with the `Err` and owns the `OwnedResources`. The `node` field and
    `EDGEZERO_AWS_TEST_*` are removed. `directory` is `<work>/configs`. `token` is the constant `local-agent-token`.
  - **Admin.** `admin` is `admin_result(fixture_action(..))`.
  - **Drop.** When `thread::panicking()`, it `eprintln!`s `container_logs(&owned, &containers)` before the resources
    drop. `start_services` appends the same text to its `Err` before dropping. Together they port the Node `catch`
    that printed every container's logs.
  - **Test flow.** Both ignored tests begin with
    `let _serial = AWS_SERVICES.lock().unwrap_or_else(PoisonError::into_inner); let services = Services::start();`.
    They create their project `TempDir` with `TempDir::new_in(services.work())`, so the reaper also removes generated
    trees, as `TMPDIR=<work>` did.
  - **Record tables.** `record_table_admin` becomes
    `FixtureClient::new(&services.dynamodb, Service::DynamoDb)?.call(operation, input)`. The comment at lines
    1087-1089 goes.
  - **Text.** The ignore reasons become `requires Docker; starts digest-pinned DynamoDB Local, Moto and the AppConfig Agent`.

  `dynamodb_records_local.rs`:
  - **Includes.** Add `#[path = "../../edgezero-cli/tests/support/owned_resources.rs"]` and `…/local_aws.rs`.
    The file `cfg` adds `unix`.
  - **`isolated_child`.** It checks the child branch first, which is unchanged and reads its endpoint from the
    environment. The parent branch:
    - takes `static DYNAMODB_LOCAL: Mutex<()>`;
    - runs `docker info`, then `docker pull DYNAMODB_LOCAL_IMAGE` and `network create`;
    - calls `run_dynamodb_local`;
    - waits up to 60 s for `FixtureClient` `ListTables`;
    - spawns the child with that endpoint, exactly as lines 96-113 do now;
    - drops the resources.
  - **Text.** The ignore reasons become `requires Docker; starts digest-pinned DynamoDB Local`.

  `test.yml` `native-aws-emulator`: delete the steps "Retrieve Node version" and "Set up Node for the emulator
  runner" (lines 460-467). Replace the run step:
  ```yaml
  - name: Generated native AWS independent service contracts
    timeout-minutes: 40
    env:
      EDGEZERO_GENERATED_TEST_TARGET_DIR: ${{ github.workspace }}/target
    run: |
      sentinels=$'generated_native_aws_emulator_contracts\ngenerated_native_aws_emulator_contracts_records'
      scripts/run_test_nonzero.sh --ignored "$sentinels" cargo test --offline --locked -p edgezero-cli --test native_aws_emulator_proof
      local_sentinels=$'dynamodb_records_local_contract\ndynamodb_records_local_simulated_expiry_reopen'
      scripts/run_test_nonzero.sh --ignored "$local_sentinels" cargo test --offline --locked -p edgezero-store-aws --no-default-features --features dynamodb-records --test dynamodb_records_local
  ```
  The 40 minutes equal the runner's two 20-minute suite timeouts (`run_native_aws_integration.mjs:178`).

  `docs/guide/native-aws-stores.md:251-271`:
  - **Requirements.** "Run it locally with Docker and the repository Rust toolchain", followed by the four lines above.
  - **Who starts the services.** The ignored Rust tests start digest-pinned DynamoDB Local, Moto and the Agent, and
    remove their containers, network and work tree. This holds even if the test process is killed.
  - **Fixture administration.** It is an in-process Rust client against the published loopback endpoints; no Node.js
    or Python is needed.
  - **Wording.** "runner unit tests" becomes "fixture unit tests".

- [ ] **Step 4: Record the lock edge, then run tests to verify they pass**
  Run: `cargo metadata --offline --format-version 1 > /dev/null`. Leave out `--locked`. Then run `git diff Cargo.lock`.
  Expected: only `"base64 0.22.1"` is added to the `edgezero-cli` entry's `dependencies`. No package is added or
  changes version.
  Run: `cargo test --offline --locked -p edgezero-cli --test native_aws_emulator_proof`
  Expected: `ok. 19 passed; 0 failed; 2 ignored`. That is 4 from `local_aws`, 6 from `owned_resources` and 9 from the proof.
  Run: `cargo test --offline --locked -p edgezero-store-aws --no-default-features --features dynamodb-records --test dynamodb_records_local`
  Expected: `ok. 10 passed; 0 failed; 2 ignored`.
  Run: the workspace Clippy, fmt and `cargo test --workspace --all-targets`, plus the harness gates.
  Expected: green.

- [ ] **Step 5: Confirm the old scripts reject every recorded mutation (deletion is in T11)**
  Run: `TMPDIR=<scratch> node --test scripts/native_aws_test_admin.test.mjs scripts/run_native_aws_integration.test.mjs`
  Expected: `tests 18`, `pass 18`.

  Every Rust failing fixture above is a Node case:
  - the non-literal endpoints;
  - 500, 302 and non-JSON responses;
  - unconfirmed rotation;
  - unknown action;
  - non-loopback published ports;
  - pull failure.

  Record the output for the PR.

- [ ] **Step 6: Commit**
  `git add crates/edgezero-cli crates/edgezero-store-aws/tests/dynamodb_records_local.rs Cargo.lock .github/workflows/test.yml crates/edgezero-test-harness/src/tooling docs/guide/native-aws-stores.md`
  `git commit -m "Move AWS emulator administration and lifecycle into the Rust proofs"`

**Old case → Rust (admin 9 + runner 9)**

| Old case | Rust |
| --- | --- |
| admin: rejects non-loopback endpoints before requests | `fixture_client_requires_a_literal_loopback_endpoint` (construction fails, so no I/O is possible) |
| admin: readiness with dummy credentials | `readiness_checks_both_emulator_apis_with_dummy_credentials` |
| admin: seed preserves schemas, rows, bytes, versions | `seed_preserves_schemas_expiry_rows_secret_bytes_and_version_ids` |
| admin: rotation order | `rotation_moves_pinned_before_adoption_and_checks_selectors` |
| admin: rotation fails if reads do not confirm | `rotation_fails_when_independent_reads_do_not_confirm_adoption` |
| admin: item readback | `item_readback_decodes_binary_values_and_preserves_ttl_and_absence` |
| admin CLI: JSON only, unknown action, malformed input | `unknown_fixture_actions_fail_before_any_request_and_delete_secret_is_exact`. There is no CLI or JSON argument any more: `Services::admin` takes `&str` and `&Value`, so malformed input cannot be expressed. |
| admin CLI: errors never echo endpoint or payload | `fixture_administration_failures_do_not_echo_endpoint_or_response` (`admin_result` panics with the fixed text) |
| admin: HTTP failures, redirects, malformed JSON, no retry | `fixture_client_fails_on_status_redirect_and_malformed_json_without_retry` |
| runner: published ports are literal loopback | `published_ports_must_be_one_literal_ipv4_loopback_address` |
| runner: missing Docker fails | `missing_docker_is_an_error_not_a_skip` (T9). `start_services` runs `docker info` first. |
| runner: failed pull still cleans containers, network, temp | `failed_image_pull_still_releases_containers_network_and_work` |
| runner: suite failure propagated, service logs survive cleanup | the panic is the failure. Covered by `service_logs_are_collected_before_cleanup` and the logs assertion in `failed_image_pull_…`; `Services::drop` prints `container_logs` while panicking. The `admin.py`/`python` absence assertion no longer applies, because administration is in-process. |
| runner: zero-test suite fails the nonzero guard | CI calls `run_test_nonzero.sh` directly. Its behavior is covered by T1's port of `run_test_nonzero.test.mjs`. |
| runner: generated record and Local cases both mandatory | the sentinel lists in `native_aws_emulator_job_runs_both_local_suites_without_node` |
| runner: success runs both suites | same assertion (both cargo lines) |
| runner: interrupting an active suite kills its group and cleans generated files | generated apps share the test's process group. `Process::drop` kills them on unwind. Project trees live under `services.work()`, which `Drop` or the reaper removes (T9 tests). Log `NamedTempFile`s in the OS temp directory may remain after a signal death. |
| runner: interrupt during teardown cannot be green | a signal-killed test binary makes `cargo test` and the CI step fail. Nothing can report green. |

**Platform and prerequisites.** Docker and network access for the pulls are required. Linux is not required.
On macOS, Docker Desktop must share the temp directory used for the Agent bind mount; it shares `/var/folders` by
default. If `docker` is missing, `docker info` returns `Err` and the test panics. A pull failure or readiness
timeout also panics. The CI job stays advisory and outside `cargo-test`, as today.

---

### Task T11: Geo KV proof as an ignored Rust test, and the last provider script deletions

**Files:**
- Create: `examples/geo-kv-prototype/tests/geo_kv_integration.rs`
- Modify: `examples/geo-kv-prototype/Cargo.toml`. Add:
  ```toml
  [dev-dependencies]
  base64 = "0.22"
  httparse = "1"
  rustls = { version = "0.23", default-features = false, features = ["std", "tls12", "aws_lc_rs"] }
  tokio = { version = "1", features = ["io-util", "macros", "net", "rt-multi-thread"] }
  tokio-rustls = { version = "0.26", default-features = false, features = ["tls12", "aws_lc_rs"] }
  ```
  All of these resolve to versions already in `examples/geo-kv-prototype/Cargo.lock`. Do not pin `tokio-rustls =0.26.4`
  here, because that would downgrade the locked 0.26.6.
- Modify: `examples/geo-kv-prototype/Cargo.lock` (new edges in the `geo-kv-prototype` entry only)
- Modify: `.github/workflows/test.yml`. Changes:
  - delete `node --test scripts/run_geo_kv_integration.test.mjs` (line 259);
  - the line 373-375 step becomes `name: EdgeZero store service tests`, `run: node --test services/celld-store/test/*.test.mjs`.
- Modify: `crates/edgezero-test-harness/src/tooling/workflows.rs` (`RETIRED_SCRIPTS` gains the 7 paths below)
- Modify: `docs/guide/native-geo.md:113-131`
- Delete: `scripts/run_geo_kv_integration.mjs`, `scripts/run_geo_kv_integration.test.mjs`, `scripts/celld_store_tls_terminator.mjs`,
  `scripts/native_aws_test_admin.mjs`, `scripts/native_aws_test_admin.test.mjs`, `scripts/run_native_aws_integration.mjs`,
  `scripts/run_native_aws_integration.test.mjs`
- Test: `geo_kv_integration.rs` `mod tests`. This also runs the included `owned_resources`, `local_aws` and
  `celld_tls_proxy` tests.

**Interfaces:**
- Consumes: `TlsProxy`, `certificate`, `pem_identity`, `client_config` (T8); `OwnedResources`, `Owned` (T9); `published_endpoint`,
  `FixtureClient`, `Service`, `run_dynamodb_local`, `DYNAMODB_LOCAL_IMAGE` (T10); `RETIRED_SCRIPTS` (T1). Included with
  `#[cfg(test)] #[path = "../../../crates/edgezero-cli/tests/support/<file>.rs"]` as `owned_resources`, `local_aws`
  and `celld_tls_proxy`. The file is `#![cfg(unix)]`.
- Produces (private):
  ```rust
  #[derive(Clone, Copy)] enum Scheme { Http, Https }
  fn local_endpoint(endpoint: &str, scheme: Scheme) -> Result<String, String>;
  fn child_environment(path: Option<OsString>, work: &Path) -> BTreeMap<String, OsString>;
  fn selected_binary(name: &str, value: Option<OsString>) -> Result<PathBuf, String>;
  fn service_config(publisher: &str, serving: &str) -> Value;
  fn synthetic_csv(country: &str, subdivision: &str) -> [(&'static str, String); 3];
  #[derive(Clone, Copy, Debug, PartialEq)] enum Role { Publisher, Serving }
  #[derive(Clone, Debug, PartialEq)] struct Call { role: Role, operation: String, write: bool, status: Option<u16>, response_bytes: usize }
  struct RequestHead { method: String, path: String, headers: Vec<(String, String)> } // owned copy of the httparse result
  impl RequestHead { fn header(&self, name: &str) -> Option<&str>; }                    // case-insensitive
  struct AuditProxy { /* endpoint, calls, fault, held */ }
  impl AuditProxy {
      // a closure, so the celld classifier can capture the random serving token
      fn start(target: &str, classify: impl Fn(&RequestHead) -> (Role, String, bool) + Send + Sync + 'static) -> Self;
      fn endpoint(&self) -> &str;
      fn address(&self) -> SocketAddr;             // the listener behind `endpoint`, for `TlsProxy::start`
      fn calls(&self) -> Vec<Call>;
      fn arm(&self) -> mpsc::Receiver<u16>;        // next write: forward, read the full reply, report status, never reply
      fn disarm(&self);
      fn hold(&self, remaining: usize) -> mpsc::Receiver<()>; // next `remaining` serving reads stay pending; signals when all entered
      fn release_holds(&self);
  }
  fn request(url: &str, method: &str, headers: &[(&str, &str)], body: &[u8], tls: Option<&Arc<rustls::ClientConfig>>) -> io::Result<(u16, Vec<u8>)>;
  fn peak_rss(pid: u32) -> Result<u64, String>;    // /proc/<pid>/status VmHWM; Err("licensed-size proof requires Linux VmHWM")
  #[test] #[ignore = "requires CELLD_BIN, GEO_KV_TOOL_BIN, GEO_KV_HOST_BIN, OpenSSL and Docker with the pinned DynamoDB Local image cached; Linux for the celld TLS leg"]
  fn geo_kv_local_backends_publish_verify_and_serve();
  ```
  `child_environment` returns exactly these keys: `PATH` (the argument, or `/usr/bin:/bin`), `HOME=<work>/home`,
  `TMPDIR=<work>`, `NO_COLOR=1`, `AWS_ACCESS_KEY_ID=DUMMYLOCAL`, `AWS_SECRET_ACCESS_KEY=DUMMYLOCAL`,
  `AWS_REGION=us-east-1`, `AWS_EC2_METADATA_DISABLED=true`, `AWS_CONFIG_FILE=<work>/absent-aws-config`,
  `AWS_SHARED_CREDENTIALS_FILE=<work>/absent-aws-credentials`, `AWS_IGNORE_CONFIGURED_ENDPOINT_URLS=false`,
  `RUST_LOG=off`. Every child uses `env_clear().envs(..)` with it.

  `request`:
  - validates `local_endpoint` on the origin;
  - uses a 3 s deadline and `Connection: close`;
  - goes over plain TCP, or rustls `StreamOwned` when `tls` is `Some`.

- [ ] **Step 1: Write the failing tests** (Node 8 → Rust 7 here, plus 1 in T10's `local_aws`)
  ```rust
  #[test]
  fn local_proof_rejects_external_ambiguous_and_credential_bearing_endpoints() {
      assert_eq!(local_endpoint("http://127.0.0.1:1234", Scheme::Http), Ok("http://127.0.0.1:1234".to_owned()));
      assert_eq!(local_endpoint("https://127.0.0.1:1234", Scheme::Https), Ok("https://127.0.0.1:1234".to_owned()));
      for endpoint in ["http://aws.example:8000", "http://localhost:8000", "http://127.1:8000", "http://2130706433:8000",
          "http://127.0.0.1:0", "http://127.0.0.1:65536", "http://127.0.0.1:8000/", "http://user:secret@127.0.0.1:8000",
          "https://127.0.0.1:8000", "http://127.0.0.1:8000?redirect=remote"] {
          assert!(local_endpoint(endpoint, Scheme::Http).is_err(), "{endpoint}");
      }
  }
  #[test]
  fn child_environment_cannot_inherit_production_credentials_endpoints_proxy_or_artifact_overrides() {
      let env = child_environment(Some("/bin".into()), Path::new("/tmp/local-proof"));
      assert_eq!(env["HOME"], "/tmp/local-proof/home");
      assert_eq!(env["AWS_ACCESS_KEY_ID"], "DUMMYLOCAL");
      assert_eq!(env["AWS_SECRET_ACCESS_KEY"], "DUMMYLOCAL");
      assert_eq!(env["AWS_EC2_METADATA_DISABLED"], "true");
      for key in ["AWS_PROFILE", "AWS_ENDPOINT_URL_DYNAMODB", "HTTP_PROXY", "SSL_CERT_FILE", "FIXTURE_GEO_ARTIFACT",
          "EDGEZERO__STORE_BINDINGS_FILE", "EDGEZERO__ADAPTER__GEO__PROVIDER"] {
          assert!(!env.contains_key(key), "{key}");
      }
      assert_eq!(env.len(), 12);
  }
  #[test]
  fn missing_binaries_fail_prerequisites_never_a_passing_skip() {
      let message = "celld requires an explicitly selected absolute executable";
      assert_eq!(selected_binary("celld", None), Err(message.to_owned()));
      assert_eq!(selected_binary("celld", Some("relative-celld".into())), Err(message.to_owned()));
  }
  #[test]
  fn celld_policy_separates_publisher_and_read_only_serving_tokens_without_plaintext() {
      let config = service_config("publisher-token", "serving-token");
      let policy: Value = serde_json::from_str(config["vars"]["EDGEZERO_STORE_POLICY"].as_str().unwrap()).unwrap();
      assert_eq!(policy["access"]["mode"], "authenticated");
      assert_eq!(policy["access"]["tokens"][0]["grants"][0]["operations"], json!(["read", "write", "delete", "list"]));
      assert_eq!(policy["access"]["tokens"][1]["grants"][0]["operations"], json!(["read"]));
      assert!(!config.to_string().contains("publisher-token") && !config.to_string().contains("serving-token"));
  }
  #[test]
  fn synthetic_generations_preserve_boundaries_unsupported_country_only_and_missing_geoname() {
      let a = synthetic_csv("US", "CA");
      let b = synthetic_csv("DE", "BE");
      // a[0] is ("GeoLite2-City-Locations-en.csv", ..) containing "1,US,CA\n2,GB,\n3,XK,"; b[0] contains "1,DE,BE"
      // a[1].1 == b[1].1; a[1] contains "192.0.2.0/32,1,2\n192.0.2.2/32,3,2", "192.0.2.238/32", "198.51.100.0/24,,1"
      // a[2] contains "2001:db8::/126,2"
  }
  #[test]
  fn audit_forwards_each_call_once_and_records_operation_without_reader_ips_or_credentials() {
      // target (std thread): records the request body and replies 200 with "{\"Item\":null}" (13 bytes)
      // classify: (Role::Publisher, X-Amz-Target suffix, target ends with ".PutItem")
      let (status, _) = request(&format!("{}/", proxy.endpoint()), "POST", &[("x-amz-target", "DynamoDB_20120810.GetItem")], br#"{"key":"synthetic"}"#, None).unwrap();
      assert_eq!(status, 200);
      assert_eq!(*bodies.lock().unwrap(), [r#"{"key":"synthetic"}"#]);
      assert_eq!(proxy.calls(), [Call { role: Role::Publisher, operation: "GetItem".into(), write: false, status: Some(200), response_bytes: 13 }]);
  }
  #[test]
  fn uncertain_write_fault_observes_backend_completion_withholds_acknowledgement_and_never_retries() {
      // target counts `applied` and replies 200 "{}"
      let applied_status = proxy.arm();
      // spawn a raw TcpStream POST with x-amz-target DynamoDB_20120810.PutItem; record whether any response byte arrives
      assert_eq!(applied_status.recv_timeout(Duration::from_secs(5)).unwrap(), 200);
      assert_eq!(applied.load(Ordering::SeqCst), 1);
      // the spawned client has received no response byte; then drop it
      assert_eq!(request(&format!("{}/", proxy.endpoint()), "POST", &[("x-amz-target", "DynamoDB_20120810.GetItem")], b"{}", None).unwrap().0, 200);
      assert_eq!(applied.load(Ordering::SeqCst), 2, "one call per explicit request; fault does not replay");
  }
  ```

- [ ] **Step 2: Record the lock edges, then run the tests to verify they fail**
  Run: `cargo metadata --offline --manifest-path examples/geo-kv-prototype/Cargo.toml --format-version 1 > /dev/null`.
  Leave out `--locked`. Then run `git diff examples/geo-kv-prototype/Cargo.lock`.
  Expected: only `"base64 0.22.1"`, `"httparse"`, `"rustls"`, `"tokio"` and `"tokio-rustls"` are added to the
  `geo-kv-prototype` entry. No package is added or changes version.
  Run: `cargo test --offline --locked --manifest-path examples/geo-kv-prototype/Cargo.toml --test geo_kv_integration`
  Expected: compile errors from unresolved `local_endpoint` / `AuditProxy`.

- [ ] **Step 3: Implement**

  Port `runIntegration` (`run_geo_kv_integration.mjs:268-660`) statement by statement into the ignored test.
  - **Ownership.** `OwnedResources::new("edgezero-geo-kv")` owns the work tree and the following:
    - the network `edgezero-geo-kv-<pid>-<hex>-network`, recorded before creation;
    - the container, recorded before creation;
    - the `celld dev` group and each managed host's group, spawned with `process_group(0)` and released when the host
      is stopped;
    - each tool run's group, released when the run exits.
  - **Docker.** `docker image inspect DYNAMODB_LOCAL_IMAGE` runs first, so only a cached image is used. Then
    `run_dynamodb_local`, then `ListTables` readiness (60 s).
  - **TLS.** The celld leg runs `let (cert, key) = certificate(work, "geo-kv-proof"); let (chain, key) = pem_identity(&cert, &key);`,
    builds `let tls = client_config(chain[0].clone());`, then starts `TlsProxy::start(chain, key, audit.address())`.
    Administrative `cellRequest`s use `request(.., Some(&tls))`. The tool and host trust `cert` through `SSL_CERT_FILE`.
  - **Randomness.** Tokens are 32 bytes from `/dev/urandom`, hex-encoded. Mutation IDs are 16 bytes, `URL_SAFE_NO_PAD`.
  - **Timing.** Timed requests use `std::time::Instant`.
  - **Concurrency.** The 4-way concurrency uses `thread::scope`.
  - **Report.** The final JSON report is printed with `println!`.

  Every Node assertion keeps its message. The 13 `checks` strings map as follows:

  | `checks` entry | Rust assertions (message) |
  | --- | --- |
  | interrupted-and-identical-publication | `arm()`, then the uploader is killed. The status is 204 (celld) or 200 (dynamodb). `manifest must not be published by interrupted uploader`; `rerun must reconcile the applied write`. The second publish equals `{objects: n, written: 0, identical: n}`, and `oracle_samples == 512`. |
  | conflict-preserved | the tool fails with the line `geo publication failed: immutable remote object conflict`; `conflict must not be overwritten` |
  | incomplete-tree-rejected | `required object must be absent before verification`; `geo publication failed: verify serving index tree`. Both generations then report `status == "verified"`. |
  | read-only-serving | celld: serving `put` and `delete` return 403, the read is `None`, and `only the two intentional denied serving mutations`. dynamodb: `serving must issue no writes or scans`, and `GetItem` and `DescribeTable` were both seen. |
  | managed-axum-ipv4-ipv6-mapped-gap-unsupported | `no_match` for 192.0.2.1; `unsupported_geography` for 192.0.2.2; `registered country must not substitute`. 192.0.2.0 resolves to US/CA with `CheckedForwardedClient`. The mapped `[::ffff:192.0.2.0]` matches it. `[2001:db8::1]` is GB with a null subdivision. Responses have `immutable`, `credential_absent` and `provider == "kv"`. |
  | missing-reader-and-admission-abort-zero-reads | `missing/untrusted reader must issue zero KV reads`. `/geo-abort` returns an `Err` (closed without a response). `aborted admission must issue zero KV reads`. |
  | missing-corrupt-descendant-provider-failure | `missing descendant is not a gap or fallback`; `corrupt descendant is not a gap or fallback`; `restored immutable descendant resolves` |
  | missing-root-prevents-readiness | host exit code 1; `invalid root must fail before initialization/readiness`. `/ready` fails with `ConnectionRefused`. |
  | deadline-and-saturation-release-slots | `hold(4)` entered within 3 s; `a saturated request must not begin I/O`. All four held requests return `provider_failure`. |
  | simultaneous-pins | host B reads `DE`; `simultaneous B pin cannot change A cache` |
  | restart | `restart retains explicit A pin` |
  | rollback | `reverified rollback to A` |
  | inventory-retirement | `inventory retirement readback`, and no host is left running |

  The prerequisites and the licensed path keep these checks:
  - **CSV source.** `GEO_KV_CSV_DIR must be absolute`.
  - **Binaries.** `selected_binary` runs for `celld`, `tool` and `host`. Each must be executable, otherwise spawn
    fails. Each is fingerprinted.
  - **celld release.** `--version` must equal `celld 0.6.3`. A `--help` containing `--store-api-config` fails with
    `modified celld is not stock proof`.
  - **Licensed path.** `licensed-size lookup failed`. It requires `oracle_samples == 4096` and calls `peak_rss`.
  - **Fingerprints.** `<name> executable changed during proof`.

  `docs/guide/native-geo.md:113-131`:
  - The image pin now lives in `crates/edgezero-cli/tests/support/local_aws.rs`. The proof is "the ignored test" and
    "runs on Linux".
  - The last command becomes
    `CELLD_BIN=… GEO_KV_TOOL_BIN=… GEO_KV_HOST_BIN=… RUST_TEST_NOCAPTURE=1 scripts/run_test_nonzero.sh --ignored geo_kv_local_backends_publish_verify_and_serve cargo test --locked --manifest-path examples/geo-kv-prototype/Cargo.toml --test geo_kv_integration`.
    `RUST_TEST_NOCAPTURE=1` prints the JSON report.

- [ ] **Step 4: Run tests to verify they pass**
  Run: `cargo test --offline --locked --manifest-path examples/geo-kv-prototype/Cargo.toml --test geo_kv_integration`
  Expected: `ok. 19 passed; 0 failed; 1 ignored`. That is 7 geo, 6 `owned_resources`, 4 `local_aws` and 2 `celld_tls_proxy`.
  Run: the four geo gates from `test.yml:255-258`:
  - `cargo fmt --manifest-path examples/geo-kv-prototype/Cargo.toml -- --check`;
  - `cargo clippy --offline --locked --manifest-path examples/geo-kv-prototype/Cargo.toml --all-targets --all-features -- -D warnings`;
  - both `cargo test` lines.

  Then run the root `cargo fmt --all -- --check`, root Clippy and the harness gates. Expected: clean. The shared files
  are linted under both lint sets.
  Run: `git diff examples/geo-kv-prototype/Cargo.lock Cargo.lock`
  Expected: only added `dependencies` entries in the `geo-kv-prototype` package; no version changes.

- [ ] **Step 5: Confirm the old scripts reject every recorded mutation, then delete them and their callers**
  Run: `TMPDIR=<scratch> node --test scripts/run_geo_kv_integration.test.mjs scripts/native_aws_test_admin.test.mjs scripts/run_native_aws_integration.test.mjs`
  Expected: `tests 26`, `pass 26` (8 + 9 + 9).

  The geo endpoint list, the relative and missing binaries, and the external admin endpoint are Node cases.
  T10 already mapped the 18 AWS cases.

  Delete the seven files and the two `test.yml` callers, then rerun the harness tests
  (`retired_scripts_have_no_live_callers` covers the seven new entries). After this,
  `grep -rn "scripts/.*\.mjs" .github docs/guide crates examples services CLAUDE.md` names only
  `qualify_response_egress.mjs` and the `RETIRED_SCRIPTS` entries.

- [ ] **Step 6: Commit**
  `git add examples/geo-kv-prototype .github/workflows/test.yml crates/edgezero-test-harness/src/tooling docs/guide/native-geo.md scripts/run_geo_kv_integration.mjs scripts/run_geo_kv_integration.test.mjs scripts/celld_store_tls_terminator.mjs scripts/native_aws_test_admin.mjs scripts/native_aws_test_admin.test.mjs scripts/run_native_aws_integration.mjs scripts/run_native_aws_integration.test.mjs`
  `git commit -m "Move the geo KV proof into an ignored Rust test"`

**Old case → Rust (Node 8)**
- endpoint rejection → `local_proof_rejects_…`
- child environment → `child_environment_cannot_inherit_…`
- `DYNAMO_IMAGE` digest form → `pinned_images_are_digest_references` (T10)
- missing binaries → `missing_binaries_fail_prerequisites_never_a_passing_skip`
- policy → `celld_policy_separates_…`
- synthetic CSV → `synthetic_generations_…`
- audit → `audit_forwards_…`
- uncertain write → `uncertain_write_fault_…`
- exported admin rejects an external endpoint → `fixture_client_requires_a_literal_loopback_endpoint` (T10's list includes `https://dynamodb.us-east-1.amazonaws.com`)

**Platform and prerequisites.**
- **Linux for the celld leg.** The tool and host trust the proxy certificate through `SSL_CERT_FILE`. Both lockfiles
  resolve `reqwest` through `rustls-platform-verifier`, which reads `SSL_CERT_FILE` only on Linux. On macOS the test
  fails at the first celld publication with a TLS error. This is inferred, not run here; confirm it before writing
  "runs on Linux" in `native-geo.md`.
- **Licensed comparison.** It needs `/proc` and fails on other hosts with `licensed-size proof requires Linux VmHWM`.
- **Docker.** If Docker is missing, or the image is not cached, `docker image inspect` returns `Err` and the test panics.
- **Local only.** The proof stays local-only, as today. CI runs only its non-ignored tests, via the existing geo cargo
  lines.

---

### Shared context for T12: demo smoke

T12 is split so a reviewer can reject one part and approve the rest. T12a-T12d are the default
plan and stay within the spec. T12e and T12f are opt-in fixes for two defects found while porting.

- **T12a** Spin version floor joins the pinned Spin tool check.
- **T12b** `--suite demo-smoke` with the kv, config and secrets legs for all four adapters, run as a
  phase of every adapter's `--suite ci`, plus CI and docs.
- **T12c** Key-override, Fastly chunk-pointer and Spin Cloud legs.
- **T12d** Record the old predicates, then delete the five scripts and their references.
- **T12e** (opt-in, decision D2) Fix `config diff` Spin Cloud detection and restore O8.
- **T12f** (opt-in, decision D1) Make app-demo's Spin config label persistent and drop the harness
  workaround.

#### Decision: a phase inside `--suite ci`, also runnable alone

Demo smoke is a nested suite, `--suite demo-smoke`. It can be run alone for iteration, and each
adapter's `--suite ci` calls it as its last phase. `ci` already uses this pattern for
`ingress-fidelity`, `smoke` and `outbound-wire` (`platforms.rs:58-64`, `platforms.rs:435-474`).

**CI time.** Each adapter needs one native `app-demo-cli` build and one adapter build. Those builds
happen in the adapter's job however the suite is wired, so a separate step in the same job builds
the same things. A separate job would also repeat Rust setup, the Viceroy repair build
(`test.yml:601-616`), the Spin download, worker-build and Chrome setup, which is strictly more time.
Two choices keep the added cost small:

- Builds use the dev profile. app-demo's `[profile.release]` sets `lto = "fat"` and
  `codegen-units = 1` (`examples/app-demo/Cargo.toml:47-50`). The old Spin path built release only
  because `spin.toml` hardcodes the release path, and the staged manifest rewrites it.
- Both cache steps gain `examples/app-demo/target/`. The cache key already hashes `**/Cargo.lock`.

CI time was not measured.

**Parity.** `scripts/run_tests.sh:86-89` already runs all four `--suite ci` invocations, and T1's
`every_adapter_uses_the_same_ci_and_local_suite_entrypoint` pins them. A phase needs
no new `run_tests.sh` line, no new CI step and no T13 allowlist entry. A separate suite would need
four local lines, four CI steps and parity-test updates.

#### Assertion inventory

**Counting rule.** Each labelled `check`, `check_contains` or `check_not_contains` call site counts
as one assertion.

- **Call sites:** 34 (kv 8, config 8, secrets 9, key-override 9).
- **Executions across the four adapters:** 113 (kv 8×4=32, config 8×4=32, secrets 9×4=36,
  key-override 13, because O1 and O2 run three times each).
- **Also mapped:** the Spin guard's 3 rejection conditions, and the scripts' implicit gates
  (`set -e` aborts, `FAIL++` paths, early exits).

Rust records one
`{"event":"demo-smoke-check","adapter","label","status","expected","observed","qualification":false}`
per labelled check, with `observed` truncated to 512 bytes.

Default totals per adapter: axum 27, cloudflare 27, spin 28, fastly 30, for **112**. O8 is not
ported by default (D2). With T12e, spin is 29 and the total is 113.

| ID | Old site | Old assertion | Rust check (adapters) | Change |
|---|---|---|---|---|
| K1 | kv:131 | GET / 200 | status 200 (all) | – |
| K2 | kv:135 | POST /kv/counter 200 | status 200 (all) | – |
| K3 | kv:141-144 | 2nd and 3rd POST counts are consecutive | `counter_increments(b2, b3)`, reads the JSON `count` (all) | JSON parse, not grep (stricter) |
| K4 | kv:148 | POST /kv/notes/smoke-test 201 | status 201 (body sent: `hello from smoke test`) (all) | – |
| K5 | kv:151 | GET note body equals the posted text | exact body (all) | – |
| K6 | kv:155 | DELETE 204 | (all) | – |
| K7 | kv:158 | GET deleted note 404 | (all) | – |
| K8 | kv:162 | GET /kv/notes/does-not-exist 404 | (all) | – |
| C1 | config:162 | GET / 200 | (all) | – |
| C2 | config:166 | GET /config/greeting 200 | axum, fastly, cloudflare unchanged; **spin: GET /_app-demo/config 200** | change 3 |
| C3 | config:169 | greeting = `hello from config store` | a/f/c unchanged; **spin: `data.greeting == "hello from app-demo"`** | change 3 |
| C4 | config:172 | GET /config/feature.new_checkout 200 | a/f/c unchanged; **spin: `data.feature` is an object holding `new_checkout`** | change 3 |
| C5 | config:175 | value `false` | a/f/c unchanged; **spin: `data.feature.new_checkout == false`** | change 3 |
| C6 | config:178 | service.timeout_ms `1500` | a/f/c unchanged; **spin: `data.service.timeout_ms == 1500`** | change 3 |
| C7 | config:182 | GET /config/does.not.exist 404 | (all) | – |
| C8 | config:186 | GET /config/GREETING 404 | (all) | – |
| S1 | secrets:178 | GET / 200 | (all) | – |
| S2 | secrets:182 | echo SMOKE_SECRET 200 | (all) | – |
| S3 | secrets:185 | body equals the generated secret | (all) | – |
| S4 | secrets:188 | echo SMOKE_SECRET_MISSING 500 | (all) | – |
| S5 | secrets:191-194 | body contains `required secret is not configured` | **`sanitized_internal_error(body)`** (all) | change 1 |
| S6 | secrets:195-198 | body lacks `SMOKE_SECRET_MISSING` | (all) | – |
| S7 | secrets:201 | echo API_KEY 400 | (all) | – |
| S8 | secrets:204-207 | body contains `only smoke-test secret names are allowed` | (all) | – |
| S9 | secrets:208-211 | body lacks `API_KEY` | (all) | – |
| O1 | key:532 | `<a> __KEY override returns staging` | /config/typed == `staging-blob` (axum, cloudflare, spin) | spin: changes 5 and 10 |
| O2 | key:558 | `<a> __KEY unset returns default` | == `default-blob` (axum, cloudflare, spin) | spin: change 10 |
| O3 | key:488-494 | fastly push with `--key app_config_staging` fails | CLI exits non-zero (fastly) | – |
| O4 | key:506 | fastly fixed local key returns default | == `default-blob` (fastly) | – |
| O5 | key:600-601 | exactly 1 line matches `edgezero_kind.*fastly_config_chunks` | `chunk_markers(toml).0 == 1` (fastly) | – |
| O6 | key:603-608 | some line contains `__edgezero_chunks.` | `chunk_markers(toml).1` (fastly) | – |
| O7 | key:621-622 | /config/typed contains `large-fastly-blob` | (fastly) | – |
| O8 | key:640-645 | `config diff --adapter spin` exits non-zero | **not ported by default** (D2). T12e restores it as exit code exactly 2 with the fake `spin` never invoked | change 8 |
| O9 | key:650-656 | `config push --adapter spin --key app_config_staging --yes` succeeds | exit 0 **and exactly one recorded `spin cloud key-value set` call carrying the envelope** (spin) | change 7 |
| G1 | guard:30-33 | `spin` on PATH | `pinned_tool` "spin is not installed" (`ci.rs:215`) | – |
| G2 | guard:43-47 | unreadable version fails closed | `spin_meets_floor` Err | – |
| G3 | guard:49-53 | MAJOR.MINOR ≥ 4.1 | `spin_meets_floor` Err | – |

**Implicit gates.** Each becomes an error that fails the adapter run. None is skipped.

| Old gate | Old site | Rust replacement |
|---|---|---|
| Ready within 60 s, process alive | kv:93-105, config:124-136, secrets:154-173 and 216-221, key:177-188 | `launch::start` requires `GET /` to return 200 with body `app-demo app` (`handlers.rs:108-110`) |
| Port already bound before boot | key:325-329 | `start` requires a refused connect before spawning |
| Port still serving after stop | key:95-106 | `stop` requires a refused connect within 10 s after `Process::finish` |
| `set -e` on builds and pushes | config:99-100, key:481-483, 513-515, 595-597 | `cli()` requires exit 0 |
| Secret seeding failure | key:468-476 | staging error |
| Missing tools | kv:48-51, 58-61 | error |
| `SKIP_<ADAPTER>`, `SKIP_SPIN_CLOUD_SMOKE`, floor auto-skip | key:404-417, 568, 635 | removed |

##### Changed assertions, with evidence

1. **S5, all adapters. The missing-secret 500 body is now sanitized.**
   - cfcbfd2f (#495) added `EdgeError::wire_message`
     (`crates/edgezero-core/src/error.rs:832-860`). It renders `Internal` as
     `internal server error` through `into_response_with_message` (`error.rs:446-482`), pinned by
     `server_error_wire_messages_do_not_expose_internal_diagnostics` (`error.rs:1275`).
   - Before that commit the body used `self.message()`, which gives `internal error: <source>`
     (`git show cfcbfd2f^:crates/edgezero-core/src/error.rs:271`).
   - The baseline axum log shows `bytes_written=76`, the length of
     `{"error":{"kind":"internal","message":"internal server error","status":500}}`. A Spin probe
     returned that exact body.
   - **New check:** the body parses to exactly that JSON value and does not contain
     `required secret is not configured`. The label is unchanged.
2. **Config, spin seeding: add `--yes`.**
   - `require_consent` (`crates/edgezero-cli/src/config.rs:1124-1149`) errors when there is no TTY.
   - It arrived in e4837232 (#269), the same commit that added the script line, so that line never
     ran unattended.
   - A probe exited 2 without `--yes` and 0 with it.
3. **Config C2-C6, spin: read `/_app-demo/config` instead of raw keys.**
   - `config push` writes one blob entry (`config.rs:1221`). `/config/{name}` reads raw keys
     (`handlers.rs:443-470`), and the Spin store reads keys verbatim
     (`crates/edgezero-adapter-spin/src/config_store.rs:5`).
   - After a push, a probe got `GET /config/greeting` → 404 `config key 'greeting' not found`. The
     key-override script already notes the raw route "would always 404 on the blob model"
     (key:519-521).
   - `/_app-demo/config` returns the envelope `data`
     (`crates/edgezero-core/src/introspection.rs:91-115`). The probe returned
     `{"api_token":…,"feature":{"new_checkout":false},"greeting":…,"service":{"timeout_ms":1500},…}`.
   - The greeting is `hello from app-demo` (`examples/app-demo/app-demo.toml:19`).
   - Raw keys stay on axum and fastly, which seed them, and on cloudflare (change 4).
4. **Config, cloudflare: add seeding; assertions unchanged.**
   - Since e4837232 the config store has been KV-backed. `wrangler.toml:27-30` says to seed it with
     `wrangler kv key put`, and the store does a raw-key KV `get` that allows dotted keys
     (`crates/edgezero-adapter-cloudflare/src/config_store.rs:1-18`, `92-109`).
   - The script never seeded it, so `/config/greeting` 404s.
   - **Fix:** three `wrangler kv key put --binding app_config <key> <value> --local` calls before
     boot, using the axum seed values (config:55-61).
5. **O1, spin: launch change; assertion unchanged.**
   - Spin does not pass host env to the component. A probe with host
     `EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=app_config_staging` got `default-blob`. With
     `spin up --env K=V` it got `staging-blob`.
   - The harness already delivers its nonce this way (`runners.rs:1739`).
6. **Fastly launch; assertions unchanged.**
   - The selected `VICEROY_BIN` serves a debug wasm built with `--features fastly`, instead of
     `fastly compute serve`.
   - That command's `[scripts].build` omits `--features fastly` (`fastly.toml:64`), and the crate's
     features are `default = []`.
7. **O9 is stronger.**
   - The fake `spin` must record exactly
     `cloud key-value set --app app-demo-adapter-spin --label app_config app_config_staging=<json>`.
   - The JSON must parse as an envelope whose `data.greeting` is `default-blob`
     (`push_cloud.rs:154-166`, spin `cli.rs:828-850`).
   - A probe recorded exactly this call.
8. **O8 is dropped by default.**
   - `config diff --adapter spin` does not detect Spin Cloud. A probe exited 0 with "store has no
     matching backend yet … all 5 leaves added", and the fake `spin` was not invoked.
   - The cause is in `run_config_diff_typed`: it builds `push_ctx` without the deploy command
     (`config.rs:693-696`), while push does pass it (`config.rs:1190-1192`). This has been so since
     e4837232, so O8 never passed.
   - Asserting exit 0 would enshrine the defect, so O8 is listed in the PR. An issue is drafted and
     filed only with the requester's approval at execution time.
   - **With T12e:** exit code exactly 2 (`config.rs:153`, `596`) and an empty recorder ("NO shell-out",
     spin `cli.rs:385-388`).
9. **General.**
   - Ports are ephemeral (`net::port()`) instead of fixed 8787/7676/3000.
   - Readiness also checks the root body.
   - Each adapter boots once for kv, config and secrets, not three times.
   - No leg writes into the tracked tree (T12b).
10. **Spin, staged runtime config only (default; D1).**
    - `stage_root` adds `path = ".spin/sqlite_key_value.db"` under `[key_value_store.app_config]` in
      the staged `runtime-config.toml`. The tracked file is unchanged.
    - Without that line, Spin 4.1.0 does not read the file `config push --local` writes. A probe had
      both keys present in it, yet `/config/typed` returned 503 `config_out_of_date`. With the line,
      the pushed blob was served.
    - This is listed in the PR. An issue covering the example, the template and the CLI default is
      drafted and filed only with the requester's approval at execution time. With T12f the staged
      edit is removed.

---

### Task T12a: Spin version floor in the pinned Spin tool check

**Files:**
- Modify: `crates/edgezero-test-harness/src/runners/ci.rs`. Add `spin_meets_floor`, and have
  `pinned_tool` call it when `name == "spin"`.
- Test: `crates/edgezero-test-harness/src/runners/ci.rs` (`mod tests`)

**Interfaces:**
- Consumes:
  - `pinned_tool(variable, name, repo, run, records) -> Result<PathBuf>` (`ci.rs:208-235`)
  - `repository_root()`
- Produces:
  - `pub(super) fn spin_meets_floor(version_output: &str) -> Result<()>`
  - T12b and T12c reach the floor through `pinned_tool("SPIN_BIN", "spin", …)`.

- [ ] **Step 1: Write the failing tests**
  ```rust
  #[test]
  fn spin_floor_accepts_4_1_and_newer() {
      for v in ["spin 4.1.0 (c0b3726 2026-08-25)", "spin 4.1", "spin 4.1.0-pre0 (x)",
                "spin 4.10.0", "spin 5.0.0", "spin 10.1.0"] {
          assert!(spin_meets_floor(v).is_ok(), "{v}");
      }
  }
  #[test]
  fn spin_floor_rejects_older_and_unreadable_versions() {
      for v in ["spin 4.0.9 (x)", "spin 3.6.3", "spin 0.0.0", "", "spin", "spin garbage",
                "spin v4.1.0", "4.1.0"] {
          assert!(spin_meets_floor(v).is_err(), "{v}");
      }
  }
  #[test]
  fn pinned_spin_meets_the_floor() {
      let pins = std::fs::read_to_string(repository_root().join(".tool-versions")).unwrap();
      let pin = pins.lines().find_map(|l| l.strip_prefix("spin ")).unwrap();
      assert!(spin_meets_floor(&format!("spin {pin}")).is_ok());
  }
  ```
- [ ] **Step 2: Run the tests to confirm they fail.**
  - Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml spin_floor`
  - Expected: a compile error, because `spin_meets_floor` is not found.
- [ ] **Step 3: Implement `pub(super) fn spin_meets_floor(version_output: &str) -> Result<()>` in `ci.rs`.**
  - Parse the second whitespace token of the first line, as `awk '{print $2}' | head -1` does.
  - Require MAJOR and MINOR to parse as `u32`. Ignore the patch and any suffix.
  - A failed parse returns `Err("could not read a Spin CLI version from `spin --version`")`.
  - `(major, minor) < (4, 1)` returns
    `Err("Spin CLI {v} is too old: spin-sdk 8 needs >= 4.1 for WASI HTTP 0.3")`.
  - In `pinned_tool`, call it on the version log when `name == "spin"`, before the exact-pin
    comparison.
- [ ] **Step 4: Run the tests to confirm they pass.** Run the Step 2 command. Expected: 3 passed.
- [ ] **Step 5: Record the old guard on the same fixtures.** It was already run on e0bf8402 with a
  fake `spin` on `PATH=<tmp>:/usr/bin:/bin`. Re-run it for the PR evidence:
  ```sh
  d=$(mktemp -d); for v in "spin 4.0.9 (x)" "spin 3.6.3" "" "spin garbage" "spin v4.1.0" "4.1.0" \
      "spin 4.1.0 (x)" "spin 4.1" "spin 4.1.0-pre0 (x)" "spin 4.10.0" "spin 10.1.0"; do
    printf '#!/bin/sh\necho "%s"\n' "$v" > "$d/spin"; chmod +x "$d/spin"
    PATH="$d:/usr/bin:/bin" bash -c '. scripts/spin_version_guard.sh; spin_meets_floor' 2>/dev/null; echo "[$v] -> $?"
  done; rm "$d/spin"; PATH=/usr/bin:/bin bash -c '. scripts/spin_version_guard.sh; spin_meets_floor' 2>/dev/null; echo "[absent] -> $?"
  ```
  Observed:
  - Exit 1: `[spin 4.0.9 (x)]`, `[spin 3.6.3]`, `[]`, `[spin garbage]`, `[spin v4.1.0]`, `[4.1.0]`,
    `[absent]`.
  - Exit 0: `[spin 4.1.0 (x)]`, `[spin 4.1]`, `[spin 4.1.0-pre0 (x)]`, `[spin 4.10.0]`,
    `[spin 10.1.0]`.

  Every Rust rejection fixture with an old analogue is rejected by the old guard too.
- [ ] **Step 6: Run strict Clippy and fmt** for the harness, using the commands in Global Constraints.
- [ ] **Step 7: Commit.**
  ```sh
  git add crates/edgezero-test-harness/src/runners/ci.rs
  git commit -m "Check the Spin CLI version floor with the pinned Spin tools"
  ```

---

### Task T12b: `--suite demo-smoke` (kv, config, secrets) for all four adapters, run from `--suite ci`

**Files:**
- Create: `crates/edgezero-test-harness/src/runners/demo_smoke.rs`. Holds the check tables, pure
  checks, `run`, `labels` and `validate`.
- Create: `crates/edgezero-test-harness/src/runners/demo_smoke/launch.rs`. Holds the builds,
  staging, runtime and CLI commands, and start and stop.
- Modify: `crates/edgezero-test-harness/src/runners.rs`. Add `mod demo_smoke;`.
- Modify: `crates/edgezero-test-harness/src/main.rs`:
  - Add `"demo-smoke"` to the suite list (`main.rs:92-111`) and to the help text (`main.rs:60-62`).
  - Require one explicit adapter, as for `ci` (`main.rs:137-140`).
  - In `run`, add the branch
    `else if args.suite == "demo-smoke" { runners::demo_smoke::run(adapter, &path, &mut records) }`
    (`main.rs:793`).
- Modify: `crates/edgezero-test-harness/src/fidelity.rs`:
  - Make `Case` and its fields `pub(crate)`.
  - Add `pub(crate) fn exchange_bytes(port: u16, case: &Case, cancelled: &AtomicBool, deadline: Instant) -> io::Result<(u16, Vec<u8>)>`.
  - `exchange` (`fidelity.rs:545-574`) becomes `exchange_bytes` plus its JSON parse, so there is
    still one HTTP client.
- Modify: `crates/edgezero-test-harness/src/runners/ci/platforms.rs`. Make `nested` `pub(super)` and
  add a `demo-smoke` phase before `ci-inventory` (`platforms.rs:475`).
- Modify: `crates/edgezero-test-harness/src/runners/ci.rs`. Add a `demo-smoke` phase with
  `.env("SPIN_BIN", &spin)` before `spin-ci-inventory` (`ci.rs:464`).
- Modify: `crates/edgezero-test-harness/src/evidence/cutover/reviewed_owners.json`. The edits above change three
  fingerprinted functions: `src/main.rs:parse_from`, `src/main.rs:run` and `src/runners/ci.rs:run`.
  `registered_executable_selectors_dispatch_and_controllers_retain_reviewed_ownership` fails until those three entries
  hold the new hashes. Take the values from that test's failure output, change only those entries, and list them in
  the PR as executable-owner changes that need explicit review.
- Modify: `.github/workflows/test.yml`:
  - Add `examples/app-demo/target/` to both "Cache Cargo dependencies" path lists (lines 28 and 499).
  - In adapter-wasm-tests, add `cargo fetch --locked --manifest-path examples/app-demo/Cargo.toml`
    to "Fetch dependencies (locked)" (line 662).
  - After line 729, add a cloudflare-only step "Bind lock-matched app-demo wasm-bindgen". It reads
    the `wasm-bindgen` version from `examples/app-demo/Cargo.lock` with the awk at line 721. Unless
    the binary already matches, it runs
    `cargo install wasm-bindgen-cli --version "$version" --locked --root "$RUNNER_TEMP/app-demo-wasm-bindgen"`.
    It then writes `APP_DEMO_WASM_BINDGEN_BIN=$RUNNER_TEMP/app-demo-wasm-bindgen/bin/wasm-bindgen`
    to `$GITHUB_ENV`.
- Modify: `crates/edgezero-test-harness/src/tooling/workflows.rs`. Add the two tests in Step 1. The existing
  `explicit_cargo_caches_are_the_sole_owners_in_both_workflows`, `viceroy_caches_are_isolated_exact_keyed_and_never_gate_readiness`
  and `every_adapter_uses_the_same_ci_and_local_suite_entrypoint` still pass unchanged: no job, cache step or suite
  step is added.
- Modify: `crates/edgezero-test-harness/README.md`:
  - Add "demo smoke" to each phase-table row (lines 24-27).
  - Add a "Demo smoke" paragraph covering the command, tools (including `APP_DEMO_WASM_BINDGEN_BIN`
    for Cloudflare), scratch locations, and that it gives no qualification credit.
- Modify: `crates/edgezero-test-harness/SUITES.md`. Add a new `### Demo Smoke` section with the label
  inventory, the per-adapter launch, and changes 1-6, 9 and 10.
- Test: `mod tests` in `demo_smoke.rs`, `launch.rs` and `main.rs`, and the tooling module.

**Interfaces:**
- Consumes:
  - From `main.rs`: `Process::spawn`, `Process::check_running` and `Process::finish` (`main.rs:389`,
    `576`); `executable`, `crate::CANCELLED`, `crate::token()`.
  - From `runners.rs`: `capture_command`, `built_executable`, `stage`, and
    `wrangler_runtime_config(package, main)` (`runners.rs:173-191`).
  - From the CI runners: `read_events`, `CI_ARTIFACT_RECORDS`, and `pinned_tool` (T12a).
  - `net::port()`, and `fidelity::exchange_bytes` (this task).
  - From T1 (`src/tooling/mod.rs`): `workflow`, `steps` and `run_text`.
  - T5 edits the same functions in `ci.rs` and `platforms.rs`, on different lines.
- Produces, in `demo_smoke.rs`:
  - `pub(crate) fn run(adapter: &str, run: &Path, records: &mut Records) -> Result<()>`
  - `pub(super) fn labels(adapter: &str) -> Vec<String>`, which T12c extends
  - `pub(super) fn validate(events: &[Value], adapter: &str) -> Result<()>`
- Produces, in `launch.rs`:
  - `pub(super) struct Demo { cli: PathBuf, artifact: PathBuf, runtime: PathBuf, path_prefix: Option<PathBuf> }`
  - `pub(super) fn prepare(adapter: &str, run: &Path, records: &mut Records) -> Result<Demo>`
  - `pub(super) fn stage_root(adapter: &str, demo: &Demo, dest: &Path) -> Result<StagedRoot>`.
    `StagedRoot { path: PathBuf }` removes `path` on drop.
  - `pub(super) struct Boot { smoke_secret: String, demo_api_token: bool, config_key: Option<&'static str> }`
  - `pub(super) fn runtime_command(adapter: &str, demo: &Demo, root: &Path, port: u16, boot: &Boot) -> Result<Command>`
  - `pub(super) fn cli(demo: &Demo, root: &Path, args: &[&str]) -> Command`
  - `pub(super) fn start(command: &mut Command, log: &Path, port: u16) -> Result<Process>`
  - `pub(super) fn stop(process: Process, port: u16) -> Result<()>`
  - `pub(super) fn demo_spin_manifest(source: &str, wasm: &Path) -> Result<String>`
  - `pub(super) fn demo_runtime_config(source: &str) -> Result<String>`

**Launch design.** Each choice reuses an existing launcher where it can.

- **Startup does not use `Process::start`.**
  - `Process::start` requires fixture identity (`startup::require_configured`,
    `startup.rs:102-109`), and `Launch::close` fails an unverified launch (`startup.rs:175-185`).
    app-demo carries no nonce.
  - `start` therefore follows the `ingress-fidelity` launcher (`fidelity.rs:436-452`):
    1. `Process::spawn`.
    2. Poll with a 60 s deadline until `GET /` returns `(200, b"app-demo app")`.
    3. Call `check_running` on every turn.
  - The root body check stands in for identity.
- **Cloudflare does not use `serve.cjs`.**
  - `serve.cjs` imports `convertV4MiniflareOptions` (`serve.cjs:26`, `150`). CI pins Wrangler
    4.83.0 with Miniflare 4.20260415.0 (`fixtures/request-fidelity/package-lock.json`), and that
    Miniflare's `npm pack` tarball contains 0 matches for the export.
  - CI never runs `serve.cjs` today. It also rejects bindings other than the two fixture keys
    (`serve.cjs:92`).
  - Cloudflare reuses the CI-proven `ingress-fidelity` launcher instead:
    `fixtures/request-fidelity/node_modules/.bin/wrangler dev --local --ip 127.0.0.1`
    (`fidelity.rs:420-433`) with `WRANGLER_SEND_METRICS=false` (`fidelity.rs:42`).
  - It runs after `npm ci` in that fixture, as `fidelity::build` does (`fidelity.rs:260`).
  - Wrangler 4.83.0 has `--var` and `--persist-to`; both were checked in its `npm pack` tarball.
- **Staged roots.**
  - The CLI runs from a staged manifest root, so nothing tracked is mutated. This replaces the old
    backup and restore logic (key:50-147).
  - Probes confirmed it: `config push --adapter fastly --local` from a copy changed only the copy,
    and `serve --adapter axum` from a copy got as far as "executing `cargo run -p
    app-demo-adapter-axum`". It then failed only on "could not find `Cargo.toml` … or any parent
    directory".
  - `stage_root` copies `examples/app-demo/{edgezero.toml,app-demo.toml}` and every adapter manifest,
    with these per-file treatments:

    | File | Treatment |
    |---|---|
    | `wrangler.toml` | `wrangler_runtime_config(package, staged_main)`, which strips `[build]` |
    | `spin.toml` | `demo_spin_manifest`, which rewrites the release `source` to the staged debug wasm |
    | `runtime-config.toml` | `demo_runtime_config` (change 10) |
    | `fastly.toml`, `axum.toml` | copied as is |

  - Each leg gets a fresh root named with `crate::token()`. `stage_root` fails if the destination
    exists, and `StagedRoot` deletes it on drop. CI reuses the run-dir name `demo-smoke` and caches
    `examples/app-demo/target/`, so a fixed name would bring back old state. The same rule applies
    to the Cloudflare build out-dir.
- **Where roots live.**
  - **Axum:** under `examples/app-demo/target/edgezero-demo-smoke/<token>/`, which is gitignored.
    `serve` runs Cargo with `current_dir` set to the manifest root (`adapter.rs:676-682`), and Cargo
    finds the workspace by walking up from there (shown by the probe's error text). The binary's cwd
    is the root, so `.edgezero/` lands there too.
  - **Other adapters:** `<run>/demo/<token>/`.
- **Builds.** `prepare` runs each build once, in the dev profile.
  - `app-demo-cli`: `cargo build --offline --locked --manifest-path examples/app-demo/Cargo.toml -p app-demo-cli --message-format=json-render-diagnostics`, located with `built_executable`.
  - Axum also prebuilds `-p app-demo-adapter-axum`.
  - Fastly: `-p app-demo-adapter-fastly --target wasm32-wasip1 --features fastly` → `target/wasm32-wasip1/debug/app-demo-adapter-fastly.wasm`.
  - Spin: `-p app-demo-adapter-spin --target wasm32-wasip2` → `…/debug/app_demo_adapter_spin.wasm`.
  - Cloudflare: in the crate dir, run
    `worker-build --dev --no-opt --out-dir ../../target/edgezero-demo-smoke/<token>/cloudflare-build -- --locked --offline`.
    Set `WASM_BINDGEN_BIN` to `APP_DEMO_WASM_BINDGEN_BIN` or to `wasm-bindgen` on PATH, after
    checking its `--version` against `examples/app-demo/Cargo.lock`. Set `ESBUILD_BIN` to
    request-fidelity's npm-locked esbuild.
  - Every artifact is `stage`d into the run dir.
- **Runtime commands** (port `P`):

  | Adapter | Command | Environment |
  |---|---|---|
  | axum | `<cli> serve --adapter axum`, cwd = root | `EDGEZERO__ADAPTER__HOST=127.0.0.1`, `EDGEZERO__ADAPTER__PORT=P` (parent env wins, `adapter.rs:640-646`), `EDGEZERO__SECRETS__SMOKE_SECRET`, plus `EDGEZERO__SECRETS__DEMO_API_TOKEN=resolved-token` and `EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY` when set |
  | fastly | `<VICEROY_BIN> serve --addr 127.0.0.1:P -C <root>/crates/app-demo-adapter-fastly/fastly.toml <staged wasm>` | `SMOKE_SECRET`, plus `DEMO_API_TOKEN_SECRET=resolved-token` when set |
  | spin | `<pinned spin> up --listen 127.0.0.1:P --from <root>/crates/app-demo-adapter-spin/spin.toml --runtime-config-file <root>/crates/app-demo-adapter-spin/runtime-config.toml`, plus `--env EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=<k>` when set; cwd = that crate dir | `SPIN_VARIABLE_SMOKE_SECRET`, `SPIN_VARIABLE_DEMO_API_TOKEN` |
  | cloudflare | `<wrangler> dev --local --ip 127.0.0.1 --port P --config <root>/crates/app-demo-adapter-cloudflare/wrangler.toml --persist-to <root>/crates/app-demo-adapter-cloudflare/.wrangler/state --var SMOKE_SECRET:<v>`, plus `--var demo_api_token:resolved-token` and `--var EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY:<k>` when set | `WRANGLER_SEND_METRICS=false` |

- **CLI commands.** `cli()` sets cwd to `root` and stdin to null.
  - For Cloudflare it also prepends `<run>/demo/bin` to `PATH`. That directory holds a `wrangler`
    symlink to the pinned request-fidelity Wrangler, because app-demo-cli shells out to bare
    `wrangler` (`crates/edgezero-adapter-cloudflare/src/cli.rs:530`, `604`, `946`).
  - The CLI's `.wrangler/state` is the runtime's `--persist-to`. Both read and write `<persist>/v3`,
    as `SUITES.md:291` describes.
- **Smoke boot.** Each adapter boots once for kv, config and secrets. Seeding before the boot:

  | Adapter | Seed |
  |---|---|
  | axum | write the flat `.edgezero/local-config-app_config.json` from config:55-61 into the root |
  | fastly | the tracked seeds, as is |
  | cloudflare | three `wrangler kv key put` calls (change 4) |
  | spin | `cli config push --adapter spin --local --no-env --yes` (change 2) |

  The checks then run in table order. Labels are prefixed `kv:`, `config:` and `secrets:`, so K1,
  C1 and S1 stay three separate labels.

- [ ] **Step 1: Write the failing tests**
  ```rust
  // demo_smoke.rs
  #[test]
  fn counter_increments_requires_consecutive_json_counts() {
      assert!(counter_increments(r#"{"count":1}"#, r#"{"count":2}"#));
      assert!(!counter_increments(r#"{"count":1}"#, r#"{"count":3}"#));
      assert!(!counter_increments(r#"{"count":2}"#, r#"{"count":2}"#));
      assert!(!counter_increments("", r#"{"count":1}"#));
      assert!(!counter_increments(r#"{"count":"1"}"#, r#"{"count":2}"#));
  }
  #[test]
  fn missing_secret_body_must_be_the_sanitized_internal_error() {
      assert!(sanitized_internal_error(r#"{"error":{"kind":"internal","message":"internal server error","status":500}}"#));
      assert!(!sanitized_internal_error(r#"{"error":{"kind":"internal","message":"internal error: required secret is not configured","status":500}}"#));
      assert!(!sanitized_internal_error("required secret is not configured"));
      assert!(!sanitized_internal_error(r#"{"error":{"kind":"internal","message":"internal server error","status":503}}"#));
  }
  #[test]
  fn validate_requires_every_label_once_and_passing() {
      let pass = |l: &str| json!({"event":"demo-smoke-check","adapter":"fastly","label":l,"status":"pass"});
      let all: Vec<Value> = labels("fastly").iter().map(|l| pass(l)).collect();
      assert!(validate(&all, "fastly").is_ok());
      assert!(validate(&all[1..], "fastly").is_err());
      let mut dup = all.clone(); dup.push(all[0].clone()); assert!(validate(&dup, "fastly").is_err());
      let mut failed = all.clone(); failed[3]["status"] = json!("fail"); assert!(validate(&failed, "fastly").is_err());
      assert!(validate(&all, "spin").is_err());
  }
  #[test]
  fn label_inventory_covers_the_kv_config_and_secrets_scripts() {
      for adapter in ["axum", "fastly", "cloudflare", "spin"] { assert_eq!(labels(adapter).len(), 25); }
  }
  // launch.rs
  #[test]
  fn demo_spin_manifest_replaces_the_release_component_path_once() {
      let source = fs::read_to_string(repository_root().join("examples/app-demo/crates/app-demo-adapter-spin/spin.toml")).unwrap();
      let staged = demo_spin_manifest(&source, Path::new("/run/artifacts/app_demo_adapter_spin.wasm")).unwrap();
      assert!(staged.contains(r#"source = "/run/artifacts/app_demo_adapter_spin.wasm""#));
      assert!(demo_spin_manifest("", Path::new("/x.wasm")).is_err());
      assert!(demo_spin_manifest(&format!("{source}{source}"), Path::new("/x.wasm")).is_err());
  }
  #[test]
  fn demo_runtime_config_persists_only_the_config_label() {
      let source = fs::read_to_string(repository_root().join("examples/app-demo/crates/app-demo-adapter-spin/runtime-config.toml")).unwrap();
      let staged: toml::Value = toml::from_str(&demo_runtime_config(&source).unwrap()).unwrap();
      assert_eq!(staged["key_value_store"]["app_config"]["path"].as_str(), Some(".spin/sqlite_key_value.db"));
      assert!(staged["key_value_store"]["sessions"].get("path").is_none());
      assert!(demo_runtime_config("").is_err());
  }
  #[test]
  fn stage_root_refuses_an_existing_destination() {
      let dir = tempfile::tempdir().unwrap();
      assert!(stage_root("fastly", &test_demo(), dir.path()).is_err());
  }
  #[test]
  fn runtime_commands_target_the_staged_app_demo() {
      let (demo, root) = (test_demo(), Path::new("/r"));
      let boot = Boot { smoke_secret: "s".into(), demo_api_token: true, config_key: Some("app_config_staging") };
      let args = |c: &Command| c.get_args().map(|a| a.to_str().unwrap().to_owned()).collect::<Vec<_>>();
      let fastly = runtime_command("fastly", &demo, root, 4100, &boot).unwrap();
      assert_eq!(args(&fastly), ["serve", "--addr", "127.0.0.1:4100", "-C",
          "/r/crates/app-demo-adapter-fastly/fastly.toml", "/run/artifacts/app-demo-adapter-fastly.wasm"]);
      assert!(fastly.get_envs().any(|(k, v)| k == "DEMO_API_TOKEN_SECRET" && v == Some("resolved-token".as_ref())));
      let spin = runtime_command("spin", &demo, root, 4100, &boot).unwrap();
      assert_eq!(args(&spin), ["up", "--listen", "127.0.0.1:4100",
          "--from", "/r/crates/app-demo-adapter-spin/spin.toml",
          "--runtime-config-file", "/r/crates/app-demo-adapter-spin/runtime-config.toml",
          "--env", "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=app_config_staging"]);
      assert!(spin.get_envs().any(|(k, v)| k == "SPIN_VARIABLE_SMOKE_SECRET" && v == Some("s".as_ref())));
      let cloudflare = runtime_command("cloudflare", &demo, root, 4100, &boot).unwrap();
      assert_eq!(&args(&cloudflare)[..6], ["dev", "--local", "--ip", "127.0.0.1", "--port", "4100"]);
      assert!(args(&cloudflare).windows(2).any(|w| w == ["--var", "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY:app_config_staging"]));
      let axum = runtime_command("axum", &demo, root, 4100, &boot).unwrap();
      assert_eq!(args(&axum), ["serve", "--adapter", "axum"]);
      assert!(axum.get_envs().any(|(k, v)| k == "EDGEZERO__ADAPTER__PORT" && v == Some("4100".as_ref())));
  }
  // test_demo(): Demo { cli: "/run/artifacts/app-demo-cli", artifact: "/run/artifacts/app-demo-adapter-fastly.wasm", runtime: "/bin/rt", path_prefix: None }
  // main.rs
  #[test]
  fn demo_smoke_requires_one_explicit_adapter() {
      let parse = |a: &[&str]| Args::parse_from(a.iter().map(|s| s.to_string()));
      assert!(parse(&["--suite", "demo-smoke"]).is_err());
      assert!(parse(&["--adapter", "all", "--suite", "demo-smoke"]).is_err());
      assert!(parse(&["--adapter", "spin", "--suite", "demo-smoke"]).is_ok());
  }
  // src/tooling/workflows.rs, with T1's `workflow`, `steps` and `run_text`
  #[test]
  fn demo_smoke_inputs_are_fetched_and_cached_in_both_suite_jobs() {
      let tests = workflow(".github/workflows/test.yml");
      for job in ["host-tests", "adapter-wasm-tests"] {
          let cache = steps(&tests, job).iter()
              .find(|s| s["uses"] == "actions/cache@v5" && s["with"]["path"].as_str().unwrap_or("").contains("~/.cargo/registry/"))
              .unwrap();
          assert!(cache["with"]["path"].as_str().unwrap().lines().any(|l| l.trim() == "examples/app-demo/target/"), "{job}");
      }
      let fetch = steps(&tests, "adapter-wasm-tests").iter().find(|s| s["name"] == "Fetch dependencies (locked)").unwrap();
      assert!(run_text(fetch).lines()
          .any(|l| l.trim() == "cargo fetch --locked --manifest-path examples/app-demo/Cargo.toml"));
  }
  #[test]
  fn cloudflare_demo_smoke_binds_the_app_demo_locked_wasm_bindgen() {
      let tests = workflow(".github/workflows/test.yml");
      let job = steps(&tests, "adapter-wasm-tests");
      let bind = job.iter().position(|s| s["name"] == "Bind lock-matched app-demo wasm-bindgen").unwrap();
      let suite = job.iter().position(|s| s["name"] == "Run adapter integration suite").unwrap();
      assert!(bind < suite);
      assert_eq!(job[bind]["if"], "matrix.adapter == 'cloudflare'");
      let run = run_text(&job[bind]);
      assert!(run.contains("examples/app-demo/Cargo.lock") && run.contains("APP_DEMO_WASM_BINDGEN_BIN="));
  }
  ```
- [ ] **Step 2: Run the tests to confirm they fail.**
  - Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml demo_smoke`
  - Expected: a compile error, because `demo_smoke` is unresolved.
  - Also run the two tooling tests by name. Expected: they fail on the missing cache path, fetch
    line and step.
- [ ] **Step 3: Implement** the signatures above, the `main.rs` and `fidelity.rs` edits, the two CI
  phases, the workflow edits and the docs.
  - Records:
    - Each check pushes one `demo-smoke-check` record.
    - Tool versions go in `event:"runtime"` records.
    - Builds go in `event:"demo-smoke-build"` records, not `event:"build"`, so the build-identity
      grouping in `evidence::summarize` (`evidence.rs:468-473`) is untouched.
    - `run` returns `Err` after the boot's checks complete if any check failed.
  - CI phase, in both `platforms.rs` and `ci.rs`:
    ```rust
    phase(adapter, "demo-smoke", &mut nested(adapter, "demo-smoke", &output.join("demo-smoke"))?, …)?;
    demo_smoke::validate(&read_events(…, CI_ARTIFACT_RECORDS)?, adapter)?;
    ```
- [ ] **Step 4: Run the tests to confirm they pass.**
  - Run the Step 2 command, then the full harness tests, Clippy and fmt. Expected: all pass.
  - Then, for each `a` in `axum fastly cloudflare spin`, run
    `CARGO_NET_OFFLINE=true VICEROY_BIN=<repaired> scripts/test_integration.sh --adapter $a --suite demo-smoke --output "$(mktemp -d)/run"`.
    Expected: the last line has `"exit_code":0`, and `events.jsonl` holds 25 passing
    `demo-smoke-check` records.
  - Then run `git status --short`. Expected: only this task's edits; the suite runs wrote nothing into the tree.
- [ ] **Step 5: Commit.**
  ```sh
  git add crates/edgezero-test-harness/src .github/workflows/test.yml crates/edgezero-test-harness/README.md crates/edgezero-test-harness/SUITES.md
  git commit -m "Run the app-demo kv, config and secrets smoke checks in every adapter CI suite"
  ```

**Open points:**
- The "Bind lock-matched app-demo wasm-bindgen" step installs `wasm-bindgen-cli` 0.2.129, a version CI does not install today. It is read from `examples/app-demo/Cargo.lock`, not from a CI pin, but it sits against "CI pins do not change". The plan owner decides.
- The Cloudflare demo leg has no local or CI evidence yet: the wasm-bindgen 0.2.129 step, worker-build `--dev` output and `wrangler dev` 4.83.0 on app-demo (compatibility date 2023-05-01) were never run end to end. If `--out-dir` rejects the relative path, stage from `build/` and delete it afterwards; app-demo's `build/` is not gitignored.
- Fastly evidence is CLI probes only; no local runtime boot was possible (Fastly CLI 16.0.0, stock Viceroy 0.21.0). The first full runs on the repaired Viceroy and in CI are the real test.
- `run_tests.sh`'s Cloudflare `ci` now needs a wasm-bindgen matching `examples/app-demo/Cargo.lock`, through `APP_DEMO_WASM_BINDGEN_BIN` or `PATH`. The README paragraph must say so.
- `wrangler dev` uses its default inspector port, as the fidelity launcher does, so two Cloudflare runs at once on one host could collide. CI time and the 60 s readiness deadline are unmeasured.

---

### Task T12c: Key-override, Fastly chunk-pointer and Spin Cloud legs

**Files:**
- Modify: `crates/edgezero-test-harness/src/runners/demo_smoke.rs`. Add the legs, `chunk_markers`
  and `spin_cloud_call`, and extend `labels`.
- Modify: `crates/edgezero-test-harness/src/runners/demo_smoke/launch.rs`:
  - `stage_root` gains an optional Fastly secret append for `demo_api_token` (key:287-292).
  - Add `fake_spin(dir: &Path) -> Result<(PathBuf, PathBuf)>`, which returns the recorder directory
    and the record path.
- Modify: `crates/edgezero-test-harness/SUITES.md`. Add O1-O9 and changes 5, 7 and 8 to the
  Demo Smoke section.
- Test: `demo_smoke.rs` `mod tests`

**Interfaces:**
- Consumes: everything T12b produced.
- Produces:
  - `fn chunk_markers(fastly_toml: &str) -> (usize, bool)`
  - `fn spin_cloud_call(record: &[u8]) -> Result<Value>`, which returns the envelope `data`.
  - With these, `labels()` gives axum 27, cloudflare 27, spin 28 and fastly 30.

**Legs.** Each leg gets a fresh `stage_root`, which reproduces the script's per-row reset
(key:445-462). Write three blob files to the run dir:

- `default.toml` and `staging.toml`, as at key:190-218.
- `large.toml`, whose greeting is `"large-fastly-blob-"` repeated 500 times (key:581).

The legs:

- **axum, cloudflare, spin:**
  1. `config push --adapter <a> [--local] --app-config default.toml --yes`. Axum takes no
     `--local` (key:391-396).
  2. Repeat it with `--key app_config_staging`.
  3. Boot with `config_key: Some("app_config_staging")` and `demo_api_token: true`. Check O1.
  4. `stop`.
  5. Boot again without the override. Check O2.
- **fastly:**
  1. Push the default blob.
  2. Push the staging blob with `--key`. It must exit non-zero (O3). The probe exited 2 with
     "Fastly uses logical config key `app_config`".
  3. Boot. Check O4.
  4. On a fresh root, push `large.toml`. Check O5 and O6 against the root's `fastly.toml`.
  5. Boot. Check O7.
- **spin cloud:**
  1. On a fresh root, set `PATH` to `<fake spin dir>:<PATH>`.
  2. Run `config push --adapter spin --key app_config_staging --yes --app-config default.toml`. It
     must exit 0, and `spin_cloud_call(record)` must hold `data.greeting == "default-blob"` (O9).
  3. The fake `spin` is generated into the run dir and holds no assertions. It is a `#!/bin/sh`
     script that appends `printf '%s\0' "$@"`, then a newline, to the record and exits 0.

- [ ] **Step 1: Write the failing tests**
  ```rust
  #[test]
  fn chunk_markers_count_pointer_lines_and_detect_chunk_keys() {
      let pointer = r#"app_config = '{"chunks":[],"edgezero_kind":"fastly_config_chunks"}'"#;
      let chunk = r#""app_config.__edgezero_chunks.ab.0" = 'x'"#;
      assert_eq!(chunk_markers(&format!("{chunk}\n{pointer}\n")), (1, true));
      assert_eq!(chunk_markers("greeting = \"hello from config store\"\n"), (0, false));
      assert_eq!(chunk_markers(&format!("{pointer}\n{pointer}\n")), (2, false));
  }
  #[test]
  fn spin_cloud_call_requires_one_exact_key_value_set() {
      let env = serde_json::to_string(&json!({"data":{"greeting":"default-blob"},"generated_at":"t","sha256":"s","version":1})).unwrap();
      let call = |pair: &str| ["cloud","key-value","set","--app","app-demo-adapter-spin","--label","app_config",pair]
          .iter().map(|a| format!("{a}\0")).collect::<String>() + "\n";
      let ok = call(&format!("app_config_staging={env}"));
      assert_eq!(spin_cloud_call(ok.as_bytes()).unwrap()["greeting"], "default-blob");
      assert!(spin_cloud_call(b"").is_err());
      assert!(spin_cloud_call(format!("{ok}{ok}").as_bytes()).is_err());
      assert!(spin_cloud_call(call(&format!("app_config={env}")).as_bytes()).is_err());
      assert!(spin_cloud_call(ok.replace("--label", "--labels").as_bytes()).is_err());
      assert!(spin_cloud_call(call("app_config_staging=not-json").as_bytes()).is_err());
  }
  #[test]
  fn label_inventory_matches_the_ported_scripts() {
      let counts: Vec<usize> = ["axum", "cloudflare", "spin", "fastly"].iter().map(|a| labels(a).len()).collect();
      assert_eq!(counts, [27, 27, 28, 30]);
  }
  ```
  This replaces T12b's `label_inventory_covers_the_kv_config_and_secrets_scripts`.
- [ ] **Step 2: Run the tests to confirm they fail.**
  - Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml demo_smoke`
  - Expected: compile errors for `chunk_markers` and `spin_cloud_call`, and the inventory reporting
    `[25, 25, 25, 25]`.
- [ ] **Step 3: Implement** the legs and the two pure functions.
  - `chunk_markers` returns two things:
    - the count of lines that contain `edgezero_kind` followed by `fastly_config_chunks`;
    - whether any line contains `__edgezero_chunks.`.

    This is a literal port of the greps. The real pointer line also contains `__edgezero_chunks.`;
    the probe saw 3 such lines.
  - `spin_cloud_call` splits the record into calls on newlines and splits each call's arguments on
    NUL. It requires:
    - exactly one call;
    - the seven-argument prefix;
    - an eighth argument of the form `app_config_staging=<json>`, where the JSON parses with `data`,
      `generated_at`, `sha256` and `version`.
- [ ] **Step 4: Run the tests to confirm they pass.**
  - Run the Step 2 command, then the full harness tests, Clippy and fmt. Expected: all pass.
  - Run T12b's four suite commands again. Expected: `exit_code` 0 with 27, 30, 27 and 28 passing
    records.
  - Run `git status --short`. Expected: only this task's edits; the suite runs wrote nothing into the tree.
- [ ] **Step 5: Commit.**
  ```sh
  git add crates/edgezero-test-harness/src crates/edgezero-test-harness/SUITES.md
  git commit -m "Port the app-demo config key override, Fastly chunk and Spin Cloud smoke legs"
  ```

---

### Task T12d: Record the old predicates, then delete the scripts

**Files:**
- Delete:
  - `scripts/smoke_test_kv.sh`
  - `scripts/smoke_test_config.sh`
  - `scripts/smoke_test_secrets.sh`
  - `scripts/smoke_test_config_key_override.sh`
  - `scripts/spin_version_guard.sh`
- Modify, comments only:
  - `crates/edgezero-adapter-spin/src/cli/push_sqlite.rs:61-62`: replace `spin_version_guard.sh`
    with "the harness's pinned Spin tool check".
  - `examples/app-demo/crates/app-demo-adapter-spin/spin.toml:22-24`: replace
    `smoke_test_secrets.sh` with "the harness demo smoke".
- Modify: `crates/edgezero-test-harness/src/tooling/workflows.rs`. Append the five deleted paths to `RETIRED_SCRIPTS`.

No workflow, `run_tests.sh`, `docs/guide`, `CLAUDE.md`, README or SUITES file calls these
scripts. Outside `docs/superpowers`, `git grep` finds only those two comments.

- [ ] **Step 1: Record the old predicates on the Rust fixtures.** All of these were already run on
  e0bf8402. Re-run them into a temp dir and paste the results into the PR evidence.
  - **Guard:** T12a Step 5.
  - **Counter pipeline** (kv:138-144):
    ```sh
    for p in '{"count":1}|{"count":2}' '{"count":1}|{"count":3}' '{"count":2}|{"count":2}' '|{"count":1}' '{"count":"1"}|{"count":2}'; do
      F=$(echo "${p%%|*}" | grep -o '"count":[0-9]*' | head -1 | cut -d: -f2); S=$(echo "${p#*|}" | grep -o '"count":[0-9]*' | head -1 | cut -d: -f2)
      [ -n "$F" ] && [ -n "$S" ] && [ "$S" -eq $((F + 1)) ] 2>/dev/null && echo true || echo false; done
    ```
    Observed: `true false false false false`. This matches the Rust test.
  - **Chunk greps** (key:600-603), run on the three `chunk_markers` fixtures written to files.
    Observed `pointer`/`chunks` counts: `1/1`, `0/0`, `2/0`. This matches `(1,true)`, `(0,false)` and
    `(2,false)`.
  - **S6 containment** (secrets:84) on `{"error":{"message":"SMOKE_SECRET_MISSING is missing"}}`.
    Observed: FAIL.
  - **Not re-run:**
    - The other HTTP checks are status or body equality and are mapped in the label table.
    - The old scripts already fail at baseline (3 of 13 passed; spec, Resolved Question 2).
      T12b and T12c's green runs are the replacement evidence.
- [ ] **Step 2: Delete the five scripts, edit the two comments and append the five paths to `RETIRED_SCRIPTS`.**
- [ ] **Step 3: Verify.**
  - Run `git grep -n "smoke_test_kv\|smoke_test_config\|smoke_test_secrets\|spin_version_guard\|SKIP_SPIN_CLOUD_SMOKE" -- ':!docs/superpowers'`.
    Expected: only the five `RETIRED_SCRIPTS` entries in `crates/edgezero-test-harness/src/tooling/workflows.rs`.
  - Run `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml` and
    `cargo test -p edgezero-adapter-spin`. Expected: both pass, including `retired_scripts_have_no_live_callers`.
- [ ] **Step 4: Commit.**
  ```sh
  git add -A scripts crates/edgezero-test-harness/src/tooling/workflows.rs crates/edgezero-adapter-spin/src/cli/push_sqlite.rs examples/app-demo/crates/app-demo-adapter-spin/spin.toml
  git commit -m "Remove the app-demo smoke scripts replaced by the harness demo smoke"
  ```

---

### Task T12e (opt-in, D2): Detect Spin Cloud in `config diff` and restore O8

**Pending the requester's decision (D2).** Do this only if the requester approves a production CLI change; the
spec's non-goal otherwise holds, and the default path (O8 dropped, listed in the PR) stands. If approved, run it after
T12d and before T13.

**Files:**
- Modify: `crates/edgezero-cli/src/config.rs`. In `run_config_diff_typed`, take the deploy command
  from the `adapter_entry` lookup at 685-693 and add
  `if let Some(deploy_cmd) = adapter_cfg.commands.deploy.as_deref() { push_ctx = push_ctx.with_manifest_adapter_deploy_cmd(deploy_cmd); }`
  after line 696. This mirrors `resolve_push_paths` (1190-1192).
- Modify: `crates/edgezero-test-harness/src/runners/demo_smoke.rs`. Add the O8 leg and label.
- Test: `crates/edgezero-cli/src/config.rs` (`mod tests`) and `demo_smoke.rs`.

- [ ] **Step 1: Write the failing tests**
  ```rust
  // crates/edgezero-cli/src/config.rs
  #[test]
  fn spin_cloud_diff_is_unsupported_with_exit_2() {
      let _lock = manifest_guard().lock().expect("manifest guard");
      let (dir, manifest_path, _) = setup_project(&spin_cloud_manifest(), FIXTURE_APP_CONFIG);
      write_minimal_spin_toml(dir.path());
      let diff_args = ConfigDiffArgs { adapter: "spin".to_owned(), app_config: None, exit_code: false,
          format: DiffFormat::Unified, key: None, local: false, manifest: manifest_path.clone(),
          no_env: true, runtime_config: None, store: None, staging: false };
      assert_eq!(run_config_diff_typed::<FixtureConfig>(&diff_args).expect("unsupported diff succeeds").code, 2);
  }
  // demo_smoke.rs: replace the inventory expectation with [27, 27, 29, 30]
  ```
- [ ] **Step 2: Run the CLI test to confirm it fails.**
  - Run: `cargo test -p edgezero-cli --lib spin_cloud_diff_is_unsupported_with_exit_2`
  - Expected: code 0, or an `Err` from the SQLite branch.
- [ ] **Step 3: Apply the one-line fix and add the O8 leg.**
  - The O8 leg runs before O9, in the same Spin Cloud root.
  - `config diff --adapter spin --format unified` must exit exactly 2, and the record must be empty.
- [ ] **Step 4: Run the tests to confirm they pass.**
  - `cargo test -p edgezero-cli`: expected pass.
  - The harness tests: expected pass.
  - The spin `--suite demo-smoke` run: expected 29 passing records.
- [ ] **Step 5: Commit.**
  ```sh
  git add crates/edgezero-cli/src/config.rs crates/edgezero-test-harness/src/runners/demo_smoke.rs
  git commit -m "Detect Spin Cloud in config diff and assert it in the demo smoke"
  ```

---

### Task T12f (opt-in, D1): Persist app-demo's Spin config label and drop the harness workaround

**Pending the requester's decision (D1).** Do this only if the requester approves changing the example; otherwise
the default path (the staged-root workaround of change 10) stands. If approved, run it after T12d and before T13.

**Files:**
- Modify: `examples/app-demo/crates/app-demo-adapter-spin/runtime-config.toml`. Add
  `path = ".spin/sqlite_key_value.db"` under `[key_value_store.app_config]`.
- Modify: `crates/edgezero-test-harness/src/runners/demo_smoke/launch.rs`. Delete
  `demo_runtime_config` and its test, so `stage_root` copies the file unchanged.

- [ ] **Step 1: Delete `demo_runtime_config` and switch `stage_root` to a plain copy.**
  - Run the spin `--suite demo-smoke`.
  - Expected: it fails on C2-C6, O1 and O2 with `/config/typed` 503 `config_out_of_date`, matching
    the probe.
- [ ] **Step 2: Add the `path` line.**
  - Run the spin suite again. Expected: exit 0.
  - Then, in `examples/app-demo`, run the harness tests and `cargo test --locked --workspace --all-targets`.
    Expected: pass.
- [ ] **Step 3: Commit.**
  ```sh
  git add examples/app-demo/crates/app-demo-adapter-spin/runtime-config.toml crates/edgezero-test-harness/src/runners/demo_smoke
  git commit -m "Persist the app-demo Spin config label where config push writes it"
  ```

---

### Task T13: Make the local runner reproduce the host-tests job

**Files:**
- Modify: `crates/edgezero-test-harness/src/tooling/local_runner.rs`:
  - Add the parity check and its tests.
  - The Viceroy test's expected last call becomes `cargo fetch`.
- Modify: `scripts/run_tests.sh` (add or align the step lines listed in Step 4)
- Modify: `crates/edgezero-test-harness/README.md` (append the parity sentence to the tooling paragraph T1 wrote)
- Modify: `crates/edgezero-test-harness/SUITES.md` (one paragraph after the one ending "Evidence tooling migration is separate.", currently line 647)
- Modify: `CLAUDE.md`:
  - Node version line 34.
  - The `run_tests.sh` paragraph, lines 202-206.
- Modify: `docs/superpowers/plans/2026-10-31-test-tooling-consolidation.md` (tick lines 72 and 73; nothing else)
- Test: `tooling::local_runner`

**Interfaces:**
- Consumes:
  - `workflow`, `parse_workflow`, `steps`, `run_text`, `repository_file`, `fake_tool`, `recorded_calls` (T1, `src/tooling/mod.rs`)
  - the `host-tests` job as T1-T12 leave it
- Produces:
  ```rust
  #[derive(Clone, Copy, Debug, PartialEq, Eq)]
  enum Reason { NeedsLinux, NeedsDocker, NeedsNetworkOrCredentials }
  /// Steps that only check out, cache, install toolchains, read pins into $GITHUB_OUTPUT or upload artifacts.
  /// Keyed by `name`, or by `uses` for unnamed steps.
  const SETUP: &[&str] = &["actions/checkout@v6", "Cache Cargo dependencies", "Retrieve Rust version",
      "Set up Rust tool chain", "Retrieve Node version", "Set up Node for test and contract guards",
      "Preserve native lifecycle evidence"];
  const NOT_RUN_LOCALLY: &[(&str, Reason)] = &[
      // rustup downloads the targets; run_tests.sh refuses to start until they are installed.
      ("Install wasm targets for generated-project checks", Reason::NeedsNetworkOrCredentials),
      // Downloads the release and verifies its attestation with the job's GH_TOKEN.
      ("Verify the pinned official celld release", Reason::NeedsNetworkOrCredentials),
      // Runs the official x86_64 Linux celld; the TLS proof compiles only on Linux.
      ("Generated native celld KV on the official release (TLS)", Reason::NeedsLinux),
  ];
  /// Comparable command lines of a CI `run` script or of run_tests.sh. Each line is trimmed. These are dropped:
  ///  - blank lines and `#` comments
  ///  - CI plumbing, which is only two shapes: a pure assignment whose value starts with `"$GITHUB_`
  ///    (`target="$GITHUB_WORKSPACE/…"`), and a line ending in `>> "$GITHUB_OUTPUT"`, `>> "$GITHUB_ENV"`
  ///    or `>> "$GITHUB_PATH"`
  /// Then a leading `run `, then a leading `env `, is removed. A leading `./scripts/` and any ` ./scripts/`
  /// become `scripts/`. The CI-only artifact argument ` --output "$run"` is removed. Whole lines are compared,
  /// never substrings, so a comment in run_tests.sh cannot satisfy a step.
  fn commands(script: &str) -> Vec<String>
  /// A step's id is its `name`, else its `uses`. A `run` step with neither yields "unnamed run step: {first command}".
  /// Every other host-tests step must fall into exactly one bucket:
  ///  - setup: listed in SETUP, and has `uses` or `commands(run)` is empty; else "setup step runs commands: {id}"
  ///  - allowlisted: listed in NOT_RUN_LOCALLY, and not fully reproduced; else "allowlisted step is reproduced locally: {id}"
  ///  - covered, checked per line:
  ///    - a command still containing `GITHUB_` or `${{` yields "ci-only reference: {id}: {line}"
  ///    - any other command, every `export K="V"` for a step env value without `${{`, and `cd DIR` for a
  ///      `working-directory` must appear as a whole line in commands(local); else "missing locally: {id}: {line}"
  /// Then "stale entry: {id}" for each SETUP or NOT_RUN_LOCALLY id that matches no step.
  fn parity_violations(workflow: &serde_json::Value, local: &str, setup: &[&str], allowlist: &[(&str, Reason)]) -> Vec<String>
  ```

Classification of every `host-tests` step today (`.github/workflows/test.yml:23-415`). "Added" means T13 adds
the step's lines to `run_tests.sh`. "Aligned" means `run_tests.sh` has the step in a different text and T13
makes it verbatim. "Unverified on macOS" means T13 Step 5 must run it before the bucket is final.

| Step | Bucket at T13 | Change before T13 |
| --- | --- | --- |
| `actions/checkout@v6`, Cache Cargo dependencies, Retrieve Rust version, Set up Rust tool chain, Retrieve Node version, Set up Node for test and contract guards, Preserve native lifecycle evidence | setup | - |
| Install wasm targets for generated-project checks | allowlist, network | - |
| Fetch dependencies (locked) | covered (added: the seven `cargo fetch --locked` lines, so the `--offline` lines work on a fresh clone) | - |
| No placeholder pins | - | removed by T2 (into `check`) |
| Build native test harness | covered (aligned: variable `target`, `--offline`; `$GITHUB_` lines are plumbing) | - |
| No legacy typed reads | - | removed by T3 |
| No legacy outbound API | - | removed by T6 |
| Outbound documentation contract | - | removed by T7 |
| CI tooling regressions | - | removed by T1 |
| Repository dependency and forwarding checks | covered (aligned: `run env CARGO_NET_OFFLINE=true scripts/test_integration.sh check`) | - |
| Outbound evidence tool contracts | covered (present) | - |
| Build strict public API documentation | covered (added, with `export RUSTDOCFLAGS="-D warnings"`) | - |
| Shared dependency pins agree | covered (added) | - |
| Nested AppConfig audit; Nested AppConfig checker tests | covered (added) | - |
| Lifecycle fixture host tests | covered (aligned: CI's five lines replace the local harness `cargo test`) | T1 removes its Node line |
| Run production hosting subprocess tests | covered (added; passes on macOS, 52 tests) | - |
| Check portable production handlers on WASM | covered (added, loop verbatim) | - |
| Shared outbound policy contracts | covered (added) | - |
| Run Axum integration suite | covered (aligned: `run env CARGO_NET_OFFLINE=true scripts/test_integration.sh --adapter axum --suite ci`) | - |
| Check opt-in lifecycle qualification fixtures | covered (added, with the two `export EDGEZERO_QUALIFICATION_*=` lines) | - |
| Run workspace tests | covered (present) | - |
| Native store dependency isolation; Geo dependency isolation | - | removed by T4 |
| Immutable core Geo outcome; Native Geo disabled implementation and policy unit contracts; Native Geo supplied-provider unit contract without built-in; Native Geo enabled implementation and managed dispatch unit contracts; Native Geo public examples | covered (added) | - |
| Native Geo real-peer hosting (loopback only) | covered (added; passes on macOS) | - |
| Native Geo disabled built-in hosting; Native Geo supplied provider without built-in (loopback only) | covered (added); unverified on macOS | - |
| Portable KV Geo and managed listener (loopback only) | covered (added) | T11 drops `node --test scripts/run_geo_kv_integration.test.mjs` |
| Spin KV operator loader | covered (added; needs `python3`) | - |
| Native AWS provider and startup contracts; Axum native AWS store unit tests; Native celld independent provider and startup contracts (all loopback only) | covered (added); partly verified on macOS (see Appendix: Verified Facts), rest unverified | T9 appends the `fleet_sentinels=` and `celld_fleet_proof` lines to the celld step |
| Bundled demo logging and fallback TCP contracts | covered (added: the remaining `demo_logging` line) | T1, T4 and T6 strip its `node --test` line to nothing |
| Run EdgeZero CLI tests | covered (added) | - |
| Adapter CLI dispatch tests | covered (added; replaces local "Fastly CLI Tests", which it subsumes) | - |
| Verify exact outbound capability matrices | covered (aligned: CI's four lines replace the local loop) | - |
| Cloudflare native bounded secret tests; Check feature compilation | covered (present) | - |
| Check native adapter feature matrices | covered (present: T5 already wrote `run env CARGO_NET_OFFLINE=true scripts/test_integration.sh check feature-matrix`, which `check` without a selector does not run) | T5 changes it |
| Generated native AWS startup; Generated native DynamoDB KV; Generated native celld startup and KV | covered (added, in a subshell exporting `EDGEZERO_GENERATED_TEST_TARGET_DIR="$ROOT_DIR/target"` for build reuse; the CI value has `${{` so parity does not require it); unverified on macOS | - |
| EdgeZero store service tests (renamed by T11 from "Native provider integration runner tests") | covered (added: `node --test services/celld-store/test/*.test.mjs`) | T8 and T9 remove their `scripts/*.test.mjs` files from it; T11 removes the two AWS test files and renames it |
| Verify the pinned official celld release | allowlist, network/credentials | - |
| Generated native celld KV on the official release (TLS) | allowlist, Linux | T8 replaces its Node runner with Rust proofs |
| Verify generated project builds and fallback TCP policy; Run app-demo workspace tests; Check app-demo wasm targets | covered (present; `cd examples/app-demo` satisfies `working-directory`) | - |

No `host-tests` step needs Docker. `NeedsDocker` is used only by a negative-control test. The Docker jobs
(`native-aws-emulator`, and T9/T11 local-only proofs) are outside `host-tests`.

- [ ] **Step 1: Write the failing tests** in `local_runner.rs`
  ```rust
  const SYNTHETIC: &str = r#"
  jobs:
    host-tests:
      steps:
        - uses: actions/checkout@v6
        - name: Version
          run: echo "v=1" >> "$GITHUB_OUTPUT"
        - name: Docs
          env:
            RUSTDOCFLAGS: -D warnings
            TARGET: ${{ github.workspace }}/target
          working-directory: examples/app-demo
          run: |
            cargo doc --offline --locked --no-deps
        - name: Suite
          run: |
            run="$GITHUB_WORKSPACE/out"
            CARGO_NET_OFFLINE=true ./scripts/test_integration.sh --adapter axum --suite ci --output "$run"
        - name: Linux proof
          run: cargo test -p proof
  "#;
  const SYNTHETIC_LOCAL: &str = "(\n  cd examples/app-demo\n  export RUSTDOCFLAGS=\"-D warnings\"\n  run cargo doc --offline --locked --no-deps\n)\nrun env CARGO_NET_OFFLINE=true scripts/test_integration.sh --adapter axum --suite ci\n# cargo test -p proof\n";
  const SYNTHETIC_SETUP: &[&str] = &["actions/checkout@v6", "Version"];

  #[test]
  fn run_tests_reproduces_every_host_tests_step_outside_the_allowlist() {
      assert_eq!(parity_violations(&workflow(".github/workflows/test.yml"),
          &repository_file("scripts/run_tests.sh"), SETUP, NOT_RUN_LOCALLY), Vec::<String>::new());
  }
  #[test]
  fn parity_accepts_a_reproduced_workflow() {
      let flow = parse_workflow(SYNTHETIC).unwrap();
      assert_eq!(parity_violations(&flow, SYNTHETIC_LOCAL, SYNTHETIC_SETUP, &[("Linux proof", Reason::NeedsLinux)]), Vec::<String>::new());
  }
  #[test]
  fn parity_rejects_a_step_the_local_runner_lacks() {
      let flow = parse_workflow(SYNTHETIC).unwrap();
      assert_eq!(parity_violations(&flow, SYNTHETIC_LOCAL, SYNTHETIC_SETUP, &[]),
          ["missing locally: Linux proof: cargo test -p proof"]);
  }
  #[test]
  fn parity_rejects_flag_drift() {
      let flow = parse_workflow(SYNTHETIC).unwrap();
      let local = SYNTHETIC_LOCAL.replace(" --no-deps", "");
      assert_eq!(parity_violations(&flow, &local, SYNTHETIC_SETUP, &[("Linux proof", Reason::NeedsLinux)]),
          ["missing locally: Docs: cargo doc --offline --locked --no-deps"]);
  }
  #[test]
  fn parity_requires_literal_step_env_and_working_directory() {
      let flow = parse_workflow(SYNTHETIC).unwrap();
      let allow = [("Linux proof", Reason::NeedsLinux)];
      let without_env = SYNTHETIC_LOCAL.replace("  export RUSTDOCFLAGS=\"-D warnings\"\n", "");
      assert_eq!(parity_violations(&flow, &without_env, SYNTHETIC_SETUP, &allow),
          ["missing locally: Docs: export RUSTDOCFLAGS=\"-D warnings\""]);
      let without_cd = SYNTHETIC_LOCAL.replace("  cd examples/app-demo\n", "");
      assert_eq!(parity_violations(&flow, &without_cd, SYNTHETIC_SETUP, &allow),
          ["missing locally: Docs: cd examples/app-demo"]);
  }
  #[test]
  fn parity_rejects_stale_and_disguised_exemptions() {
      let flow = parse_workflow(SYNTHETIC).unwrap();
      assert_eq!(parity_violations(&flow, SYNTHETIC_LOCAL, &["actions/checkout@v6", "Version", "Linux proof", "Removed"],
          &[("Gone", Reason::NeedsDocker)]),
          ["setup step runs commands: Linux proof", "stale entry: Removed", "stale entry: Gone"]);
      let local = format!("{SYNTHETIC_LOCAL}run cargo test -p proof\n");
      assert_eq!(parity_violations(&flow, &local, SYNTHETIC_SETUP, &[("Linux proof", Reason::NeedsNetworkOrCredentials)]),
          ["allowlisted step is reproduced locally: Linux proof"]);
  }
  #[test]
  fn parity_rejects_ci_only_references_and_unnamed_steps() {
      let flow = parse_workflow("jobs:\n  host-tests:\n    steps:\n      - name: Targeted\n        run: cargo test -p x --target-dir \"$GITHUB_WORKSPACE/target\"\n      - run: cargo test -p y\n").unwrap();
      let local = "run cargo test -p x --target-dir \"$GITHUB_WORKSPACE/target\"\nrun cargo test -p y\n";
      assert_eq!(parity_violations(&flow, local, &[], &[]),
          ["ci-only reference: Targeted: cargo test -p x --target-dir \"$GITHUB_WORKSPACE/target\"",
           "unnamed run step: cargo test -p y"]);
  }
  ```
  In `local_suite_requires_the_repaired_viceroy_before_any_long_step`, the expected last call becomes `("cargo", Some("fetch"))`.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml tooling::local_runner`
  Expected: compile error (`parity_violations`, `commands`, `Reason`, `SETUP`, `NOT_RUN_LOCALLY` not defined).

- [ ] **Step 3: Implement `commands` and `parity_violations` in `local_runner.rs`**
  - Violations are ordered by step order, then stale `SETUP` entries, then stale allowlist entries, as the tests expect.
  - Folded (`>-`) runs are already single lines after YAML parsing.

  Run the same command. Expected:
  - The six synthetic tests pass.
  - `run_tests_reproduces_every_host_tests_step_outside_the_allowlist` fails, listing the `missing locally: …` lines Step 4 adds.
  - `local_suite_requires_the_repaired_viceroy_before_any_long_step` fails (last call is still `cargo test`).

- [ ] **Step 4: Bring `scripts/run_tests.sh` to parity**
  The failing test's output is the to-do list. Copy each listed line from `test.yml` verbatim, keyed by step name:
  - Prefix simple commands with `run `.
  - Keep loops, multi-line quoted sentinel lists and `name=$(…)`/`name=$'…'` assignments exactly as CI has them.
  - A step with variables or `env:` goes in a `( … )` subshell, as CI runs each step in its own shell; the subshell holds its `export K="V"` lines.
  - Section titles are the CI step names.

  Ordering:
  1. Add the "Fetch dependencies (locked)" section right after the `VICEROY_BIN` check, before "Workspace Tests".
  2. Rename `harness_target` to `target`, and add `--offline` to the harness `cargo build`.
  3. Replace the local harness `cargo test --locked … --target-dir "$harness_target"` line with CI's five "Lifecycle fixture host tests" lines.
  4. Replace the local capability-matrix loop with CI's four lines.
  5. Replace "Fastly CLI Tests" with CI's "Adapter CLI dispatch tests" line.
  6. Use `run env CARGO_NET_OFFLINE=true` for `scripts/test_integration.sh check` and for all four `--suite ci` lines, matching CI.
  7. Keep T5's `run env CARGO_NET_OFFLINE=true scripts/test_integration.sh check feature-matrix` line under the
     "Check native adapter feature matrices" title. `check` without a selector does not run the feature matrix, so
     both lines are needed, as both CI steps are.

  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml` Expected: all pass, including the whole `tooling::` module.

- [ ] **Step 5: Prove the local runner on this host**
  - Run: `VICEROY_BIN=/abs/repaired/viceroy scripts/run_tests.sh 2>&1 | tee "$SCRATCH/run_tests.log"`
    Expected: `All tests completed successfully.`
  - Run each "unverified on macOS" step from the table on its own first; their exact commands are in `test.yml`.
  - A step that fails only because of the host OS (for example a loopback alias or `/proc`) moves to `NOT_RUN_LOCALLY` as `NeedsLinux`. Add a one-line comment naming the failing test. Record the log path for the PR.
  - Any other failure is a defect to report, not to allowlist. Never record a skipped or OS-failed step as a pass.

- [ ] **Step 6: Update docs**
  (T1 already deleted `scripts/package.json` and its lockfile; `retired_scripts_have_no_live_callers` and
  `script_tooling_package_and_its_install_steps_are_gone` keep them gone.)
  README: append to the tooling paragraph T1 wrote:
  ```markdown
  `scripts/run_tests.sh` runs every `host-tests` step of `.github/workflows/test.yml` except named setup
  steps and the allowlist in `src/tooling/local_runner.rs`. Each allowlist entry needs Linux, Docker, or
  network access or credentials. A harness test fails when the runner and the workflow drift apart.
  ```
  SUITES.md: insert after the paragraph ending "Evidence tooling migration is separate.":
  ```markdown
  `scripts/run_tests.sh` runs this `check` command and every other `host-tests` step, except setup steps
  and an allowlist limited to Linux-only, Docker-only and network or credential steps. The harness test
  `tooling::local_runner::run_tests_reproduces_every_host_tests_step_outside_the_allowlist` enforces it.
  ```
  CLAUDE.md:
  - Line 34 becomes: `- **Node.js**: 24.20.0 (docs site, Cloudflare local runtime, \`services/celld-store\` tests, hosted egress collector)`
  - Lines 202-203 ("The complete prescribed suite is … harness checks.") become:
    ```markdown
    The complete prescribed suite is `scripts/run_tests.sh`. It runs every step of the `host-tests` job
    in `.github/workflows/test.yml` except setup steps and an allowlist of Linux-only, Docker-only and
    network/credential steps (a harness test fails on drift), plus the four adapter integration suites.
    It needs Node and Python 3 on `PATH`, and the Cloudflare suite needs a `wasm-bindgen` matching
    `examples/app-demo/Cargo.lock` (`APP_DEMO_WASM_BINDGEN_BIN` or `PATH`). The `format.yml` gates (fmt,
    Clippy, docs lint) run separately.
    ```
    Keep the `VICEROY_BIN` and qualification sentences that follow.

  Consolidation plan: change `- [ ]` to `- [x]` on lines 72 and 73 only.

- [ ] **Step 7: Verify and commit**
  - Run the harness gates (Global Constraints) and `scripts/test_integration.sh check`. Expected: clean.
  - Commit:
    ```sh
    git add crates/edgezero-test-harness/src/tooling/local_runner.rs scripts/run_tests.sh \
      crates/edgezero-test-harness/README.md crates/edgezero-test-harness/SUITES.md CLAUDE.md \
      docs/superpowers/plans/2026-10-31-test-tooling-consolidation.md
    git commit -m "Run every host-tests step from the local test runner"
    ```

**Open points:**
- Still unrun on macOS while drafting: geo "disabled built-in hosting" and "supplied provider without built-in", the per-feature `edgezero-store-aws` lines, "Axum native AWS store unit tests", the other celld provider lines and the three generated-project steps. Older notes report `set_nonblocking` accept fixtures failing on macOS (os error 35). Step 5 runs them; no allowlist entry without a recorded failure.
- Steps are keyed by name. T5, T8, T9 and T11 reshape or rename steps; the failing parity output at T13 time is the authoritative to-do list.
- The local runner grows substantially (geo, AWS, celld and generated-project steps, plus a duplicate `-p edgezero-cli` run). That is the cost of the spec's parity goal.

---

## Appendix: Verified Facts

### T1 and T13 (tooling)

- Node baselines on this worktree, from `node --test --test-reporter=tap` with `EDGEZERO_TEST_HARNESS_BIN` set:
  - `ci_tooling.test.mjs` 41/41
  - `run_test_nonzero.test.mjs` 135/135, of which 41 are inventory cases: lines 610-703 (5 environments x 8) plus line 705
  - `qualify_response_egress.test.mjs` 2/2

  TAP saved at `/private/tmp/claude-501/s/841203402712/scratchpad/ci_tooling.tap` and `/private/tmp/claude-501/s/841203402712/scratchpad/nonzero.tap` (nonzero plus egress).
- `CARGO_BIN_EXE_<bin>` probe, cargo 1.98.1:
  - Compile error in the bin's unit tests.
  - Unset at runtime there.
  - Defined in an integration test.
  - `cargo test` reused the `cargo build` bin artifact; only the `--test` target was rebuilt.
  - Probe crate: `/private/tmp/claude-501/s/841203402712/scratchpad/binexe-probe`.
- `serde_yaml_ng 0.10.0`:
  - Rejects all seven malformed, duplicate-key and non-mapping inputs, including `duplicate entry with key "jobs"`.
  - Keeps `on` as a string key and `cache: "false"` as a string on the real `test.yml`.
  - Probe: `/private/tmp/claude-501/s/841203402712/scratchpad/yaml-probe`.
- The YAML→JSON precedent already exists at `src/evidence/cutover/ownership_tests.rs:304`. `automatic_ci` there pins the exact axum CI run text, including `--output "$run"`, which is why parity strips that argument instead of changing CI.
- The harness is bin-only (`src/main.rs`) with no `tests/` dir. Normal deps include `serde_json`, `sha2` and `tempfile`, and `serde_yaml_ng` is a dev-dep (`crates/edgezero-test-harness/Cargo.toml`). `crate::repository_root()` is at `src/main.rs:160`. Self-re-exec via `current_exe()` + `--exact` is an existing pattern (`src/fidelity/tests.rs:28`).
- Only `scripts/ci_tooling.test.mjs:18` imports `yaml`. Dependabot watches `/scripts` (`.github/dependabot.yml:37-42`).
- Collector:
  - `export function validateTarget` at `qualify_response_egress.mjs:46`.
  - Main guard at line 142.
  - `--execute-hosted` validates before requests but sends 26 HTTPS requests for a valid target.
  - The inline-import shim was probed, with exit codes 0/2/3: `/private/tmp/claude-501/s/841203402712/scratchpad/egress-probe.sh`.
- macOS host:
  - `/sbin/sha256sum` exists (needed by `ci_viceroy.sh:17`).
  - `/bin/bash` 3.2 `printf '%s\x1f'` emits U+001F.
  - `node` v24.20.0.
- `scripts/run_test_nonzero.sh`:
  - line 29 calls `"$EDGEZERO_TEST_HARNESS_BIN" acceptance --sentinels "$2" --command "$declared_command"`
  - line 30 `exact=1`
  - line 118 is the summary regex
- `scripts/ci_viceroy.sh:90` is the stock-identity recheck.
- These passed on this macOS host, run with a scratch `CARGO_TARGET_DIR`:
  - "Run production hosting subprocess tests": `52 passed`, exit 0. Log: `/private/tmp/claude-501/s/841203402712/scratchpad/hosting.log`.
  - "Native Geo real-peer hosting": both `run_test_nonzero.sh` lines, exit 0.
  - From "Native AWS provider and startup contracts": the `edgezero-store-aws --all-features --lib` line (120 passed) and the `native_aws_startup` sentinel line, exit 0.
  - From "Native celld independent provider and startup contracts": the mixed-sentinel line, exit 0.

  Logs and per-step exit codes: `/private/tmp/claude-501/s/841203402712/scratchpad/macos-steps/`.
- `crates/edgezero-cli/tests/celld_generated_proof.rs`:
  - The official TLS proofs are `#[cfg(target_os = "linux")]`.
  - `generated_celld_default_off_kv_restart` is `cfg(unix)`, so it is local on macOS.

- No ready inventory command names a script this plan deletes; only the five planned `EZ-25/acceptance` legs do (checked over all 514 legs).
- Outside `H/src/tooling/`, the only harness reader of `test.yml` is `H/src/evidence/cutover/ownership_tests.rs`. Its `automatic_ci` pins the four `--suite ci` step texts, which no task edits. `canonical_ci_and_qualification_owners_cover_every_ready_command_without_scope_promotion` needs each ready non-launcher command as a `host-tests` run line, and none of the lines this plan deletes is one. The `before` strings of `executable_mutations_cannot_be_replaced_by_comments_or_constant_fragments` in `main.rs:parse_from` survive T12b's additions. So no task edits `ownership_tests.rs`; only `reviewed_owners.json` changes (T5, T12b).
- The only harness source references to a deleted script are `src/runners/ci.rs:297` and `src/runners/ci/platforms.rs:403` (T5).

### T2–T5 (small static checks)

- `H/src/checks.rs`:
  - module list at 13–16;
  - selection test at 21–29;
  - `Selection` and `select()` at 92–115, whose two error strings carry the usage list;
  - help at 117–127;
  - `run_at()` at 129–147, where `image_optimizer::invalidate` runs first (the
    `an_earlier_aggregate_failure_clears_previous_focus_success` test depends on that);
  - `output`/`output_until` at 149–198, with cancellation polling, a deadline, an output
    cap, diagnostics and process cleanup.
- `H/src/main.rs`:
  - The test `static_check_help_runs_without_provider_tools_or_fixture_output` (base line
    1301) asserts `output.contains("check [all|dependencies|forwarding|image-optimizer]")`.
  - Lines 748–755 dispatch `check` and install the ctrlc handler.
  - The test `dependency_checks_share_one_metadata_snapshot_per_workspace` (1450–1484) runs
    `check dependencies` under a `CARGO` wrapper with a 30 s deadline. It asserts exactly 4
    cargo calls. That is why the geo and native-store checks must be their own selectors and
    must not join `Selection::Dependencies`.
  - Every other `static_check_command` caller uses `--help` or `unknown`, so none runs `all`.
- `H/src/checks/dependencies.rs`:
  - `audit` (5–84) and `audit_map_features` (86–101) consume `cargo metadata` JSON and an
    inverted feature tree;
  - `run` resolves `CARGO` env or `cargo` (118) and caps output at 16 MiB (135, 158).
- `H/src/runners/ci.rs`:
  - `phase` (165–174) runs one `Command` under `Process` supervision, with log
    `{name}.log` and a `ci-phase` record;
  - Spin `feature-matrix` at 291–302;
  - `ci_cargo_command` keeps PATH `cargo` (9–18).

  `H/src/runners/ci/platforms.rs:399–406` is the Cloudflare/Fastly `feature-matrix` phase.
  In `--suite ci`, the capped `read_events` calls read nested-suite artifacts (`ci.rs:257`,
  `278`, `426`), produced by subprocess suites with their own output directories. The
  capped readers that read their own `records.path` (`overflow.rs:49`,
  `wire/transport.rs:773`, `wire/batch_recovery.rs:251`) run only inside their own suites
  (`runners.rs:414`, `1508`; `wire.rs:1004–1056`), never with the CI suite's `Records`.
  Nothing reads `ci-phase` records.
- `.github/workflows/test.yml` steps (base line numbers), all in `host-tests`:
  - `if: matrix.suite == 'workspace'`: `No placeholder pins` (80–82), `No legacy typed reads`
    (91–93), `Repository dependency and forwarding checks` (111–113), `Native store
    dependency isolation` (204–206), `Geo dependency isolation` (208–210), `Check native
    adapter feature matrices` (348–353).
  - `if: matrix.suite == 'cli'`: `Bundled demo logging and fallback TCP contracts`
    (309–313; its `node --test` line includes `scripts/portable_dependency_checks.test.mjs`).
- `scripts/run_tests.sh:60` runs `scripts/test_integration.sh check`. Lines 77–80 loop the
  feature matrix. It runs none of the four standalone guards in T2–T4.
- `scripts/ci_tooling.test.mjs` tests T1 ports that T4/T5 touch:
  - native-store fake-cargo test at 60–92;
  - entrypoint test with the vacuous `doesNotMatch` at 351–379 (359–362);
  - single-owner token test at 402–426;
  - fetch-order and removed-checker-name test at 428–463.
- `crates/edgezero-core/tests/canonical_form_pins.rs:4` names the deleted placeholder script.
- Pin files today: `crates/edgezero-core/tests/canonical_form_pins.rs` and
  `H/fixtures/request-fidelity/src/spin.rs`, which is in scope because `spin` contains
  `pin`.
- `crates/` and `examples/` hold 464 `.rs` files, 15 of them under the local `target/` dirs.
  No symlinks exist there, tracked or untracked.
- All six old scripts pass on base. Local timings: geo 5.3 s, native store 5.7 s, the grep
  gates under 1 s.
- All recorded mutation outcomes in T2–T5 were produced on base e0bf8402 (macOS, BSD grep
  2.6.0, which supports `\|` and `\s` like GNU grep). The T4 driver over the T4 table reports
  `mismatches: 0`.
- `regex`:
  - The root `Cargo.lock` pins `regex 1.13.1`, `regex-automata 0.4.18` and
    `regex-syntax 0.8.11`.
  - The harness lock has none of them (it has `memchr 2.8.1`).
  - Adding `regex = "=1.13.1"` and pinning automata/syntax with `--precise` resolved and
    built `--offline --locked` in a scratch copy.
- `portable_dependency_checks.test.mjs` has 21 Node cases (5 + 10 + 1 + 3 + 2).

### T6–T7 (large static checks)

**Old scanner scope and behavior**
- Old scanner scope:
  - 10 `scan` calls at `scripts/check_outbound_legacy_api.sh:1135-1197`;
  - built patterns at `:1208-1230`;
  - 17 active surfaces at `:1093-1111`;
  - the tuple scanner lists files with `git ls-files -z` (`:155`);
  - the forms scanner lists them with `git ls-files --cached --others --exclude-standard -z`
    (`:1067-1077`), so it also reads untracked, non-ignored files;
  - allowlist at `:184-187`.

  A fake-`git` run recorded 14 calls: 12 `grep -nE` and 2 `ls-files`. The sorted argv digest is
  `4b9c20b2…18baa`, and the digest of the 12 patterns is `5d4a3e02…0d913`.
- Both old checks pass on 2bf40217. The scanner takes 1.7 s and the docs checker 0.3 s.
- The docs checker reads exactly 51 relative paths. This was traced by wrapping `fs.readFileSync`;
  the sorted digest is `2ae0597e…6b579`.
- The 517 assertions and 177 self-test cases were counted from list ranges, for example
  `mjs:411-445` (35 redirect fragments), `:2212-2240` (28 stale spec fragments),
  `:2358-2370` (13 stale versions × 7 files) and `:2531-2558` (28 response-egress fragments).

**Harness facts**
- `checks::output` (`src/checks.rs:149-195`) calls `wait_success`, so `git grep` exit 1 would be an error.
- The help assertion is at `src/main.rs:1301`.
- `reviewed_owners.json` fingerprints only these functions, and T6/T7 touch none of them:
  - `src/main.rs`: `parse_from`, `run` and two outbound tests
  - `src/runners.rs`: `fastly`, `provider`
  - `src/runners/{ci,lifetimes,wire}.rs`: the listed functions

  The help test is not fingerprinted.
- Planned inventory rows need only a nonempty `command` (`catalog.rs:443-456`).
  - `sentinels()` reads ready rows only (`catalog.rs:665-673`).
  - `canonical_ci_and_qualification_owners_cover_every_ready_command_without_scope_promotion`
    reads ready rows only (`ownership_tests.rs:619-680`).
  - The reviewed-leg digest hashes leg keys only (`catalog.rs:385-390`).
- The inventory file's own sha256 is pinned at `reviewed_tests.rs:103`. The spec does not
  mention this pin. In a scratch copy with the five edits:
  - That test fails until the pin is changed to `63841e29…`, then passes. No
    `pre_separation_inventory` mapping is needed.
  - `acceptance --manifest` reports `valid-inventory` with planned 215.
  - `acceptance --coverage` exits 0.
- No other inventory reader pins command counts or planned-row commands; each filters to ready
  rows or a fixed environment:
  - `src/main.rs:936` (existence only)
  - `src/runners/ci.rs:431` and `validate_markers` (`unit/spin`, ready only)
  - `src/startup/build_identity.rs:383` (a content input to the build identity, not pinned)
  - `scripts/ci_tooling.test.mjs:338` (existence)
  - `scripts/run_test_nonzero.test.mjs:586-640` (ready rows of five environments)

  The spec's "219/199 commands" are descriptive; the edits make them 223/200, and nothing asserts
  either number.
- Non-inventory mode of `run_test_nonzero.sh` accepts `name == sentinel` or a name ending in
  `::sentinel` (`:62-70`). The 05b command form was run against an existing harness test (exit 0)
  and against the missing sentinel ("selected test suite contains zero tests").

**Regex and text facts**
- In regex 1.13.1 (scratch crate), `(?-u:\b)` compiles in a `&str` regex and matches `éfoo` where
  Unicode `\b` does not. `(?-u:\W)` is rejected.
- The harness lock has no `regex`; the root lock pins 1.13.1.
- No tracked file under the scanned roots contains `\r`, U+2028/2029, U+FEFF, U+0085 or other
  non-ASCII spaces (checked with `grep -P`). The JavaScript/Rust line-terminator residuals are
  therefore unexercised today.
- The only lookaheads are at `mjs:542`, `:843` and `:848`. The legacy script has none.
- In the docs checker, `\S` appears only inside `[\s\S]`. `\b`, `\s` and `\w` are the only class
  escapes in either script.

### T8–T11 (provider proofs)

#### Node → Rust case counts

| Converted file | Node cases | Rust cases (non-ignored, owning file) |
| --- | --- | --- |
| `run_native_celld_integration.test.mjs` | 9 | 5 in `celld_generated_proof.rs` + 2 proxy tests in `celld_tls_proxy.rs` + 1 workflow assertion |
| `run_celld_store_fleet_proof.test.mjs` | 12 | 8 in `celld_fleet_proof.rs` + 5 in `owned_resources.rs` |
| `native_aws_test_admin.test.mjs` | 9 | 7 in `native_aws_emulator_proof.rs` + 4 in `local_aws.rs` |
| `run_native_aws_integration.test.mjs` | 9 | 2 in `native_aws_emulator_proof.rs` + 1 in `owned_resources.rs` (published ports) + 1 workflow assertion |
| `run_geo_kv_integration.test.mjs` | 8 | 7 in `geo_kv_integration.rs` |

Baseline: on 2026-12-09, macOS, with `TMPDIR` in scratch, all 47 Node cases passed.

- `scripts/celld_store_tls_terminator.mjs` callers:
  - `crates/edgezero-cli/tests/celld_generated_proof.rs:801-823` spawns `node` and waits for `"listening on "`;
  - `scripts/run_geo_kv_integration.mjs:19` imports `start`;
  - `scripts/run_celld_store_fleet_proof.test.mjs:12` imports `parseArgs`.
  - The terminator defaults to `listen 127.0.0.1:0` (`celld_store_tls_terminator.mjs:21`), and its close handlers are at lines 38-45.
- `run_geo_kv_integration.mjs:20-21` imports `fixtureClient` and `publishedEndpoint`.
- CI wiring in `test.yml`:
  - the geo runner test runs at line 259;
  - the Node provider tests and the celld-store service tests run in one step at line 375;
  - the TLS runner runs at line 399, after `CELLD_BIN` is exported at line 393;
  - the AWS runner runs at line 475, with the Node setup at lines 460-467.
- `crates/edgezero-store-aws/tests/dynamodb_records_local.rs:68-117` takes its endpoint only from
  `EDGEZERO_AWS_TEST_DYNAMODB_ENDPOINT` and re-execs itself with a scrubbed env. The ignore reasons are at lines 268 and 449.
- `stock_records_interop.rs:67-85` already checks the absolute path, `celld 0.6.3` and a pinned SHA-256 (`eb0a8158…`).
  It does not check `--help`. Its `LocalService` already group-kills on drop (lines 56-63).
- Root lints are `restriction = deny`, `pedantic = warn` (`Cargo.toml:146-151`). `examples/geo-kv-prototype/Cargo.toml`
  has no `[lints]`. `clippy.toml` at the root applies to both, since Clippy searches parent directories. There is no
  `rustfmt.toml` anywhere.
- Shared `#[path]` precedents:
  - `crates/edgezero-cli/tests/demo_logging.rs:4-6` and `generated_project_builds.rs:18`;
  - inner `#![allow(dead_code, reason = …)]` at `crates/edgezero-adapter-spin/tests/support/request.rs:1-4`.
- Locked versions in root `Cargo.lock`: rustls 0.23.46, tokio-rustls 0.26.4, rustls-pki-types 1.15.1, tokio 1.53.1,
  base64 0.22.1. rcgen is absent.
- Locked versions in the geo `Cargo.lock`: rustls 0.23.46, tokio-rustls 0.26.6, tokio 1.54.1 with tokio-macros, mio,
  socket2 and signal-hook-registry, httparse 1.10.1, base64 0.22.1/0.23.1, aws-lc-rs 1.19.0.
- Both lockfiles contain `rustls-platform-verifier`.
- The edgezero-store-celld `records` feature implies `kv`, which enables optional tokio, reqwest, sha2, base64 and
  getrandom (`crates/edgezero-store-celld/Cargo.toml:15-27`). In a workspace build only default features are on (no
  kv/records, checked with `cargo tree -e features -i edgezero-store-celld`), so `stock_records_interop` and the new
  fleet test compile to nothing under `cargo test --workspace`.
- `services/celld-store/src/index.js:29-45` contains `LIMITS` and `applyWindowMs: 10_000` (line 38). The mutation ID
  must match `^[A-Za-z0-9_-]{22}$` (line 497).
- `run_test_nonzero.sh` appends `-- [--ignored] --list` itself (lines 52-56 and 85-87), so the commands it wraps cannot
  carry `--test-threads`. Serialization is a static `Mutex` in each proof file.
- A scratch crate run on macOS confirmed that `RUST_TEST_NOCAPTURE=1 scripts/run_test_nonzero.sh --ignored <t> cargo test`
  prints the test's stdout and exits 0.
- None of the provider test names appears in the harness acceptance inventory: a grep of `src/` and `acceptance/`
  found none.
- Live doc callers:
  - `docs/guide/native-celld-stores.md:259-270`;
  - `docs/guide/native-aws-stores.md:251-271`;
  - `docs/guide/native-geo.md:113-131`;
  - `services/celld-store/README.md:103`.
- `CLAUDE.md`, the harness README and `SUITES.md` name none of these scripts.
- `openssl req … -addext` works with macOS LibreSSL 3.3.6. It was run in scratch.

### T12 (demo smoke)

**Harness launchers**

- `Process::start` requires fixture identity (`main.rs:439-468`, `startup.rs:102-109`), and
  `Launch::close` fails an unverified launch (`startup.rs:175-185`).
- `Process::spawn` (`main.rs:389`) with `finish` (`main.rs:576`) terminates the whole process group:
  TERM, then KILL after 5 s.
- `provider_build`, `provider_command` (`runners.rs:1568-1741`) and `fastly_command`
  (`runners.rs:227-245`) are bound to the fixture:
  - `fixture-{name}` paths;
  - nonces from `startup::command`;
  - fixture needles in `spin_manifest` (`runners.rs:1742-1762`);
  - a nonce config store in `fastly_command`.
- None of them can target app-demo unchanged. The reusable pieces are `stage`, `built_executable`,
  `capture_command`, `wrangler_runtime_config`, `executable`, `net::port`, and fidelity's
  spawn-and-poll launcher.
- `serve.cjs` requires Miniflare 5's `convertV4MiniflareOptions` (`serve.cjs:26`).
- CI has one Wrangler: request-fidelity's 4.83.0, with Miniflare 4.20260415.0. `npm pack` of that
  Miniflare contains 0 matches for the export.
- CI starts a Cloudflare runtime only through fidelity's `wrangler dev --local`
  (`fidelity.rs:420-433`, `platforms.rs:404-414`).

**App-demo adapters and the CLI**

- The Cloudflare CLI calls bare `wrangler` with cwd set to the `wrangler.toml` directory
  (`crates/edgezero-adapter-cloudflare/src/cli.rs:530-541`, `946-948`).
- The Cloudflare config store does a raw KV `get` (`config_store.rs:92-109`). The worker reads the
  `__KEY` override through `env.var` (`lib.rs:126-151`).
- app-demo locks wasm-bindgen 0.2.129. Root, reusable-app and request-fidelity lock 0.2.128, and CI
  installs only CLIs matching 0.2.128 (`test.yml:561-583`, `718-729`).
- worker-build 0.8.5 has `--dev`, `--no-opt` and `--out-dir` (`worker-build --help`).
- `serve --adapter axum` runs Cargo in the manifest root (`adapter.rs:676-682`). A staged copy got
  as far as executing `cargo run`, then failed on Cargo discovery "in … or any parent directory".
- Parent env `EDGEZERO__ADAPTER__PORT` wins over the manifest port (`adapter.rs:640-646`).

**Probes on e0bf8402, scratch roots only**

- Spin 4.1.0, with the app-demo release wasm:
  - Host env does not reach the component; `--env` does.
  - A label without `path` does not see the CLI's `.spin/sqlite_key_value.db`.
  - With `path` set, `/config/typed` and `/_app-demo/config` serve the pushed blob.
  - The missing-secret body is the sanitized JSON.
- Spin Cloud, with a fake `spin` on PATH:
  - `config diff --adapter spin` exits 0 and makes no `spin` call.
  - `config push --key app_config_staging --yes` exits 0 and records the expected eight-argument call.
- Fastly:
  - The default push exits 0.
  - The push with `--key` exits 2.
  - The large push writes 1 pointer line and 3 lines containing `__edgezero_chunks.`.

**Wiring**

- `ci` dispatch is at `main.rs:793`.
- Spin's `ci` returns at `ci.rs:464` without calling `platforms::run`.
- Exit codes: a fail is 1, unsupported is 2 (`main.rs:820-832`).
- `run_tests.sh:86-89` runs all four `--suite ci`.
- host-tests already fetches the app-demo lock (`test.yml:73`); adapter-wasm-tests does not
  (`test.yml:662-667`).

## Appendix: Spec Deltas

Each line is a place where the plan deviates from or extends the spec.

- **TLS proxy location (T8):** `crates/edgezero-cli/tests/support/celld_tls_proxy.rs`, not inline in `celld_generated_proof.rs`, because the geo runner also used the terminator and T11 includes the file.
- **TLS proxy tests (T8):** use the committed DER fixtures in `crates/edgezero-store-celld/src/fixtures/`, so `cargo test --workspace` needs no `openssl`. Only the Linux celld proofs and the ignored geo proof run `openssl`, as before.
- **`run_test_nonzero` port (T1):** an integration target, `H/tests/run_test_nonzero.rs`, not a `src/tooling/` module. 41 cases need `env!("CARGO_BIN_EXE_edgezero-test-harness")`, which exists only for integration targets.
- **Tooling package (T1):** `scripts/package.json`, its lockfile and the npm `/scripts` Dependabot entry are deleted in T1, as soon as their only importer is gone. T13 only relies on that.
- **Replaced Node cases (T1):** "tooling dependencies are locked…" and "tooling install failure prevents…" lose their subject. They become `script_tooling_package_and_its_install_steps_are_gone` and `tooling_guards_run_in_the_workspace_harness_tests_ci_and_locally`.
- **Egress collector test (T1):** drives `validateTarget` through an inline ES-module import shim, with no network and no edit to the collector.
- **Retired-name guard (T1, extends):** `RETIRED_SCRIPTS` and `retired_scripts_have_no_live_callers` fail if a deleted script exists again or is named by a workflow, `run_tests.sh`, the harness README or SUITES, CLAUDE.md or `docs/guide/**`.
- **Differential evidence (T1–T12):** each task has its own old-script driver and mutation table, not one differential script over all static checks. The T2–T5 drivers and T4's `dependency_graph_mutations.txt` are the inputs a combined script can reuse.
- **Scanner self-match splitting (T3, T6, T7):** the new modules live under `crates/`, which the checks scan. Retired spellings in their patterns, fixtures and messages are split with `concat!` or array pieces, and the real check run enforces that. No path exclusions are added.
- **Deliberate strictness (T2, T3):** a missing `crates/` or `examples/` root or an unreadable directory is an error, where the old `2>/dev/null || true` passed. Symlinked files are skipped. Entries that vanish mid-walk are skipped.
- **T4 test shape:** the 91 recorded graph cases live in one table file shared with the old-script driver. Each old failure condition still has a named test, which replays its rows.
- **`feature-matrix` outside `check all` (T5):** it runs 32 `cargo check` builds, so `check` with no selector skips it. CI and `run_tests.sh` call `check feature-matrix` explicitly.
- **Feature-matrix logs (T5):** each feature set is its own CI phase, so `feature-matrix.log` becomes eight `feature-matrix-{label}.log` files. The CLI path adds a 3600 s per-set deadline and captures Cargo output.
- **Dropped CLI flags (T7):** `--observation-cutoff-self-test` and `--redirect-self-test` had no callers. Rust tests replace them.
- **Reviewed owner fingerprints (T5, T12b):** T5 changes `src/runners/ci.rs:run`, and T12b changes it plus `src/main.rs:parse_from` and `src/main.rs:run`. All three are pinned in `H/src/evidence/cutover/reviewed_owners.json`, so those entries change and are flagged in the PR for explicit review.
- **Inventory file pin (T7):** `H/src/evidence/cutover/reviewed_tests.rs:103` pins the inventory file's sha256, so it changes with the five `command` edits. The spec named only the `command` fields.
- **Inventory command counts (T7):** after the edits, `scripts/test_integration.sh` is named by 223 commands and `run_test_nonzero.sh` by 200. Nothing asserts either number.
- **Shared provider support (T8–T11):** `celld_tls_proxy.rs`, `owned_resources.rs` and `local_aws.rs` live in `crates/edgezero-cli/tests/support/`. The celld, AWS and geo-kv tests include them by `#[path]`. The spec left this location to the builder.
- **Cleanup reaper (T9, design addition):** `OwnedResources` records containers, networks, process groups and the work tree in a manifest, and a detached reaper releases them after the test process dies. This replaces the runners' SIGINT/SIGTERM traps.
- **Deletion order (T10, T11):** T10 moves the AWS admin and runner logic but deletes nothing, because `run_geo_kv_integration.mjs` still imports both scripts. T11 deletes them with the geo runner.
- **AWS records suite (T10):** `crates/edgezero-store-aws/tests/dynamodb_records_local.rs` starts its own DynamoDB Local container. The spec named only the CLI proof.
- **Fixture env allowlist (T8):** `generate()` and `build()` in `celld_generated_proof.rs` now pass only an allowlisted environment. This also applies to `generated_celld_default_off_kv_restart`.
- **CI step changes (T8, T11):** the official-release TLS step gains `timeout-minutes: 20` and a service env var. T11 renames the step "Native provider integration runner tests" to "EdgeZero store service tests". Job and required check names are unchanged.
- **Docker env (T9–T11):** `docker` runs with the inherited environment, as the AWS and fleet runners did, not the geo runner's cleared `HOME`, which loses Docker Desktop's context on macOS.
- **Demo smoke wiring (T12b):** `--suite demo-smoke` runs as the last phase of each adapter's `--suite ci`, so local/CI parity needs no new step. It can also run alone.
- **Demo smoke launchers (T12b):** app-demo carries no fixture nonce, so the suite does not use `Process::start`. It follows the ingress-fidelity spawn-and-poll launcher. Cloudflare runs on the pinned request-fidelity `wrangler dev`, not `serve.cjs`, which needs a Miniflare export CI's Wrangler lacks. Fastly runs `VICEROY_BIN serve` on a debug wasm.
- **Demo smoke CI inputs (T12b):** both "Cache Cargo dependencies" steps gain `examples/app-demo/target/`. adapter-wasm-tests fetches the app-demo lock. A Cloudflare-only step installs the `wasm-bindgen-cli` version locked in `examples/app-demo/Cargo.lock` (0.2.129), which differs from the 0.2.128 CI installs today.
- **Updated smoke assertions (T12b, T12c):** S5 expects the sanitized 500 body. Spin config seeding passes `--yes`. Spin C2–C6 read `/_app-demo/config`. Cloudflare seeds its KV config store before boot. Spin's O1 key override goes through `spin up --env`. Spin Cloud O9 also asserts the recorded call.
- **O8 dropped by default (T12c):** `config diff --adapter spin` never detected Spin Cloud, so O8 is not ported unless T12e is approved.
- **Spin staged runtime config (T12b, D1):** the staged `runtime-config.toml` adds `path = ".spin/sqlite_key_value.db"` to the `app_config` label. The tracked file is unchanged unless T12f is approved.
- **Comment-only edits (T12d):** `crates/edgezero-adapter-spin/src/cli/push_sqlite.rs:61-62` and `examples/app-demo/crates/app-demo-adapter-spin/spin.toml:22-24` stop naming deleted scripts.
- **Setup bucket (T13):** `host-tests` steps that only check out, cache, install toolchains, read pins into `$GITHUB_OUTPUT` or upload artifacts are a closed, named `SETUP` list. They need no allowlist reason. Stale entries and entries that run commands fail the parity test.
- **Fetch and wasm targets (T13):** "Fetch dependencies (locked)" is reproduced locally. "Install wasm targets for generated-project checks" is allowlisted as network.
- **Qualification runbook:** `H/acceptance/ts-outbound-qualification-runbook.md` needs no edit. It names only `qualify_response_egress.mjs` and `scripts/test_integration.sh check`, and both stay.
