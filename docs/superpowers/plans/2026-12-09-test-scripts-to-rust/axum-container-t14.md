Part of the [test scripts to Rust plan](../2026-12-09-test-scripts-to-rust.md).
Read its Global Constraints, Context Per Task and Review Focus first.

## Shared context for T14: Axum container set

`main` added the Axum container set after the first plan. At `0e595df3` it is 14 tracked files under `scripts/`:
`axum_container_helpers.mjs`, `prepare_generated_axum_container.sh`, `test_axum_container_handoff.sh`,
`test_generated_axum_container.sh`, `test_axum_container_deployment.sh`, `tests/axum_container_tar.mjs`, six
`tests/test_axum_container_*.test.mjs`, `package.json` and `package-lock.json`. The workflow
`.github/workflows/axum-container.yml` runs them. T14a moves what stays JavaScript next to the recipe. T14b ports the rest to Rust
and wires the handoff to the Rust proofs.

**Dispositions (spec, approved).**

- Stay in `scripts/`:
  - `prepare_generated_axum_container.sh` (`Kept::Setup`).
  - `test_axum_container_handoff.sh` (`Kept::Tool`): applications copy it, and the publishing guide fixes its path.
- Move to `examples/container-publishing/`:
  - `axum_container_helpers.mjs`, with its own `package.json` and lockfile for `smol-toml`. It keeps `stage-sources` and
    `record-inputs`.
  - `app-name`, `dependencies` and `runtime-tar` serve only the two smoke scripts. They move into the Rust proofs.
- Become Rust: `test_generated_axum_container.sh`, `test_axum_container_deployment.sh` and their unit cases, in
  `crates/edgezero-cli/tests/axum_container_proof/`.
- Deleted: `scripts/package.json` and `scripts/package-lock.json`.

**Callers at `0e595df3`** (everything T14 must repoint):

- `prepare_generated_axum_container.sh` calls the helper twice:
  - `stage-sources` (line 19);
  - `record-inputs` (line 30).

  It calls no script that T14 deletes.
- `test_axum_container_handoff.sh` calls into the set only in the `APP_SMOKE_SCRIPT`-unset branch (lines 91-96):
  - the smoke script (line 92);
  - helper `app-name` (line 94);
  - the Compose script (line 95).

  Its other inputs are the files the publishing guide's copy list fixes, and none of them moves:
  - `tools.env` (line 9);
  - `prepare_inputs.mjs --verify` (line 49);
  - `verify_artifacts.mjs` (lines 58, 62, 84, 141, 143);
  - `audit_lock.mjs` (line 115).
- `test_generated_axum_container.sh` calls the helper three times:
  - `app-name` (line 39);
  - `dependencies` (line 87);
  - `runtime-tar` (line 143).

  Its comment at line 8 names `npm ci --prefix scripts`.
- `test_axum_container_deployment.sh` reads only `examples/axum-deployment/compose.yaml` (line 28).
- The publishing guide's copy list (`docs/guide/publishing-axum-containers.md:110-115`) fixes six paths:
  - `examples/container-publishing/` `tools.env`, `prepare_inputs.mjs`, `audit_lock.mjs`, `verify_artifacts.mjs` and `publish.sh`;
  - `scripts/test_axum_container_handoff.sh`.

  Line 117 says to keep them. T14 moves none of them.
- `examples/container-publishing/release.yml:93` sets `APP_SMOKE_SCRIPT`, so applications never reach the default-smoke branch.

**Case map.** The 166 Node cases are mapped by subject. "Rust unit" means ordinary tests in the
`axum_container_proof` target, which `cargo test --workspace --all-targets` runs. None of the Node cases ran Docker.
The two `#[ignore]` Docker tests port the bodies of the two shell scripts.

| Node file (`scripts/tests/`) | Cases | JS beside the recipe | Harness (`H/src/tooling/axum_container.rs`) | Rust unit (`axum_container_proof`) |
| --- | --- | --- | --- | --- |
| `test_axum_container_shell.test.mjs` | 14 | 0 | 0 | 14 |
| `test_axum_container_advisories.test.mjs` | 31 | 24 | 7 | 0 |
| `test_axum_container_deployment.test.mjs` | 24 | 0 | 1 | 23 |
| `test_axum_container_preparation.test.mjs` | 19 | 10 | 3 (`#[ignore]`, prepare job) | 6 |
| `test_axum_container_publishing.test.mjs` | 24 | 11 | 13 | 0 |
| `test_axum_container_artifacts.test.mjs` | 54 | 51 | 2 | 1 |
| **Total** | **166** | **96** | **26** | **44** |

Publishing case 391 ("both workflows retain failure diagnostics…") is split, and its primary destination is the harness. Its
`artifact_ids` assertion becomes one added JS case. The recipe tests therefore have 97 cases.

**Environment for the Rust proofs.** These names follow the recipe's existing `AXUM_*` and `APP_SMOKE_SCRIPT` names, not
`EDGEZERO__*`, because Spin `serve` forwards that prefix into guests:

- `AXUM_PREPARED_CONTEXT`: the prepared app directory. This is the existing name the prepared-fixture cases use.
- `AXUM_CONTAINER_IMAGE`: a borrowed image. When it is unset, the smoke builds its own image and removes it afterwards.
- `AXUM_CONTAINER_PLATFORM`: optional; the default is the native platform.
- `AXUM_CONTAINER_EVIDENCE`: optional parent directory. The smoke writes `smoke/` under it and the Compose check writes
  `compose/`. Each of those must not exist beforehand.

**CI cost.** Neither job caches Cargo today. T14b adds two compiles:

- The `prepare` job runs three ignored harness tests. That builds the harness test binary, 79 crates including `aws-lc-sys`
  (`cargo tree … -e normal,build,dev`).
- The `native` job runs on each arch. It builds the `axum_container_proof` target with
  `--no-default-features --features cli`, 178 crates for the host target.

T14b adds one `actions/cache@v5` step to each job, the tag `test.yml:30` and `format.yml:26` already use, so no new pin:

- `prepare` caches the registry, root `target/` and `crates/edgezero-test-harness/target/`.
  - Key: `${{ runner.os }}-cargo-axum-container-prepare-${{ hashFiles('Cargo.lock', 'crates/edgezero-test-harness/Cargo.lock', '.tool-versions') }}`.
  - The cached root `target/` also speeds the `cargo run -p edgezero-cli` scaffold step, which is uncached today.
- `native` caches the registry and `target/`.
  - Key: `${{ runner.os }}-${{ matrix.arch }}-cargo-axum-container-native-${{ hashFiles('Cargo.lock', '.tool-versions') }}`.

The executor records the cold and warm step durations and cache sizes in the PR. If the added caches evict others (a known
failure class on this repository), the native caches drop `target/` and keep only the registry.

---

## Task T14a: Move the container helper, its package and the recipe's JavaScript tests next to the recipe

**Files:**
- Move with `git mv`, then edit:
  - `scripts/axum_container_helpers.mjs` → `examples/container-publishing/axum_container_helpers.mjs`. Only the two
    imports change, at lines 9 and 11: `'./verify_artifacts.mjs'` and `'./prepare_inputs.mjs'`.
  - `scripts/package.json` → `examples/container-publishing/package.json`:
    - `"name": "edgezero-container-fixture"`;
    - `"private": true`;
    - `"dependencies": {"smol-toml": "1.9.1"}`, with `yaml` dropped. Its only importer, `ci_tooling.test.mjs`, is
      already deleted by T1.
  - `scripts/package-lock.json` → `examples/container-publishing/package-lock.json`:
    - the same `name` in both name fields;
    - `yaml` removed from the root dependencies;
    - the `node_modules/yaml` entry removed;
    - the `node_modules/smol-toml` entry byte-identical.
  - `scripts/tests/axum_container_tar.mjs` → `examples/container-publishing/tests/tar.mjs`, unchanged.
- Create. The cases are cut from the old files and pasted unchanged, with the same test names. Only import paths and the
  repository-root URL change (`new URL('../../../', import.meta.url)`).
  - `examples/container-publishing/tests/advisories.test.mjs`, 24 cases from advisories:
    - lines 103 (×2), 113 (×4), 119, 126, 132 and 162 (×15);
    - plus its `fixture()` helper, lines 82-100.
  - `examples/container-publishing/tests/verify_artifacts.test.mjs`, 52 cases:
    - every artifacts case except lines 136, 522 and 532;
    - plus the split case `artifact selection never selects failure diagnostics`. It takes publishing lines 404-406
      verbatim and asserts `artifact_ids` on two `failed-*` names throws `/Accepted artifacts missing or duplicated/`.
  - `examples/container-publishing/tests/prepare_inputs.test.mjs`, 11 cases from publishing: lines 29, 74, 85, 94, 121,
    143, 153 (×4) and 186.
  - `examples/container-publishing/tests/axum_container_helpers.test.mjs`, 10 cases from preparation: lines 81, 109,
    131, 150, 159, 195, 216, 224, 234 and 247.
- Create `H/src/tooling/axum_container.rs` with three tests, and declare `mod axum_container;` in `H/src/tooling/mod.rs`.
- Modify. The 68 residual cases stay until T14b, with imports repointed to the moved files:

  | Residual file | Cases kept (Node line) |
  | --- | --- |
  | `test_axum_container_shell.test.mjs` | all 14 |
  | `test_axum_container_deployment.test.mjs` | all 24 |
  | `test_axum_container_advisories.test.mjs` | 17, 23 (×3), 41 (×3) = 7 |
  | `test_axum_container_preparation.test.mjs` | 75 (×3), 118, 289, 306, 322, 338, 349 = 9 |
  | `test_axum_container_publishing.test.mjs` | 171, 198, 222, 255, 274 (×2), 336 (×2), 391 (YAML part only), 409, 429 = 11. Cases 436 and 447 are ported below |
  | `test_axum_container_artifacts.test.mjs` | 136, 522, 532 = 3, each using a plain temporary directory in place of `caseTest` |
- Modify `scripts/prepare_generated_axum_container.sh:19,30` to call `"$ROOT/examples/container-publishing/axum_container_helpers.mjs"`.
- Modify `scripts/test_axum_container_handoff.sh:94` to use the same path. T14b removes the line.
- Modify `scripts/test_generated_axum_container.sh`:
  - line 11 `HELPERS` points to the same path;
  - the line 8 comment becomes `npm ci --prefix examples/container-publishing --ignore-scripts`.
- Modify `.github/workflows/axum-container.yml`:
  - Delete the trigger paths `scripts/axum_container*.mjs` and `scripts/package*.json` from both events (lines 20-21 and
    39-40). `examples/container-publishing/**` already covers the moved files.
  - In both jobs, `npm ci --prefix scripts --ignore-scripts` becomes
    `npm ci --prefix examples/container-publishing --ignore-scripts`: `prepare` line 106 and `native` line 154.
  - The `prepare` step "Prepare one application and lockfile" (lines 107-112) becomes:
    ```sh
    ./scripts/prepare_generated_axum_container.sh "$RUNNER_TEMP/fixture"
    node --test examples/container-publishing/tests/*.test.mjs
    AXUM_PREPARED_CONTEXT="$RUNNER_TEMP/fixture/container-probe" \
      node --test scripts/tests/test_axum_container*.test.mjs
    tar -C "$RUNNER_TEMP/fixture" -cf "$RUNNER_TEMP/context.tar" container-probe
    ```
- Modify `.github/dependabot.yml:37-42`: `directory: "/scripts"` becomes `directory: "/examples/container-publishing"`.
- Modify the guides:
  - `docs/guide/adapters/axum.md:898` and `docs/guide/publishing-axum-containers.md:53` change to
    `npm ci --prefix examples/container-publishing --ignore-scripts`.
  - The publishing guide gets one sentence after line 118: "The `package.json`, `axum_container_helpers.mjs` and `tests/`
    in that directory serve EdgeZero's own fixture preparation; applications do not copy them."
- Modify `H/src/tooling/scripts_inventory.rs` (remove four `PENDING` entries) and `H/src/tooling/workflows.rs` (append the
  same four paths to `RETIRED_SCRIPTS`): `scripts/axum_container_helpers.mjs`, `scripts/tests/axum_container_tar.mjs`,
  `scripts/package.json`, `scripts/package-lock.json`.
- Modify `H/src/tooling/workflows.rs`: delete T1's `script_tooling_package_is_locked_and_no_longer_installed_by_host_tests`.
  It reads `scripts/package.json`, which this task moves; `container_fixture_package_lives_beside_the_recipe` replaces it.

**Interfaces:**
- Consumes from T1:
  - `repository_file`, `parse_yaml`, `workflow`, `steps` and `run_text`;
  - `RETIRED_SCRIPTS` and `retired_scripts_have_no_live_callers`;
  - `PENDING` and `KEPT`;
  - `script_tooling_package_is_locked_and_no_longer_installed_by_host_tests`, which this task deletes.

  `PENDING` must carry the four paths above as `"T14a"`. It must carry the six `scripts/tests/test_axum_container_*.test.mjs`
  files, `scripts/test_generated_axum_container.sh` and `scripts/test_axum_container_deployment.sh` as `"T14b"`.

  `KEPT` must carry:
  - `("scripts/prepare_generated_axum_container.sh", Kept::Setup, "scaffolds and stages the disposable app the container recipe builds")`;
  - `("scripts/test_axum_container_handoff.sh", Kept::Tool, "build/import handoff that applications copy; the publishing guide fixes its path")`.

  T1 must not delete `scripts/package.json`, its lockfile or the Dependabot `/scripts` entry. They still serve `smol-toml`
  until this task.
- Produces:
  - The helper at `examples/container-publishing/axum_container_helpers.mjs`, with an unchanged CLI and exports.
  - The npm package in `examples/container-publishing/`.
  - Three harness tests. T14b edits two of them, `container_ci_runs_each_suite_once_and_derives_node_pins` and
    `axum_static_validation_runs_independently_and_gates_handoff`, when it changes the workflow.

- [ ] **Step 1: Record the Node baseline on the base.** Run each of the six files with `node --test --test-reporter=tap`,
  after `npm ci --prefix scripts --ignore-scripts`, and keep the `ok N - name` lines.
  - Expected: 14, 31, 24, 19 (3 skipped without `AXUM_PREPARED_CONTEXT`), 24 and 54 tests, 166 in all, 0 failed.

- [ ] **Step 2: Write the three harness tests in `H/src/tooling/axum_container.rs`.**
  - `container_fixture_package_lives_beside_the_recipe` (new):
    - `examples/container-publishing/package.json` has `private == true`,
      `dependencies == json!({"smol-toml": "1.9.1"})` and no other dependency table.
    - The lockfile has `lockfileVersion == 3`. The keys of `packages` are exactly `["", "node_modules/smol-toml"]`. The
      smol-toml entry has `version == "1.9.1"` and
      `integrity == "sha512-j7WyPdf0CJoutMzMoPLF/bVXHtKZIT9Rb4eGeEbWw8X2t5oirjPgpL+OpaENZrILYaXqYwnVH+qgUwVbl+pUJQ=="`.
    - `parse_yaml(dependabot.yml)` has exactly one `npm` update with `directory == "/examples/container-publishing"` and
      none with `"/scripts"`.
    - No tracked file contains `--prefix scripts` followed by whitespace or a line end. The scan covers
      `git ls-files`, minus the retired-scan exclusions (`docs/superpowers/**`, `docs/audits/**`, `CHANGELOG.md`,
      `H/src/tooling/**`), and it errors if its file set is empty.
  - `container_ci_runs_each_suite_once_and_derives_node_pins` ports publishing case 436.
    - The run text of the `prepare` step "Prepare one application and lockfile" contains
      `node --test examples/container-publishing/tests/*.test.mjs` exactly once.
    - It contains the `AXUM_PREPARED_CONTEXT="$RUNNER_TEMP/fixture/container-probe" \` line followed by
      `node --test scripts/tests/test_axum_container*.test.mjs` exactly once.
    - No step's `with` has `node-version`, and every `actions/setup-node` step has `node-version-file == ".tool-versions"`.
    - The `prepare` and `native` jobs each run `npm ci --prefix examples/container-publishing --ignore-scripts` once.
    - No trigger path starts with `docs/`.
  - `axum_static_validation_runs_independently_and_gates_handoff` ports publishing case 447.
    - The `pull_request` and `push` path lists are each exactly this set:
      - `.github/actions/deploy-core/tests/check-action-pins.sh`, `.github/zizmor.yml`, `.github/workflows/axum-container.yml`;
      - `scripts/install-actionlint.sh`, `scripts/install-yq.sh`, `scripts/*axum_container*.sh`,
        `scripts/tests/*axum_container*.mjs`;
      - `Cargo.toml`, `Cargo.lock`, `.tool-versions`;
      - `crates/**`, `examples/app-demo/**`, `examples/container-publishing/**`, `examples/axum-deployment/**`.

      The Node test checked inclusion only, so this exact-set check is stricter.
    - Every path matches at least one tracked file (`git ls-files -- ':(glob)<path>'`), so a stale trigger path fails.
    - `static-checks` and `prepare` have no `needs`. `native.needs == "prepare"` and
      `handoff.needs == ["static-checks", "native"]`.
    - Each of the four static commands (case 472) appears in `static-checks` once and nowhere else in the file.
    - The env pins `ACTIONLINT_VERSION: 1.7.7`, `YQ_VERSION: 4.53.3` and `ZIZMOR_VERSION: 1.16.3` are present.
    - The three install lines of case 485 are present.

  Expected before Step 3: the first test fails on the missing package and the other two fail on the old paths.

- [ ] **Step 3: Move the files and cases** as listed under Files. Use `git mv` for the four moved files. Use cut and paste
  for cases, with no edit inside a moved case except import paths, the root URL and the residual cases' temporary
  directories.

- [ ] **Step 4: Repoint the callers.** Edit the three scripts, the workflow, `dependabot.yml`, the two guides, `PENDING`
  and `RETIRED_SCRIPTS` as listed, and delete `script_tooling_package_is_locked_and_no_longer_installed_by_host_tests`
  from `workflows.rs`.

- [ ] **Step 5: Verify.**
  - `npm ci --prefix examples/container-publishing --ignore-scripts` succeeds, which shows the lock matches `package.json`.
  - `node --test examples/container-publishing/tests/*.test.mjs`. Expected: 97 pass.
  - `node --test scripts/tests/test_axum_container*.test.mjs`. Expected: 68 tests, 65 pass and 3 skipped.
  - Run the residual files again with `AXUM_PREPARED_CONTEXT` set to a fixture from
    `scripts/prepare_generated_axum_container.sh <new dir>`. Expected: 68 pass.
  - **Name check.** Compare the sorted base TAP names with the new names. They must match exactly once these are removed:
    - the one added JS name;
    - the two cases ported to the harness, publishing lines 436 and 447.

    Expected: 96 + 68 + 2 = 166 names, no difference.
  - `git diff -M --stat --cached` shows `axum_container_helpers.mjs` as a rename. Its diff touches only lines 9 and 11.
  - Run the harness gates. `retired_scripts_have_no_live_callers` and `scripts_directory_matches_the_inventory` must pass.
  - Run `scripts/test_integration.sh check`.
  - Run these validators on the workflow. They are the ones `deploy-action.yml` runs over `.github`:
    - `shellcheck -e SC1091 scripts/*axum_container*.sh examples/container-publishing/publish.sh`;
    - `actionlint .github/workflows/axum-container.yml` (installed by `scripts/install-actionlint.sh 1.7.7`);
    - `zizmor --offline .github/workflows/axum-container.yml`.

- [ ] **Step 6: Old to new.**
  - Apply each mutation to `axum-container.yml`. Run Node cases 436 and 447 on the base file, and the Rust ports on the
    T14a file. Expected: every cell is a nonzero exit.

    | Mutation | Node (base) | Rust (T14a) |
    | --- | --- | --- |
    | `needs: prepare` added to `static-checks` | 447 fails | `axum_static_validation…` fails |
    | the actionlint command copied into `prepare` | 447 fails | fails |
    | `examples/axum-deployment/**` removed from `push` paths | 447 fails | fails |
    | `node-version: 26.15.0` replaces `node-version-file` in `native` | 436 fails | `container_ci_runs…` fails |
    | the prepared-suite command duplicated | 436 fails | fails |

  - The new package test fails on each of these mutations:
    - `yaml` re-added to the new `package.json`;
    - the Dependabot `/scripts` entry restored;
    - `npm ci --prefix scripts` put back in `axum.md`.

  - Record the table in the PR description.

- [ ] **Step 7: Commit.**
  ```sh
  git add -A crates/edgezero-test-harness scripts examples/container-publishing .github docs
  git commit -m "Move the Axum container fixture helper and the recipe's JavaScript tests next to the recipe"
  ```

- [ ] **Step 8: Record one green `Axum container preparation` run on the branch.** The run must pass `static-checks`,
  `prepare`, `native` (amd64 and arm64) and `handoff`, because the native smoke still runs the helper from its new path.
  Put the run URL in the PR description.

---

## Task T14b: Rust container proofs, harness ports and handoff wiring

T14b lands as two commits, because Global Constraints require a recorded green native run before the Docker originals are deleted:
- **Commit 1** adds the Rust proofs and harness ports, wires the handoff and CI, and deletes the six residual Node files.
  The two shell scripts stay tracked, but nothing calls them.
- **Commit 2** deletes the two shell scripts after the branch run is green.

**Files (commit 1):**
- Create `crates/edgezero-cli/tests/axum_container_proof/`:
  - `main.rs`: `#![cfg(unix)]`, settings, platform, shared helpers and the two `#[ignore]` tests. It includes
    `#[path = "../support/owned_resources.rs"] mod owned_resources;`.
  - `smoke.rs`: the packaging smoke, its checks, its finish step and the unit tests.
  - `compose.rs`: the no-store Compose check and its unit tests.
  - `runtime_tar.rs`: runtime-tar validation and its unit tests.
  - `context.Dockerfile`: `test_generated_axum_container.sh:110-123` verbatim, read with `include_str!`. Its
    `debian:bookworm-slim@sha256:3783cc01…` pin moves; no pin is added.
- Modify `crates/edgezero-cli/tests/support/owned_resources.rs` (T9). This adds `Owned::Image` and
  `OwnedResources::docker_with`, plus three tests.
- Modify `crates/edgezero-cli/Cargo.toml`: add `flate2 = { workspace = true }` to `[dev-dependencies]` (lines 55-60).
  `Cargo.lock` changes by one edge only: flate2 1.1.11 is already locked, and `edgezero-core` uses it.
- Modify `H/src/tooling/axum_container.rs`:
  - add 24 ported tests, 3 of them `#[ignore]`;
  - add 2 new tests;
  - update the two workflow tests from T14a.
- Modify `scripts/test_axum_container_handoff.sh:91-96` (code below).
- Modify `.github/workflows/axum-container.yml`:
  - Triggers:
    - delete `scripts/tests/*axum_container*.mjs` from both events;
    - add `scripts/run_test_nonzero.sh` to both events, because the handoff now runs it.
  - `prepare`:
    - add the cache step after "Use the declared Rust toolchain";
    - in the prepare step, replace the residual Node command with the harness run (below).
  - `native`:
    - add "Use the declared Rust toolchain", with the same run text as `prepare` lines 100-104;
    - add the cache step (Shared context);
    - place both before "Native image, packaging, scan and OCI identity checks";
    - delete "Install framework helper dependencies" (lines 153-154). The build-mode handoff now runs only
      dependency-free recipe modules.
- Modify `docs/guide/publishing-axum-containers.md:81-85`. In an EdgeZero checkout, the build helper runs the Rust container
  proofs (`crates/edgezero-cli/tests/axum_container_proof`) through `scripts/run_test_nonzero.sh`. Local reproduction
  (lines 52-58) needs the pinned Rust toolchain, which the handoff's advisory step already requires.
- Delete the six `scripts/tests/test_axum_container_*.test.mjs` files. `scripts/tests/` is then empty.
- Modify `scripts_inventory.rs` (remove those six from `PENDING`) and `workflows.rs` (append them to `RETIRED_SCRIPTS`).

**Files (commit 2):**
- Delete `scripts/test_generated_axum_container.sh` and `scripts/test_axum_container_deployment.sh`.
- Modify `examples/container-publishing/axum_container_helpers.mjs`:
  - remove `appName`, `validateRuntimeTar` and the `app-name`, `dependencies` and `runtime-tar` branches;
  - remove the now-unused `readTar` and `createGunzip` imports;
  - the usage string becomes `Usage: axum_container_helpers.mjs stage-sources ROOT APP | record-inputs APP METADATA`;
  - `counts` keeps two entries.
- Modify `docs/guide/adapters/axum.md:895-905`. The smoke command becomes:
  ```sh
  AXUM_PREPARED_CONTEXT=/path/to/container-probe cargo test -p edgezero-cli --no-default-features --features cli \
    --test axum_container_proof generated_app_container_passes_the_packaging_smoke -- --ignored
  ```
  - The prerequisites become Docker, OpenSSL, readelf and the pinned Rust toolchain. Node, curl and sha256sum are no
    longer needed.
  - The link at line 902 points to `crates/edgezero-cli/tests/axum_container_proof/smoke.rs`.
  - The sentence "CI uses the Node version…" is dropped.
- Modify `docs/guide/deploying-axum-containers.md:45-50`. The command becomes:
  ```sh
  AXUM_CONTAINER_IMAGE="$AXUM_IMAGE" cargo test -p edgezero-cli --no-default-features --features cli \
    --test axum_container_proof generated_app_image_passes_the_no_store_compose_check -- --ignored
  ```
  The app name comes from `AXUM_PREPARED_CONTEXT`'s `edgezero.toml`, or defaults to `container-probe`.
- Modify `scripts_inventory.rs` (remove the two scripts from `PENDING`; `PENDING` then has no T14 entry) and
  `workflows.rs` (append both scripts to `RETIRED_SCRIPTS`).

**Interfaces:**
- Consumes:
  - T9 (`owned_resources.rs`): `Owned::{Container, Network}`, `GroupCommand`,
    `OwnedResources::{with_docker, own, release, run, docker, finish}`, its `Drop`, and the private `reaper`, which this
    task extends in the same file. A name is owned before the docker command that creates it.
  - T10 `published_endpoint(address: &str) -> Result<String, String>` and `OwnedResources::published_endpoint(container, port)`.
  - T1 `fake_tool`, `recorded_calls`, `Call`, `workflow`, `parse_workflow`, `steps`, `run_text` and `repository_file`.
  - T14a's two workflow tests.
  - `scripts/run_test_nonzero.sh --ignored <sentinels> <command>`, which appends `-- --ignored`.
- Produces (`owned_resources.rs` extension):
  ```rust
  pub enum Owned { Container(String), Network(String), Image(String) }   // T9's two variants plus Image
  impl OwnedResources {
      /// `docker` with extra environment; stdout then stderr are also written to `log` when given. `docker` calls this.
      /// Runs through `run`, so the docker CLI is in an owned group.
      pub fn docker_with(&mut self, args: &[&str], env: &[(&str, &str)], log: Option<&Path>, timeout: Duration) -> Result<String, String>;
  }
  ```
  - The manifest line for an image is `image <ref>`.
  - `Drop` and the reaper release in this order: groups, containers, then images (`image rm`), then networks.
  - Groups are not an `Owned` variant: `spawn_group` registers them and `release_group` releases them (T9).
    `release(&Owned)` also removes an image now.
  - A removal fails only if the object still exists afterwards (`container`, `image` or `network inspect` finds it).
    An object a proof already removed itself, such as the Compose project after its own `down`, therefore never
    fails `finish()`.
  - Tests:
    - `dropping_owned_resources_removes_images_after_containers_and_before_networks`: fake-docker log
      `["rm -f box", "image rm img", "network rm net"]`;
    - `reaper_removes_owned_images_after_the_owner_dies`;
    - `docker_with_passes_environment_and_logs_both_streams`.
- Produces (`axum_container_proof`, private to the target):
  ```rust
  enum Platform { Amd64, Arm64 }
  impl Platform {
      fn parse(value: &str) -> Result<Self, String>;              // "linux/amd64" | "linux/arm64"; else "Unsupported platform"
      fn native(docker_architecture: &str) -> Result<Self, String>; // x86_64|amd64, aarch64|arm64; else "Unsupported native host: <arch>"
      fn as_str(self) -> &'static str;
      fn elf_machine(self) -> u16;                                 // 62 | 183
  }
  struct Settings { app: Option<PathBuf>, image: Option<String>, platform: Option<Platform>, evidence: Option<PathBuf> }
  impl Settings { fn from_env(var: impl Fn(&str) -> Option<OsString>) -> Result<Self, String>; }
  fn repository_root() -> PathBuf;                                   // CARGO_MANIFEST_DIR/../..
  fn tools_env(source: &str) -> Result<BTreeMap<String, String>, String>; // KEY=VALUE lines of tools.env
  fn app_name(edgezero_toml: &Path) -> Result<String, String>;      // [app] name, ^[a-zA-Z0-9_-]+$
  fn edgezero_dependencies(cargo_toml: &Path) -> Result<Vec<String>, String>; // "<name> <dep as JSON>" for edgezero-* workspace deps
  struct Poll { attempts: u32, interval: Duration, timeout: Duration }
  fn http_get(endpoint: &str, path: &str, timeout: Duration) -> Result<(u16, Vec<u8>), String>; // HTTP/1.1, Connection: close, httparse; length, chunked or close-delimited
  static DOCKER: Mutex<()>;                                          // serializes the two Docker tests
  enum Check { ImageUser, Restrictions, Tmpfs, UntrustedTls, WrongHostTls }
  impl Check { const ALL: [Self; 5]; fn accepts(self, observed: &str) -> Result<(), String>; }
  fn run_smoke(settings: &Settings, docker: &Path, timing: &SmokeTiming) -> Result<(), String>;
  struct Finish { work: PathBuf, evidence: Option<PathBuf>, containers: Vec<String> }
  fn finish(owned: OwnedResources, finish: Finish, outcome: Result<(), String>) -> Result<(), String>;
  fn run_compose(settings: &Settings, docker: &Path, poll: &Poll) -> Result<(), String>;
  fn validate_runtime_tar(file: &Path, platform: Platform) -> Result<String, String>; // "ELF class 2 machine <n>"
  ```
  - The two Docker tests (sentinels) take the `DOCKER` lock. They run with
    `OwnedResources::with_docker(prefix, Path::new("docker"))` and panic on any `Err`:
    ```rust
    #[test] #[ignore = "needs Docker, AXUM_PREPARED_CONTEXT and a native linux/amd64 or linux/arm64 host"]
    fn generated_app_container_passes_the_packaging_smoke()
    #[test] #[ignore = "needs Docker and AXUM_CONTAINER_IMAGE as an image digest reference"]
    fn generated_app_image_passes_the_no_store_compose_check()
    ```
  - `Settings::from_env` errors when `AXUM_PREPARED_CONTEXT` is unset for the smoke
    ("AXUM_PREPARED_CONTEXT must name a prepared generated app; no passing skip"). It also errors on an unsupported
    platform, an image that starts with `-`, an existing `smoke/` or `compose/` evidence directory, and a prepared app
    missing `Dockerfile`, `.dockerignore`, `Cargo.lock` or `.tool-versions` ("Prepare <file> first").
  - `run_compose` errors unless the image contains `@sha256:` ("Expected image digest and generated app name").
  - A missing `docker`, `openssl` or `readelf`, a failing `docker info`, or a non-native platform is an `Err`. That is a
    test failure, never a skip or a pass.
- **Smoke behavior.** `run_smoke` ports `test_generated_axum_container.sh` step for step:
  - **Names.** `ID = edgezero-smoke-<pid>-<nanos>`.
  - **Ownership.** Each of these is owned before the command that creates it:
    - the probe image `ID:context`;
    - the built image `ID:app`, only when no image is borrowed. A borrowed image is never owned;
    - the containers `ID-export`, `ID-upstream`, `ID-trusted`, `ID-untrusted` and `ID-wrong-host`;
    - the network `ID`.
  - **Work tree.** The context and logs go in the smoke's own `tempfile` work directory, not `OwnedResources::work()`,
    because that one is removed on drop.
  - **Inputs.** `inputs.log` records the SHA-256 of `Cargo.lock` and `.tool-versions` and the `edgezero_dependencies`
    lines. They were printed to stdout before.
  - **Context.** `cp -a` copies the context. The sentinel files of lines 93-107 are planted, and `context.Dockerfile`
    builds with `--build-arg APP_NAME`.
  - **Image checks:**
    - image platform equals the requested platform;
    - `image.log` and `history.log`;
    - export, `docker cp` of the CA roots and the app;
    - `readelf -h -l -d` to `elf.log`;
    - the roots file is not empty;
    - `validate_runtime_tar`;
    - `Check::ImageUser`.
  - **TLS material.** OpenSSL generates the CA and the `upstream` certificate exactly as in lines 152-162.
  - **Upstream.** It runs with `TLS_TEST_IMAGE` from `tools_env(examples/container-publishing/tools.env)`. Its `--user`
    is the uid and gid of the work directory (`MetadataExt`).
  - **Containers.** The three app containers start as in lines 170-215, with `published_endpoint` for the port. Each
    then checks:
    - the root body is `"<name> app"`, polled 60 × 1 s with a 2 s timeout;
    - `Check::Restrictions`;
    - for `trusted`: `Check::Tmpfs`, then the proxy body contains `edgezero controlled TLS`, polled 30 × 1 s with a 5 s
      timeout;
    - for `untrusted` and `wrong-host`: one 35 s request, the status passes `Check::UntrustedTls` or
      `Check::WrongHostTls` (5xx), and the body lacks the marker.
  - **Finish.** `finish` runs on pass and on failure:
    1. it writes `docker logs <c>` to `<c>.log` for each container;
    2. it calls `OwnedResources::finish`, which removes the containers, the network, the probe image and the built
       image and returns `Err` if any of them still exists afterwards, so a failed teardown fails the proof (the old
       script ignored it);
    3. it removes `tls/ca.key` and `tls/server.key`;
    4. it copies `*.log`, `*-body` and `root-body` to the evidence directory and writes `exit-status` (`0` or `1`);
    5. it removes the work directory on pass. On failure it keeps the directory and returns
       `Err("<cause>; Failed; diagnostics retained at <work>")`.
- **Compose behavior.** `run_compose` ports `test_axum_container_deployment.sh`:
  - **Calls.** `project = edgezero-compose-<pid>-<nanos>`. Every call is
    `docker compose -p <project> -f <root>/examples/axum-deployment/compose.yaml …`, run through `docker_with` with
    `AXUM_IMAGE=<image>` and `AXUM_PORT=0`.
  - **Ownership.** Before `up`, it owns `Container("<project>-app-1")` and `Network("<project>_default")`, the Compose v2
    names. `docker inspect --format '{{.Name}}'` on `compose ps -q app` must be `/<project>-app-1`, or the run fails.
    After its own `down` both are gone, so the reaper's later removals find nothing left and do not fail `finish()`.
  - **Sequence.**
    1. `config` writes `config.yaml`, which is not evidence.
    2. `up -d --no-build --pull never`.
    3. Read the port.
    4. Wait for the root body, 30 × 1 s with a 2 s timeout, then one final fetch.
    5. Check the restrictions.
    6. `stop`; the inspected `State.ExitCode` must be `0` ("Container did not stop cleanly").
    7. `start`, then read the port again.
    8. Wait for the root body again.
    9. `logs` to `compose.log`.
    10. `down` to `teardown.log`.
  - **Failure.** `logs` goes to `cleanup-compose.log` and `down` to `cleanup.log`, and the `Err` ends with
    `Diagnostics: <work>`.
  - **Evidence.** `*.log` and `exit-status` only. A failing docker call's `Err` names the command and its exit status.
- **Runtime tar.** `validate_runtime_tar` ports `validateRuntimeTar` (`axum_container_helpers.mjs:120-182`). It also
  ports the reader rules of `readTar` (`verify_artifacts.mjs:69-176`), keeping the messages:
  - gzip by magic `1f 8b` (flate2);
  - checksum signed or unsigned ("Invalid archive checksum");
  - octal or base-256 numbers;
  - the ustar prefix;
  - PAX `path`, `linkpath` and `size`, with any `sparse` key rejected;
  - GNU `L` and `K`;
  - metadata of at most 1 MiB;
  - "Truncated archive member".

  Then it applies the forbidden-path, link-resolution and ELF rules with the helper's messages. The recipe keeps its own
  `readTar` for OCI archives.

**Destination tests (44 Rust unit, 26 harness).** Each Node `test()` call becomes one test. Loop families use a local
`macro_rules!` that emits one named `#[test]` per row, so counts match.

| Node case (file:line) | Rust test (`axum_container_proof`) | Key assertions |
| --- | --- | --- |
| shell:13 (×8) | `smoke_finish_{pass,fail}_{no,two}_containers_{built,borrowed}_image` | `exit-status` is `0\n` or `1\n`. `context.log` is copied. For each container a `logs` and an `rm -f` call are recorded, and `<c>.log` holds the fake output. `network rm` and `image rm <probe>` are recorded. `image rm <image>` is recorded iff built. Work exists iff fail. Both keys are absent. Fail `Err` contains "Failed; diagnostics retained". Container names include `first container`, to pin that arguments are never split |
| shell:66 | `every_smoke_check_has_a_rejection_case` | the rows of the next macro cover `Check::ALL` exactly (5) |
| shell:71 (×5) | `smoke_check_rejects_invalid_{image_user,restrictions,tmpfs,untrusted_tls_status,wrong_host_tls_status}` | The expected value or `502` is accepted. `0:0` and `""` are rejected, or for the TLS checks `200`, `404`, `600` and `""` |
| deployment:76 | `compose_polls_both_starts_and_refreshes_the_published_port` | The fake fails 2 requests per phase. Each of the two loopback listeners gets 4 requests. `stop` and `start` are recorded, and one `down`, the last compose call |
| deployment:92 | `compose_name_defaults_to_container_probe_without_a_prepared_app` | the expected body is `container-probe app` |
| deployment:106 (×6) | `compose_evidence_on_{success,config_failure,stop_failure,restriction_failure,primary_and_cleanup_failure,teardown_failure}` | The evidence listing equals the Node row's logs plus `exit-status`. The config and teardown `Err` names `compose config` 43 or `compose down` 42. The fake logs are in `compose.log` or `cleanup-compose.log`, and "mock teardown failed" is in `teardown.log` |
| deployment:125 | `compose_config_failure_keeps_its_status_and_diagnostics` | The `Err` has `43` and `Diagnostics: <dir>`, and `cleanup-compose.log` is in that dir. No `up`. The last compose call is `down` |
| deployment:137 (×2) | `compose_rejects_failed_teardown_when_cleanup_{succeeds,also_fails}` | `Err` names `compose down` 42. `teardown.log` and `compose.log` are retained. Exactly 2 `down`, and `down` is last |
| deployment:150 | `compose_keeps_the_primary_failure_when_cleanup_also_fails` | `Err` starts "Unexpected HTTP response body". `cleanup.log` has "mock teardown failed" |
| deployment:161, 170 (×4) | `compose_fails_when_{initial,restart}_never_serves_http`, `compose_rejects_a_wrong_{initial,restart}_body` | 31 requests in the failing phase. Initial rows record no `start`. `down` is last |
| deployment:180 (×3) | `compose_rejects_unclean_stop_{137,1,empty}` | "Container did not stop cleanly". No `start`. `down` is last |
| deployment:189 (×4) | `compose_rejects_insecure_{user,writable_root,kept_capabilities,missing_no_new_privileges}` | No `start`. `down` is last |
| preparation:118 | `app_name_reads_toml_and_rejects_shell_unsafe_or_missing_names` | `"probe\u002dapp"` with comments reads as `probe-app`. `../escape`, `probe\n`, `12` and a missing `[app]` are `Err` |
| preparation:289, 306, 322, 338, 349 | `runtime_tar_validates_native_elf_for_both_platforms_and_linked_apps`, `runtime_tar_streams_past_large_payloads_and_accepts_gzip`, `runtime_tar_rejects_build_inputs_tools_and_sentinels_including_long_names`, `runtime_tar_rejects_git_metadata_at_any_depth`, `runtime_tar_rejects_missing_truncated_malformed_or_wrong_platform_executables` | The same entries and messages as the Node rows. The tar and PAX builders are test helpers ported from `tests/tar.mjs` |
| artifacts:532 | `smoke_never_builds_or_removes_a_borrowed_image` | The fake reports `x86_64` and an image platform of `linux/arm64`, so the `Err` is "Image/platform mismatch". No `build … -t supplied-image` or `image rm supplied-image` call |

New Rust tests (no Node original):
- `settings_require_a_prepared_app_and_reject_bad_platform_image_and_evidence`
- `compose_requires_a_digest_image`
- `native_platform_follows_the_docker_architecture`
- `tools_env_supplies_the_tls_test_image`: on the real `tools.env`, it is `alpine/openssl:3.5.0@sha256:f936…`.
- `edgezero_dependencies_are_listed_from_the_workspace_manifest`
- `http_get_reads_length_chunked_and_close_delimited_bodies`

| Node case (file:line) | Harness test (`tooling::axum_container`) | Key assertions |
| --- | --- | --- |
| advisories:17 | `cargo_audit_source_archive_has_a_committed_checksum_pin` | `tools.env` has `CARGO_AUDIT_SHA256=700c2b24…ba12a` |
| advisories:23 (×3) | `handoff_rust_pin_{accepts_lf,accepts_crlf,rejects_a_channel}` | It runs the handoff text from `  rust_pin=` up to `  curl --fail --silent --show-error --location` under `bash -euo pipefail`, with a `rustup` function. Valid rows print `toolchain install 1.95.0 --profile minimal`. The channel row prints nothing, and stderr has "Expected exact Rust pin" |
| advisories:41 (×3) | `cargo_audit_{installs_from_a_verified_source_archive,rejects_a_bad_checksum,requires_the_packaged_lockfile}` | It runs the block up to `  mkdir "$WORK/audit-home"` with `fake_tool` `curl` and `cargo`, and a `tar_gz` test helper (ustar + flate2). The recorded curl args contain the crates.io URL. On success, cargo's args are `install --path <work>/audit-source/cargo-audit-0.22.2 --locked --root <work>/audit-tools` and `toolchain == "1.95.0"`. Otherwise there is no cargo call, and stderr has "cargo-audit checksum mismatch" (and no `audit-source`) or "Expected packaged cargo-audit lockfile" |
| deployment:116 | `handoff_retains_smoke_and_compose_evidence_in_the_failure_artifact` | The native job's `if: failure()` upload lists `${{ runner.temp }}/accepted/smoke` and `…/compose`. The handoff passes `AXUM_CONTAINER_EVIDENCE="$OUTPUT"` |
| preparation:75 (×3, `#[ignore]`) | `prepared_fixture_preserves_nested_workspace_and_features`, `prepared_fixture_has_its_own_lockfile_and_confined_local_packages`, `prepared_fixture_stages_no_git_or_host_build_output` | Each panics if `AXUM_PREPARED_CONTEXT` is unset ("no passing skip"). The assertions are the Node ones: `workspace.exclude`, the vendored paths, the axum features, no `default-features`, and `async-compression`. Lock SHA, lock ≠ seed, registry name/version/source tuples ⊆ seed (an independent Rust re-check using `toml`), `seed_lock_sha256`, `lock_mode`, and canonical local manifests inside the app. No `.git` or `target` component under `vendor/`, and `dependency_mode` |
| publishing:171 | `handoff_verifies_context_before_invoking_the_image_builder` | It prepares with `node examples/container-publishing/prepare_inputs.mjs` (`GITHUB_SHA`), mutates `asset.bin`, then runs the handoff `build` with a `BASH_ENV` docker function. stderr has "Prepared context hash mismatch". No `buildx create` or `buildx build` event |
| publishing:198 | `release_protection_fails_closed_unless_every_setting_is_present` | The release.yml step run text runs from `jq -e -n --slurpfile environment` through the first line `  }`. The valid row exits 0. The six invalid rows exit nonzero |
| publishing:222 | `publisher_merges_child_blobs_without_changing_bytes` | It runs the `publish.sh` text from `mkdir -p "$WORK/merged` to `AUTH=();`. The bytes and the `digest`/descriptor are as in Node. A conflicting blob exits nonzero |
| publishing:255 | `buildx_setup_reuses_the_daemon_and_the_handoff_alone_creates_the_builder` | In both workflows, the parsed `docker/setup-buildx-action` step has `with.driver == "docker"`, `with.use == false` and no `driver-opts`. Neither file contains `moby/buildkit:`. The handoff has the `buildx create … --driver-opt "image=$BUILDKIT_IMAGE"` and `buildx build --builder "$BUILDER"` lines |
| publishing:274 (×2) | `{framework,application}_artifact_selection_reads_every_page_and_rejects_duplicates` | It runs the `id: artifacts` step's `run` text under `bash --noprofile --norc -e` with a `gh` function, real `jq` and real `node`. Output is `ids=1,2`, and `artifacts.json` has 104 entries. A duplicate gives "Accepted artifacts missing or duplicated" and empty output. An API failure gives nonzero and empty output. The step has no `shell` and the file has no `defaults` |
| publishing:336 (×2) | `loopback_publisher_{reaches_the_registry_with_empty_optional_arrays,stops_when_the_copy_fails}` | `fake_tool` `node` and `docker`, with the Node stub bodies. There is a `node` call with `tag-check`. A docker call has `copy --all --preserve-digests --dest-tls-verify=false oci:/work/merged:release docker://127.0.0.1:5000/fixture:fixture`. No arg contains `--authfile` or `auth.json`. Copy 0 gives 4 `inspect --raw --tls-verify=false` calls and the "Published unchanged…" line. Copy 1 is nonzero with no `inspect` |
| publishing:391 | `both_workflows_retain_failure_diagnostics_under_unselected_names` | In each file, the `if: failure()` upload step has `name: failed-${{ matrix.arch }}-…` and lists the five evidence paths. It lists none of `image.tar`, `provenance.json`, `sbom.json` or `receipt.json`, and `if-no-files-found: warn` |
| publishing:409 | `localhost_index_publication_requires_registry_readiness` | In the handoff job step text, the loop is from `for _ in $(seq 1 30);` to `./examples/container-publishing/publish.sh`. The rows (0 failures, ready, 2 calls), (3, ready, 5) and (99, not ready, 31) hold |
| publishing:429 | `application_release_pins_the_validated_node_version` | The three `node-version` pins in release.yml equal `.tool-versions` `nodejs` |
| publishing:436, 447 | the two T14a tests | updated for commit 1 (below) |
| artifacts:136 | `handoff_captures_minimal_buildkit_metadata_without_attestations` | The handoff contains `BUILDX_METADATA_PROVENANCE=min docker buildx build`, with `--pull` on that line. It also contains `--provenance=false --sbom=false --metadata-file "$WORK/build-metadata.json"`, `--slurpfile buildkit "$WORK/build-metadata.json"` and `buildkit: $buildkit[0]` |
| artifacts:522 | `publication_rejects_report_only_and_invalid_policies_before_side_effects` | `publish.sh ghcr.io/owner/app` with `SCAN_POLICY=report-only` gives "GHCR publication requires strict scan policy". `publish.sh` and the handoff `build` with `SCAN_POLICY=typo` give "Invalid scan policy". The output dir is never created |

New harness tests:
- `handoff_default_smoke_runs_the_rust_container_proofs`:
  - Run the handoff's `else` branch (lines 91-96 after the edit) under `bash -euo pipefail`. `ROOT` is a temporary
    directory whose `scripts/run_test_nonzero.sh` is a `fake_tool` that also appends the four `AXUM_*` values.
  - The recorded args are exactly
    `--ignored`, `<sentinels>`, `cargo test --locked --manifest-path <ROOT>/Cargo.toml -p edgezero-cli --no-default-features --features cli --test axum_container_proof`.
  - `AXUM_PREPARED_CONTEXT=$INPUT`, `AXUM_CONTAINER_IMAGE=$IMAGE`, `AXUM_CONTAINER_PLATFORM=$PLATFORM` and
    `AXUM_CONTAINER_EVIDENCE=$OUTPUT`.
  - Each sentinel names an `#[ignore]` test in `axum_container_proof/main.rs`.
- `native_container_job_builds_the_proofs_with_the_pinned_toolchain`:
  - Before the handoff step, `native` has the toolchain step, which writes `RUSTUP_TOOLCHAIN` to `$GITHUB_ENV` from the
    `.tool-versions` `rust` pin.
  - It also has a cache step, `actions/cache@v5` whose key contains `matrix.arch` and
    `hashFiles('Cargo.lock', '.tool-versions')`.
  - No `native` step runs `npm`.

**The handoff branch (commit 1).** Lines 91-96 become:
```bash
  else
    # EdgeZero's own fixture: the Rust container proofs run while the pulled image exists.
    AXUM_PREPARED_CONTEXT="$INPUT" AXUM_CONTAINER_IMAGE="$IMAGE" AXUM_CONTAINER_PLATFORM="$PLATFORM" \
      AXUM_CONTAINER_EVIDENCE="$OUTPUT" "$ROOT/scripts/run_test_nonzero.sh" --ignored \
      $'generated_app_container_passes_the_packaging_smoke\ngenerated_app_image_passes_the_no_store_compose_check' \
      cargo test --locked --manifest-path "$ROOT/Cargo.toml" -p edgezero-cli --no-default-features --features cli \
      --test axum_container_proof
  fi
```
The `prepare` step's residual Node command becomes:
```sh
prepared=$'prepared_fixture_preserves_nested_workspace_and_features\nprepared_fixture_has_its_own_lockfile_and_confined_local_packages\nprepared_fixture_stages_no_git_or_host_build_output'
AXUM_PREPARED_CONTEXT="$RUNNER_TEMP/fixture/container-probe" \
  scripts/run_test_nonzero.sh --ignored "$prepared" cargo test --locked \
  --manifest-path crates/edgezero-test-harness/Cargo.toml --bin edgezero-test-harness tooling::axum_container::prepared_fixture_
```
T14a's tests change in the same commit:
- `container_ci_runs_each_suite_once_and_derives_node_pins`:
  - expects this command once and no `scripts/tests/` command;
  - expects `npm ci --prefix examples/container-publishing --ignore-scripts` in `prepare` only.
- `axum_static_validation_runs_independently_and_gates_handoff`: the trigger set loses
  `scripts/tests/*axum_container*.mjs` and gains `scripts/run_test_nonzero.sh`.

- [ ] **Step 1: Record the Node baseline on the T14a tree.** Run the 68 residual cases with `AXUM_PREPARED_CONTEXT` set to a
  freshly prepared fixture. Expected: 68 pass. Keep the TAP.

- [ ] **Step 2: Write the failing tests.**
  - The 44 + 6 Rust unit tests and the two ignored tests, against stub functions.
  - The three `owned_resources.rs` tests.
  - The 24 + 2 harness tests and the two updated T14a tests.
  - Fakes in `axum_container_proof` are `#!/bin/sh` scripts generated per test with their responses written in. The
    Compose fake ports the Node `mocks` function. They need no process-environment changes, because `set_var` is unsafe
    and `unsafe_code` is denied.
  - HTTP fakes are `127.0.0.1:0` listeners on threads.
  - `Poll` intervals are 1 ms in tests.

- [ ] **Step 3: Implement** the proof modules, the `owned_resources.rs` extension, `context.Dockerfile`, the `flate2`
  dev-dependency, the handoff branch and the workflow edits. Expected: the unit and harness tests pass. Run
  `cargo test -p edgezero-cli --no-default-features --features cli --test axum_container_proof`. Expected: 2 ignored and
  the rest passing. Run Clippy on this target before the long gates, because the restriction lints apply to test code.
  Mirror `celld_generated_proof.rs`'s file-level `#![expect(clippy::disallowed_methods, reason = …)]` for captured spawns.

- [ ] **Step 4: Old to new.**
  - **Harness ports (the subjects stay).** Apply each mutation to the kept file. Run the Node case on the T14a tree and
    the Rust test on this tree. Expected: every cell is a nonzero exit.

    | Mutation | Node case | Rust test |
    | --- | --- | --- |
    | handoff `rust_pin` regex becomes `^.+$` | advisories:23 | `handoff_rust_pin_rejects_a_channel` |
    | handoff checksum comparison line deleted | advisories:41 | `cargo_audit_rejects_a_bad_checksum` |
    | handoff `prepare_inputs.mjs --verify` moved after `buildx create` | publishing:171 | `handoff_verifies_context…` |
    | `publish.sh` `cmp … \|\| { … exit 1; }` becomes `cp` | publishing:222 | `publisher_merges…` |
    | release.yml drops `and .prevent_self_review == true` | publishing:198 | `release_protection…` |
    | axum-container.yml drops `accepted/compose` from the failure upload | deployment:116 | `handoff_retains…` |
    | axum-container.yml readiness `seq 1 30` becomes `seq 1 3` | publishing:409 | `localhost_index…` |
    | `publish.sh` strict-policy GHCR check deleted | artifacts:522 | `publication_rejects…` |
    | `tools.env` `CARGO_AUDIT_SHA256` last digit changed | advisories:17 | `cargo_audit_source_archive…` |
  - **Rust unit ports (the subject changes from shell to Rust).** The PR table lists each Node row's input next to its
    Rust row with the same verdict. The Step 1 TAP shows the shell scripts reject every rejecting row.
  - **Docker differential**, on a Linux host with Docker, native amd64 or arm64.
    - Inputs: a fixture from `scripts/prepare_generated_axum_container.sh`, and an image built by
      `test_generated_axum_container.sh <app>` and loaded by digest.
    - Run the old script and the Rust proof on each row. Expected: both pass the clean rows and both fail the others at
      the named check.

    | Row | Old | Rust |
    | --- | --- | --- |
    | clean fixture (smoke) | PASS | `generated_app_container_passes_the_packaging_smoke` ok |
    | clean digest (Compose) | PASS | `generated_app_image_passes_the_no_store_compose_check` ok |
    | `**/.env.*` removed from the prepared `.dockerignore` | context probe build fails | `Err` names the context probe |
    | the non-native platform requested | "Native host/platform mismatch" | same message |
    | Compose with a tag reference, not a digest | "Expected image digest and generated app name" | same message |
    | prepared `edgezero.toml` with `name = "bad name"` | "Invalid generated app name" | same message |

    Record the host and the results in the PR description.

    **If no Linux Docker host is available, stop after commit 1.** Keep both shell scripts and their guide text, do not
    make commit 2, and say so in the PR.

- [ ] **Step 5: Gates.**
  - The six CLAUDE.md gates.
  - The harness gates.
  - `scripts/test_integration.sh check`.
  - ShellCheck, actionlint and zizmor as in T14a Step 5.
  - The docs lint from `format.yml` on the changed guide.

- [ ] **Step 6: Commit 1.**
  ```sh
  git rm scripts/tests/test_axum_container_*.test.mjs
  git add -A crates scripts examples/container-publishing .github docs Cargo.lock
  git commit -m "Run the Axum container proofs in Rust and port the container tooling tests"
  ```

- [ ] **Step 7: Record the green native run.** Push the branch. Record one `Axum container preparation` run in which all
  of these pass:
  - `prepare`, whose log shows the three `prepared_fixture_*` tests passed;
  - `native` amd64 and arm64, whose logs show `test generated_app_container_passes_the_packaging_smoke ... ok` and
    `test generated_app_image_passes_the_no_store_compose_check ... ok`;
  - `handoff` and `static-checks`.

  Re-run once for warm-cache timings. Record both run URLs, the cold and warm durations of the two build steps and the
  cache sizes in the PR description.

- [ ] **Step 8: Commit 2.**
  1. `git rm scripts/test_generated_axum_container.sh scripts/test_axum_container_deployment.sh`.
  2. Edit the helper, the two guides, `PENDING` and `RETIRED_SCRIPTS` (Files, commit 2).
  3. Rerun the harness gates, `scripts/test_integration.sh check`, `node --test examples/container-publishing/tests/*.test.mjs`
     (Expected: 97 pass) and the docs lint.
  4. Commit:
     ```sh
     git add -A crates scripts examples/container-publishing docs
     git commit -m "Delete the Axum container smoke scripts now that the Rust proofs replace them"
     ```

---

## Verified Facts: T14a and T14b

- **Node case counts at `0e595df3`.** Each file was run with `node --test --test-reporter=tap` on Node v26.15.0, using a
  scratch copy of the tree with smol-toml 1.9.1 installed. Counts:

  | File | Tests | Pass | Skipped |
  | --- | --- | --- | --- |
  | shell | 14 | 14 | 0 |
  | advisories | 31 | 31 | 0 |
  | deployment | 24 | 24 | 0 |
  | preparation | 19 | 16 | 3 (prepared-context cases, `AXUM_PREPARED_CONTEXT` unset) |
  | publishing | 24 | 24 | 0 |
  | artifacts | 54 | 54 | 0 |
  | **Total** | **166** | | |

  The per-case destinations above follow each case's imports and subject in those files.
- **Package and lockfile.**
  - `scripts/package.json` (8 lines) depends on `smol-toml 1.9.1` and `yaml 2.9.1`.
  - Only `axum_container_helpers.mjs:10` imports `smol-toml`.
  - `ci_tooling.test.mjs:265-272` is the only other reader of the package. T1 deletes that file.
  - The smol-toml lock integrity is `sha512-j7WyPdf0…UJQ==` (`scripts/package-lock.json`).
  - `.gitignore:2` `node_modules/` ignores the new install at any depth.
- **Recipe module imports.** `audit_lock.mjs`, `prepare_inputs.mjs` and `verify_artifacts.mjs` import only `node:` modules
  and each other. The handoff's build-mode Node calls therefore need no npm install once the smoke no longer runs the helper.
- **Install commands.**
  - `npm ci --prefix scripts` appears at:
    - `axum-container.yml:106` and `:154`;
    - `test.yml:115`;
    - `scripts/run_tests.sh:41`;
    - `crates/edgezero-test-harness/README.md:156`;
    - `docs/guide/adapters/axum.md:898`;
    - `docs/guide/publishing-axum-containers.md:53`;
    - the comment at `scripts/test_generated_axum_container.sh:8`.
  - The three `test.yml`, `run_tests.sh` and README lines serve `ci_tooling.test.mjs` and are T1's.
  - Dependabot watches `/scripts` (`.github/dependabot.yml:37-42`).
- **Workflow.**
  - Trigger paths are at `axum-container.yml:6-22` and `25-41`.
  - `prepare` already installs the pinned Rust (lines 100-104).
  - `native` has no Rust step and no cache.
  - The failure upload lists `accepted/smoke` and `accepted/compose` (lines 189-190).
  - No harness source reads `axum-container.yml` today (`git grep axum-container crates/edgezero-test-harness` is empty).
  - `crates/**` is already a trigger path, so the Rust proofs and the harness tests trigger the workflow.
  - `deploy-action.yml:95` runs `zizmor --offline .github`, which covers this file.
  - `.github/zizmor.yml` accepts version tags (`ref-pin`).
- **Run sentinels.**
  - `scripts/run_test_nonzero.sh` appends `-- [--ignored] --list` and then `-- [--ignored]` (lines 52-56 and 86-88).
  - Newline-separated sentinels have a precedent at `test.yml:402`.
- **edgezero-cli.**
  - It has no `autotests = false`, so `tests/axum_container_proof/main.rs` is discovered as a target.
  - Its dev-dependencies (`Cargo.toml:55-60`) already include `httparse`, `sha2` and `tempfile`. `toml` and
    `serde_json` are normal dependencies.
  - The root pins `flate2 = "=1.1.11"` (`Cargo.toml:72`), which is locked and used by `edgezero-core`.
  - `test.yml:213` compiles every edgezero-cli target with `--no-default-features --features cli`.
  - `cargo tree --offline --locked` counts 178 crates for that feature set on the host target and 79 for the harness.
- **Templates.**
  - The smoke proves the scaffold's `Dockerfile.hbs`: `USER 10001:10001` (line 83), `EXPOSE 8787` and the distroless
    runtime.
  - It proves `dockerignore.hbs`: `{{name}}.toml`, `**/.env.*`, `**/.cargo/credentials.toml`, `**/.edgezero-write-*`,
    `**/.git` and the adapter patterns.
  - It proves the generated handlers: `root` returns `"{{name}} app"` (`handlers.rs.hbs:85-86`), and
    `proxy_demo` (`:275`) reads `API_BASE_URL`.
- **Compose.**
  - `examples/axum-deployment/compose.yaml` interpolates `${AXUM_IMAGE:?…}` and `${AXUM_PORT:-8787}`.
  - It sets no `container_name` or network, so Compose v2 names `<project>-app-1` and `<project>_default`.
- **Environment names.** `EDGEZERO__TEST__*` is already used by deploy-action tests. The recipe's own names are
  unprefixed (`AXUM_IMAGE`, `AXUM_PORT`, `AXUM_PREPARED_CONTEXT`, `APP_SMOKE_SCRIPT`, `SCAN_POLICY`).
- **Host tools for the harness ports.**
  - The harness ports need `bash`, `jq`, `node` and `sha256sum`.
  - `ubuntu-latest` (host-tests) has all of them, and host-tests already sets up Node (`test.yml:67`).
  - macOS ships `/usr/bin/jq` 1.7.1.
- **Guides.**
  - `docs/guide/adapters/axum.md:892-913` names the smoke script (lines 899 and 902).
  - `docs/guide/deploying-axum-containers.md:49` names the Compose script.
  - `publishing-axum-containers.md:81-85` describes the default smoke.
  - The outbound docs checker requires five unrelated fragments from `axum.md` (`check_outbound_docs_contract.mjs:2042-2069`).
