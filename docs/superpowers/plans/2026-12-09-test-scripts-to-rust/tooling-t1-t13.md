Part of the [test scripts to Rust plan](../2026-12-09-test-scripts-to-rust.md).
Read its Global Constraints, Context Per Task and Review Focus first.

## Task T1: Port the CI tooling, sentinel-guard and egress-collector tests, and pin `scripts/`

**Files:**
- Create in `H/src/tooling/`:
  - `mod.rs`: `mod egress_collector; mod local_runner; mod native_store_contract; mod scripts_inventory; mod viceroy; mod workflows;` and the helpers below.
  - `scripts_inventory.rs` (2 tests), `workflows.rs` (19), `local_runner.rs` (1), `native_store_contract.rs` (1; T4 deletes it), `viceroy.rs` (24), `egress_collector.rs` (2).
- Create: `H/tests/run_test_nonzero.rs` (135 tests) and `H/tests/run_test_nonzero_streaming.rs` (1).
- Modify: `H/src/main.rs` (add `#[cfg(test)] mod tooling;` after `mod startup;`, line 6).
- Modify: `.github/workflows/test.yml`:
  - Delete the step "CI tooling regressions" (lines 112-117).
  - "Lifecycle fixture host tests": delete lines 236-237 (the Node comment and `node --test scripts/qualify_response_egress.test.mjs`).
  - "Bundled demo logging and fallback TCP contracts": line 408 becomes `node --test scripts/check_outbound_legacy_api.test.mjs scripts/portable_dependency_checks.test.mjs`.
- Modify: `scripts/run_tests.sh` (delete the "CI Tooling Contracts" section, lines 40-43; line 66 becomes `run node --test scripts/check_outbound_legacy_api.test.mjs`).
- Modify: `H/README.md` (replace lines 152-161; two layout lines after line 165).
- Delete: `scripts/ci_tooling.test.mjs`, `scripts/run_test_nonzero.test.mjs`, `scripts/qualify_response_egress.test.mjs`.
- Leave untouched:
  - `scripts/package.json`, `scripts/package-lock.json` and Dependabot's `/scripts` entry (`.github/dependabot.yml:37-42`). `axum-container.yml` installs `smol-toml` from them until T14a. T1 removes nothing from the package and does not retire it.
  - `docs/audits/evidence/2026-10-21-generated-fallback.json:62`, a frozen hash of `run_test_nonzero.test.mjs`.

**Interfaces:**
- Consumes: `crate::repository_root()` (`src/main.rs:160`); normal deps `serde_json`, `sha2`, `tempfile`; dev-dependency `serde_yaml_ng = "=0.10.0"`; no dependency changes. `env!("CARGO_BIN_EXE_edgezero-test-harness")` is used in the integration targets only.
- Produces in `src/tooling/mod.rs`. All items are `pub(super)`; `tooling` is a `#[cfg(test)]` module of the crate root, so every test module can use them.
  ```rust
  pub(super) fn repository_file(relative: &str) -> String
  /// serde_yaml_ng -> serde_json; Err on malformed YAML or a duplicate key at any depth.
  pub(super) fn parse_yaml(source: &str) -> Result<serde_json::Value, String>
  /// parse_yaml, then Err unless the root and its `jobs` are mappings.
  pub(super) fn parse_workflow(source: &str) -> Result<serde_json::Value, String>
  pub(super) fn workflow(relative: &str) -> serde_json::Value      // parse_workflow(&repository_file(relative)).unwrap()
  pub(super) fn steps<'a>(workflow: &'a serde_json::Value, job: &str) -> &'a [serde_json::Value]
  pub(super) fn run_text(step: &serde_json::Value) -> &str           // step["run"] or ""
  /// True when `word` has ASCII non-word characters (or text edges) on both sides, like JS `\b`.
  pub(super) fn has_word(text: &str, word: &str) -> bool
  pub(super) fn sha256_hex(bytes: &[u8]) -> String
  pub(super) struct Call { pub(super) tool: String, pub(super) cwd: PathBuf, pub(super) toolchain: String,
                           pub(super) cargo_home: String, pub(super) target_dir: String, pub(super) args: Vec<String> }
  /// Writes `bin/name` (0o755): `#!/bin/bash`, a record appended to "$TOOLING_CALLS", then `body`. A record is one
  /// line of U+001F-terminated fields: name, `pwd -P`, $RUSTUP_TOOLCHAIN, $CARGO_HOME, $CARGO_TARGET_DIR, each argument.
  pub(super) fn fake_tool(bin: &Path, name: &str, body: &str)
  pub(super) fn recorded_calls(log: &Path) -> Vec<Call>
  ```
  Environment goes through `Command::env`/`env_remove`, never `std::env::set_var` (unsafe in edition 2024; the harness denies `unsafe_code`).
- Produces in `scripts_inventory.rs`: `pub(super) enum Kept { Launcher, Setup, Tool }`, `pub(super) const KEPT: &[(&str, Kept, &str)]` and `pub(super) const PENDING: &[(&str, &str)]`.

  `KEPT`, exact content:

  | Path | Kind | Reason |
  | --- | --- | --- |
  | `scripts/check_shared_dep_pins.sh` | Launcher | runs three existing Rust pin tests through the sentinel guard |
  | `scripts/ci_viceroy.sh` | Setup | builds and caches the pinned and repaired Viceroy before the Fastly suite runs |
  | `scripts/install-actionlint.sh` | Setup | installs actionlint in workflows that have no Rust toolchain |
  | `scripts/install-yq.sh` | Setup | installs yq in workflows that have no Rust toolchain |
  | `scripts/prepare_generated_axum_container.sh` | Setup | scaffolds and stages the disposable app the container recipe builds |
  | `scripts/qualify_response_egress.mjs` | Tool | hosted egress collector whose wire behavior comes from Node |
  | `scripts/run_coverage.sh` | Launcher | wraps cargo llvm-cov |
  | `scripts/run_test_nonzero.sh` | Launcher | wraps cargo test with a nonzero-count guard named by 199 inventory commands |
  | `scripts/run_tests.sh` | Launcher | local entry point that runs the host-tests job |
  | `scripts/test_axum_container_handoff.sh` | Tool | build/import handoff that applications copy; the publishing guide fixes its path |
  | `scripts/test_integration.sh` | Launcher | builds and starts the harness; named by 219 inventory commands |

  `PENDING` after T1 has 43 entries: the 46 base files that do not stay, minus T1's three. Paths are under `scripts/`.

  | Task | Paths |
  | --- | --- |
  | T2 | `check_no_placeholder_pins.sh` |
  | T3 | `check_no_legacy_typed_reads.sh` |
  | T4 | `check_geo_dependency_contract.sh`, `check_native_store_dependency_contract.sh`, `portable_dependency_checks.sh`, `portable_dependency_checks.test.mjs` |
  | T5 | `check_adapter_feature_matrix.sh` |
  | T5b | `check_ci_gate_docs.sh`, `test_ci_gate_docs.sh` |
  | T6 | `check_outbound_legacy_api.sh`, `check_outbound_legacy_api.test.mjs` |
  | T7 | `check_outbound_docs_contract.mjs` |
  | T8 | `run_native_celld_integration.mjs`, `run_native_celld_integration.test.mjs` |
  | T9 | `run_celld_store_fleet_proof.mjs`, `run_celld_store_fleet_proof.test.mjs` |
  | T11 | `celld_store_tls_terminator.mjs`, `native_aws_test_admin.mjs`, `native_aws_test_admin.test.mjs`, `run_geo_kv_integration.mjs`, `run_geo_kv_integration.test.mjs`, `run_native_aws_integration.mjs`, `run_native_aws_integration.test.mjs` |
  | T12d | `lib/smoke_backup.sh`, `lib/smoke_backup_test.sh`, `lib/smoke_warmup.sh`, `smoke_test_config.sh`, `smoke_test_config_key_override.sh`, `smoke_test_kv.sh`, `smoke_test_secrets.sh`, `spin_version_guard.sh` |
  | T14a | `axum_container_helpers.mjs`, `package-lock.json`, `package.json`, `tests/axum_container_tar.mjs` |
  | T14b | `test_axum_container_deployment.sh`, `test_generated_axum_container.sh`, and `tests/test_axum_container_{advisories,artifacts,deployment,preparation,publishing,shell}.test.mjs` |
- Produces in `workflows.rs`: `pub(super) const RETIRED_SCRIPTS: &[&str] = &["scripts/ci_tooling.test.mjs", "scripts/qualify_response_egress.test.mjs", "scripts/run_test_nonzero.test.mjs"];`
- Produces assertions that later tasks update in the same commit when they change what the assertion reads:

  | Rust test | Pins | Edited by |
  | --- | --- | --- |
  | `rustdoc_and_repository_audits_run_once_in_the_workspace_host` | one workspace-host owner each for `cargo doc --offline --locked --workspace --all-features --no-deps`, `bash scripts/check_outbound_legacy_api.sh`, `node scripts/check_outbound_docs_contract.mjs`, `scripts/test_integration.sh check` | T5 (match `check` exactly; add a `check feature-matrix` owner), T6 and T7 (drop their tokens) |
  | `consolidated_static_checks_follow_every_locked_dependency_fetch` | the first host step with `scripts/test_integration.sh check` runs exactly `CARGO_NET_OFFLINE=true scripts/test_integration.sh check`, after four fetch lines | any task editing that step |
  | `every_adapter_uses_the_same_ci_and_local_suite_entrypoint` | four `--suite ci` lines in `run_tests.sh`; no `check_adapter_feature_matrix.sh {cloudflare,fastly,spin} wasm32-` there | T5 if it rewrites those lines |
  | `acceptance_guards_reuse_one_native_harness_built_before_consumers` | the harness build step; three consumer steps follow it | a task deleting or renaming a consumer |
  | `advisory_aws_emulator_runs_on_pushes_and_on_prs_that_change_its_inputs` | `native-aws-emulator-scope` paths, including `scripts/run_native_aws_integration.mjs` and `scripts/native_aws_test_admin.mjs` | T10, which removes both paths; the Rust replacements already match its `crates/` filter |
  | `script_tooling_package_is_locked_and_no_longer_installed_by_host_tests` | no `--prefix scripts` in `test.yml`, `format.yml` or `run_tests.sh`; `scripts/package.json` lists `["smol-toml", "yaml"]`, locked with `sha512-` integrity; never reads `dependabot.yml` | T14a deletes it when it moves the package; its `container_fixture_package_lives_beside_the_recipe` takes over |
  | `native_store_dependency_contract_fails_closed_on_an_aws_only_graph_error` | drives `check_native_store_dependency_contract.sh` | T4 deletes the module and carries the case over |
  | `local_suite_requires_the_repaired_viceroy_before_any_long_step` | last recorded call is `cargo test` | T13 (`cargo fetch`) |
  | `retired_scripts_have_no_live_callers`, `scripts_directory_matches_the_inventory` | the retired list and the inventory | every task that deletes or moves a file under `scripts/` |

- [ ] **Step 1: Record the baselines on the base**
  ```sh
  cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml -- --list | grep -c ': test$'
  cargo build --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml
  export EDGEZERO_TEST_HARNESS_BIN="$PWD/crates/edgezero-test-harness/target/debug/edgezero-test-harness"
  npm ci --prefix scripts --ignore-scripts --no-audit --no-fund
  for f in ci_tooling run_test_nonzero qualify_response_egress; do
    node --test --test-reporter=tap "scripts/$f.test.mjs" > "$f.tap"; tail -8 "$f.tap"
  done   # Expected: "# pass 44", "# pass 136", "# pass 2", "# fail 0"
  ```
  Record the four counts in the PR description, and keep the three TAP files for Step 7. If a Node count differs from the expected count, stop and reconcile this task first.

- [ ] **Step 2: Write the tests**

  **Porting rules.**
  - Each Node `test()` call (loop rows included) becomes one Rust `#[test]`; loops become a local `macro_rules!` with one named test per row.
  - Fixture strings, environment values and expected exit codes are byte-identical to the cited Node lines unless stated.
  - Rust names follow the Node title with its template expanded: lowercase it, replace each run of characters outside `[a-z0-9]` with `_`, trim `_` at both ends and drop a leading `guard_`. Example: `rejects_a_success_summary_with_failed_tests_despite_a_successful_exit`. Exceptions are the explicit names in the `workflows.rs` and `local_runner.rs` lists below, which later tasks cite.
  - Write the final state: `PENDING` without T1's three files, and `RETIRED_SCRIPTS` with them.

  **`scripts_inventory.rs`**
  - `scripts_directory_matches_the_inventory` runs `git ls-files -z -- scripts` at the repository root.
    - A failing `git` or an empty list is an error.
    - Reports `unlisted: {path}`, `listed but not tracked: {path}` and `listed twice: {path}` (in both lists, or twice in one).
    - Every `KEPT` reason is non-empty. `scripts/node_modules/` is untracked and ignored, so it never appears.
  - `kept_scripts_are_not_tests_or_checks`: no `KEPT` path ends in `.test.mjs` or `_test.sh`, or lies under `scripts/tests/`. The only `KEPT` names starting `test_` or `check_` are `check_shared_dep_pins.sh`, `test_axum_container_handoff.sh` and `test_integration.sh`.

  **`workflows.rs`** (Node: `ci_tooling.test.mjs`). Cases not listed port as is, under the rule.

  | Node line | Rust test | Port notes |
  | --- | --- | --- |
  | 143 | `workflow_yaml_preserves_trigger_keys_and_scalar_types` | `tests["on"] == json!({"push": {"branches": ["main"]}, "pull_request": null})`; host `fail-fast == false`; checkout `persist-credentials == false`; toolchain `cache == "false"` (a string); the fetch run starts `"cargo fetch --locked\n"` and contains `"--manifest-path examples/app-demo/Cargo.toml\n"` |
  | 166 | rule | re-run `std::env::current_exe()` with `--exact tooling::workflows::workflow_yaml_preserves_trigger_keys_and_scalar_types` and `PATH` = an empty tempdir; succeeds; stdout contains `test result: ok. 1 passed` |
  | 186 | rule | in memory, no temp file; the seven inputs of Node lines 193-199 |
  | 210 | `acceptance_guards_reuse_one_native_harness_built_before_consumers` | regexes become `contains` of the literal; `\bnode\b\|cargo run` becomes `!has_word(run, "node") && !run.contains("cargo run")` |
  | 251 | `script_tooling_package_is_locked_and_no_longer_installed_by_host_tests` | replaced. No step of any job in `test.yml` or `format.yml`, and no line of `run_tests.sh`, contains `--prefix scripts`. `scripts/package.json` has `private == true` and dependency keys exactly `["smol-toml", "yaml"]`, each `d+.d+.d+`. The lockfile's `packages["node_modules/{name}"]` has that version and `sha512-` integrity. `axum-container.yml` and `dependabot.yml` are not read |
  | 280 | `tooling_guards_run_in_the_workspace_harness_tests_ci_and_locally` | replaced. Exactly one `host-tests` step has a trimmed line equal to `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml`, with `if == "matrix.suite == 'workspace'"` and no `continue-on-error`. A `run_tests.sh` line contains `cargo test` and `--manifest-path crates/edgezero-test-harness/Cargo.toml` |
  | 347 | `every_adapter_uses_the_same_ci_and_local_suite_entrypoint` | the regex becomes: no line contains `check_adapter_feature_matrix.sh {a} wasm32-` for `a` in cloudflare, fastly, spin |
  | 398 | `rustdoc_and_repository_audits_run_once_in_the_workspace_host` | drops the last assertion (a host step runs `node --test scripts/ci_tooling.test.mjs`); T1 deletes that step |
  | 461 | rule | `concurrency` of `test.yml`, `format.yml` and `codeql.yml` equals `{"group": "${{ github.workflow }}-${{ github.event_name == 'pull_request' && github.ref \|\| github.run_id }}", "cancel-in-progress": "${{ github.event_name == 'pull_request' }}"}` |
  | 476 | rule | "Run cargo clippy (axum adapter feature sets)" contains `cargo clippy --locked -p edgezero-adapter-axum --no-default-features --features {f} --all-targets -- -D warnings` for `f` = `axum`, `axum,test-utils`; "Run cargo clippy (native lifecycle fixtures)" contains `-p fixture-core -p fixture-axum --all-targets -- -D warnings`; `adapter-clippy` matrix adapters `["cloudflare", "fastly", "spin"]` |
  | 498 | `advisory_aws_emulator_runs_on_pushes_and_on_prs_that_change_its_inputs` | scope `if` and `outputs.changed`, emulator `needs` and `if`; the seven fragments of Node lines 510-516 in the `id: paths` run |
  | 534 | rule | the regex becomes three consecutive trimmed lines `if [[ "${ADAPTER}" == fastly ]]; then`, `feature_args=(--all-features)`, `fi`; plus `"${feature_args[@]}" --all-targets -- -D warnings` |
  | 545 | rule | `bash -euo pipefail -c <gate run>` for `HOST_TESTS_RESULT` in `success`, `failure`, `cancelled`, `skipped`, `""`: exit 0 only for `success` |
  | new | `retired_scripts_have_no_live_callers` | below |

  The other ported cases (lines 54, 329, 377, 424, 522) keep their rule names. `consolidated_static_checks_follow_every_locked_dependency_fetch` is one of them.

  `retired_scripts_have_no_live_callers`:
  - Walk `git ls-files -z` at the root; a failing `git` or an empty list is an error.
  - The live set is every tracked path except `docs/superpowers/**`, `docs/audits/**`, `CHANGELOG.md` and `H/src/tooling/**`, read as lossy UTF-8. From `H/acceptance/outbound-cutover-cases.json` only the cases' `command` fields are read, because frozen criterion text (lines 18772 and 19151) names two scripts that T6 and T7 delete.
  - Completeness: the live set includes `.github/workflows/test.yml`, `H/src/runners/ci.rs`, the inventory JSON, `docs/guide/adapters/fastly.md` and `scripts/run_tests.sh`, and no excluded path.
  - Each entry must not exist (`{retired} still exists`).
  - No live text may contain its needle (`{path} still names {retired}`). The needle is the file name when no tracked file shares it, else the full path. A bare name catches `spin_version_guard.sh` in `crates/edgezero-adapter-spin/src/cli/push_local.rs:69`; a full path stops `package.json` and moved files from matching their new homes.

  **`local_runner.rs`**: `local_suite_requires_the_repaired_viceroy_before_any_long_step` (Node line 94).
  - Node stopped at `npm ci` exiting 41. After T1 the first long command is `cargo test --workspace --all-targets`, so the fakes `cargo`, `node` and `npm` all `exit 41`.
  - `rustup` prints `wasm32-unknown-unknown\nwasm32-wasip1\nwasm32-wasip2\n`.
  - `PATH` is `{bin}:/usr/bin:/bin`, and the script runs as `/bin/bash <root>/scripts/run_tests.sh`.
  - With `VICEROY_BIN` unset or set to a missing path: exit 1, stderr `VICEROY_BIN must name the repaired Viceroy`, only `rustup` calls.
  - With an executable `#!/bin/sh` stub: exit 41, and the last call is `cargo` with first argument `test`.

  **`native_store_contract.rs`**: `native_store_dependency_contract_fails_closed_on_an_aws_only_graph_error` (Node line 60), with the fake `cargo` of Node lines 63-80 verbatim. `FAIL_AWS_GRAPH=0` exits 0. `FAIL_AWS_GRAPH=1` exits 1 with stderr `injected AWS-only graph failure` and no `isolation graphs passed`.

  **`viceroy.rs`** (Node lines 569-960; 24 tests under the rule): a `ViceroyFixture { new, run(mode, extra), ok(mode, extra), calls }` ports Node `fixture()` (lines 626-762). Deltas:
  - `rustup` and `cargo` are `fake_tool` bodies with the behavior of Node lines 692-730. The calls go to `TOOLING_CALLS` instead of `CARGO_LOG`; `rustc` and `uname` are verbatim.
  - The fixture also `env_remove`s `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_INCREMENTAL` and every inherited `CARGO_PROFILE_*`.
  - `rustup` cwd is compared to `temp.canonicalize()?.join("viceroy-readiness-source")`.
  - Values at the base: `.tool-versions` `rust 1.100.1\nviceroy 0.23.0\n`, tag `v0.23.0`, patch `patches/viceroy/0.23.0-body-readiness.patch`, `cargo 1.100.1 fixture`, `viceroy ${INSTALLED_VERSION:-0.23.0}`, toolchain `1.100.1`, the damaged version `0.23.00`, and the seven regression names of Node line 715.
  - `cargo test` reports `test result: ok. 6 passed; …` (0 under `ZERO_TESTS`), keeping Node line 722 byte-for-byte although seven names pass. Decision: the guard checks only that the count is positive (`run_test_nonzero.sh:121`) and matches sentinels by name, so the mismatch decides nothing. "Fixing" it would be an unrecorded fixture change.
  - `viceroy_caches_are_isolated_exact_keyed_and_never_gate_readiness_execution` (line 569) checks `VICEROY_PATCH_SHA256` against `sha256_hex` of the patch file.

  **`egress_collector.rs`** (Node: `qualify_response_egress.test.mjs`). The collector is unchanged. Its CLI sends 26 HTTPS requests for a valid target, so the tests call the exported `validateTarget` (line 46) through an inline ES-module shim; `main` runs only when `argv[1]` is the module (line 142).
  ```rust
  const VALIDATE: &str = "const { pathToFileURL } = await import('node:url'); let collector; try { collector = await import(pathToFileURL(process.env.EGRESS_COLLECTOR).href); } catch (error) { process.stderr.write(`import failed: ${error.message}`); process.exit(3); } try { process.stdout.write(collector.validateTarget(JSON.parse(process.env.EGRESS_TARGET)).origin); } catch (error) { process.stderr.write(`rejected: ${error.message}`); process.exit(2); }";
  /// `node --input-type=module -e VALIDATE`, EGRESS_COLLECTOR = <root>/scripts/qualify_response_egress.mjs,
  /// EGRESS_TARGET = the target JSON. A missing `node` fails the test.
  fn validate_target(target: &serde_json::Value) -> std::process::Output
  ```
  - Line 7: the Node target exits 0 with stdout exactly `https://isolated.example.com`. Each of the seven changed targets (lines 17-23) exits 2 with stderr starting `rejected: `.
  - Line 27: the schedule has 26 probes with distinct `probe` values. `node <root>/scripts/qualify_response_egress.mjs --validate unused-clients.json unused-events.json` exits 1, and stderr contains `Hosted lifecycle qualification failed`.

  **`tests/run_test_nonzero.rs`** (Node: `run_test_nonzero.test.mjs`; self-contained; 135 cases under the rule):
  ```rust
  const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/run_test_nonzero.sh");
  const HARNESS: &str = env!("CARGO_BIN_EXE_edgezero-test-harness");
  // VICEROY_DIAGNOSTIC (Node line 20), STRUCTURED_VICEROY_DIAGNOSTIC (23), FASTLY_BODYLESS_SENTINEL (16-17);
  // summary, passed_output, split_viceroy_pass, suffixed_viceroy_pass, split_suffixed_viceroy_pass (11-31).
  struct Guard { mode: Option<&'static str>, listed: Vec<String>, exit: i32, required: Vec<String>,
                 inventory: Option<&'static str>, output: Option<String>, stderr: String, list_exit: i32,
                 path_prefix: Option<PathBuf>, harness_bin: OsString }   // Default as Node `run` defaults; harness_bin HARNESS
  struct Outcome { status: i32, stdout: String, stderr: String }
  fn run(guard: &Guard) -> Outcome
  fn inventory_command(environment: &str) -> String         // Node lines 33-40
  fn inventory_sentinels(environment: &str) -> Vec<String>   // Node lines 625-633; asserts non-empty
  ```
  - `run` writes a bash fixture, which replaces Node's `node -e` fixture.
  - The fixture exits 87 unless its argv is exactly `-- [mode] --list` (listing) or `[-- mode]` (execution), after the inventory cargo prefix when `inventory` is set.
  - Listing prints `name: test` lines and exits with `list_exit`. Execution prints `executed`, then the output and stderr data, and exits with `exit`.
  - In inventory mode the fixture is `cargo` on a `PATH` prefix, and `EDGEZERO_TEST_HARNESS_BIN` is always `harness_bin`.

  Inventory sentinels at the base (the inventory file is byte-identical to the first plan's base):

  | Environment | Mode | Sentinels |
  | --- | --- | --- |
  | `axum/native-tcp,unit/axum,axum/http1,axum` | none | 48 |
  | `axum/http1-chunked` | `--include-ignored` | 3 |
  | `unit/core` | none | 118 |
  | `unit/cloudflare` | none | 15 |
  | `unit/fastly` | none | 51 |

  **`tests/run_test_nonzero_streaming.rs`** holds only `streams_stdout_and_stderr_before_execution_finishes` (Node line 536). Cargo runs test binaries one at a time, so no other guard run competes with its deadline.
  - The bash fixture prints both `streamed` lines, then polls the acknowledgement file every 0.01 s.
  - It prints the passed output once the file appears, and exits 88 once `$SECONDS` reaches 4. That is at least Node's 3 s.
  - Reader threads write the acknowledgement after seeing both lines. The test's overall deadline is 10 s, and it expects exit 0.

- [ ] **Step 3: Run the tests before the callers change**
  - `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml tooling::`
    Expected: 49 run and exactly four fail:
    - `scripts_directory_matches_the_inventory` (three unlisted Node files)
    - `retired_scripts_have_no_live_callers` (`scripts/ci_tooling.test.mjs still exists`)
    - `local_suite_requires_the_repaired_viceroy_before_any_long_step` (the last call is `npm ci`)
    - `script_tooling_package_is_locked_and_no_longer_installed_by_host_tests` (`npm ci --prefix scripts` is still present)
  - `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml --test run_test_nonzero --test run_test_nonzero_streaming`
    Expected: `135 passed`, then `1 passed`.

- [ ] **Step 4: Record the Node side of the mutation differential** (unedited tree, `EDGEZERO_TEST_HARNESS_BIN` exported)
  For each row: copy the file aside, apply the edit, run `node --test --test-name-pattern '<pattern>' scripts/<file>.test.mjs` and record the nonzero exit, then restore. Finish with `git diff --exit-code -- scripts .github`.

  | ID | Temporary edit (base line) | Node file: pattern | Rust test (rule name) | Effect |
  | --- | --- | --- | --- | --- |
  | M1 | `ci_viceroy.sh:90`: delete `test "$(sha256 "$stock")" = "$stock_identity"` | ci_tooling: `MUTATE_STOCK` | `warm_repair_fails_closed_for_mutate_stock_1` | repair publishes `executable=` |
  | M2 | `run_test_nonzero.sh:118`: `0 failed;` → `[0-9]+ failed;` | run_test_nonzero: `a success summary with failed tests` | `rejects_a_success_summary_with_failed_tests_despite_a_successful_exit` | `1 passed; 1 failed` accepted |
  | M3 | `test.yml:21`: `fail-fast: false` → `true` | ci_tooling: `preserves trigger keys` | `workflow_yaml_preserves_trigger_keys_and_scalar_types` | `fail-fast` assertion |
  | M4 | `qualify_response_egress.mjs:51`: `url.protocol === "https:" && !url.username && !url.password &&` → `url.protocol === "https:" &&` | qualify_response_egress: `requires allowlisting` | `hosted_collection_requires_allowlisting_finite_budgets_and_no_private_fields` | the `https://token@…` target is accepted |
  | M5 | `run_tests.sh`: delete lines 24-27, the whole `VICEROY_BIN` `if … fi` (`bash -n` still exits 0) | ci_tooling: `repaired Viceroy` | `local_suite_requires_the_repaired_viceroy_before_any_long_step` | with `VICEROY_BIN` unset, the run reaches the first fake long command: exit 41 at `npm ci` (Node) or `cargo test` (Rust), not 1 |
  | M6 | `run_test_nonzero.sh:30`: `exact=1` → `exact=0` | run_test_nonzero: `unit/core inventory guard requires exact passed` | `unit_core_inventory_guard_requires_exact_passed_sentinel_names` | `other::NAME` passes |
  | M7 | `test.yml:544`: delete the scope step's `scripts/run_test_nonzero.sh \` line | ci_tooling: `advisory AWS emulator` | `advisory_aws_emulator_runs_on_pushes_and_on_prs_that_change_its_inputs` | a path fragment is missing |
  | M8 | `run_test_nonzero.sh:107`: `ERROR[[:space:]]+(error=)?Backend` → `ERROR[[:space:]]+Backend` | run_test_nonzero: `structured diagnostics` | `accepts_split_and_suffixed_viceroy_0_23_0_structured_diagnostics` | Viceroy 0.23 diagnostics rejected |

- [ ] **Step 5: Remove the Node tests and their callers**
  - `git rm` the three Node test files, then make the `test.yml` and `run_tests.sh` edits listed under Files.
  - Run: `git grep -n -E 'ci_tooling\.test|run_test_nonzero\.test|qualify_response_egress\.test|--prefix scripts' -- ':!docs/superpowers' ':!docs/audits' ':!CHANGELOG.md'`
    Expected hits:
    - `H/src/tooling/workflows.rs`;
    - `H/README.md` (until Step 6);
    - `--prefix scripts` in `.github/workflows/axum-container.yml` (two lines), `docs/guide/adapters/axum.md`, `docs/guide/publishing-axum-containers.md`, and the line 8 comment of `scripts/test_generated_axum_container.sh`. T14a repoints all four.
    Nothing else.

- [ ] **Step 6: Update the harness README.** Replace lines 152-161 with:
  ```markdown
  Workflow and tooling guards are Rust tests in `src/tooling/` and `tests/`, run by the harness test command
  below. They parse `.github/workflows/*.yml` and reject malformed YAML and duplicate keys. They drive
  `scripts/run_tests.sh`, `scripts/ci_viceroy.sh`, `scripts/run_test_nonzero.sh` and the hosted egress collector
  as subprocesses with fake tools on `PATH`, and need `bash`, `git`, `sha256sum`, `jq` and `node`; a missing tool fails
  the test. `src/tooling/scripts_inventory.rs` names every tracked file under `scripts/` with its kind and reason.
  ```
  After the `src/checks/` layout line, add `src/tooling/  workflow, local-runner, scripts-inventory and script-behavior tests (test-only)` and `tests/  sentinel-guard tests against the built harness binary`, aligned like the neighboring lines.

- [ ] **Step 7: Verify**
  - Harness gates. Expected: clean. The harness count is the Step 1 count plus 49 unit tests, plus 135 and 1 in the new targets.
  - Name check. Take the TAP test names recorded in Step 1, apply the naming rule, and compare them with `cargo test … -- --list` for `tooling::viceroy`, `tooling::egress_collector` and both new targets. Expected: identical sets. The `workflows.rs` and `local_runner.rs` names match the Step 2 table.
  - Build-once check: `cargo build` the harness, note the binary's mtime, run `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml --no-run`, and compare. Expected: the mtime is unchanged, so CI still builds the harness once per job.
  - `scripts/test_integration.sh check`. Expected: pass.
  - Rust side of the differential: apply M1-M8 again one at a time (M7 found by its text) and run each named test with `-- --exact`, using `--test run_test_nonzero` for M2, M6 and M8. Expected: each fails, then passes again after restore. Finish with `git diff --exit-code -- scripts .github`. Put the 8x2 exit-code table in the PR description.

- [ ] **Step 8: Commit**
  ```sh
  git add -A crates/edgezero-test-harness scripts .github
  git commit -m "Port the CI tooling and guard script tests to the Rust harness"
  ```

**Open point:** after T1, no `cli` step visibly reads `EDGEZERO_TEST_HARNESS_BIN`, yet "Build native test harness" still runs for `cli`. Changing that is a possible follow-up, not part of this plan.

---

## Task T13: Make the local runner reproduce the host-tests job

**Files:**
- Modify: `H/src/tooling/local_runner.rs` (parity, 10 tests; `run_tests_prints_every_demo_smoke_ci_exclusion`; the Viceroy test's last call becomes `cargo fetch`) and `H/src/tooling/scripts_inventory.rs` (`no_script_awaits_conversion`)
- Modify: `scripts/run_tests.sh` (Step 4)
- Modify: `H/README.md` (append to T1's tooling paragraph); `H/SUITES.md` (a paragraph after the one ending "Evidence tooling migration is separate.", lines 665-671)
- Modify: `CLAUDE.md` (line 34; lines 211-212); `docs/superpowers/plans/2026-10-31-test-tooling-consolidation.md` (tick lines 72-73 only)

**Interfaces:**
- Consumes: T1's `workflow`, `parse_workflow`, `steps`, `run_text`, `repository_file`, `fake_tool`, `recorded_calls` and `PENDING`; T12b's `DEMO_SMOKE_CI_EXCLUSIONS`; and the `host-tests` job and `run_tests.sh` as T1–T14b leave them.
- Produces in `local_runner.rs`:
  ```rust
  #[derive(Clone, Copy, Debug, PartialEq, Eq)]
  enum Reason { NeedsLinux, NeedsDocker, NeedsNetworkOrCredentials }
  impl Reason { fn text(self) -> &'static str }  // "needs Linux" | "needs Docker" | "needs network access or credentials"
  /// Steps that only check out, cache, install toolchains, read pins into $GITHUB_OUTPUT or upload artifacts.
  /// Keyed by `name`, or by `uses` for an unnamed step.
  const SETUP: &[&str] = &["actions/checkout@v6", "Cache Cargo dependencies", "Retrieve Rust version",
      "Set up Rust tool chain", "Retrieve Node version", "Set up Node for test and contract guards",
      "Preserve native lifecycle evidence"];
  const NOT_RUN_LOCALLY: &[(&str, Reason)] = &[
      // rustup downloads the targets; run_tests.sh refuses to start until they are installed.
      ("Install wasm targets for generated-project checks", Reason::NeedsNetworkOrCredentials),
      // Downloads the release and verifies its attestation with the job's GH_TOKEN.
      ("Verify the pinned official celld release", Reason::NeedsNetworkOrCredentials),
      // Runs the official x86_64 Linux celld from the step above; its TLS proofs are cfg(target_os = "linux").
      ("Generated native celld KV on the official release (TLS)", Reason::NeedsLinux),
  ];
  /// Comparable lines of a CI `run` or a run_tests.sh section, trimmed. Drops blank lines, `#` comments, an
  /// assignment whose value starts with `"$GITHUB_`, and lines ending `>> "$GITHUB_OUTPUT"` or `>> "$GITHUB_PATH"`.
  /// Turns `echo "K=V" >> "$GITHUB_ENV"` into `export K="V"`. Strips a leading `run `, then `env `; rewrites
  /// `./scripts/` to `scripts/`; removes ` --output "$run"`. Whole lines compare, never substrings.
  fn commands(script: &str) -> Vec<String>
  /// (title, commands) per `section "<title>"` line, in file order; a block runs to the next `section` line.
  fn sections(local: &str) -> Vec<(String, Vec<String>)>
  fn parity_violations(workflow: &serde_json::Value, local: &str, setup: &[&str], allowlist: &[(&str, Reason)]) -> Vec<String>
  ```
  - A step's id is its `name`, else its `uses`.
  - Its required lines are `commands(run)`, plus `export K="V"` for each `env` value without `${{`, plus `cd DIR` for a `working-directory`.
  - Violations are reported in step order, then stale entries:

  | Condition | Violation |
  | --- | --- |
  | a `run` step without `name` or `uses` | `unnamed run step: {first command}` |
  | a `uses` step, or one with empty `commands(run)`, in neither `SETUP` nor the allowlist | `unclassified step: {id}` |
  | a `SETUP` step with commands | `setup step runs commands: {id}` |
  | an allowlisted step with a section of its name, or all of its commands somewhere locally | `allowlisted step is reproduced locally: {id}` |
  | a covered step's command containing `GITHUB_`, `RUNNER_` or `${{` | `ci-only reference: {id}: {line}` |
  | a covered step with no section of its name | `missing section: {id}` |
  | a required line absent from the step's own section | `missing locally: {id}: {line}` |
  | a covered step's section before an earlier covered step's section | `out of CI order: {id}` |
  | a step exporting `env` or with a `working-directory`, whose section's first and last commands are not `(` and `)` | `env or directory escapes its section: {id}` |
  | a step writing `$GITHUB_ENV` whose section contains `(` | `exported in a subshell: {id}` |
  | a section title used twice | `duplicate section: {title}` |
  | an allowlisted step without `not_run "{id}: {reason}"` in the `Not run locally` section | `not printed as not run locally: {id}` |
  | a `not_run` line that matches no allowlist entry | `printed as not run but not allowlisted: {text}` |
  | `Not run locally` is missing or not the last section | `not-run list is not the last section` |
  | a `SETUP` or allowlist id that matches no step | `stale entry: {id}` |
- Produces in `scripts_inventory.rs`: `no_script_awaits_conversion` (`PENDING` is empty; on failure it lists the remainder).
- Produces in `local_runner.rs`: `run_tests_prints_every_demo_smoke_ci_exclusion` (Step 4).

Every `host-tests` step at the base (`test.yml:24-512`, 67 steps), by bucket at T13:

| Bucket at T13 | Steps (base line) |
| --- | --- |
| setup | `actions/checkout@v6` (25), Cache Cargo dependencies (29), Retrieve Rust version (46), Set up Rust tool chain (51), Retrieve Node version (62), Set up Node for test and contract guards (66), Preserve native lifecycle evidence (264) |
| allowlist | Install wasm targets for generated-project checks (58, network); Verify the pinned official celld release (473, network or credentials); Generated native celld KV on the official release (TLS) (491, Linux; T8 replaces its Node runner with Rust proofs) |
| removed before T13 | No placeholder pins (81, T2); Local CI gate documentation agrees (85, T5b); No legacy typed reads (98, T3); No legacy outbound API (104, T6); Outbound documentation contract (108, T7); CI tooling regressions (112, T1); Smoke backup helper unit tests (224, T12d); Native store dependency isolation (300) and Geo dependency isolation (304, T4) |
| covered, aligned | Build native test harness (91: top level; `$GITHUB_WORKSPACE` assignment is plumbing; the `$GITHUB_ENV` line requires `export EDGEZERO_TEST_HARNESS_BIN="$target/debug/edgezero-test-harness"`); Repository dependency and forwarding checks (118: `run env CARGO_NET_OFFLINE=true scripts/test_integration.sh check`); Lifecycle fixture host tests (228: CI's five lines replace the local harness `cargo test`); Run Axum integration suite (258: `run env CARGO_NET_OFFLINE=true …--suite ci`); Verify exact outbound capability matrices (427: CI's four lines replace the local loop); Check native adapter feature matrices (444, as T5 leaves it) |
| covered, present (moved into its own section) | Outbound evidence tool contracts (122); Run workspace tests (292); Core doctests (296); Cloudflare native bounded secret tests (435); Check feature compilation (440); Verify generated project builds and fallback TCP policy (497); Run app-demo workspace tests (501) and Check app-demo wasm targets (506), each `( cd examples/app-demo … )` |
| covered, added | Fetch dependencies (locked) (71, so the `--offline` lines work on a fresh clone); Build strict public API documentation (128, subshell with `export RUSTDOCFLAGS="-D warnings"`); Shared dependency pins agree (138); Nested AppConfig audit (142); Enforce adapter manifests and secret env files are not tracked (155); Enforce adapter manifests and secret env files are gitignored (170); Nested AppConfig checker tests (203); Check standalone CLI feature combinations (207); ShellCheck scripts (218, as T12d renames and retargets it to `scripts/*.sh`; ShellCheck is an installed tool); Run production hosting subprocess tests (239); Check portable production handlers on WASM (246); Shared outbound policy contracts (253); Check opt-in lifecycle qualification fixtures (273, subshell with two `export EDGEZERO_QUALIFICATION_*`); Test app-config refusal without compiled implementation (288); Immutable core Geo outcome (308); Native Geo disabled implementation and policy unit contracts (312); Native Geo supplied-provider unit contract without built-in (318); Native Geo enabled implementation and managed dispatch unit contracts (322); Native Geo disabled built-in hosting (loopback only) (329); Native Geo supplied provider without built-in (loopback only) (333); Native Geo real-peer hosting (loopback only) (340); Portable KV Geo and managed listener (loopback only) (348, after T11 drops its Node line); Spin KV operator loader (361, needs `python3`); Native Geo public examples (370); Native AWS provider and startup contracts (loopback only) (374); Axum native AWS store unit tests (loopback only) (383); Native celld independent provider and startup contracts (loopback only) (394, as T8 and T9 leave it); Bundled demo logging and fallback TCP contracts (405, its `demo_logging` line after T1, T4 and T6 empty its Node line); Run EdgeZero CLI tests (411); Adapter CLI dispatch tests (415); Generated native AWS startup (loopback only) (451), Generated native DynamoDB KV (loopback only) (457) and Generated native celld startup and KV (deterministic loopback fixture) (463), each in a subshell exporting `EDGEZERO_GENERATED_TEST_TARGET_DIR="$ROOT_DIR/target"` (not required: the CI value has `${{`); EdgeZero store service tests (469, renamed by T11 from "Native provider integration runner tests"; `node --test services/celld-store/test/*.test.mjs`) |

No `host-tests` step needs Docker, so `NeedsDocker` appears only in a synthetic test.

- [ ] **Step 1: Write the failing tests** in `local_runner.rs`:
  ```rust
  const SYNTHETIC: &str = r#"
  jobs:
    host-tests:
      steps:
        - uses: actions/checkout@v6
        - name: Version
          run: echo "v=1" >> "$GITHUB_OUTPUT"
        - name: Build
          run: |
            target="$GITHUB_WORKSPACE/target"
            cargo build --offline --target-dir "$target"
            echo "TOOL=$target/debug/tool" >> "$GITHUB_ENV"
        - name: Docs
          env:
            RUSTDOCFLAGS: -D warnings
            TARGET: ${{ github.workspace }}/target
          working-directory: examples/app-demo
          run: cargo doc --offline --locked --no-deps
        - name: Suite
          run: |
            run="$GITHUB_WORKSPACE/out"
            CARGO_NET_OFFLINE=true ./scripts/test_integration.sh --adapter axum --suite ci --output "$run"
        - name: Linux proof
          run: cargo test -p proof
  "#;
  const SYNTHETIC_LOCAL: &str = r#"section "Build"
  target="$ROOT_DIR/target"
  run cargo build --offline --target-dir "$target"
  export TOOL="$target/debug/tool"
  section "Docs"
  (
    cd examples/app-demo
    export RUSTDOCFLAGS="-D warnings"
    run cargo doc --offline --locked --no-deps
  )
  section "Suite"
  run env CARGO_NET_OFFLINE=true scripts/test_integration.sh --adapter axum --suite ci
  section "Not run locally"
  not_run "Linux proof: needs Linux"
  "#;
  const SYNTHETIC_SETUP: &[&str] = &["actions/checkout@v6", "Version"];
  const LINUX: &[(&str, Reason)] = &[("Linux proof", Reason::NeedsLinux)];
  ```
  Each test builds its input with `replace` and asserts the exact violation list. Separate cases within one test are separated by semicolons.

  | Test | Input change | Expected violations |
  | --- | --- | --- |
  | `run_tests_reproduces_every_host_tests_step_outside_the_allowlist` | the real files with `SETUP`, `NOT_RUN_LOCALLY` | none |
  | `parity_accepts_a_reproduced_workflow` | none | none |
  | `parity_rejects_missing_sections_and_flag_drift` | drop the `Suite` section; drop ` --no-deps` | `missing section: Suite`; `missing locally: Docs: cargo doc --offline --locked --no-deps` |
  | `parity_requires_each_line_in_its_own_section` | move `export RUSTDOCFLAGS="-D warnings"` into `Suite`; move `cd examples/app-demo` there; repeat `section "Suite"` | `missing locally: Docs: export RUSTDOCFLAGS="-D warnings"`; `missing locally: Docs: cd examples/app-demo`; `duplicate section: Suite` |
  | `parity_keeps_step_env_in_a_subshell_and_github_env_exports_at_top_level` | remove Docs' `(` and `)`; wrap Build's lines in `(`…`)`; drop `export TOOL=…` | `env or directory escapes its section: Docs`; `exported in a subshell: Build`; `missing locally: Build: export TOOL="$target/debug/tool"` |
  | `parity_rejects_unclassified_setup_steps` | setup `["Version"]`; setup `["actions/checkout@v6"]` | `unclassified step: actions/checkout@v6`; `unclassified step: Version` |
  | `parity_rejects_stale_and_disguised_exemptions` | setup plus `"Linux proof"` and `"Removed"`, allowlist `LINUX` plus `("Gone", NeedsDocker)`; then add a `Linux proof` section running `cargo test -p proof` | `setup step runs commands: Linux proof`, `stale entry: Removed`, `stale entry: Gone`; `allowlisted step is reproduced locally: Linux proof` |
  | `parity_rejects_ci_only_references_and_unnamed_steps` | `name: Targeted` running `cargo test -p x --target-dir "$GITHUB_WORKSPACE/target"`, and an unnamed `run: cargo test -p y`, both reproduced | `ci-only reference: Targeted: cargo test -p x --target-dir "$GITHUB_WORKSPACE/target"`, `unnamed run step: cargo test -p y` |
  | `parity_requires_the_not_run_list_to_match_the_allowlist` | drop the `not_run` line; add `not_run "Docs: needs Docker"`; move `Not run locally` before `Suite` | `not printed as not run locally: Linux proof`; `printed as not run but not allowlisted: Docs: needs Docker`; `not-run list is not the last section` |
  | `parity_rejects_sections_out_of_ci_order` | swap the `Docs` and `Suite` sections | `out of CI order: Suite` |

  Also add `no_script_awaits_conversion` and `run_tests_prints_every_demo_smoke_ci_exclusion` (Step 4), and change the Viceroy test's expected last call to `("cargo", Some("fetch"))`.

- [ ] **Step 2: Run** `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml tooling::`. Expected: a compile error (`parity_violations`, `commands`, `sections`, `Reason`, `SETUP` and `NOT_RUN_LOCALLY` are not defined).

- [ ] **Step 3: Implement** `Reason::text`, `commands`, `sections` and `parity_violations`. Folded (`>-`) runs are already single lines after YAML parsing. Rerun. Expected:
  - The nine synthetic tests pass.
  - `no_script_awaits_conversion` passes. If it lists paths, an earlier task is unfinished: stop.
  - The real-file parity test fails; its `missing section:` and `missing locally:` lines are Step 4's to-do list.
  - The Viceroy test fails (its last call is still `cargo test`).

- [ ] **Step 4: Bring `scripts/run_tests.sh` to parity**
  - Add `not_run() { printf 'not run locally: %s\n' "$1"; }` beside `run` and `section`.
  - Write one section per covered step, titled with its exact CI name, in CI order, starting right after the `VICEROY_BIN` check.
  - Copy lines verbatim and prefix simple commands with `run `. Keep loops, multi-line quoted sentinel lists and `name=$(…)`/`name=$'…'` assignments exactly as CI has them.
  - Put a step in a `( … )` subshell, as CI runs each step in its own shell, when it exports `env` values, has a `working-directory`, a loop or a variable assignment.
  - "Build native test harness" stays at top level so its export reaches later sections:
    ```bash
    section "Build native test harness"
    target="${CARGO_TARGET_DIR:-$ROOT_DIR/crates/edgezero-test-harness/target}"
    case "$target" in /*) ;; *) target="$ROOT_DIR/$target" ;; esac
    run cargo build --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml --target-dir "$target"
    export EDGEZERO_TEST_HARNESS_BIN="$target/debug/edgezero-test-harness"
    ```
  - Keep the local-only lines that parity ignores and that T1's assertions read:
    - the CLI-only library check (`cargo check --offline --locked -p edgezero-cli --lib --no-default-features --features cli`), inside "Check feature compilation";
    - "Fastly CLI Tests", which also runs the adapter's doctests, skipped by CI's `--all-targets` dispatch step;
    - the Fastly, Cloudflare and Spin `--suite ci` runs, with `run env CARGO_NET_OFFLINE=true`.
  - Drop the stale comment above the old app-demo section.
  - End with:
    ```bash
    section "Not run locally"
    not_run "Install wasm targets for generated-project checks: needs network access or credentials"
    not_run "Verify the pinned official celld release: needs network access or credentials"
    not_run "Generated native celld KV on the official release (TLS): needs Linux"
    echo "All steps run locally passed; the steps listed above did not run."
    ```
  - Print T12b's `DEMO_SMOKE_CI_EXCLUSIONS` next to the allowlist. It is empty unless T12b Step 8's fallback added an
    entry. For each entry, the `Not run locally` section has, before the final `echo`, one
    `excluded "demo smoke {adapter}: {issue}"` line, with `excluded() { printf 'excluded from CI and from this run: %s\n' "$1"; }`
    defined beside `not_run`. Inside `--suite ci` an excluded leg is only recorded as `excluded`, which exits 0, so
    without this line a local run would pass it silently. `run_tests_prints_every_demo_smoke_ci_exclusion` requires the
    `excluded` lines to equal the list, in order. They are not `not_run` lines, so `parity_violations` does not count them.
  Run the harness tests. Expected: all pass.

- [ ] **Step 5: Prove the local runner on this host**
  - Run `VICEROY_BIN=<repaired Viceroy> scripts/run_tests.sh 2>&1 | tee run_tests.log`. Expected: every section runs, then the three `not run locally:` lines and the final line.
  - Classify each failing step from its log:
    - **`NeedsLinux`** only when its code is `cfg(target_os = "linux")` or it needs a Linux-only binary. Add it to `NOT_RUN_LOCALLY` with a comment naming the cfg or binary, add its `not_run` line, and rerun.
    - **Defect** in every other case, for example a loopback alias such as 127.0.0.2, or os error 35 from a non-blocking accept on macOS. Record the test and host in the PR description and draft an issue (filed only with the requester's approval). Run the remaining sections one at a time, and never count the step as passed.
  - If the host is not Linux, also run on a Linux host. If none is available, say in the PR that CI's `host-tests` run is the only Linux evidence for these commands.
  - Record the run summaries in the PR description.

- [ ] **Step 6: Update docs**
  - README: append to T1's paragraph: "`scripts/run_tests.sh` runs every `host-tests` step of `.github/workflows/test.yml` in CI order, except named setup steps and the allowlist in `src/tooling/local_runner.rs` (steps that need Linux, Docker, or network access or credentials), which it lists at the end. A harness test fails when the two drift apart."
  - SUITES.md: "`scripts/run_tests.sh` runs this `check` command and every other `host-tests` step, except setup steps and an allowlist of Linux-only, Docker-only and network or credential steps, which it prints as not run. `tooling::local_runner::run_tests_reproduces_every_host_tests_step_outside_the_allowlist` enforces it."
  - CLAUDE.md line 34: `- **Node.js**: 26.15.0 (docs site, Cloudflare local runtime, \`services/celld-store\` tests, hosted egress collector, container-publishing recipe)`.
  - CLAUDE.md lines 211-212 become: "The complete prescribed suite is `scripts/run_tests.sh`. It runs every step of the `host-tests` job in `.github/workflows/test.yml` except setup steps and an allowlist of Linux-only, Docker-only and network/credential steps, which it lists at the end (a harness test fails on drift), plus the four adapter integration suites. It needs Node, Python 3, `jq` and ShellCheck on `PATH`. The `format.yml` gates run separately." Keep the following `VICEROY_BIN` and qualification sentences, and the six numbered gates (`check ci-gate-docs` compares them with `.claude/commands/check-ci.md`).
  - Consolidation plan: `- [ ]` → `- [x]` on lines 72 and 73 only.

- [ ] **Step 7: Verify and commit**
  - Run the harness gates and `scripts/test_integration.sh check`. Expected: clean.
  - Run `git grep -n 'All tests completed successfully' -- scripts`. Expected: no output.
  - Commit:
    ```sh
    git add -A crates/edgezero-test-harness scripts docs CLAUDE.md
    git commit -m "Run every host-tests step from the local test runner"
    ```

**Open points:**
- Steps are keyed by name. T5, T8, T9, T11 and T12d reshape steps, and T11 and T12d each rename one (the table uses the new names), so the failing parity output is the authoritative to-do list; the table above is a forecast.
- The runner grows substantially, including CI's second `-p edgezero-cli` run, which per-section matching requires. That is the cost of the spec's parity goal.
- A local ShellCheck older than `ubuntu-latest`'s may miss newer warnings. Parity checks the command, not the version.

---

## Verified Facts: T1 and T13

All at `0e595df3`, from the files or the stated probe.

- **Scripts directory.** `git ls-files scripts` lists 57 files: 40 from the first base plus the 17 `main` added. Eleven stay, 46 do not. `scripts/node_modules/` is ignored (`.gitignore:2`).
- **Node counts** (static):
  - `ci_tooling.test.mjs`: 44. New cases are at lines 461, 476 and 498; the package-set assertion is at line 272.
  - `run_test_nonzero.test.mjs`: 136. The new case is at line 295 (Viceroy 0.23 structured diagnostic). 41 cases need the harness binary (lines 618-711 and 713).
  - `qualify_response_egress.test.mjs`: 2.
- **Package imports.** Only `ci_tooling.test.mjs:18` imports `yaml`; `axum_container_helpers.mjs:10` imports `smol-toml`. `axum-container.yml:106` and `:154` install the scripts package; Dependabot watches it at `dependabot.yml:37-42`.
- **Viceroy fakes.** `ci_tooling.test.mjs:715` lists seven names while `:722` prints `6 passed`. `run_test_nonzero.sh:121` needs only a positive count. `ci_viceroy.sh:90` is the stock-identity recheck. `VICEROY_PATCH_SHA256` (`test.yml:612`) equals the sha256 of `patches/viceroy/0.23.0-body-readiness.patch`.
- **M5, probed on scratch copies with bash 3.2.**
  - Deleting `run_tests.sh` lines 24-27 leaves `bash -n` at 0. With `VICEROY_BIN` unset, that copy exits 41 at `npm ci --prefix scripts …`; the original exits 1 after only `rustup` calls.
  - Deleting lines 25-28 gives `line 111: syntax error: unexpected end of file`.
- **M4 and the egress shim.** Line 51 of `qualify_response_egress.mjs` ends `!url.password &&`, so the old M4 text matched nothing. The shim, run with Node 26.15.0 on a copy laid out like the repository, gives exit 0 for the valid target, 2 for the token origin and 3 for a missing module. With the new M4, the token origin exits 0. The schedule has 26 distinct probes.
- **M7 and M8**, run against the Node tests on scratch copies: each named test passes unmutated and fails mutated. `test.yml:614` holds a second `fail-fast: false`, which M3 does not touch.
- **Inventory.**
  - 514 cases. 219 commands name `test_integration.sh` and 199 name `run_test_nonzero.sh`. Sentinels per environment: 48, 3, 118, 15, 51. sha256 `fc89bb75…`.
  - Only the five planned `EZ-25/acceptance` legs name a script this plan deletes.
  - The `expected` text of `05` and `05b` (lines 18772 and 19151) names `check_outbound_docs_contract.mjs` and `check_outbound_legacy_api.sh`.
- **Live callers** outside the exclusions, matched by file name, include:
  - `H/src/runners/ci.rs:297` and `H/src/runners/ci/platforms.rs:403`;
  - `crates/edgezero-cli/tests/celld_generated_proof.rs:816`;
  - `crates/edgezero-cli/tests/native_aws_emulator_proof.rs:3,88,1119,1190`;
  - `crates/edgezero-core/tests/canonical_form_pins.rs:4`;
  - `crates/edgezero-adapter-spin/src/cli/push_local.rs:69`.

  909 tracked files (about 30 MiB) remain after the exclusions.
- **Harness.**
  - Bin-only, with no `tests/` directory. `mod startup;` is at `src/main.rs:6`, `repository_root` at `:160`. `unsafe_code = "deny"`.
  - The YAML-to-JSON precedent is `src/evidence/cutover/ownership_tests.rs:305`. `automatic_ci` (`:311`) pins the Axum run text including `--output "$run"` (`:337`), so parity strips that argument instead of editing CI.
  - Self-re-exec with `current_exe()` and `--exact` exists at `src/fidelity/tests.rs:28-31`.
  - Cargo sets `CARGO_BIN_EXE_<name>` only for integration tests and benches. `serde_yaml_ng` is still `=0.10.0`, and T1 Step 3 re-proves its behavior on the base.
- **`host-tests`.**
  - 67 steps. Two write `$GITHUB_ENV`: lines 96 and 489.
  - "ShellCheck smoke scripts" runs `shellcheck -x --severity=warning scripts/*.sh scripts/lib/*.sh` (line 220), so it also lints scripts that stay.
  - The official TLS proofs in `crates/edgezero-cli/tests/celld_generated_proof.rs` are `#[cfg(target_os = "linux")]`.
- **Docs anchors.**
  - `CLAUDE.md`: Node is on line 34 ("for docs site only"); the gates are lines 202-207; the runner paragraph is lines 211-215.
  - `H/SUITES.md:665-671`.
  - Consolidation plan lines 72-73.
  - `H/README.md:152-161`, with the layout line at 165.
- **D1 and D2** are fixed by #287 (`4a8f9d39`): `crates/edgezero-adapter-spin/src/cli/provision_local.rs:671` and `crates/edgezero-cli/src/config.rs:1003-1007`. `runtime-config.toml.hbs` and `push_sqlite.rs` no longer exist.
