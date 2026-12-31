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

This revision is based on `main` at `0e595df3` (2026-12-30). The first version was based on
`e0bf8402`. Review found that `main` had since added 17 files under `scripts/`, rewritten the
smoke scripts and fixed the two product defects the first plan worked around (Resolved
Question 2). Every file under `scripts/` at `0e595df3` has a disposition below.

## The Rule

1. A shell script whose job is to launch, install or set something up stays a shell script.
   So does a tool that applications copy and run.
2. Every test or check moves to Rust.
   - Repository-wide checks, the demo smoke tests, and tests of the scripts that stay go into
     the harness.
   - Proofs of one crate's code go into the crate that owns that code, next to the Rust test
     support that already exists there.
3. JavaScript stays only where JavaScript is the code under test, or where the runtime under
   test ships only as a Node package. Such tests live next to the code they test, not under
   `scripts/`.

**Assertion logic** means deciding pass or fail about code, configuration or documents under
test. A fail-closed precondition inside a script that stays (a pinned version, a download
checksum, a required environment variable, the identity of a cached binary) is part of setting
up, not assertion logic. `ci_viceroy.sh`, `install-actionlint.sh` and `install-yq.sh` keep theirs.

## Goals

- No `.mjs` test, check or test runner remains under `scripts/`. One JavaScript tool stays
  there: the hosted egress collector `qualify_response_egress.mjs` (Resolved Question 1). The
  Axum container setup helper moves next to the recipe it serves (Resolved Question 3).
- No shell script under `scripts/` contains assertion logic, except `run_test_nonzero.sh`
  (Designer Calls).
- A harness test pins the exact set of tracked files under `scripts/`, recursively. Each entry
  names its kind (launcher, setup or tool) and its reason. A new file fails the test
  until it is added with a reason, and a test or check cannot be added as a kept kind.
- `run_tests.sh` runs every step of the `host-tests` job in `test.yml`, apart from an explicit
  allowlist. An allowlist entry must name its reason, and only three reasons are accepted:
  the step needs Linux, needs Docker, or needs network access or credentials (for example the
  `gh attestation verify` download). Steps that need Python, Node or another installed tool
  still run locally. A harness test enforces this.
  - A step is allowlisted as Linux-only only when its code is `cfg(target_os = "linux")` or needs
    a Linux-only binary. A test that fails on macOS because of a fixture bug is a defect to
    report, not an allowlist entry.
  - `run_tests.sh` ends by printing every allowlisted step and its reason, so a local run never
    reports a skipped step as passed.
  - `format.yml` (fmt, Clippy, docs lint) stays outside `run_tests.sh`; CLAUDE.md lists those
    gates separately.
- The `scripts/package.json` tooling package and its lockfile are deleted (Resolved Question 3).
- One pull request, with one commit per converted unit so a reviewer can step through it.

## Non-Goals

- Converting launchers, installers, setup scripts or tools (listed below).
- Converting the celld-store service tests (`services/celld-store/test/`). They test
  JavaScript code with a controlled clock and access to internal helpers that Rust cannot reach.
- Converting `crates/edgezero-test-harness/fixtures/reusable-app/crates/fixture-cloudflare/serve.cjs`
  or that fixture's `records.test.mjs`. Cloudflare's local runtime ships only as a Node package.
- Converting the tests of the container-publishing recipe's JavaScript modules
  (`examples/container-publishing/*.mjs`). They test JavaScript, so they stay JavaScript and move
  next to the recipe (Rule 3).
- Moving the `check_no_nested_app_config` binary out of `edgezero-cli`. It is already Rust,
  and moving it would remove the public `nested-app-config-check` feature.
- Anything under `.github/actions/*/tests/`.
- Any production code or runtime behavior change. The two product defects the first version
  worked around are fixed on `main` (Resolved Question 2), so no opt-in fix remains.

## Anti-Goals

The work fails, even if it compiles and CI is green, if:

- A converted check passes on an input the old script rejected.
- A check passes when it scanned nothing (an empty directory, a wrong root, a pathspec typo).
- A behavioral check is replaced by a source-presence check (the consolidation plan's invariant).
- An old script survives as a compatibility wrapper, or a second implementation remains.
- A Linux- or Docker-only proof reports a pass on a host where it could not run.
- A Node or shell original is deleted before its Rust replacement has run green once where the
  original ran (Verification).
- `run_tests.sh` can drift from CI again without a test failing.

## Constraints

- Harness invariants from its README and the consolidation plan hold: static checks start no
  provider runtime and create no fixture run, the harness is built once per CI job, and no test
  guard makes a nested harness Cargo invocation. The ported dependency checks keep running
  `cargo tree`, and the feature-matrix check keeps running `cargo check`, as the old scripts did.
- The harness is a separate Cargo workspace with its own lockfile, and it is test tooling,
  not a shipped crate. Its normal dependencies are `toml`, `sha2`, `serde_json`, `rustls`,
  `rcgen`, `nix` and process/network crates; `syn`, `quote` and `serde_yaml_ng` are
  dev-dependencies only. Converted checks run inside the harness binary, so the builder may
  promote `syn` and `serde_yaml_ng` to normal dependencies and add `regex` at the version the
  root `Cargo.lock` resolves. No dependency is added to any shipped EdgeZero crate. Test-only
  dependencies of workspace crates may be added; prefer versions the root workspace already
  pins (`rustls`, `tokio-rustls`).
- `scripts/test_integration.sh` is named by 219 acceptance-inventory commands and
  `scripts/run_test_nonzero.sh` by 199. Both paths stay.
- Inventory identities, per-case source and criterion digests, the reviewed-leg digest,
  criterion text and planned/ready statuses do not change.
  - The only inventory edits are the `command` fields of the five planned legs that name the Node
    docs checker (`EZ-25/acceptance/01`, `02`, `03`, `05`, `05b`). A recorded `git diff` must show
    exactly those five lines changed.
  - Leg `05b` binds sentinel `outbound_docs_checker_rejects_drift`, so a Rust test with that exact
    name must exist. Its command currently names a file that does not exist.
  - Legs `01` to `05` get `scripts/test_integration.sh check docs-contract`. Leg `05b` gets
    `scripts/run_test_nonzero.sh` with that sentinel, because a sentinel names a test, not a
    selector. Both keep today's scope, even though the frozen criterion text of `05`/`05b` also
    mentions the legacy-API scanner and the docs formatter.
  - Changing `command` does not disturb the reviewed-leg digest, which hashes only leg keys
    (`src/evidence/cutover/catalog.rs`). It does change the whole-file hash pinned in
    `src/evidence/cutover/reviewed_tests.rs`. That pin, and any `reviewed_owners.json`
    fingerprint a task changes, are reviewed exceptions listed in the PR.
- Required CI job and check names do not change.
- Existing CI pins (toolchain, Viceroy, Spin, Wrangler, `wasm-bindgen-cli`, `celld 0.6.3`,
  Docker image digests) do not change, and no new pin is added.
- Some proofs only run on Linux (the celld TLS proof) or need Docker (AWS emulators, celld fleet,
  geo KV, the Axum container smoke). On other hosts they must fail or report unverified, never pass.
- Historical documents under `docs/superpowers/` are not rewritten. Live guides are updated.
  The one exception is ticking the Task 3 checklist of the consolidation plan this work finishes.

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

### Stays

| File | Kind and why it stays | Change |
| --- | --- | --- |
| `qualify_response_egress.mjs` | Tool: hosted evidence collector whose wire behavior comes from Node (Resolved Question 1) | None. Its Node test moves to Rust |
| `test_integration.sh` | Launcher: builds and starts the harness | None |
| `run_tests.sh` | Launcher: local entry point named by CLAUDE.md and docs | Replace `node` and check-script lines with harness calls. Add the `host-tests` steps it skips today |
| `run_test_nonzero.sh` | Launcher: wraps `cargo test` with a nonzero-count guard. 199 inventory bindings | None. Its Node tests move to Rust |
| `check_shared_dep_pins.sh` | Launcher: runs three existing Rust tests | None |
| `ci_viceroy.sh` | Setup: CI Viceroy cache before the harness runs | None. Its Node tests move to Rust |
| `run_coverage.sh` | Launcher: wraps `cargo llvm-cov` | None |
| `install-actionlint.sh`, `install-yq.sh` | Setup: run in the deploy-action and axum-container workflows, which have no Rust toolchain | None |
| `prepare_generated_axum_container.sh` | Setup: scaffolds and stages the disposable app the container recipe builds | Its helper calls name the helper's new path |
| `test_axum_container_handoff.sh` | Tool: the build/import handoff that applications copy, at a path the publishing guide fixes | Its default smoke runs the Rust container proofs instead of the two deleted shell scripts, which also removes its `app-name` helper call. Its tests move to Rust |

### Becomes A Harness `check` Selector

| File | Notes |
| --- | --- |
| `check_no_placeholder_pins.sh` | grep gate over pin tests |
| `check_no_legacy_typed_reads.sh` | grep gate over handler usage and nested `AppConfig`, including `*.rs.hbs` templates |
| `check_outbound_legacy_api.sh` and `check_outbound_legacy_api.test.mjs` | 1,232-line `git grep` scanner. Keep `git grep` as the scan source so tracked-file scope is unchanged. The Node tests become colocated Rust tests |
| `check_outbound_docs_contract.mjs` | 2,988 lines, currently untested. The port adds tests, including `outbound_docs_checker_rejects_drift`. Use the `regex` crate so patterns port one for one; JavaScript `\b` and `\w` are ASCII, so use ASCII-mode classes where the JS relied on that |
| `check_geo_dependency_contract.sh`, `check_native_store_dependency_contract.sh`, `portable_dependency_checks.sh` and `portable_dependency_checks.test.mjs` | Dependency checks. They use `cargo tree` output on isolated graphs; keep that source and the offline/locked flags |
| `check_adapter_feature_matrix.sh` | Takes `<adapter> <native\|target>`. The harness CI runner already shells out to it (`src/runners/ci.rs`, `src/runners/ci/platforms.rs`); it calls the Rust function directly afterwards |
| `check_ci_gate_docs.sh` and `test_ci_gate_docs.sh` | CLAUDE.md's CI Gates list must match `.claude/commands/check-ci.md`. The 14 shell test cases become colocated Rust tests |

### Becomes Harness Rust Tests

| File | Notes |
| --- | --- |
| `ci_tooling.test.mjs` | Workflow YAML assertions, `run_tests.sh` behavior and `ci_viceroy.sh` cache/identity behavior. Parse workflows with `serde_yaml_ng`, keeping duplicate-key and malformed-YAML rejection. Drive the shell scripts as subprocesses with the same fakes. Extend the local/CI parity test to cover every check step in the `host-tests` job |
| `run_test_nonzero.test.mjs` | Drive `run_test_nonzero.sh` as a subprocess, keeping every case |
| `qualify_response_egress.test.mjs` | Drive the collector as a subprocess, like the shell scripts that stay |
| The Axum container cases about scripts that stay, workflow wiring or pins | From `scripts/tests/`: the handoff's shell blocks, `publish.sh` blocks, `axum-container.yml` wiring and trigger paths, the `tools.env` pin, and the prepared-fixture cases. The prepared-fixture cases fail, not skip, when CI expects the fixture |

### Becomes A Harness Suite

| File | Notes |
| --- | --- |
| `smoke_test_kv.sh`, `smoke_test_config.sh`, `smoke_test_secrets.sh`, `smoke_test_config_key_override.sh`, `spin_version_guard.sh`, `lib/smoke_warmup.sh` | A demo smoke phase against `examples/app-demo` for all four adapters, run in CI. It stages app-demo's tracked files into a temporary root under the repository's `target/` (deep enough that app-demo's relative path dependencies resolve) and runs the real `app-demo-cli provision --adapter X --local` there, because no adapter manifest is tracked. Reuse the harness's launch patterns (spawn and poll, process supervision, the pinned `wrangler dev` invocation CI already runs) rather than `fastly compute serve` or a global `wrangler`. Keep `app-demo-cli` (`provision`, `config push`, `--key`, `--local`, `serve`) as real subprocesses: it is part of what is tested. The Spin version floor joins the harness's existing Spin tool checks. The Spin Cloud section needs a Fermyon login, which CLAUDE.md forbids in tests: it runs with `cloud = true` and a fake `spin` executable on `PATH` that records the `spin cloud key-value set` call |

### Moves To The Owning Crate

| File | New home |
| --- | --- |
| `celld_store_tls_terminator.mjs` | A Rust TLS proxy in `crates/edgezero-cli/tests/support/celld_tls_proxy.rs`, shared by the celld generated proof and the geo KV proof |
| `run_native_celld_integration.mjs` and its test | Binary checks (pinned `celld 0.6.3`, not a modified build, executable unchanged during the run) move into the Rust proofs. CI calls the cargo tests through `run_test_nonzero.sh` |
| `run_celld_store_fleet_proof.mjs` and its test | An ignored test in `crates/edgezero-store-celld/tests/`. It reads `applyWindowMs` from `services/celld-store/src/index.js` rather than copying it. Local-only, as today |
| `native_aws_test_admin.mjs` and its test | Rust emulator administration used by `crates/edgezero-cli/tests/native_aws_emulator_proof.rs` and by the geo KV proof |
| `run_native_aws_integration.mjs` and its test | Container lifecycle (pinned image digests, loopback-only published ports) moves into the Rust proof. The advisory `native-aws-emulator` CI job calls cargo directly and drops Node |
| `run_geo_kv_integration.mjs` and its test | An ignored test in `examples/geo-kv-prototype/tests/` (a separate workspace). Local-only, as today |
| `test_generated_axum_container.sh`, `test_axum_container_deployment.sh` and their Node tests | Ignored Docker tests in `crates/edgezero-cli/tests/`, the crate whose scaffold templates (`Dockerfile.hbs`, `dockerignore.hbs`, the generated handlers) they prove. Their unit cases run as ordinary tests. The handoff runs the Docker tests while the pulled image exists, and they keep writing the `smoke` and `compose` evidence |

### Moves Next To The Code It Tests

| File | New home |
| --- | --- |
| `axum_container_helpers.mjs` | `examples/container-publishing/`, with a `package.json` and lockfile there for `smol-toml`. It keeps the setup subcommands `stage-sources` and `record-inputs`, which use the recipe's own context walker and tar reader. `app-name`, `dependencies` and `runtime-tar` serve only the two smoke scripts and move into the Rust container proofs |
| `tests/axum_container_tar.mjs`, the recipe-module cases of `tests/test_axum_container_*.test.mjs` and the helper's setup cases | `examples/container-publishing/tests/`, still JavaScript (Rule 3). They test `audit_lock.mjs`, `verify_artifacts.mjs`, `prepare_inputs.mjs` and the helper, mostly through internals that are not on any CLI |

### Deleted

- `scripts/lib/smoke_backup.sh` and `scripts/lib/smoke_backup_test.sh`. The staged root replaces
  backups. Their invariants become demo-smoke tests: a run leaves `examples/app-demo` unchanged,
  ignored files included; it stops the whole process tree it started; it never signals a process
  it did not start; and each adapter's provision writes only its expected files.
- `scripts/package.json` and `scripts/package-lock.json`. `ci_tooling.test.mjs` is the only
  importer of `yaml`, and `smol-toml` moves with the helper.

## CI And Docs Changes

- `host-tests`: individual check steps collapse into the existing `scripts/test_integration.sh check`
  step. The "Smoke backup helper unit tests" step goes with its subject. The "ShellCheck smoke
  scripts" step keeps linting the shell scripts that stay and drops the emptied `scripts/lib/`
  glob. Node stays in this job for `services/celld-store/test` and for the harness tests,
  which drive the egress collector through `node`.
- `native-aws-emulator`: drops `setup-node`. The `native-aws-emulator-scope` path filters name the
  Rust files instead of the deleted scripts.
- `adapter-wasm-tests`: keeps Node for Cloudflare. Gains the demo smoke phase.
- `axum-container.yml`: `npm ci` runs in `examples/container-publishing/` instead of `scripts/`,
  and Node runs the helper and the recipe's JavaScript tests in their new place. The native job
  gains a Rust toolchain to run the container proofs from the handoff, and the prepare job builds
  the harness to run the prepared-fixture tests. Trigger paths follow the moved files.
- Live guides are updated wherever they show a removed command or path:
  `docs/guide/native-celld-stores.md`, `native-aws-stores.md`, `native-geo.md`,
  `adapters/axum.md`, `publishing-axum-containers.md`, `deploying-axum-containers.md`, the harness
  README and SUITES, CLAUDE.md, and the consolidation plan's Task 3 checklist.

## Verification

- Before deleting a script, record its failure cases. Each becomes a Rust test, and the old script
  is shown to reject every recorded case (old to new). Each task records this with its own
  old-script driver; the results go in the PR description.
- The docs-contract port is checked item by item, not by count. Its phrase lists are extracted
  mechanically from the Node checker and pinned by digest. A differential generated from the Rust
  rule table appends each forbidden phrase and removes each required one, and both checkers must
  fail with the same message group.
- Live provider proofs (the Linux celld TLS proof, the celld fleet, the AWS emulators, geo KV and
  the Axum container smoke) need one recorded green run of the Rust replacement where the original
  ran (Linux, Docker, the official `celld 0.6.3`, or the axum-container native job) before the
  original is deleted. Without such a host, the original stays until the run exists, execution
  stops at that task, and the pull request is not ready: the requester decides whether to provide
  a host or to narrow the scope through an amended spec.
- Demo smoke: each script/adapter combination that passes at the revision base gets an
  old-versus-new run against a few app-demo mutations, with matching results. Each combination that
  fails at the base is recorded with its cause (tool, stale assertion or product defect). A branch
  CI run with per-adapter timings comes before the smoke scripts are deleted.
- Compare test counts per converted file: cases before, Rust cases after. Static counts at
  `0e595df3`: the original six Node test groups have 255 cases, the Axum container tests 166,
  `test_ci_gate_docs.sh` 14 and `lib/smoke_backup_test.sh` 50.
- Pass counts (harness, workspace, Node) are recorded at the start of execution on the revision
  base, not copied from an earlier base.
- Run the six CLAUDE.md gates, harness tests and strict Clippy, `scripts/test_integration.sh check`,
  and the full `scripts/run_tests.sh` with the repaired `VICEROY_BIN` (`patches/viceroy/README.md`).
- Linux- and Docker-only proofs are verified in CI or on a recorded Linux host. Local macOS results
  for them are reported separately and never counted as passes.

## Designer Calls For Review

- Option A for static checks.
- `run_test_nonzero.sh` keeps its shell logic. Rewriting it would touch 199 reviewed inventory commands.
- `check_shared_dep_pins.sh` stays, because it only launches Rust tests.
- The nested `AppConfig` checker stays in `edgezero-cli`.
- The demo smoke tests use the harness's launch patterns and run `provision --local` in a staged root.
- The harness may add `regex` and promote `syn` and `serde_yaml_ng` to normal dependencies.
- `run_tests.sh` parity excludes a `host-tests` step only for Linux, Docker, or network/credentials.
- The Spin Cloud smoke runs with `cloud = true` and a fake `spin` on `PATH`.
- The five inventory commands keep their current, narrow scope.
- `scripts/` is pinned file by file (Resolved Question 3).
- The Axum container handoff and preparation scripts stay, and `axum_container_helpers.mjs` keeps
  its setup subcommands in JavaScript: `record-inputs` must hash with the recipe's own JavaScript
  context walker, and a Rust copy would be the second implementation the anti-goals forbid.

## Resolved Questions

1. **Hosted egress collector (decided 2026-12-09: keep in Node, move its test).** `qualify_response_egress.mjs`
   records how a deployed origin behaves when a client stops reading, reads slowly or disconnects.
   Its wire behavior comes from Node internals (`https.request` with `agent: false`, buffering before
   backpressure, chunk boundaries that set the pause count, and how `destroy()` closes the
   connection). The Rust validator only checks action, end state, result and a nonzero pause count.
   A Rust client that satisfies the validator could still change future hosted evidence.
2. **Smoke scripts and product defects (decided 2026-12-09, updated 2026-12-30).** Stale assertions
   are updated to today's intended behavior while porting, and each change is listed in the PR.
   At `0e595df3` the known one is the secrets scripts expecting the 500 body to contain "required
   secret is not configured"; the app sanitizes that body (`app-demo-core/src/handlers.rs` asserts
   the text is absent). The two product defects found while planning are fixed on `main`:
   - D1: `provision --local` writes `path = ".spin/sqlite_key_value.db"` for each Spin store, and
     `config push --local` writes that same file (#287).
   - D2: `config diff --adapter spin` selects Spin Cloud through `[adapters.spin.adapter] cloud = true`
     and exits 2 for a Cloud read; the smoke script already asserts that.
3. **Files added after the first version (decided 2026-12-30).** Every file under `scripts/` at
   `0e595df3` is in scope, under the same rule, and a harness test pins the file set so later
   additions are classified. The Axum container setup helper needs `smol-toml` and must stay
   JavaScript, so it moves with its own `package.json` next to the recipe in
   `examples/container-publishing/`, and `scripts/package.json` is deleted as #579 states.

## Left To The Plan

Selector, module and test names, and the order of tasks.
