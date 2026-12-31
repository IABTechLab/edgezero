Part of the [test scripts to Rust plan](../2026-12-09-test-scripts-to-rust.md).
Read its Global Constraints, Context Per Task and Review Focus first.

## Shared context for T12: demo smoke

#287 rewrote the smoke scripts and fixed both defects the first plan worked around (spec Resolved
Question 2), so the staged `runtime-config.toml` is never edited. Lines are at `0e595df3`.

- **T12a:** the Spin floor joins `pinned_tool`.
- **T12b:** `--suite demo-smoke` with kv, config, secrets and two invariants, as the last phase of
  each `--suite ci`. Ends with a CI gate.
- **T12c:** key-override rows, the Fastly chunk leg and the Spin Cloud leg. Ends with a CI gate.
- **T12d:** differential, then delete eight files and retarget two CI steps.

**Wiring.**
- The suite is nested and runs alone or as `ci`'s last phase, like `ingress-fidelity` and `smoke`
  (`H/src/runners/ci/platforms.rs:408-415`, `469-477`).
- Axum's `ci` runs in the `host-tests` `axum` leg (`test.yml:258-262`). The other three run in
  `adapter-wasm-tests` (`test.yml:860-867`).
- `run_tests.sh:89-92` already runs all four, so parity needs no new step.
- No tool is added beyond what `ci` already needs: the repaired `VICEROY_BIN`, pinned Spin,
  request-fidelity's npm-locked Wrangler/esbuild, worker-build 0.9.0 and `wasm-bindgen` 0.2.130.

**Staging.** No adapter manifest is tracked, so each leg provisions a staged copy.

- `stage_root` copies the working-tree bytes of the files `git ls-files -z -- examples/app-demo`
  lists into `<repo>/target/demo-smoke-<token>/`. Working-tree bytes, so uncommitted edits such as
  the T12d mutations are staged.
  - It refuses symlinks, an empty list and an existing destination. It is deleted on drop.
  - The root is two levels deep, like `examples/app-demo`, so the tracked `path = "../../crates/…"`
    dependencies resolve (`examples/app-demo/Cargo.toml:25-31`).
  - `target/` is already ignored (`.gitignore:12`), and ignored state in `examples/app-demo` is
    never copied.
- Artifacts build once per run from the real workspace with
  `--offline --locked --target-dir <repo>/target/demo-smoke-build`, in the dev profile.
  - The target-dir path is always absolute, because `serve` runs Cargo from the crate directory.
  - Nothing is written under `examples/app-demo`, including its `target/`.
  - Both Cargo caches already hold root `target/`.
  - The release profile is fat LTO (`examples/app-demo/Cargo.toml:49-52`), hence the dev profile.
- Two builds compile at a staged path with `CARGO_TARGET_DIR=<repo>/target/demo-smoke-build`.
  Expected: only the two app-demo crates recompile there. T12b Step 2 records what actually
  recompiles and how long it takes.
  - Cloudflare's `worker-build` writes `build/` into the crate, which is not ignored in app-demo
    (`git check-ignore` exits 1). It runs in a build-only staged root.
  - Axum's override rows use `app-demo-cli serve`. It runs `cargo run --manifest-path <crate>/Cargo.toml`
    in that crate. `prepare_boot` first runs the same `cargo build --manifest-path`, so compilation
    stays outside the readiness window (`crates/edgezero-adapter-axum/src/cli/run.rs:191-211`).
    `serve` also refuses a crate
    outside the project (`run.rs:140-170`).
- Every `app-demo-cli` call runs with cwd = staged root, stdin null and no `--manifest`, as the
  scripts did from `examples/app-demo`. The CLI's root is the manifest's parent
  (`crates/edgezero-cli/src/provision.rs:109-114`).
- `scrub_env` removes inherited `EDGEZERO__*`, `EDGEZERO_MANIFEST`, `APP_DEMO__*` and
  `SPIN_VARIABLE_*` from every child. Those variables rename stores or change the key; for example,
  Fastly refuses a `__KEY` override (`crates/edgezero-adapter-fastly/src/cli/staging.rs:2206-2220`).

**`PROVISIONED`: files `provision --adapter X --local` adds.** This is the content of the const,
read from code; the first run confirms it. Every path resolves from the manifest root.

| Adapter | Added (plus `.edgezero/provision.lock`, `crates/edgezero-cli/src/provision_lock.rs:23-28`) |
|---|---|
| axum | `.edgezero/.env`, `crates/app-demo-adapter-axum/axum.toml` (axum `cli/provision_local.rs:36-63`, `cli.rs:704-756`) |
| cloudflare | `crates/app-demo-adapter-cloudflare/{wrangler.toml,.dev.vars}` (`cli.rs:601-647`, `cli/provision_local.rs:521-567`) |
| fastly | `crates/app-demo-adapter-fastly/{fastly.toml,.fastly.toml.edgezero-lock}` (`cli.rs:705-744`; sidecar never unlinked, `cli.rs:752-799`) |
| spin | `crates/app-demo-adapter-spin/{spin.toml,runtime-config.toml,.env}` (spin `cli.rs:716-780`, `cli/provision_local.rs:121-154`) |

- Atomic-write temporaries are removed on success.
- `.wrangler/`, `.spin/` and `.edgezero/local-config-*` come later from push and the runtimes,
  inside the same root.
- Cloudflare push also writes and deletes a `$TMPDIR` JSON (`cli/push_cloud.rs:198-206`), so "only
  under the root" covers provision only.

**Edits to staged files after provision.** This list is closed; `runtime-config.toml` is never
edited.

| Edit | Origin |
|---|---|
| Fastly secrets leg: append `[[local_server.secret_stores.default]] key = "SMOKE_SECRET"`, `env = "SMOKE_SECRET"` | ported (secrets script) |
| Spin secrets leg: declare `smoke_secret = { required = true }` and bind it on the one component | ported (secrets script's Python) |
| Cloudflare `.dev.vars` overwritten: `demo_api_token="resolved-token"`, plus `SMOKE_SECRET=<v>` or `EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY="app_config_staging"` | ported, plus the token on every leg (change 4) |
| Cloudflare `wrangler.toml`: remove the generated `[build]` (`worker-build --release`) | new, launch only (change 3) |
| Copy the dev artifact to the path the generated manifest names: Spin `source`, Wrangler `main = "build/worker/shim.mjs"` | new, placement only (changes 3, 5) |

**Launch** (port `P` from `net::port()`; `<root>` is the staged root):

| Adapter | Command, cwd | Environment |
|---|---|---|
| axum | staged `app-demo-adapter-axum`, or `<cli> serve --adapter axum` on override rows; cwd `<root>` | `EDGEZERO__ADAPTER__{HOST=127.0.0.1,PORT=P}`, `EDGEZERO__SECRETS__DEMO_API_TOKEN=resolved-token`, `…__SMOKE_SECRET`, `EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY` |
| fastly | `<VICEROY_BIN> serve -C fastly.toml --addr 127.0.0.1:P <wasm>`; cwd the Fastly crate | `DEMO_API_TOKEN=resolved-token`, `SMOKE_SECRET` |
| spin | `<pinned spin> up --listen 127.0.0.1:P --runtime-config-file runtime-config.toml [--env EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=app_config_staging]`; cwd the Spin crate | `SPIN_VARIABLE_DEMO_API_TOKEN=resolved-token`, `SPIN_VARIABLE_SMOKE_SECRET` |
| cloudflare | `<request-fidelity>/node_modules/.bin/wrangler dev --local --ip 127.0.0.1 --port P`; cwd the Cloudflare crate | `WRANGLER_SEND_METRICS=false`, `WRANGLER_LOG_PATH=<run>/wrangler-logs`; secrets via `.dev.vars` |

- **Readiness:**
  - `start` uses `Process::spawn` (`H/src/main.rs:393`). `Process::start` needs fixture launch
    identity (`H/src/startup.rs:102-109`).
  - Like `H/src/fidelity.rs:438-453`, it requires a refused connect on `P`, then polls `GET /` every
    100 ms until it gets `(200, b"app-demo app")` (`handlers.rs:109-110`).
  - Each poll calls `check_running`. The deadline is 60 s.
- **Stop:** `Process::finish`, then a refused connect on `P` within 10 s.
  - `finish` sends TERM, then KILL, to the spawned group only (`main.rs:400-404`, `598-634`,
    `356-373`).
  - It errors on any exit status other than TERM (`main.rs:653-661`).
  - Ingress-fidelity stops Wrangler, Spin and Viceroy the same way.
- **HTTP:** `fidelity::exchange` (private, JSON only, `fidelity.rs:545-576`) becomes `exchange_bytes`
  plus the parse.
  - `net::request` cannot send a body or `DELETE` (`net.rs:949-1000`).
  - The note `POST` sends `Content-Type: application/x-www-form-urlencoded`, as `curl -d` does.
- **Cloudflare launcher:** request-fidelity's pinned Wrangler 4.172.1
  (`fixtures/request-fidelity/package.json:5`; Miniflare 5.20261207.1), with only the flags CI runs
  (`fidelity.rs:424-435`).
  - It is not `serve.cjs`: that is fixture-bound (it rejects all but the two fixture bindings,
    `serve.cjs:99-100`), and CI never runs it (Cloudflare `smoke` is not in `ci`,
    `platforms.rs:469-477`).
  - State stays in `.wrangler/state`, where the CLI's `wrangler kv … --local` writes from the same
    cwd (`cli/push_cloud.rs:194-230`, `276-306`).
  - CLI children get `<run>/demo-bin` first on `PATH`; it holds a `wrangler` symlink, because the
    CLI calls bare `wrangler`.
  - `prepare` checks the installed Wrangler version against the npm lock. In `ci`, ingress already
    ran `npm ci` (`fidelity.rs:260`).
- **Cloudflare build:** in the build root's crate, run
  `worker-build . --dev --no-opt --out-dir build -- --locked --offline --target-dir <repo>/target/demo-smoke-build`.
  - The pin is checked by `fidelity::fixture_tool_pin`/`verify_version`.
  - `configure_worker_build` takes the lockfile path. It requires app-demo's single `wasm-bindgen`
    (0.2.130, `examples/app-demo/Cargo.lock:3737-3738`) to match the binary CI already binds
    (`test.yml:847-858`), so there is no new install.

**Assertion inventory.**
- **Counting rule.** A label is the first argument of `check`, `check_contains` or
  `check_not_contains`.
  - `grep -cE '^\s*(check|check_contains|check_not_contains) ' scripts/smoke_test_{kv,config,secrets,config_key_override}.sh`
    gives 8, 5, 9 and 13 call sites.
  - Key-override's 13 call sites are 10 label statements, because three statements have pass and
    fail branches. They make 14 executions per full run: the two `$adapter __KEY …` labels run for
    axum, cloudflare and spin.
- **Records.** Each label is one record:
  `{"event":"demo-smoke-check","adapter","label","status","expected","observed"(≤512 B),"qualification":false}`.
  Prefixes are `kv: `, `config: `, `secrets: `, `key-override: ` and `invariant: `.
- **Totals.** Each adapter has kv 8, config 5, secrets 9 and invariants 2, which is 24 after T12b.
  T12c adds axum 2 (O1, O2), cloudflare 2, fastly 5 (O3-O7) and spin 5 (O1, O2, O8-O10), for
  26/26/29/29.

**Labels.** Labels K1-K8 (kv), C1-C5 (config) and S1-S9 (secrets) keep each script label exactly as
the script prints it, variables expanded, in script order and with the script's expected value.

| Label | Note |
|---|---|
| K3 | `Counter increments` is `counter_increments`, a literal port of `grep -o '"count":[0-9]*' \| head -1` |
| S5 | `Missing allowed secret response is sanitized` (change 1) |
| O1, O2 | `<a> __KEY override returns staging`, `<a> __KEY unset returns default` (axum, cloudflare, spin) |
| O3 | `fastly rejects a custom local Config key`: any nonzero exit; the exact code is not asserted |
| O4-O7 | `fastly fixed local key returns default`, `fastly.toml carries a chunk-pointer kind marker`, `fastly.toml carries literal __edgezero_chunks keys`, `fastly runtime reads reconstructed envelope` |
| O8 | `spin cloud diff reports unsupported`: exit exactly 2 and no recorded `spin` call (change 6) |
| O9 | `spin cloud diff names unsupported read` |
| O10 | `spin cloud --yes push succeeds (write-only)`: exit 0 and `spin_cloud_call` holds `data.greeting == "default-blob"` (change 6) |
| I1 (new) | `invariant: provision writes only its expected files`: on every staged app-demo root, the added entries equal `PROVISIONED` and no tracked file changed |
| I2 (new) | `invariant: examples/app-demo unchanged`: `tree_digest` (type, SHA-256 and link target per entry, skipping `target/`) is equal at the start and the end |

**Old gates.**
- Readiness, liveness, the port free before and after a run, and `set -e` on builds, provision and
  pushes all become errors that fail the run.
- The Spin auto-skip becomes T12a's floor error.
- `SKIP_<ADAPTER>`, `SKIP_SPIN_CLOUD_SMOKE`, backups, traps and `lsof` hunting are removed.

**Changed behavior.**
1. **S5.** The body must contain `internal server error` and must not contain
   `required secret is not configured`.
   - `EdgeError::wire_message` renders an internal error that way
     (`crates/edgezero-core/src/error.rs:960-972`).
   - app-demo's test pins it (`handlers.rs:2189-2210`).
2. **Fastly runs `VICEROY_BIN serve` on a dev wasm.**
   - No workflow installs the Fastly CLI (`test.yml:717-745` installs Viceroy only).
   - The generated `[scripts] build` is a fat-LTO release.
   - The key-override script already uses `viceroy serve`.
   - The wasm32-only dependency enables `fastly`, so no feature flag is needed
     (`app-demo-adapter-fastly/Cargo.toml:21-25`, `src/main.rs:6-11`).
3. **Cloudflare uses the pinned Wrangler and a prebuilt dev worker.** The generated `[build]` would
   run a fat-LTO `worker-build --release` inside the readiness window.
4. **Every boot seeds `demo_api_token`.**
   - The generated `spin.toml` marks it `required = true`
     (`crates/edgezero-adapter-spin/src/cli/provision_local.rs:505-517`).
   - The kv and secrets scripts boot without it.
   - No kv or secrets check reads it.
5. **Spin's dev wasm goes where the generated `source` points.** That path is
   `../../target/wasm32-wasip2/release/` (spin `cli/run.rs:548-561`). `spin.toml` is not edited.
6. **Spin Cloud uses a fake `spin` on `PATH` instead of Fermyon credentials.**
   - O8 also proves that `diff` does not shell out (spin `cli.rs:574-578`).
   - O10 also proves the exact argv (`cli/push_cloud.rs:150-163`).
7. **General.**
   - Ports are ephemeral.
   - Readiness checks the root body.
   - Each script/adapter pair and each key-override row gets a fresh root.

**Owners of the 50 `lib/smoke_backup_test.sh` checks.**
- **18 backup/restore checks:** I2 detects any content, presence or type change, ignored files
  included. `stage_root` refuses symlinks. Staging touches only `target/`.
- **10 process checks:** `stop_reaps_a_term_ignoring_grandchild_and_spares_an_unrelated_process` and
  `start_refuses_an_occupied_port_without_signalling_its_owner`. A `Process` exists only for a
  spawned group, so the empty-pid and `ps`-failure cases have no state to test.
- **14 provision-set checks:** I1.
  - Provision writes no `.wrangler/` or `.spin/`.
  - It does leave the Fastly lock sidecar, which the old backup list missed.
  - The harness has no `cf` alias (`main.rs:88-91`).
- **8 failed-stop propagation checks:** `stop` returns `finish`'s error and the run fails. A survivor
  can only write into its staged root.

---

## Task T12a: Spin version floor in the pinned Spin tool check

**Files:**
- Modify: `crates/edgezero-test-harness/src/runners/ci.rs`.
  - Add `spin_meets_floor`. `pinned_tool` calls it when `name == "spin"`, before the exact-pin
    check.
  - Change `fn pinned_tool(` (line 208) to `pub(super) fn pinned_tool(`, so `runners::demo_smoke`
    can call it. No `reviewed_owners.json` entry names it.
- Test: `ci.rs` `mod tests`.

**Interfaces:**
- Consumes: `pinned_tool` (`ci.rs:208-235`) and `repository_root()`.
- Produces: `pub(super) fn spin_meets_floor(version_output: &str) -> Result<()>` and a
  `pub(super) pinned_tool`.

- [ ] **Step 1: Write the failing tests.**
  - `spin_floor_accepts_4_1_and_newer`: `spin 4.1.0 (c0b3726 2026-08-25)`, `spin 4.1`,
    `spin 4.1.0-pre0 (x)`, `spin 4.10.0`, `spin 5.0.0`, `spin 10.1.0`, `spin 4.3.1 (abc 2026-12-09)`.
  - `spin_floor_rejects_older_and_unreadable_versions`: `spin 4.0.9 (x)`, `spin 3.6.3`, `spin 0.0.0`,
    the empty string, `spin`, `spin garbage`, `spin v4.1.0`, `4.1.0`, `spin 3.100`, `spin 5`,
    `spin 4.1x`.
  - `pinned_spin_meets_the_floor`: the `.tool-versions` pin (4.3.1).
- [ ] **Step 2: Run them.** Run
  `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml spin_floor`.
  Expected: `spin_meets_floor` is not found.
- [ ] **Step 3: Implement.**
  - Read the second token of the first line, and parse `MAJOR.MINOR` as `u32`.
  - An unreadable version gives ``Err("could not read a Spin CLI version from `spin --version`")``.
  - Below 4.1 gives `Err("Spin CLI {v} is too old: spin-sdk 8 needs >= 4.1 for WASI HTTP 0.3")`.
- [ ] **Step 4: Run the Step 2 command and the harness gates.** Expected: pass.
- [ ] **Step 5: Record the old guard for the PR.**
  - For each fixture, put a fake `spin` that prints it on `PATH="<fake>:/usr/bin:/bin"` and run
    `bash -c '. scripts/spin_version_guard.sh; spin_meets_floor'`. Also run once with no `spin`.
  - Expected: exit 1 for every Rust rejection except `spin 3.100`, `spin 5` and `spin 4.1x`, and
    exit 0 for every acceptance.
  - The old `awk '%d%02d'` reads those three as 3100, 500 and 401. The PR lists them as deliberate
    strictness.
- [ ] **Step 6: Commit.** Run `git add -A crates/edgezero-test-harness`, then
  `git commit -m "Check the Spin CLI version floor with the pinned Spin tools"`.

---

## Task T12b: `--suite demo-smoke` (kv, config, secrets, invariants) in every adapter's CI suite

**Files:**
- Create: `H/src/runners/demo_smoke.rs` and `H/src/runners/demo_smoke/launch.rs`.
- Modify: `H/src/runners.rs` (add `pub(crate) mod demo_smoke;`, like `pub(crate) mod ci;`: `main.rs` dispatches to it,
  and T13's tooling test reads `DEMO_SMOKE_CI_EXCLUSIONS`).
- Modify: `H/src/main.rs`:
  - add `demo-smoke` to the help (61) and the suite list (92-112);
  - require one explicit adapter, as `ci` does (137-140);
  - dispatch `runners::demo_smoke::run(adapter, &path, &mut records)` after line 798.
- Modify: `H/src/fidelity.rs`:
  - `Case` and its fields become `pub(crate)`;
  - add `pub(crate) fn exchange_bytes(port: u16, case: &Case, cancelled: &AtomicBool, deadline: Instant) -> io::Result<(u16, Vec<u8>)>`;
  - `exchange` becomes `exchange_bytes` plus the parse;
  - `configure_worker_build` gains `cargo_lock: &Path`, and its caller passes `fixture.join("Cargo.lock")`;
  - it, `resolve_wasm_bindgen`, `fixture_tool_pin` and `verify_version` become `pub(crate)`.
- Modify: `H/src/runners/ci/platforms.rs` and `H/src/runners/ci.rs`. Add a `demo-smoke` phase:
  - In `platforms.rs`, use `nested` and then `demo_smoke::validate` over `read_events`, placed before
    the `ci-inventory` record (line 508).
  - In `ci.rs`, build the same command inline with `.env("SPIN_BIN", &spin)`, placed before line 464.
- Modify: `H/src/evidence/cutover/reviewed_owners.json`:
  - change only `src/main.rs:parse_from`, `src/main.rs:run` and `src/runners/ci.rs:run`;
  - take the hashes from the failure of
    `registered_executable_selectors_dispatch_and_controllers_retain_reviewed_ownership`
    (`ownership_tests.rs:465`);
  - the PR lists them for review. T5 changed `ci.rs:run` first; whichever of the two lands second recomputes it, and
    in task order that is this task.
- Modify: `.github/workflows/test.yml`:
  - `adapter-wasm-tests` "Fetch dependencies (locked)" (791-796) gains
    `cargo fetch --locked --manifest-path examples/app-demo/Cargo.toml`;
  - the suite runs offline (867), and `host-tests` already fetches it (74).
- Modify: `H/src/tooling/workflows.rs`, `H/README.md` and `H/SUITES.md`:
  - the README gets "demo smoke" in phase rows 24-27, plus a paragraph on the command, tools, staged
    root, build directory and the lack of qualification credit;
  - SUITES gets a `### Demo Smoke` section with the labels, launch, edits and changes 1-5 and 7;
  - none of these files, nor `demo_smoke.rs`, may name a smoke script file, because T12d retires them.

**Interfaces:**
- Consumes:
  - from `main.rs`: `Process::{spawn, check_running, finish}`, `executable`, `crate::{token, CANCELLED}`
    and `Records`;
  - from `runners.rs`: `capture_command` and `stage`;
  - from `ci.rs`: `pinned_tool` (T12a), `read_events` and `CI_ARTIFACT_RECORDS`;
  - `net::port` and the `fidelity` items above;
  - from T1: `workflow`, `steps` and `run_text`;
  - from T5: `src/runners/ci.rs:run` with its `feature-matrix-*` phases, and that function's `reviewed_owners.json`
    fingerprint, which this task recomputes.
- Produces in `demo_smoke.rs`:
  - `pub(crate) fn run(adapter: &str, run: &Path, records: &mut Records) -> Result<()>`
  - `pub(super) fn labels(adapter: &str) -> Vec<String>`
  - `pub(super) fn validate(events: &[Value], adapter: &str) -> Result<()>`
  - `const PROVISIONED: &[(&str, &[&str])]`
  - `fn tree_digest(root: &Path, skip: &[&str]) -> Result<BTreeMap<PathBuf, String>>`
  - `fn counter_increments(first: &str, second: &str) -> bool`
  - `fn sanitized_internal_error(body: &str) -> bool`
  - `pub(crate) const DEMO_SMOKE_CI_EXCLUSIONS: &[(&str, &str)]`: (adapter, issue URL), empty at first. Both
    `demo-smoke` CI phases read it on every run: for a listed adapter they record Step 8's `excluded` event instead
    of running the suite. Only Step 8's fallback adds an entry, and T13 prints the list.
- Produces in `launch.rs`:
  - `pub(super) struct Demo { cli: PathBuf, runtime: PathBuf, artifact: Option<PathBuf>, bin: PathBuf }`
  - `pub(super) fn prepare(adapter: &str, run: &Path, records: &mut Records) -> Result<Demo>`
  - `pub(super) struct StagedRoot { pub path: PathBuf }`, which deletes `path` on drop
  - `pub(super) fn stage_root(repo: &Path, dest: &Path) -> Result<StagedRoot>`
  - `pub(super) fn provision(demo: &Demo, root: &Path, adapter: &str) -> Result<BTreeSet<PathBuf>>`
  - `pub(super) fn cli(demo: &Demo, root: &Path, args: &[&str]) -> Command`
  - `pub(super) struct Boot { smoke_secret: Option<String>, config_key: Option<&'static str>, axum_serve: bool }`
  - `pub(super) fn prepare_boot(adapter: &str, demo: &Demo, root: &Path, boot: &Boot) -> Result<()>`,
    which places the artifact and applies the edits table
  - `pub(super) fn runtime_command(adapter: &str, demo: &Demo, root: &Path, port: u16, boot: &Boot) -> Result<Command>`
  - `pub(super) fn start(command: &mut Command, log: &Path, port: u16) -> Result<Process>`
  - `pub(super) fn stop(process: Process, port: u16) -> Result<()>`
  - `pub(super) fn without_build_table(wrangler_toml: &str) -> Result<String>`
  - `pub(super) fn generated_spin_source(spin_toml: &str) -> Result<PathBuf>`
  - `pub(super) fn declare_smoke_secret(spin_toml: &str) -> Result<String>`
  - `pub(super) fn scrub_env(command: &mut Command)`

**`prepare`.** It records `event:"demo-smoke-build"`, not `"build"`, which leaves `main.rs`'s
fingerprint grouping alone. It builds:
- `cargo build --offline --locked --manifest-path examples/app-demo/Cargo.toml --target-dir <repo>/target/demo-smoke-build --message-format=json-render-diagnostics`
  with `-p app-demo-cli`, adding `-p app-demo-adapter-axum` for Axum;
- `-p app-demo-adapter-fastly --target wasm32-wasip1` for Fastly, with `executable("VICEROY_BIN", "viceroy")`;
- `-p app-demo-adapter-spin --target wasm32-wasip2` for Spin, with `pinned_tool("SPIN_BIN", "spin", …)`
  and a `demo-bin/spin` symlink;
- for Cloudflare, the worker build, the pinned Wrangler and a `demo-bin/wrangler` symlink.

Artifacts are `stage`d.

**Legs.** Each leg gets a fresh `stage_root` and `provision`, then the script's seeding:
- kv seeds nothing;
- config runs `cli config push --adapter <a> --local --no-env --yes` for every adapter;
- secrets applies the `SMOKE_SECRET=smoke-secret-<token>` edits.

Then come `prepare_boot`, `start`, the checks in script order, and `stop`. A failed check lets the
leg finish, and `run` returns `Err` at the end. A setup error aborts the run.

On `axum_serve` rows, `prepare_boot` first runs
`cargo build --offline --locked --manifest-path <root>/crates/app-demo-adapter-axum/Cargo.toml`.
It uses the same `CARGO_TARGET_DIR`, so `serve` finds the crate already built.

- [ ] **Step 1: Record the old scripts at the base.** Use a scratch detached worktree of HEAD.
  - Run `bash scripts/smoke_test_{kv,config,secrets}.sh <a>` for each adapter.
  - Run the key-override script once per row, isolated with the other `SKIP_*` flags. Fastly
    includes its chunk section; Spin Cloud runs alone.
  - Record each result with its cause: tool, stale assertion, credential or product defect.
  - Record `git status --short --ignored examples/app-demo` before and after.
  - To confirm:
    - every secrets run fails S5;
    - the Spin Cloud push fails, because it calls the real `spin cloud` without a login;
    - Fastly runs leave `.fastly.toml.edgezero-lock` behind.
    - Whether the Spin kv and secrets runs boot at all. Both scripts leave the required
      `demo_api_token` unset. If Spin refuses to boot, record it as a script setup gap; change 4
      covers it.
  - The table goes in the PR.
- [ ] **Step 2: Probe the staged workspace.** Work in a copy of the tracked app-demo files at
  `target/demo-smoke-probe/`.
  - Run `cargo metadata --offline --locked --format-version 1 --no-deps`. Expected: six members.
  - Run `app-demo-cli provision --adapter axum --local`, then the `prepare_boot` build, then
    `serve --adapter axum`. Use `CARGO_TARGET_DIR=<repo>/target/demo-smoke-build CARGO_NET_OFFLINE=true`.
    Expected: `GET /` returns `app-demo app`.
  - Record which crates the build compiled (its `Compiling` lines) and how long it took. Expected:
    only `app-demo-core` and `app-demo-adapter-axum`.
  - Fallback if this fails: the override rows run the prebuilt binary with `EDGEZERO_MANIFEST`, and
    `serve` goes unexercised. That is a spec delta, so raise it with the requester first.
  - Delete the probe directory.
- [ ] **Step 3: Write the failing tests.**
  - In `demo_smoke.rs`:
    - `counter_increments_ports_the_count_grep`:
      - true for `{"count":1}`→`{"count":2}` and `{"x":0,"count":7}`→`{"count":8}`;
      - false for `1→3`, `2→2`, an empty first body, `{"count":"1"}`, and the spaced
        `{"count": 1}`→`{"count": 2}`.
    - `missing_secret_body_must_be_sanitized`:
      - true for the body `{"error":{"kind":"internal","message":"internal server error","status":500}}`;
      - false for any body containing `required secret is not configured` or lacking
        `internal server error`.
    - `validate_requires_every_label_once_and_passing`: a missing, duplicate, failed, foreign or
      wrong-adapter label fails.
    - `labels_cover_the_three_scripts_and_both_invariants`: 24 per adapter.
    - `tree_digest_sees_content_presence_and_type_changes`:
      - an edit, an added dotfile, a removal, a file↔dir swap and a symlink retarget each change the
        digest;
      - a change under the skipped `target/` does not.
    - `provisioned_sets_stay_inside_their_adapter_crate_or_the_shared_lock`.
    - `demo_smoke_ci_exclusions_name_an_issue_and_a_known_adapter`: each entry names one of the four adapters, at
      most once, and an issue URL. It holds while the list is empty.
  - In `launch.rs`:
    - `staged_root_holds_exactly_the_tracked_app_demo_files`: stage into `target/demo-smoke-<token>`.
      The file list equals `git ls-files`, and every `[workspace.dependencies]` `path` resolves.
    - `stage_root_refuses_an_existing_destination_and_removes_itself_on_drop`.
    - `without_build_table_removes_exactly_one_build_table`:
      - the fixture is an inline copy of the generated shape
        (`crates/edgezero-adapter-cloudflare/src/cli/run.rs:288-306`);
      - `main` is kept;
      - zero or two `[build]` tables are an error.
    - `generated_spin_source_reads_the_single_component_source`: it returns
      `../../target/wasm32-wasip2/release/app_demo_adapter_spin.wasm`, and zero or two components are
      an error.
    - `declare_smoke_secret_declares_and_binds_once`: idempotent; it creates a missing `[variables]`
      table and errors when there is no component.
    - `scrub_env_removes_inherited_overrides`: the four prefixes go, and `PATH` stays.
    - `runtime_commands_match_the_launch_table`: argv, cwd and env per adapter, with and without
      `config_key`.
    - `stop_reaps_a_term_ignoring_grandchild_and_spares_an_unrelated_process`:
      - `Process::spawn` starts `sh` → `sh` → a leaf that runs `trap '' TERM` and writes its pid;
      - a separate `sleep 30` is started with a plain `Command`;
      - after `stop`, the leaf is gone or a zombie within 2 s, and the sibling is still alive.
    - `start_refuses_an_occupied_port_without_signalling_its_owner`.
  - In `main.rs`: `demo_smoke_requires_one_explicit_adapter`.
  - In `workflows.rs`: `both_suite_jobs_fetch_the_app_demo_lock`, which requires the
    `cargo fetch --locked --manifest-path examples/app-demo/Cargo.toml` line in both "Fetch
    dependencies (locked)" steps.
- [ ] **Step 4: Run them.** Run
  `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml demo_smoke`,
  and run the tooling test by name. Expected: `demo_smoke` is unresolved, and the fetch line is missing.
- [ ] **Step 5: Implement** the signatures, the edits, both phases, the workflow line and the docs.
- [ ] **Step 6: Verify locally.**
  - Run the harness gates.
  - For each adapter, run
    `CARGO_NET_OFFLINE=true VICEROY_BIN=<repaired> scripts/test_integration.sh --adapter <a> --suite demo-smoke --output "$(mktemp -d)/run"`.
    Expected: `"exit_code":0` and 24 passing checks.
  - Expected: `git status --short --ignored examples/app-demo` is unchanged.
- [ ] **Step 7: Commit.**
  - `git add -A crates/edgezero-test-harness .github`
  - `git commit -m "Run the app-demo kv, config and secrets smoke checks in every adapter CI suite"`
- [ ] **Step 8: Gate before T12c.**
  - Push, and get green runs of `adapter-wasm-tests` (cloudflare, fastly, spin) and the
    `host-tests` `axum` leg.
  - Record in the PR:
    - each `demo-smoke` `ci-phase` `elapsed_ms`, from the lifecycle-evidence artifact;
    - each job's wall time against the latest `main` run;
    - whether the Cargo key hit. The first run is cold, because the cache saves only on a key miss.
  - **Fallback** for a leg that cannot go green:
    - Add it to `DEMO_SMOKE_CI_EXCLUSIONS: &[(&str, &str)]` as (adapter, issue URL). The issue is
      filed with the requester's approval.
    - The CI phase then records and prints
      `{"event":"demo-smoke","adapter","status":"excluded","issue"}`. That status exits 0, because
      only `fail`, `unverified` and `unsupported` change the code (`main.rs:827-835`).
    - `demo_smoke_ci_exclusions_name_an_issue_and_a_known_adapter` pins the list, and T13 prints it.
    - T12d still requires a recorded green standalone run of that leg.

---

## Task T12c: Key-override rows, Fastly chunk-pointer leg and Spin Cloud leg

**Files:**
- Modify: `H/src/runners/demo_smoke.rs`: the rows, `chunk_markers`, `spin_cloud_call` and `labels`.
- Modify: `H/src/runners/demo_smoke/launch.rs`: `fake_spin(dir: &Path) -> Result<PathBuf>` returns
  the record path.
- Modify: `H/SUITES.md`: O1-O10 and change 6.

**Interfaces:**
- Consumes: everything T12b produced.
- Produces:
  - `fn chunk_markers(fastly_toml: &str) -> (usize, bool)`: the number of lines with `edgezero_kind`
    followed by `fastly_config_chunks`, and whether any line contains `__edgezero_chunks.`.
  - `fn spin_cloud_call(record: &[u8]) -> Result<Value>`, which returns the envelope `data`.
  - `labels()` gives 26/26/29/29.

**Rows.** Each row uses one staged root and runs in the script's order. `default.toml` and
`staging.toml` are the script's blobs, with greetings `default-blob` and `staging-blob`.
- **axum, cloudflare, spin:**
  1. Push the default blob with `--app-config default.toml --yes`. Axum gets no `--local`; the others
     do.
  2. Push the staging blob with `--key app_config_staging`.
  3. Boot with `config_key` and check O1. Then `stop`.
  4. Boot without it and check O2. Axum uses `axum_serve: true`.
- **fastly:**
  1. Push the default blob.
  2. Push staging with `--key`, then check O3.
  3. Boot and check O4.
  4. On a fresh root, push `large.toml` (`large-fastly-blob-` ×500) and check O5 and O6 on its
     `fastly.toml`.
  5. Boot and check O7.
- **spin cloud:**
  1. Build the script's project in `<run>/spin-cloud-<token>/`: app-demo's Spin `Cargo.toml` as
     `adapter/Cargo.toml`, the script's `edgezero.toml` with `cloud = true`, and the default blob as
     `app-demo.toml`.
  2. Run `provision --adapter spin --local --manifest …`.
  3. With `PATH=<fake>:$PATH`, run `config diff --adapter spin --format unified --manifest … --app-config …`,
     then check O8 and O9.
  4. Run `config push --adapter spin --key app_config_staging --yes …`, then check O10.

The fake `spin` is a generated `#!/bin/sh` that appends `printf '%s\0' "$@"` and a newline to the
record, then exits 0.

- [ ] **Step 1: Write the failing tests.**
  - `chunk_markers_port_the_two_greps`:
    - chunk line plus pointer: `(1, true)`;
    - plain greeting: `(0, false)`;
    - two pointers: `(2, true)`;
    - `x = "__edgezero_chunks."` alone: `(0, true)`.
  - `spin_cloud_call_requires_one_exact_key_value_set`:
    - `cloud key-value set --app app-demo-adapter-spin --label app_config app_config_staging=<envelope>`
      returns `data`.
    - These are errors: an empty record, two calls, key `app_config`, `--labels`, a ninth argument,
      non-JSON, and an envelope missing `generated_at`, `sha256` or `version`
      (`crates/edgezero-core/src/blob_envelope.rs:19-24`).
  - `label_inventory_matches_the_ported_scripts`: `[26, 26, 29, 29]` for axum, cloudflare, fastly and
    spin. It replaces the T12b count test.
- [ ] **Step 2: Run them** with T12b's Step 4 command. Expected: unresolved functions, with the
  inventory at `[24, 24, 24, 24]`.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run the harness gates and the four suite commands.**
  - Expected: exit 0 with 26 (axum), 29 (fastly), 26 (cloudflare) and 29 (spin) passing checks.
  - `git status --short --ignored examples/app-demo` is unchanged.
- [ ] **Step 5: Commit.** Run `git add -A crates/edgezero-test-harness`, then
  `git commit -m "Port the app-demo config key override, Fastly chunk and Spin Cloud smoke legs"`.
- [ ] **Step 6: Gate before T12d.** Push, get the same four green jobs as T12b Step 8, and record the
  new timings.

---

## Task T12d: Differential, then delete the smoke scripts

**Files:**
- Delete:
  - `scripts/smoke_test_kv.sh`
  - `scripts/smoke_test_config.sh`
  - `scripts/smoke_test_secrets.sh`
  - `scripts/smoke_test_config_key_override.sh`
  - `scripts/spin_version_guard.sh`
  - `scripts/lib/smoke_warmup.sh`
  - `scripts/lib/smoke_backup.sh`
  - `scripts/lib/smoke_backup_test.sh`
- Modify: `.github/workflows/test.yml` (host-tests):
  - Remove "Smoke backup helper unit tests" and its comment (222-226).
  - Retarget "ShellCheck smoke scripts" (215-220): rename it "ShellCheck scripts", run
    `shellcheck -x --severity=warning scripts/*.sh`, and reword its comment.
    - The `scripts/lib/*.sh` glob matches nothing once `lib/` is gone.
    - This step is the only lint of the kept scripts; `axum-container.yml:88` covers
      `*axum_container*.sh` only.
- Modify: `crates/edgezero-adapter-spin/src/cli/push_local.rs:69`. Comment only: name "the
  harness's pinned Spin tool check".
- Modify: `H/src/tooling/scripts_inventory.rs`: remove the eight `PENDING` entries.
- Modify: `H/src/tooling/workflows.rs`:
  - Append the eight paths to `RETIRED_SCRIPTS`.
  - Add `shellcheck_step_lints_every_kept_shell_script`. The workspace-only step "ShellCheck scripts"
    runs exactly that command, every tracked `scripts/**/*.sh` matches one of its globs, and each glob
    matches a tracked file.
  - Update any T1 assertion that names the old step.

**Interfaces:**
- Consumes: from T1, `PENDING`, `RETIRED_SCRIPTS`, `workflow`, `steps` and `run_text`; T12a's `spin_meets_floor`
  (Step 1); the demo-smoke suite with all its labels and its recorded green CI runs (T12b, T12c).
- Produces: `shellcheck_step_lints_every_kept_shell_script` in `H/src/tooling/workflows.rs`.

At `0e595df3`, the only live callers outside `docs/superpowers` are `test.yml:226` and
`push_local.rs:69`. `scripts/package.json` stays; T14a owns it.

- [ ] **Step 1: Record the old predicates for the PR.**
  - The guard: T12a Step 5.
  - The kv counter pipeline on each `counter_increments` pair. Expected: the Rust truth values,
    including `false` for the spaced pair.
  - `grep -c 'edgezero_kind.*fastly_config_chunks'` and `grep -c '__edgezero_chunks\.'` on each
    `chunk_markers` fixture. Expected: `1/2`, `0/0`, `2/2` and `0/1`, which agree with the four
    tuples.
  - `bash scripts/lib/smoke_backup_test.sh`. Expected: `50 passed, 0 failed`, mapped with the
    Shared-context owners.
- [ ] **Step 2: Differential.**
  - Work in a scratch detached worktree of the T12c commit, and build the harness there; it bakes in
    its repo root.
  - Choose the combinations to test.
    - Include every combination that passed in T12b Step 1.
    - Also include every combination whose only base failures are listed labels: S5 (stale) and O10
      (credential). Compare those with the listed labels removed, so the secrets legs are covered.
  - For each chosen combination, apply each mutation to `app-demo-core/src/handlers.rs`. Run both
    the old script (row) and `--suite demo-smoke --adapter <a>`.

    | Mutation | Failing labels, old = new |
    |---|---|
    | M1 `kv_note_delete` returns 200 | `DELETE /kv/notes/smoke-test returns 204` |
    | M2 `kv_counter` adds 0 | `Counter increments` |
    | M3 `config_get` answers 200 for a missing key | both config 404 labels |
    | M4 `secrets_echo` appends the rejected name to its 400 message | `Disallowed secret name response does not echo user input` |
    | M5 `config_typed` returns `"hello from app-demo"` | O1/O2 rows, O4, O7 |

  - Expected: the old `FAIL` labels equal the new failing labels, ignoring the prefix. Untouched
    routes stay green on both.
  - List each "old fails, new passes" case as an exception: S5 (stale), O10 (credential), any Spin
    boot that failed only on the unseeded token (change 4) and any missing tool. If a product defect
    appears, stop and report it.
- [ ] **Step 3: Make the edits.** `git rm` the eight files, then make the `test.yml`, `push_local.rs`,
  `PENDING` and `RETIRED_SCRIPTS` edits and add the ShellCheck test.
- [ ] **Step 4: Verify.**
  - `git grep -n "smoke_test_\|spin_version_guard\|smoke_backup\|smoke_warmup\|SKIP_SPIN_CLOUD_SMOKE" -- ':!docs/superpowers'`.
    Expected: only `RETIRED_SCRIPTS`.
  - Run the harness gates, the six CLAUDE.md gates (`push_local.rs` is a workspace crate) and
    `scripts/test_integration.sh check`.
  - Run `shellcheck -x --severity=warning scripts/*.sh`. Expected: exit 0.
- [ ] **Step 5: Commit.** Run `git add -A crates scripts .github`, then
  `git commit -m "Remove the app-demo smoke scripts replaced by the harness demo smoke"`.

---

## Verified Facts: T12

These come from reading code at `0e595df3`. The only things run were the old shell predicates and
`smoke_backup_test.sh` on scratch copies, listed under T12d; no smoke script, runtime or cargo command was run.
Facts not already cited above:

- **D1 is fixed.**
  - `provision --local` writes `type = "spin"`, `path = ".spin/sqlite_key_value.db"` for every KV and
    config label (spin `cli/provision_local.rs:100-105`, `665-671`).
  - `config push --local` resolves the same path (`cli/push_local.rs:113-127`).
  - #287 (4a8f9d39) deleted `push_sqlite.rs` and `runtime-config.toml.hbs`.
- **D2 is fixed.** With `cloud = true`, `config diff --adapter spin` prints the `--local` hint
  (`crates/edgezero-cli/src/config.rs:1106-1113`) and exits 2 whatever `--exit-code` says
  (`config.rs:866`).
- **Axum runtime root.** It comes from `EDGEZERO_MANIFEST`, or by walking up from cwd (axum
  `config_store.rs:299-345`).
- **Locks and tools.**
  - All four lockfiles resolve `wasm-bindgen` 0.2.130 and `worker` 0.9.0.
  - No workflow installs the Fastly CLI.
  - `test.yml:220` is the only ShellCheck over `scripts/*.sh`.
- **Old scripts, run in scratch copies.**
  - The guard accepts `spin 3.100`, `spin 5` and `spin 4.1x`.
  - The counter grep rejects `{"count": 1}`.
  - `smoke_backup_test.sh` reports 50 passed on macOS.
