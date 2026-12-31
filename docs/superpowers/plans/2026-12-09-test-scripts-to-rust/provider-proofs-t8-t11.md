Part of the [test scripts to Rust plan](../2026-12-09-test-scripts-to-rust.md).
Read its Global Constraints, Context Per Task and Review Focus first.

## Shared context for T8–T11: provider test support

These four tasks move the Node provider runners into the Rust tests of the crates that own the code
(spec "Moves To The Owning Crate"). The eleven scripts are in T1's `PENDING` list with these task IDs:

| File | Last importer | Deleted in |
| --- | --- | --- |
| `run_native_celld_integration.mjs`, `.test.mjs` | none | T8 (second commit) |
| `run_celld_store_fleet_proof.mjs`, `.test.mjs` | none | T9 |
| `celld_store_tls_terminator.mjs` | `run_geo_kv_integration.mjs:19` | T11 |
| `native_aws_test_admin.mjs`, `.test.mjs` | `run_geo_kv_integration.mjs:20` | T11 |
| `run_native_aws_integration.mjs`, `.test.mjs` | `run_geo_kv_integration.mjs:21` | T11 |
| `run_geo_kv_integration.mjs`, `.test.mjs` | none | T11 |

T10 moves the AWS administration and lifecycle into Rust and rewires CI and the guide, but deletes
nothing: the geo runner still imports both AWS scripts until T11.

### Shared test support (decision)

Shared code lives in `crates/edgezero-cli/tests/support/` and is included by `#[cfg(test)] #[path = "…"] mod <name>;`,
as `crates/edgezero-cli/tests/demo_logging.rs:8-10` does for `support/fallback_tcp.rs`.

| File | Created in | Included by |
| --- | --- | --- |
| `celld_tls_proxy.rs` | T8 | `celld_generated_proof.rs`, geo test (T11) |
| `owned_resources.rs` | T9 | `celld_fleet_proof.rs`, `native_aws_emulator_proof.rs`, `dynamodb_records_local.rs`, geo test (T11), the Axum container Docker tests (T14b) |
| `local_aws.rs` | T10 | `native_aws_emulator_proof.rs`, `dynamodb_records_local.rs`, geo test |

A path include serves all three Cargo workspaces (root crates, store crates, geo) without a dev-only crate (a path
dependency into an excluded directory, with entries in two more lockfiles) or a `test-utils` feature that would compile
Docker code into `edgezero-store-aws`. No shipped crate gains a dependency.

Rules for the shared files:

- **Lints.** Inner `#![allow(<lint>, reason = "…")]` only, never `#[expect]`: `examples/geo-kv-prototype` has no
  `[lints]` table, so a restriction-lint expectation is unfulfilled there and fails `-D warnings`. Clippy's
  `allow_attributes` ignores inner attributes (precedent `crates/edgezero-adapter-spin/tests/support/request.rs:1-4`).
  Each file starts with `#![allow(dead_code, reason = "each proof uses the part it needs")]` and
  `#![allow(clippy::disallowed_methods, reason = "test support spawns host processes with captured or file stdio; the --format json stdout policy does not apply")]`
  (root `clippy.toml` disallows `Command::spawn` and `Command::status`, and Clippy reads it for the geo workspace too).
- **Sibling modules.** `local_aws.rs` names `super::owned_resources`, so every includer declares the modules exactly
  `owned_resources` and `local_aws`, side by side.
- **Colocated tests** run in every includer. They use only `std`, `serde_json`, `sh`, `sleep` and `kill`;
  scratch directories are `env::temp_dir().join(format!("<name>-{}-{nanos}", process::id()))`, removed at the end
  (`edgezero-store-aws` has no `tempfile` dev-dependency).
- **TLS through `tokio_rustls::rustls`.** Both configs are built with
  `builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider())).with_safe_default_protocol_versions()`,
  as `crates/edgezero-store-celld/src/test_support.rs:85-95` does. The root and geo locks both contain `ring` and
  `aws-lc-rs`, so the process-default builder is never used. No includer needs a direct `rustls` dependency.
- **Docker environment.** `docker` runs with the inherited environment, as the AWS and fleet runners did. The geo
  runner's cleared `HOME` loses Docker Desktop's context on macOS.

### Interrupt cleanup (decision)

The Node runners trapped SIGINT and SIGTERM; a SIGKILL of the runner leaked everything. A Rust test binary has no
signal handler, so Ctrl-C ends it without unwinding and `Drop` never runs. Signal handlers (a new dependency, still no
SIGKILL), `PR_SET_PDEATHSIG` (Linux only, `unsafe` `pre_exec`, no Docker objects) and sweeping labelled leftovers at
the next start (leaks until then) were rejected. A reaper that also launches every process would close every window
but put each child's I/O and exit status behind a second program. The chosen design is a detached reaper that only
cleans up, plus a launch gate:

- `OwnedResources::new` writes an empty manifest and spawns the reaper: `/bin/sh -c REAPER` in its own process group,
  stdin a pipe whose only writer is the owner, stdout and stderr null, ignoring HUP, INT and TERM. Owner death of any
  kind closes the pipe, so the reaper needs no PID polling.
- Docker objects are appended to the manifest before the command that creates them runs.
- Every owned process is launched through a gate: `/bin/sh -c 'IFS= read -r gate && [ "$gate" = open ] || exit 125; exec "$@" </dev/null'`
  in a new process group. The owner appends `group <pid>` to the manifest, then writes `open`. If the owner dies
  between spawn and registration, the gate reads EOF and exits 125 without running the program. This closes the
  spawn-before-registration window.
- `release_group` signals the whole group while its leader is still the owner's unreaped child, then reaps it and
  rewrites the manifest without the line (write and rename), so `release_group` never signals a reusable PGID. After
  owner death the leaders belong to init; the reaper signals at once, and only a group whose leader had already exited
  with no member left could be reused in that interval.
- `Drop` is the same cleanup path: it closes the pipe and waits for the reaper. There is one implementation, and the
  SIGKILL test exercises it.

The guarantee: everything registered with an `OwnedResources` (groups it launched, containers, networks, and the
images T14b adds, and its work tree) is released on drop, on panic, and when the test process dies from SIGINT,
SIGTERM or SIGKILL. Two limits remain, and `native-aws-stores.md` states the first:

- Children a proof starts as ordinary children (the generated apps in the celld and AWS proofs) stay in the test's
  process group. A terminal Ctrl-C reaches them directly and `Drop` kills them on unwind. A signal sent to the test
  binary alone leaves them running, as a SIGKILL of the Node runner did.
- If the owner dies while the daemon is executing a create request, the daemon can finish it after the reaper's
  removal pass. The reaper kills owned `docker` CLI groups first, so this needs death inside one daemon API call.

---

## Task T8: celld TLS proxy and official-release checks in the Rust proofs

**Files:**
- Create: `crates/edgezero-cli/tests/support/celld_tls_proxy.rs`
- Modify: `crates/edgezero-cli/Cargo.toml` `[dev-dependencies]`: add
  `tokio = { workspace = true, features = ["io-util", "macros", "net", "rt", "sync"] }` and `tokio-rustls = { workspace = true }`
- Modify: `Cargo.lock` (edges only; both packages are locked once: tokio 1.54.1, tokio-rustls 0.26.6)
- Modify: `crates/edgezero-cli/tests/celld_generated_proof.rs`:
  - module doc (lines 1-7) and both Linux `#[ignore]` reasons (lines 858, 923);
  - include the proxy; `StoreService.terminator` becomes `TlsProxy`, replacing the `node` child in `StoreService::start` (lines 815-837);
  - official-release checks, digest check, serialization lock;
  - `generate` (line 335), `build` (line 559) and `generate_records` (line 446) take the environment explicitly;
  - the comment "Inherit the runner's process group so its deadline reaches both helpers." (line 792).
- Modify: `crates/edgezero-store-celld/tests/stock_records_interop.rs`: `verify_official_binary` (lines 67-86) adds the
  `--help` check; `service_fixture` (lines 88-96) refuses the endpoint override when `CELLD_BIN` is set; `LocalService` keeps `binary`.
- Modify: `.github/workflows/test.yml`:
  - "Generated native celld KV on the official release (TLS)" (lines 491-495) calls cargo;
  - "Native celld independent provider and startup contracts (loopback only)" (lines 394-403) gains the interop guard line;
  - second commit: drop `scripts/run_native_celld_integration.test.mjs` from "Native provider integration runner tests" (line 471).
- Modify: `crates/edgezero-test-harness/src/tooling/workflows.rs` (two assertions; `RETIRED_SCRIPTS` in the second commit);
  `crates/edgezero-test-harness/src/tooling/scripts_inventory.rs` (`PENDING`, second commit)
- Modify: `docs/guide/native-celld-stores.md:259-265`
- Delete (second commit): `scripts/run_native_celld_integration.mjs`, `scripts/run_native_celld_integration.test.mjs`

**Interfaces:**
- Consumes: from T1, `workflow`, `steps`, `run_text`, `RETIRED_SCRIPTS`, `PENDING`; the committed fixtures
  `crates/edgezero-store-celld/src/fixtures/{tls-ca,tls-valid,tls-key}.der` (leaf SAN `127.0.0.1`, P-256 PKCS#8 key).
- Produces (`celld_tls_proxy.rs`, used again by T11):
  ```rust
  pub fn certificate(dir: &Path, common_name: &str) -> (PathBuf, PathBuf); // (dir/cert.pem, dir/key.pem) via `openssl req`; panics "explicit OpenSSL prerequisite"
  pub fn pem_identity(cert: &Path, key: &Path) -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>); // PemObject::pem_slice_iter / from_pem_slice
  pub fn client_config(root: CertificateDer<'static>) -> Arc<ClientConfig>;  // RootCertStore holding only `root`, no client auth
  pub struct TlsProxy { address: SocketAddr, shutdown: Option<oneshot::Sender<()>>, thread: Option<JoinHandle<()>> }
  impl TlsProxy {
      pub fn start(chain: Vec<CertificateDer<'static>>, key: PrivateKeyDer<'static>, target: SocketAddr) -> Self; // binds 127.0.0.1:0 before returning
      pub fn address(&self) -> SocketAddr;
  }
  impl Drop for TlsProxy { /* send shutdown, join the thread: listener and relays are closed when drop returns */ }
  ```
  `start` runs a current-thread Tokio runtime on a dedicated thread (only `rt` is needed, not `rt-multi-thread`).
  Per accepted client it completes the handshake, then makes exactly one `TcpStream::connect(target)`; a failed connect
  drops the client, with no retry or replay. It relays both directions until one ends, then shuts down the other
  writer; any error drops both sockets, as `celld_store_tls_terminator.mjs:38-45` does. `certificate` runs the
  `openssl req` arguments of `StoreService::prepare` (`celld_generated_proof.rs:728-745`) with `/CN=<common_name>`.
- Produces (private to `celld_generated_proof.rs`):
  ```rust
  const PINNED_CELLD: &str = "celld 0.6.3";
  const FIXTURE_ENVIRONMENT: [&str; 12] = ["PATH", "HOME", "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "RUSTC",
      "RUSTDOC", "RUSTFLAGS", "CARGO_BUILD_JOBS", "CARGO_TARGET_DIR", "EDGEZERO_GENERATED_TEST_TARGET_DIR", "TMPDIR"]; // run_native_celld_integration.mjs:15-18
  fn selected_celld(value: Option<OsString>) -> Result<PathBuf, String>;
  fn release_output(binary: &Path) -> Result<(String, String), String>; // (--version stdout, --help stdout)
  fn check_release(version: &str, help: &str) -> Result<(), String>;
  fn sha256_file(path: &Path) -> String;
  fn unchanged(path: &Path, expected: &str) -> Result<(), String>;
  fn fixture_environment(source: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)>;
  fn generate(root: &Path, environment: Option<&[(OsString, OsString)]>) -> PathBuf;   // None: inherit, as today
  fn build(project: &Path, features: Option<&str>, environment: Option<&[(OsString, OsString)]>) -> PathBuf;
  #[cfg(target_os = "linux")] fn generate_records(root: &Path, environment: &[(OsString, OsString)]) -> PathBuf;
  #[cfg(target_os = "linux")] fn official_celld() -> (PathBuf, String); // panics with the Err text
  #[cfg(target_os = "linux")] static OFFICIAL_CELLD: Mutex<()>;
  ```
- Produces (private to `stock_records_interop.rs`):
  `fn records_endpoint(endpoint: Option<OsString>, celld: Option<&OsStr>) -> Result<Option<String>, String>;`

- [ ] **Step 1: Write the failing tests**

  `celld_tls_proxy.rs` `mod tests` (no `openssl`, no scratch directory; `CA`, `LEAF`, `KEY` are
  `include_bytes!("../../../edgezero-store-celld/src/fixtures/<name>.der")`, relative to the support file so every
  includer resolves them). A test-local `exchange(address, request) -> Vec<u8>` uses a rustls `StreamOwned` client with
  `client_config(CA)` and server name `127.0.0.1`, and returns what it read until EOF, `close_notify` or any I/O error.
  - `tls_proxy_listens_on_loopback_and_relays_one_exchange`: target replies `reply:` + request and closes;
    `proxy.address().ip()` is `127.0.0.1`; `exchange(.., b"ping") == b"reply:ping"`; the target accepted once.
  - `tls_proxy_closes_the_client_and_never_retries_a_closed_upstream`: target drops each stream unread;
    `exchange == b""`; after 200 ms the target accepted exactly once; after `drop(proxy)`,
    `TcpStream::connect(address)` fails with `ConnectionRefused`.

  `celld_generated_proof.rs` `mod tests` (not ignored, `cfg(unix)` like the module):
  - `official_celld_must_be_explicit_and_absolute`: `None` and `"fixture-celld"` give
    `Err("CELLD_BIN must explicitly select an absolute official celld executable; no passing skip")`;
    `"/fixture/celld"` gives `Ok`.
  - `unexecutable_celld_fails_before_any_proof_step`: a mode-0o644 temp file gives `release_output(..).is_err()`.
  - `official_celld_release_checks_reject_other_and_modified_builds`: `("celld 0.6.3\n", "celld — …")` is `Ok`;
    `"celld 0.6.2\n"` gives `selected celld reports "celld 0.6.2", not the pinned "celld 0.6.3"`; a help text
    containing `--store-api-config` gives `selected celld is a modified build; this proof requires the official release`.
  - `changed_celld_executable_invalidates_the_proof`: digest of `b"a"` is 64 hex; `unchanged` is `Ok`, then after
    rewriting to `b"b"` it is `Err("celld executable changed during proof")`.
  - `fixture_environment_excludes_credentials_proxies_and_trust_inputs`: from `PATH`, `HOME`, `CARGO_HOME`,
    `RUSTUP_TOOLCHAIN`, `TMPDIR`, `CELLD_BIN`, `RUST_TEST_THREADS`, `AWS_ACCESS_KEY_ID`, `CELLD_APP_TOKEN`, `ALL_PROXY`,
    `SSL_CERT_FILE`, `EDGEZERO_CELLD_RECORDS_ENDPOINT`, exactly the first five are kept.

  `stock_records_interop.rs`, a new non-ignored test:
  - `records_endpoint_cannot_replace_an_explicit_official_celld`: `(Some(e), Some(celld))` is
    `Err("EDGEZERO_CELLD_RECORDS_ENDPOINT cannot replace an explicit CELLD_BIN; unset one of them")`;
    `(Some(e), None)` is `Ok(Some(e))`; `(None, Some(_))` and `(None, None)` are `Ok(None)`.

  `H/src/tooling/workflows.rs`:
  - `official_celld_tls_step_runs_both_proofs_through_the_nonzero_guard`: the host-tests step
    "Generated native celld KV on the official release (TLS)" has `timeout-minutes == 20`,
    `env.EDGEZERO_CELLD_STORE_SERVICE == "${{ github.workspace }}/services/celld-store"`, comes after
    "Verify the pinned official celld release", contains the four `run` lines below verbatim, and has no word `node`
    and no `records-v2`.
  - `celld_unit_contracts_run_in_the_workspace_host`: the step
    "Native celld independent provider and startup contracts (loopback only)" has a line equal to the interop guard line below.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked -p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum --test celld_generated_proof`
  Expected: compile errors (`file not found for module celld_tls_proxy`, unresolved `check_release`).
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml tooling::workflows`
  Expected: both new assertions fail; the TLS step still runs `node scripts/run_native_celld_integration.mjs`.

- [ ] **Step 3: Implement**
  - `official_celld()` calls `selected_celld(env::var_os("CELLD_BIN"))`, requires `is_file()`, then `release_output` and
    `check_release`, and returns `(binary, sha256_file(&binary))`. Both Linux proofs begin with
    `let _serial = OFFICIAL_CELLD.lock().unwrap_or_else(PoisonError::into_inner); let (binary, digest) = official_celld();`,
    build `let fixture = fixture_environment(env::vars_os());`, pass `Some(&fixture)` to `generate`/`generate_records`/`build`,
    and end with `assert_eq!(unchanged(&binary, &digest), Ok(()));`. `generated_celld_default_off_kv_restart` passes `None`,
    so its `edgezero new` and `edgezero build` keep the inherited environment.
  - `StoreService::start(root, service, binary)` takes the binary from `official_celld()`. The terminator becomes
    `TlsProxy::start(chain, key, celld_address)` from `pem_identity(&cert, &key)`; the app still trusts `cert` through
    `SSL_CERT_FILE`. `prepare` calls `certificate(root, "celld-proof")`. `sha2` is imported unconditionally.
  - Module doc and both ignore reasons read: "requires Linux, OpenSSL, an official celld 0.6.3 `CELLD_BIN` and
    `EDGEZERO_CELLD_STORE_SERVICE`; run through `scripts/run_test_nonzero.sh` as `docs/guide/native-celld-stores.md` shows".
    The line 792 comment becomes "Inherit the test's process group so a terminal interrupt reaches celld too."
  - `stock_records_interop.rs`: `service_fixture` starts with
    `records_endpoint(env::var_os("EDGEZERO_CELLD_RECORDS_ENDPOINT"), env::var_os("CELLD_BIN").as_deref()).unwrap_or_else(|error| panic!("{error}"))`.
    `verify_official_binary` also runs `--help` and asserts it lacks `--store-api-config`. `LocalService` gains
    `binary: PathBuf`; the test ends with `if let Some(service) = &service { verify_official_binary(&service.binary); }`.
    The ignore reason keeps naming the endpoint override, now "when CELLD_BIN is unset".
  - TLS step:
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
    20 minutes is the runner's two 600 s deadlines (`run_native_celld_integration.mjs:119,124`).
  - Interop guard line, appended to the workspace celld step:
    `scripts/run_test_nonzero.sh records_endpoint_cannot_replace_an_explicit_official_celld cargo test --offline --locked -p edgezero-store-celld --no-default-features --features records --test stock_records_interop`
  - `native-celld-stores.md:259-265`: drop "Node.js"; the command exports `CELLD_BIN`,
    `EDGEZERO_CELLD_STORE_SERVICE="$PWD/services/celld-store"` and `EDGEZERO_GENERATED_TEST_TARGET_DIR`, then runs the
    same two `run_test_nonzero.sh` lines as the step.

- [ ] **Step 4: Record the lock edges, then run the tests**
  Run: `cargo metadata --offline --format-version 1 > /dev/null` (no `--locked`), then `git diff Cargo.lock`.
  Expected: only `"tokio"` and `"tokio-rustls"` added to the `edgezero-cli` entry; no package added or changed.
  Run: the Step 2 cargo command.
  Expected: `7 passed; 0 failed; 1 ignored` on macOS, `7 passed; 0 failed; 3 ignored` on Linux.
  Run: `cargo test --offline --locked -p edgezero-store-celld --no-default-features --features records --test stock_records_interop`
  Expected: `1 passed; 0 failed; 1 ignored`.
  Run: the six CLAUDE.md gates, the harness gates and `scripts/test_integration.sh check`. Expected: green.

- [ ] **Step 5: Commit the conversion with the Node runner still present**
  `git add -A crates .github docs Cargo.lock`
  `git commit -m "Move the celld TLS terminator and release checks into the Rust proofs"`

- [ ] **Step 6: Record the TLS proof's green run where the original ran**
  Push the branch. The `cli tests` job's step "Generated native celld KV on the official release (TLS)" is where the
  Node runner ran (Linux, attested official celld 0.6.3). It must pass. Record in the PR description the job URL and the
  two `test result: ok. 2 passed` / `ok. 1 passed` lines. If it fails, fix the port before Step 7; the Node files stay.

- [ ] **Step 7: Show the old runner rejects every recorded fixture, then delete it**
  Run: `node --test scripts/run_native_celld_integration.test.mjs` — Expected: `tests 9`, `pass 9`. Cases 2-5 and 7 reject
  the Rust fixtures (missing `CELLD_BIN`, non-executable binary, `celld 0.6.2`, `--store-api-config`, digest a→b).
  Run: `node --input-type=module -e 'import { runIntegration } from "./scripts/run_native_celld_integration.mjs"; await runIntegration({ env: { CELLD_BIN: "fixture-celld" }, log() {} })'; echo "exit=$?"`
  Expected: `CELLD_BIN must explicitly select …` and `exit=1` (the relative-path fixture). Record both in the PR description.
  Then `git rm scripts/run_native_celld_integration.mjs scripts/run_native_celld_integration.test.mjs`, drop the test from
  "Native provider integration runner tests", move both paths from `PENDING` to `RETIRED_SCRIPTS`, and rerun the harness gates.
  `git add -A crates/edgezero-test-harness scripts .github`
  `git commit -m "Delete the Node celld proof runner"`

**Old case → Rust (Node 9, plus the terminator argument case in the fleet test file).** Environment →
`fixture_environment_excludes_…` (celld and the app already start from `env_clear`, lines 269 and 796; the injected
`RUST_TEST_THREADS=1` becomes `OFFICIAL_CELLD`). Missing binary, unavailable executable, other release, modified build,
changed executable → the four release tests, plus the end-of-proof `unchanged` and `verify_official_binary`. "Checks
precede the exact nonzero proof" → the checks run first in each Linux proof, `official_celld_tls_step_runs_…` pins the
command, and `records_endpoint_cannot_replace_…` replaces the scrub of `EDGEZERO_CELLD_RECORDS_ENDPOINT`. Command
failure → the step fails with `run_test_nonzero.sh`'s status. Command timeout → `timeout-minutes: 20`, and
`StoreProcess`/`App` `Drop` (TERM, 15 s, KILL) for the direct children. Terminator arguments → not expressible:
`TlsProxy::start` takes all three and the listen address is fixed.

**Platform.** The official proofs stay `#[cfg(target_os = "linux")]`: the app trusts the fixture CA through
`SSL_CERT_FILE`, which `rustls-platform-verifier` honors only on Linux. Elsewhere they do not exist and
`run_test_nonzero.sh` fails with `required sentinel test not listed`. The proxy tests run on any Unix host without `openssl`.

---

## Task T9: celld fleet proof as an ignored Rust test

**Files:**
- Create: `crates/edgezero-cli/tests/support/owned_resources.rs`
- Create: `crates/edgezero-store-celld/tests/celld_fleet_proof.rs`
- Modify: `.github/workflows/test.yml`: the workspace celld step gains the fleet lines; "Native provider integration
  runner tests" drops `scripts/run_celld_store_fleet_proof.test.mjs`
- Modify: `H/src/tooling/workflows.rs` (`RETIRED_SCRIPTS`; extend `celld_unit_contracts_run_in_the_workspace_host`),
  `H/src/tooling/scripts_inventory.rs` (`PENDING`)
- Modify: `docs/guide/native-celld-stores.md:267-271`; `services/celld-store/README.md:103`
- Delete: `scripts/run_celld_store_fleet_proof.mjs`, `scripts/run_celld_store_fleet_proof.test.mjs`

No manifest change. With `--features records`, `edgezero-store-celld` already has `reqwest` (workspace features include
`blocking`), `base64`, `getrandom`, `sha2` and `serde_json`, and its non-wasm dev-dependencies include `tokio` with
`io-util`, `macros`, `net`, `rt`, `sync`, `time` (`crates/edgezero-store-celld/Cargo.toml:15-27,46-53`). The proof is
synchronous, so it needs no `rt-multi-thread`.

**Interfaces:**
- Consumes: `services/celld-store/src/index.js` (`LIMITS` at lines 29-45, `applyWindowMs: 10_000` at line 38);
  from T1, `workflow`, `steps`, `run_text`, `RETIRED_SCRIPTS`, `PENDING`.
- Produces (`owned_resources.rs`; consumed by T10, T11 and T14b, so these names and semantics are fixed):
  ```rust
  pub enum Owned {
      Container(String),                                   // reaper: docker rm -f <name>
      Network(String),                                     // reaper: docker network rm <name>
  }
  pub struct GroupCommand(Command);                        // the gate wrapper, in a new process group, stdin piped
  impl GroupCommand {
      pub fn new(program: impl AsRef<OsStr>) -> Self;
      pub fn command(&mut self) -> &mut Command;           // args, env, cwd, stdout, stderr; never stdin
  }
  pub struct OwnedResources { work: PathBuf, manifest: PathBuf, docker: PathBuf, reaper: Child }
  impl OwnedResources {
      pub fn new(prefix: &str) -> Self;                    // docker = "docker" on PATH
      pub fn with_docker(prefix: &str, docker: &Path) -> Self;
      pub fn work(&self) -> &Path;                         // created: env::temp_dir()/<prefix>-<pid>-<nanos>; manifest is <work>.owned
      pub fn own(&mut self, resource: Owned);              // appended before returning; panics on a name outside [A-Za-z0-9][A-Za-z0-9_.:/@-]*
      pub fn spawn_group(&mut self, command: GroupCommand) -> io::Result<Child>; // spawn, append `group <pid>`, then open the gate
      pub fn release(&mut self, resource: &Owned) -> Result<(), String>; // remove it now (rm -f / network rm) and drop its line
      pub fn release_group(&mut self, leader: &mut Child) -> io::Result<ExitStatus>; // kill -s KILL -- -<pid> first, then wait, then drop the line
      pub fn run(&mut self, command: GroupCommand, timeout: Duration) -> Result<Output, String>; // spawn_group with piped output; read both pipes to EOF or deadline; release_group
      pub fn docker(&mut self, args: &[&str], timeout: Duration) -> Result<String, String>; // run(docker args): trimmed stdout; `logs` returns stdout then stderr
      pub fn finish(self) -> Result<(), String>;           // close the pipe, wait for the reaper, Err if any removal failed
  }
  impl Drop for OwnedResources { /* close the pipe; wait up to 120 s for the reaper; never panics */ }
  fn reaper(manifest: &Path, work: &Path, docker: &Path, kill: &OsStr) -> Child; // private; `kill` is "kill" except in one test
  ```
  Rules for callers: a group leader is reaped only by `release_group` (never `wait`, `try_wait` or `kill` it directly);
  a container or network is `own`ed before the command that creates it; every `docker` call
  goes through `docker()` or `run()`, so an interrupted CLI is in an owned group. `docker()` returns `Err` naming the
  arguments, the status and stderr; a missing program is a nonzero gate exit (127 under dash, 126 under bash), also an `Err`.

  The reaper (`const REAPER`, `/bin/sh -c REAPER edgezero-owned-reaper <manifest> <work> <docker> <kill>`) blocks on
  `read` until its stdin reaches EOF, then makes ordered passes over the manifest:
  1. `group <id>` → `"$kill" -s KILL -- "-$id"` (dash rejects `kill -KILL --`), only when `<id>` is all digits, has no
     leading zero and is greater than 1;
  2. `container <name>` → `rm -f`; 3. `network <name>` → `network rm` (names failing the `own` rule are skipped);
  4. `rm -rf -- <work> <manifest>`. It exits 1 if an object still exists after its removal (`container inspect` /
     `network inspect` finds it), otherwise 0, so an object a proof already removed itself (T14b's `compose down`) is not a failure.

  **T14b extension.** T14b keeps the names `OwnedResources`, `Owned` and
  `with_docker(prefix, docker)`, and adds `Owned::Image(String)` (manifest line `image <ref>`, a reaper pass between
  containers and networks) and
  `pub fn docker_with(&mut self, args: &[&str], env: &[(&str, &str)], log: Option<&Path>, timeout: Duration) -> Result<String, String>`,
  which `docker` then calls. Both take `&mut self` and go through `run`, because every `docker` call runs in an owned
  group. There is no `Owned::ProcessGroup`: a group is launched by `spawn_group` and released by
  `release_group(&mut Child)`. `release(&Owned)` covers containers, networks and images.

- Produces (private to `celld_fleet_proof.rs`):
  ```rust
  fn service_root() -> PathBuf;                         // CARGO_MANIFEST_DIR/../../services/celld-store
  fn selected_celld(value: Option<OsString>) -> Result<PathBuf, String>;
  fn apply_window_ms(source: &str) -> Result<u64, String>;
  fn service_config() -> serde_json::Value;             // run_celld_store_fleet_proof.mjs:34-50
  struct FaultProxy { /* address, state: Arc<Mutex<FaultState>>, shutdown, thread */ }
  #[derive(Default)] struct FaultState {
      drop_next: Option<String>, dropped_after_reply: HashSet<String>, forwarded: HashMap<String, u32>,
      hold_delivery: HashMap<String, u32>, hold_until: HashMap<String, Instant>,
  }
  impl FaultProxy {
      fn start(target: SocketAddr) -> Self;             // binds 127.0.0.1:0; current-thread runtime on its own thread
      fn address(&self) -> SocketAddr;
      fn state(&self) -> MutexGuard<'_, FaultState>;
      fn holding(&self) -> bool;                        // a selected delivery is being held
      fn release(&self) -> bool;                        // true if a held delivery was released
  }
  impl Drop for FaultProxy { /* closes the listener and every live client and upstream socket, then joins */ }
  ```
  `FaultProxy` ports `faultProxy` (`run_celld_store_fleet_proof.mjs:117-211`) chunk for chunk: latin-1 marker counting,
  the held delivery (`hold_delivery`, until `release()`), delayed delivery (`hold_until`) and the dropped reply
  (`drop_next`: forward, record `dropped_after_reply` on the target's first reply bytes, close the client; 10 s limit).

- [ ] **Step 1: Write the failing tests**

  `owned_resources.rs` `mod tests`. The fake docker is `#!/bin/sh` + `printf '%s\n' "$*" >> <log>`, optionally
  `exit 5`. A group leader is `GroupCommand::new("/bin/sh")` with `-c 'trap "" TERM INT; sleep 60 & echo $! > <file>; wait'`,
  so its descendant ignores TERM and its leader never exits on its own.
  - `dropping_owned_resources_releases_groups_containers_networks_and_work`: own a network and a container; spawn a
    group; `drop(owned)`. Then `leader.wait()` reports signal 9, the descendant is gone within 5 s (`kill -0` fails), the
    fake log equals `["rm -f box", "network rm net"]`, and the work tree and manifest are gone.
  - `killed_owner_releases_everything_it_registered`, run for `KILL` to the owner's PID and for `INT` to the owner's
    process group (a terminal Ctrl-C). The parent re-execs `env::current_exe()` with
    `--exact <module_path!() without its crate segment>::killed_owner_releases_everything_it_registered --nocapture`,
    `EDGEZERO_OWNED_RESOURCES_OWNER=<scratch>` and `process_group(0)`, as `isolated_child` does in
    `crates/edgezero-store-aws/tests/dynamodb_records_local.rs:85-121`. In owner mode the test owns a network and a
    container, runs `docker network create` and `docker run` through `docker()`, spawns a group, writes `<scratch>/ready`
    with the leader PID, work and manifest paths, then sleeps 60 s and panics if still alive. The parent waits ≤ 10 s
    for `ready`, signals, asserts `wait()` reports the signal, then within 10 s: the fake log ends with
    `rm -f box`, `network rm net`; the leader and descendant are gone; the work tree and manifest are gone.
  - `a_group_spawned_but_never_registered_never_runs_its_program`: spawn a `GroupCommand` whose program would create
    `<scratch>/ran`, with a plain `spawn()`, then drop its stdin (the owner died before registering). `wait()` is exit
    code 125 and `ran` does not exist.
  - `releasing_a_group_signals_its_descendants_before_reaping_the_leader`: `release_group(&mut leader)` returns within
    5 s with signal 9 (reaping first would block on the leader's `wait`), the descendant is gone, and the manifest no
    longer has the `group` line.
  - `reaper_skips_invalid_group_ids_and_resource_names`: a hand-written manifest with `group` values `1`, `0`, `-5`,
    `01`, `abc`, empty and `4242`, `container` values `-rf` and `box`; `reaper(.., fake_kill)` with its stdin closed at
    once. The fake kill log is exactly `["-s KILL -- -4242"]` and the fake docker log starts with `rm -f box`.
    `own(Owned::Container("-rf".into()))` panics.
  - `run_reports_missing_programs_and_deadlines_as_errors`: `with_docker(.., "/nonexistent/docker")` gives
    `docker(&["info"], 5 s).is_err()`; `run` of `sleep 60` with a 1 s timeout returns `Err` containing `timed out` within
    3 s, and its group is gone.
  - `failed_cleanup_never_panics_drop_and_fails_finish`: with a fake docker whose removals exit 5 and whose `inspect`
    exits 0 (the object is still there), `drop` returns and `finish` returns `Err` naming the reaper's exit status; with
    removals exiting 5 and `inspect` exiting 1 (already gone), `finish` is `Ok`.

  `celld_fleet_proof.rs` (`#![cfg(all(not(target_arch = "wasm32"), feature = "records", unix))]`, including
  `#[cfg(test)] #[path = "../../edgezero-cli/tests/support/owned_resources.rs"] mod owned_resources;`). A test-local
  `exchange(address, payload) -> String` writes, reads until close or 2 s, and returns lossy UTF-8.
  - `fleet_service_config_carries_the_trusted_network_policy`: `name == "edgezero-store"`, `no_bundle == true`, the v1
    migration, and the parsed policy equals `{"version":1,"stores":[{"alias":"state","namespace":"fleet-proof-state"}],"access":{"mode":"trusted-network","grants":[{"store":"state","operations":["read","write","delete","list"]}]}}`.
  - `fleet_proof_requires_an_absolute_official_celld`: `None` and `"relative/celld"` give
    `Err("CELLD_BIN must select an absolute official celld executable; no passing skip")`.
  - `apply_window_is_read_from_the_service_limits`: `2_500` parses; errors for a missing `const LIMITS = Object.freeze({`,
    a missing key, `5 * 1000` (`is not a decimal literal`) and a duplicate key (`defined more than once`); the real
    `src/index.js` gives a value greater than 0.
  - `closing_the_fault_proxy_releases_live_client_and_upstream_sockets`: after `drop(proxy)`, both the client read and
    the target-side read return `Ok(0)` within 1 s.
  - `fault_proxy_forwards_a_marked_request_once_drops_its_reply_then_passes_traffic`: `exchange == ""`, the target saw
    the request once, `forwarded["marker"] == 1`, `dropped_after_reply` contains `marker`; the next plain request gets `reply:plain`.
  - `fault_proxy_can_hold_delivery_before_the_target_runs_it`: with `hold_until = now + 100 ms`, the reply arrives no earlier.
  - `fault_proxy_waits_for_a_slow_target_answer_before_dropping_it`: the target answers after 500 ms; the client loses
    the connection only after the target answered.
  - `fault_proxy_holds_a_selected_delivery_until_released`: with `hold_delivery["marker"] = 2`, the second marked
    request waits until `holding()`, the target has seen only the first, `release()` is true, the resend gets
    `reply:second-marker`, and a third marked request is not held.

  Ignored proof: `#[test] #[ignore = "requires an official celld 0.6.3 CELLD_BIN, Docker and curl; run as docs/guide/native-celld-stores.md shows"] fn stock_celld_fleet_neutralizes_lost_replies_and_survives_owner_loss()`.

  `H/src/tooling/workflows.rs`: `celld_unit_contracts_run_in_the_workspace_host` also requires the two fleet lines
  below; `RETIRED_SCRIPTS` gains both fleet paths.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked -p edgezero-store-celld --no-default-features --features records --test celld_fleet_proof`
  Expected: `couldn't read …/owned_resources.rs` or unresolved `FaultProxy`.
  Run: the harness `tooling::workflows` tests. Expected: `celld_unit_contracts_run_in_the_workspace_host` fails.

- [ ] **Step 3: Implement**
  - `apply_window_ms`: find the first `const LIMITS = Object.freeze({`; the block ends at the next line equal to `});`;
    exactly one trimmed line starts with `applyWindowMs:`; its value, trimmed and without one trailing `,`, is ASCII digits
    and `_`, parsed as a `u64` above 0. Messages are prefixed `services/celld-store/src/index.js: `. The proof reads the
    window before any celld or Docker command.
  - Port `runFleetProof` (`run_celld_store_fleet_proof.mjs:258-455`) statement by statement into the ignored test, with
    every Node error text kept (`expected official celld 0.6.3, got <v>`, `CELLD_BIN is a modified celld; …`,
    `timeout waiting for <label>`, the lost-reply, record, late-delivery and takeover messages, `tested executable changed`)
    and the same log lines:
    - `OwnedResources::new("edgezero-fleet-proof")`; the container `edgezero-fleet-proof-<pid>` is owned before `docker run`.
    - celld `--version`, `--help`, `diagnose`, `deploy` and each `curl` poll go through `owned.run` (600 s for commands).
    - Both nodes are `spawn_group` groups with `env_clear()`, `PATH`, `HOME=<work>/home`, the fixed bucket credentials,
      `AWS_REGION=us-east-1`, `NO_COLOR=1`, `CELLD_NODE`, `CELLD_WATCH`, and stdio to `<work>/<node>.log`.
    - The takeover kills node B with `owned.release_group(&mut node_b)` (Node: `process.kill(-nodeB.pid, "SIGKILL")`, line 431).
    - Node B advertises `FaultProxy::start(<b internal>)`'s address, removing the `freePort` race for that port.
    - HTTP uses `reqwest::blocking::Client::builder().no_proxy().redirect(Policy::none())`; mutation IDs are 16
      `getrandom` bytes in `URL_SAFE_NO_PAD`; readiness keeps 60 s, takeover 90 s; `CELLD_PROOF_BUCKET_IMAGE` overrides
      `rustfs/rustfs:1.0.1`; the late-delivery hold is `now + apply_window_ms + 1 s`.
    - The proof ends with `owned.finish().unwrap()`.
  - Workspace celld step, appended:
    ```sh
    fleet_sentinels=$'fault_proxy_holds_a_selected_delivery_until_released\napply_window_is_read_from_the_service_limits\nkilled_owner_releases_everything_it_registered'
    scripts/run_test_nonzero.sh "$fleet_sentinels" cargo test --offline --locked -p edgezero-store-celld --no-default-features --features records --test celld_fleet_proof
    ```
  - `native-celld-stores.md:269-271`: `CELLD_BIN=/absolute/path/to/official/celld RUST_TEST_NOCAPTURE=1 scripts/run_test_nonzero.sh --ignored stock_celld_fleet_neutralizes_lost_replies_and_survives_owner_loss cargo test --offline --locked -p edgezero-store-celld --no-default-features --features records --test celld_fleet_proof`.
    The paragraph adds that CI uses the Linux x86_64 release asset and that the proof removes its container, nodes and
    work tree even if the test process is interrupted or killed.
  - `services/celld-store/README.md:103`: "Real-service proofs are ignored Rust tests in
    `crates/edgezero-cli/tests/celld_generated_proof.rs`, `crates/edgezero-store-celld/tests/stock_records_interop.rs` and
    `crates/edgezero-store-celld/tests/celld_fleet_proof.rs`. See the guide for the exact commands."

- [ ] **Step 4: Run tests to verify they pass**
  Run: the Step 2 cargo command. Expected: `15 passed; 0 failed; 1 ignored` (8 fleet, 7 `owned_resources`).
  Run: the six CLAUDE.md gates, the harness gates and `scripts/test_integration.sh check`. Expected: green.

- [ ] **Step 5: Record one live fleet run before deleting**
  Use a Linux x86_64 host with Docker, curl and the official celld 0.6.3, downloaded and checked exactly as the CI step
  "Verify the pinned official celld release" does (SHA-256 `5084a083…` and `gh attestation verify`).
  1. Baseline at the parent commit: `CELLD_BIN=<celld> node scripts/run_celld_store_fleet_proof.mjs`.
     Expected: `Fleet proof passed: …` (shows the host qualifies).
  2. On the working tree: the guide's `run_test_nonzero.sh --ignored stock_celld_fleet_…` command.
     Expected: `Fleet proof passed: …` and `test result: ok. 1 passed`.
  3. Expected afterwards: `docker ps -a --filter name=edgezero-fleet-proof --format '{{.Names}}'` prints nothing, and no
     `edgezero-fleet-proof-*` entry remains in the temp directory.
  Record in the PR description: `uname -srm`, `docker version --format '{{.Server.Version}}'`, the celld SHA-256 and both
  runs' last lines. **If no such host is available, stop here:** keep both fleet scripts, their `test.yml` entry and their
  `PENDING` rows, commit without Step 6's deletion, and state in the PR description that the fleet port is unverified.

- [ ] **Step 6: Show the old runner rejects every recorded fixture, then delete it**
  Run: `TMPDIR=<scratch> node --test scripts/run_celld_store_fleet_proof.test.mjs`. Expected: `tests 12`, `pass 12`
  (missing binary, the four signal/failure cleanup cases, the proxy cases, the terminator argument case).
  Run: `node --input-type=module -e 'import { runFleetProof } from "./scripts/run_celld_store_fleet_proof.mjs"; await runFleetProof({ env: { CELLD_BIN: "relative/celld" }, log() {} })'; echo "exit=$?"`
  Expected: `exit=1`. The `apply_window_ms` fixtures have no old equivalent: Node imported the module, so a missing key
  surfaced only as a later held-delivery failure. Record both in the PR description.
  `git rm scripts/run_celld_store_fleet_proof.mjs scripts/run_celld_store_fleet_proof.test.mjs`; drop the test from the
  `test.yml` step; move both paths from `PENDING` to `RETIRED_SCRIPTS`; rerun the harness gates.

- [ ] **Step 7: Commit**
  `git add -A crates scripts .github docs services`
  `git commit -m "Move the celld fleet proof into an ignored Rust test"`

**Old case → Rust (Node 12)**

| Old case | Rust |
| --- | --- |
| deployed configuration carries an accepted policy | `fleet_service_config_carries_the_trusted_network_policy`; acceptance itself is shown live by `celld deploy` and the first 204 write |
| missing official binary | `fleet_proof_requires_an_absolute_official_celld` |
| cleans after deploy SIGINT; after active SIGTERM; after a second signal during cleanup | `killed_owner_releases_everything_it_registered` (KILL and group INT); the reaper ignores INT/TERM/HUP and runs in its own group, so a second signal cannot interrupt it. The in-process proxy port closes with the process. |
| cleans after failure (deploy exit 7, `docker rm` exit 5) | `dropping_owned_resources_…`, `failed_cleanup_never_panics_drop_and_fails_finish`, and `run`'s release of each command group |
| five fault-proxy cases | the five `fault_proxy_…`/`closing_the_fault_proxy_…` tests of the same names |
| TLS terminator argument parsing | mapped in T8 |

**Platform.** Any Unix host can compile and run the unit tests. The live proof needs the official celld, which is
the Linux x86_64 asset CI downloads, Docker, curl and network access for the image pull; a missing prerequisite panics. The
`killed_owner_…` test relies on init reaping orphaned leaders: inside a container, start it with `--init`.

---

## Task T10: AWS emulator administration and container lifecycle in Rust

**Files:**
- Create: `crates/edgezero-cli/tests/support/local_aws.rs`
- Modify: `crates/edgezero-cli/tests/support/owned_resources.rs` (`published_endpoint` and its test)
- Modify: `crates/edgezero-cli/tests/native_aws_emulator_proof.rs`:
  - module doc (lines 1-4); `Services::required` (lines 49-81) becomes `Services::start`; `Services::admin` (lines 83-96) runs in process;
  - the `Process` comment naming the Node runner (lines 145-146);
  - `record_table_admin` and its comment naming `native_aws_test_admin.mjs` (lines 1087-1090);
  - both `#[ignore]` reasons (lines 1119, 1190).
- Modify: `crates/edgezero-store-aws/tests/dynamodb_records_local.rs`: doc (lines 1-3); file `cfg` adds `unix`; `endpoint`
  (line 68) and `isolated_child` (lines 81-121) start DynamoDB Local in the parent; ignore reasons (lines 272, 453).
- Modify: `crates/edgezero-cli/Cargo.toml` `[dev-dependencies]`: add `base64 = { workspace = true }` (`=0.23.1`, root `Cargo.toml:53`); `Cargo.lock` (edge only)
- Modify: `.github/workflows/test.yml`:
  - `native-aws-emulator`: delete "Retrieve Node version" and "Set up Node for the emulator runner" (lines 589-596);
    replace the run of "Generated native AWS independent service contracts" (lines 601-604);
  - `native-aws-emulator-scope` "Check emulator-related paths": delete the lines `scripts/run_native_aws_integration.mjs \`
    and `scripts/native_aws_test_admin.mjs \` (lines 542-543).
- Modify: `H/src/tooling/workflows.rs` (new assertion; update T1's
  `advisory_aws_emulator_runs_on_pushes_and_on_prs_that_change_its_inputs`, the port of `ci_tooling.test.mjs:498-519`)
- Modify: `docs/guide/native-aws-stores.md:254-273` and `:294-295`
- Delete: none. The geo runner imports both AWS scripts (`run_geo_kv_integration.mjs:20-21`); T11 deletes them.

**Interfaces:**
- Consumes: `OwnedResources`, `Owned`, `GroupCommand` (T9); from T1, `workflow`, `steps`, `run_text`, `has_word` and the
  ported scope assertion `advisory_aws_emulator_runs_on_pushes_and_on_prs_that_change_its_inputs`.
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
  pub fn amz_date(now: SystemTime) -> String;                             // %Y%m%dT%H%M%SZ, UTC
  pub fn run_dynamodb_local(owned: &mut OwnedResources, network: &str, name: &str) -> Result<String, String>;
  pub struct EmulatorCall { pub method: String, pub host: String, pub target: String, pub authorization: String, pub payload: Value }
  pub struct FakeEmulator { /* endpoint, calls */ }
  impl FakeEmulator {
      pub fn start(reply: impl Fn(&EmulatorCall) -> (u16, String) + Send + Sync + 'static) -> Self; // std listener thread
      pub fn endpoint(&self) -> &str;
      pub fn calls(&self) -> Vec<EmulatorCall>;
  }
  ```
  `call` sends one `POST /` on a fresh `TcpStream`, with no proxy, no redirect following and no retry. Headers, matching
  what Node's `http.request` sends at `native_aws_test_admin.mjs:23-31`:
  `Host: 127.0.0.1:<port>`; `Content-Type: application/x-amz-json-1.0` (DynamoDB) or `…-1.1` (Secrets Manager);
  `X-Amz-Target: DynamoDB_20120810.<op>` or `secretsmanager.<op>`; `X-Amz-Date`;
  `Authorization: AWS4-HMAC-SHA256 Credential=DUMMYLOCAL/<yyyymmdd>/us-east-1/<dynamodb|secretsmanager>/aws4_request, SignedHeaders=host;x-amz-date, Signature=<64 zeros>`;
  `Content-Length`; `Connection: close`. Limits: 3 s for the exchange (`Fixture request timeout`), 1 MiB body
  (`Oversized fixture response`), non-200 is `<service>.<op> failed: HTTP <status> <body>`, non-JSON is `Err`, chunked
  bodies are decoded.
  `run_dynamodb_local` owns the container, then runs
  `docker run -d --pull=never --name <name> --network <network> --network-alias dynamodb --publish 127.0.0.1::8000 <DYNAMODB_LOCAL_IMAGE> -jar DynamoDBLocal.jar -inMemory -sharedDb -disableTelemetry`
  and returns `owned.published_endpoint(name, 8000)`. Callers pull first (AWS proof, records suite) or require a cached
  image with `docker image inspect` (geo).
- Produces (`owned_resources.rs`):
  ```rust
  pub fn published_endpoint(address: &str) -> Result<String, String>; // one line "127.0.0.1:<1..65535>" -> "http://127.0.0.1:<port>"
  impl OwnedResources { pub fn published_endpoint(&mut self, container: &str, port: u16) -> Result<String, String>; } // docker port <c> <port>/tcp
  ```
  The `Err` text is `Expected one exclusively loopback-published port, got: <address>` (`run_native_aws_integration.mjs:23-29`).
- Produces (private to `native_aws_emulator_proof.rs`):
  ```rust
  fn start_services(owned: OwnedResources) -> Result<Services, String>; // on Err: container logs appended; resources dropped inside
  fn container_logs(owned: &mut OwnedResources, containers: &[String]) -> String; // "--- <name> logs ---\n<stdout+stderr>" each
  impl Services { fn start() -> Self; fn work(&self) -> &Path; fn admin(&self, action: &str, input: &Value) -> Value; fn finish(self); }
  fn fixture_action(action: &str, payload: &Value, dynamo: &FixtureClient, secrets: &FixtureClient) -> Result<Value, String>;
  fn admin_result(result: Result<Value, String>) -> Value; // Err -> panic!("native AWS fixture administration failed")
  fn agent_ready(endpoint: &str, token: &str) -> Result<bool, String>;
  static AWS_SERVICES: Mutex<()>;
  ```

- [ ] **Step 1: Write the failing tests**
  `owned_resources.rs`:
  - `published_ports_must_be_one_literal_ipv4_loopback_address`: `"127.0.0.1:8000\n"` → `http://127.0.0.1:8000`; each of
    `0.0.0.0:8000`, `localhost:8000`, `[::1]:8000`, `127.0.0.1:0`, `127.0.0.1:65536`, `127.0.0.1:8000\n0.0.0.0:8000`,
    `127.0.0.1:8000/path` and the empty string is an `Err` containing `exclusively loopback`.

  `local_aws.rs`:
  - `fixture_client_requires_a_literal_loopback_endpoint`: `""`, `https://127.0.0.1:8000`, `http://localhost:8000`,
    `http://127.0.0.1:0`, `http://127.0.0.1:65536`, `http://127.0.0.1:8000/`, `http://127.0.0.1:8000@aws.example` and
    `https://dynamodb.us-east-1.amazonaws.com` fail for both services with `literal`.
  - `fixture_client_fails_on_status_redirect_and_malformed_json_without_retry`: for `(500, "{}")`, `(302, "{}")`,
    `(200, "not JSON")`, `call` is `Err` and the fake saw exactly one call.
  - `amz_date_is_utc_seconds`: `UNIX_EPOCH + 1_767_225_600 s` → `20260101T000000Z`.
  - `pinned_images_are_digest_references`: each image has `@sha256:` and 64 lowercase hex.

  `native_aws_emulator_proof.rs` `mod tests` (each `fixture_action` test points both clients at one `FakeEmulator`;
  each ports the Node case of the same title at `native_aws_test_admin.test.mjs:45-127` with its payloads and results):
  - `readiness_checks_both_emulator_apis_with_dummy_credentials`: targets `DynamoDB_20120810.ListTables` and
    `secretsmanager.ListSecrets`; each call is `POST` with payload `{}`, `host` equal to the fake's `127.0.0.1:<port>`, and
    `Credential=DUMMYLOCAL/<8 digits>/us-east-1/`.
  - `seed_preserves_schemas_expiry_rows_secret_bytes_and_version_ids`, `rotation_moves_pinned_before_adoption_and_checks_selectors`,
    `rotation_fails_when_independent_reads_do_not_confirm_adoption`, `item_readback_decodes_binary_values_and_preserves_ttl_and_absence`,
    `unknown_fixture_actions_fail_before_any_request_and_delete_secret_is_exact` (`unknown fixture action: unknown`, no request).
  - `fixture_administration_failures_do_not_echo_endpoint_or_response`: `admin_result(Err(..))` panics with exactly
    `native AWS fixture administration failed`.
  - `failed_image_pull_still_releases_containers_network_and_work`: fake docker (`pull` exits 1, `logs` prints
    `synthetic-service-log`); `start_services` is `Err` containing the log text; the fake log has the pinned pull, three
    `rm -f edgezero-aws-` lines and one `network rm edgezero-aws-` line; the work tree is gone.
  - `service_logs_are_collected_before_cleanup`: `container_logs` has `--- edgezero-aws-x-dynamo logs ---` and the text.

  `H/src/tooling/workflows.rs`:
  - `native_aws_emulator_job_runs_both_local_suites_without_node`: in `native-aws-emulator`, no step `uses` `actions/setup-node@`,
    no `run_text` has the word `node`, the step "Generated native AWS independent service contracts" has
    `timeout-minutes == 40`, `env.EDGEZERO_GENERATED_TEST_TARGET_DIR == "${{ github.workspace }}/target"` and the four
    `run` lines below, and the job name stays `Native AWS emulator contracts (advisory)`.
  - The ported scope assertion drops the two `.mjs` entries from its expected list and asserts the paths step names
    neither. Its other entries stay: the replacements are under `crates/ ':(exclude)crates/edgezero-test-harness/'`.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked -p edgezero-cli --test native_aws_emulator_proof`
  Expected: compile errors (unreadable `local_aws.rs`, unresolved `fixture_action`).
  Run: the harness `tooling::workflows` tests. Expected: both workflow assertions fail.

- [ ] **Step 3: Implement**
  - `fixture_action` ports `native_aws_test_admin.mjs:61-164` with the same names, payloads and stage moves; the rotate
    check fails with `rotation <selector> read <actual>, expected <expected>`.
  - `start_services` ports `run_native_aws_integration.mjs:63-140`: `docker info` (20 s); names
    `edgezero-aws-<work basename>-{dynamo,moto,agent}` and `…-network`, all owned before any pull; three pulls (180 s);
    `<work>/configs/probe:test:ready`; `network create`; `run_dynamodb_local`; Moto and the Agent with the exact
    `--publish`, `--mount` and `--env` arguments of lines 112-123; `published_endpoint` for each port; readiness every
    200 ms for 60 s (`fixture_action("ready")` and `agent_ready`, through the existing `http()` helper that sends `Host`: 200 and `agent-ready\n` from
    `/applications/probe/environments/test/configurations/ready` with the bearer token, 4 KiB, 3 s), else
    `Local AWS services did not become ready within 60 seconds: <last error>`.
  - `Services` owns the `OwnedResources`; the `node` field and every `EDGEZERO_AWS_TEST_*` read go; `directory` is
    `<work>/configs`; `token` is `local-agent-token`; `admin` is `admin_result(fixture_action(..))`. Its `Drop` prints
    `container_logs` when `thread::panicking()`, before the resources drop. Both ignored tests begin with
    `let _serial = AWS_SERVICES.lock().unwrap_or_else(PoisonError::into_inner); let services = Services::start();`, create
    project dirs with `TempDir::new_in(services.work())` (as `TMPDIR=<work>` did), and end with `services.finish()`
    (`OwnedResources::finish`, so a failed removal fails a green run as the runner's `finally` did).
  - `record_table_admin` becomes `FixtureClient::new(&services.dynamodb, Service::DynamoDb)?.call(operation, input)`.
    Ignore reasons: `requires Docker; starts digest-pinned DynamoDB Local, Moto and the AppConfig Agent`. The `Process`
    comment says children share the test's process group, so a terminal interrupt reaches them.
  - `dynamodb_records_local.rs` includes `owned_resources` and `local_aws` by `#[path = "../../edgezero-cli/tests/support/<file>.rs"]`.
    `isolated_child` checks the child branch first (unchanged; it reads the endpoint from the environment). The parent
    takes `static DYNAMODB_LOCAL: Mutex<()>`, runs `docker info`, `docker pull DYNAMODB_LOCAL_IMAGE`, `network create`,
    `run_dynamodb_local`, waits ≤ 60 s for `ListTables`, spawns the child exactly as today, then calls `finish()`.
    Doc and ignore reasons: `requires Docker; starts digest-pinned DynamoDB Local`.
  - `native-aws-emulator` run step:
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
    40 minutes is the runner's two 20-minute suite limits (`run_native_aws_integration.mjs:178`).
  - `native-aws-stores.md:254-273`: "Run it locally with Docker and the repository Rust toolchain", the four lines above;
    the ignored Rust tests start the digest-pinned services and remove their containers, network and work tree even if
    the test process is interrupted or killed, while the generated apps they start stop on a terminal Ctrl-C but not when
    only the test binary is signalled; fixture administration is an in-process Rust client against the published loopback endpoints, so no
    Node.js or Python is needed; "runner unit tests" becomes "fixture unit tests". Lines 294-295 become: "Test image pins
    are recorded in `crates/edgezero-cli/tests/support/local_aws.rs`; they are not production deployment approval."

- [ ] **Step 4: Record the lock edge, then run the tests**
  Run: `cargo metadata --offline --format-version 1 > /dev/null`, then `git diff Cargo.lock`.
  Expected: only `"base64"` added to the `edgezero-cli` entry (the root lock has one base64, 0.23.1, so the edge is bare).
  Run: `cargo test --offline --locked -p edgezero-cli --test native_aws_emulator_proof`
  Expected: `21 passed; 0 failed; 2 ignored` (9 proof, 4 `local_aws`, 8 `owned_resources`).
  Run: `cargo test --offline --locked -p edgezero-store-aws --no-default-features --features dynamodb-records --test dynamodb_records_local`
  Expected: `12 passed; 0 failed; 2 ignored`. The fleet test binary now reports `16 passed; 0 failed; 1 ignored`.
  Run: the six CLAUDE.md gates, the harness gates and `scripts/test_integration.sh check`. Expected: green.

- [ ] **Step 5: Record the old scripts' rejections**
  Run: `TMPDIR=<scratch> node --test scripts/native_aws_test_admin.test.mjs scripts/run_native_aws_integration.test.mjs`
  Expected: `tests 18`, `pass 18`. Each Rust failing fixture is a Node case: non-literal endpoints, 500/302/non-JSON
  responses, unconfirmed rotation, unknown action, non-loopback published ports, pull failure. Record for the PR.

- [ ] **Step 6: Commit, then record the emulator job's green run**
  `git add -A crates .github docs Cargo.lock`
  `git commit -m "Move AWS emulator administration and lifecycle into the Rust proofs"`
  Push. The commit changes `crates/` and `test.yml`, so `native-aws-emulator-scope` reports `changed=true` and
  `Native AWS emulator contracts (advisory)` runs both suites. It must pass on the branch (rerun after a registry or
  cache failure). Record the run URL and both `test result: ok. 2 passed` lines in the PR description. T11 does not
  delete the AWS scripts without this record.

**Old case → Rust (admin 9 + runner 9).** The seven admin behavior cases map to the `local_aws` and `fixture_action`
tests of the same titles. The admin CLI cases map to `unknown_fixture_actions_fail_…` (no CLI or JSON argument remains,
so malformed input cannot be expressed) and `fixture_administration_failures_do_not_echo_…`. Runner cases: published
ports → `published_ports_must_be_…`; missing Docker → `run_reports_missing_programs_and_deadlines_as_errors` (T9) and
`docker info` first; failed pull → `failed_image_pull_…`; failure and logs → the panic, `service_logs_are_collected_…`
and `Services::drop`; zero tests, both suites mandatory, success runs both → `run_test_nonzero.sh` in CI (T1 ports its
tests) and `native_aws_emulator_job_runs_both_local_suites_without_node`; interrupting a suite →
`killed_owner_releases_everything_it_registered` (T9) for containers, network and the work tree holding the generated
projects; interrupt during teardown → a signal-killed test fails `cargo test`, and `finish()` fails a run whose removal failed.

**Platform.** Docker and network access for the pulls; Linux is not required. On macOS Docker Desktop must share the
temp directory used for the Agent bind mount (`/var/folders` is shared by default). The CI job stays advisory and outside
`cargo-test`.

---

## Task T11: Geo KV proof as an ignored Rust test, and the last provider script deletions

**Files:**
- Create: `examples/geo-kv-prototype/tests/geo_kv_integration.rs`
- Modify: `examples/geo-kv-prototype/Cargo.toml` `[dev-dependencies]`: `tokio` gains `"io-util", "net", "sync"`; add
  `base64 = "0.23"`, `httparse = "1"`, `tokio-rustls = { version = "0.26", default-features = false, features = ["tls12", "aws_lc_rs"] }`
  (geo lock: base64 0.23.1, httparse 1.10.1, tokio-rustls 0.26.6, each locked once)
- Modify: `examples/geo-kv-prototype/Cargo.lock` (edges in the `geo-kv-prototype` entry only)
- Modify: `.github/workflows/test.yml`: delete `node --test scripts/run_geo_kv_integration.test.mjs` (line 355); the step
  at lines 469-471 becomes `name: EdgeZero store service tests`, `run: node --test services/celld-store/test/*.test.mjs`
- Modify: `H/src/tooling/workflows.rs` (`RETIRED_SCRIPTS` +7), `H/src/tooling/scripts_inventory.rs` (`PENDING` −7)
- Modify: `docs/guide/native-geo.md:113-131`
- Delete: `scripts/run_geo_kv_integration.mjs`, `scripts/run_geo_kv_integration.test.mjs`, `scripts/celld_store_tls_terminator.mjs`,
  `scripts/native_aws_test_admin.mjs`, `scripts/native_aws_test_admin.test.mjs`, `scripts/run_native_aws_integration.mjs`,
  `scripts/run_native_aws_integration.test.mjs`

**Interfaces:**
- Consumes: `TlsProxy`, `certificate`, `pem_identity`, `client_config` (T8); `OwnedResources`, `Owned`, `GroupCommand` (T9);
  `FixtureClient`, `Service`, `run_dynamodb_local`, `DYNAMODB_LOCAL_IMAGE` (T10); `RETIRED_SCRIPTS`, `PENDING` (T1). The
  support files are included with `#[cfg(test)] #[path = "../../../crates/edgezero-cli/tests/support/<file>.rs"]` as
  `owned_resources`, `local_aws` and `celld_tls_proxy`. The file is `#![cfg(unix)]`.
- Produces (private):
  ```rust
  #[derive(Clone, Copy)] enum Scheme { Http, Https }
  fn local_endpoint(endpoint: &str, scheme: Scheme) -> Result<String, String>;
  fn child_environment(path: Option<OsString>, work: &Path) -> BTreeMap<String, OsString>; // run_geo_kv_integration.mjs:40-51
  fn selected_binary(name: &str, value: Option<OsString>) -> Result<PathBuf, String>;
  fn service_config(publisher: &str, serving: &str) -> Value;
  fn synthetic_csv(country: &str, subdivision: &str) -> [(&'static str, String); 3];
  #[derive(Clone, Copy, Debug, PartialEq)] enum Role { Publisher, Serving }
  #[derive(Clone, Debug, PartialEq)] struct Call { role: Role, operation: String, write: bool, status: Option<u16>, response_bytes: usize }
  struct RequestHead { method: String, path: String, headers: Vec<(String, String)> }
  struct AuditProxy { /* std listener thread */ }
  impl AuditProxy {
      fn start(target: &str, classify: impl Fn(&RequestHead) -> (Role, String, bool) + Send + Sync + 'static) -> Self;
      fn endpoint(&self) -> &str;
      fn address(&self) -> SocketAddr;                        // for TlsProxy::start
      fn calls(&self) -> Vec<Call>;
      fn arm(&self) -> mpsc::Receiver<u16>;                   // next write: forward, read the reply, report its status, never answer
      fn disarm(&self);
      fn hold(&self, remaining: usize) -> mpsc::Receiver<()>; // the next `remaining` serving reads stay pending
      fn release_holds(&self);
  }
  fn request(url: &str, method: &str, headers: &[(&str, &str)], body: &[u8], tls: Option<&Arc<ClientConfig>>) -> io::Result<(u16, Vec<u8>)>;
  fn peak_rss(pid: u32) -> Result<u64, String>;             // VmHWM; Err("licensed-size proof requires Linux VmHWM")
  #[test] #[ignore = "requires CELLD_BIN, GEO_KV_TOOL_BIN, GEO_KV_HOST_BIN, OpenSSL and Docker with the pinned DynamoDB Local image cached; Linux"]
  fn geo_kv_local_backends_publish_verify_and_serve();
  ```
  `child_environment` returns exactly the runner's 12 keys (`PATH` or `/usr/bin:/bin`, `HOME=<work>/home`, `TMPDIR`,
  `NO_COLOR`, dummy AWS credentials and region, `AWS_EC2_METADATA_DISABLED`, absent AWS config and credentials files,
  `AWS_IGNORE_CONFIGURED_ENDPOINT_URLS=false`, `RUST_LOG=off`); every child but `docker` uses `env_clear().envs(..)` with it.
  `request` validates `local_endpoint`, sends `Host: <host>:<port>` and `Connection: close` with a 3 s deadline, over TCP
  or a rustls `StreamOwned`.

- [ ] **Step 1: Write the failing tests** (Node 8 → 7 here, plus 1 in T10). Each ports the Node case of the same title
  in `run_geo_kv_integration.test.mjs` with its fixtures:
  - `local_proof_rejects_external_ambiguous_and_credential_bearing_endpoints` (ten rejected endpoints, including
    `http://127.1:8000`, `http://2130706433:8000` and `http://user:secret@127.0.0.1:8000`; two accepted);
  - `child_environment_cannot_inherit_production_credentials_endpoints_proxy_or_artifact_overrides` (`len() == 12`; no
    `AWS_PROFILE`, `AWS_ENDPOINT_URL_DYNAMODB`, `HTTP_PROXY`, `SSL_CERT_FILE`, `FIXTURE_GEO_ARTIFACT`,
    `EDGEZERO__STORE_BINDINGS_FILE`, `EDGEZERO__ADAPTER__GEO__PROVIDER`);
  - `missing_binaries_fail_prerequisites_never_a_passing_skip` (`celld requires an explicitly selected absolute executable`);
  - `celld_policy_separates_publisher_and_read_only_serving_tokens_without_plaintext`;
  - `synthetic_generations_preserve_boundaries_unsupported_country_only_and_missing_geoname`;
  - `audit_forwards_each_call_once_and_records_operation_without_reader_ips_or_credentials`, which also asserts the target
    saw `Host: 127.0.0.1:<proxy port>` and `calls()` is exactly one `GetItem` publisher call with status 200 and 13 bytes;
  - `uncertain_write_fault_observes_backend_completion_withholds_acknowledgement_and_never_retries`.

- [ ] **Step 2: Record the lock edges, then run the tests to verify they fail**
  Run: `cargo metadata --offline --manifest-path examples/geo-kv-prototype/Cargo.toml --format-version 1 > /dev/null`, then
  `git diff examples/geo-kv-prototype/Cargo.lock`.
  Expected: only `"base64"`, `"httparse"` and `"tokio-rustls"` added to the `geo-kv-prototype` entry (`"tokio"` is already there).
  Run: `cargo test --offline --locked --manifest-path examples/geo-kv-prototype/Cargo.toml --test geo_kv_integration`
  Expected: compile errors from unresolved `local_endpoint` / `AuditProxy`.

- [ ] **Step 3: Implement**
  Port `runIntegration` (`run_geo_kv_integration.mjs:256-669`) statement by statement into the ignored test. Every
  assertion keeps its message, and the 13 `checks` names (lines 635-638) stay in the printed JSON report.
  - `OwnedResources::new("edgezero-geo-kv")` owns the network `edgezero-geo-kv-<pid>-<hex>-network` and the container
    before creating them. `celld dev`, each managed host and the uploader are `spawn_group` groups stopped with
    `release_group` (the uploader's kill under `arm()` included). Tool runs, `celld --version`/`--help` and the
    invalid-root host, which must exit 1 by itself, go through `owned.run`. The test ends with `owned.finish()`.
    Readiness waits never `try_wait` an owned leader (that would reap it before `release_group` signals its group), so
    the runner's early "<label> process exited" failure becomes the 60 s readiness timeout, whose message carries the
    process log tail.
  - `docker image inspect DYNAMODB_LOCAL_IMAGE` first (cached image only), then `run_dynamodb_local` and 60 s of
    `ListTables` readiness through `FixtureClient`.
  - celld leg: `certificate(work, "geo-kv-proof")`, `pem_identity`, `client_config(chain[0].clone())`,
    `TlsProxy::start(chain, key, audit.address())`; admin requests use `request(.., Some(&tls))`; the tool and host trust
    `cert` through `SSL_CERT_FILE`. Tokens are 32 bytes of `/dev/urandom` in hex; mutation IDs 16 bytes in
    `URL_SAFE_NO_PAD`; the 4-way concurrency uses `thread::scope`; the report is printed with `println!`.
  - `native-geo.md:113-131`: the image pin is in `crates/edgezero-cli/tests/support/local_aws.rs`; the proof is "the
    ignored test", runs on Linux and removes what it created even if the test process is interrupted or killed; the last command becomes
    `CELLD_BIN=… GEO_KV_TOOL_BIN=… GEO_KV_HOST_BIN=… RUST_TEST_NOCAPTURE=1 scripts/run_test_nonzero.sh --ignored geo_kv_local_backends_publish_verify_and_serve cargo test --locked --manifest-path examples/geo-kv-prototype/Cargo.toml --test geo_kv_integration`.

- [ ] **Step 4: Run tests to verify they pass**
  Run: the Step 2 cargo test command. Expected: `21 passed; 0 failed; 1 ignored` (7 geo, 8 `owned_resources`, 4 `local_aws`, 2 `celld_tls_proxy`).
  Run: the geo commands of "Portable KV Geo and managed listener (loopback only)" (fmt, Clippy `-D warnings`, both
  `cargo test` lines), the root fmt and Clippy gates, the harness gates and `scripts/test_integration.sh check`.
  Expected: green; the shared files pass under both lint sets.

- [ ] **Step 5: Record one live geo run and check the earlier records**
  On T9's Linux x86_64 host, with OpenSSL, the cached `DYNAMODB_LOCAL_IMAGE` and the two binaries built as `native-geo.md` shows:
  1. Baseline at the parent commit: `CELLD_BIN=… GEO_KV_TOOL_BIN=… GEO_KV_HOST_BIN=… node scripts/run_geo_kv_integration.mjs`.
     Expected: a report with `"status": "passed"`.
  2. On the working tree: the guide command. Expected: `"status": "passed"` with all 13 checks for both backends, and
     `test result: ok. 1 passed`.
  3. Expected afterwards: `docker ps -a --filter name=edgezero-geo-kv` and `docker network ls --filter name=edgezero-geo-kv`
     list nothing.
  Record the host facts and both reports' `status`, `scope` and `sha256` in the PR description, and confirm it already
  holds T9's fleet run and T10's green `native-aws-emulator` run. **If the geo run or T10's record is missing, stop
  here:** keep the seven files, their callers and `PENDING` rows, commit without Step 6's deletions, and say so in the
  PR description.

- [ ] **Step 6: Show the old scripts reject every recorded fixture, then delete them**
  Run: `TMPDIR=<scratch> node --test scripts/run_geo_kv_integration.test.mjs scripts/native_aws_test_admin.test.mjs scripts/run_native_aws_integration.test.mjs`
  Expected: `tests 26`, `pass 26`. Record for the PR. `git rm` the seven files; remove both `test.yml` callers and rename
  the step; move the paths from `PENDING` to `RETIRED_SCRIPTS`; rerun the harness gates.
  Expected afterwards: `git grep -n -E 'scripts/[A-Za-z_]+\.mjs' -- .github docs/guide crates examples services CLAUDE.md`
  names only `qualify_response_egress.mjs`, files T14a/T14b own, and `H/src/tooling/**`.

- [ ] **Step 7: Commit**
  `git add -A examples/geo-kv-prototype crates/edgezero-test-harness scripts .github docs`
  `git commit -m "Move the geo KV proof into an ignored Rust test"`

**Old case → Rust (Node 8):** the seven tests above, one per case; "exported admin rejects an external endpoint" is
`fixture_client_requires_a_literal_loopback_endpoint` (T10); the `DYNAMO_IMAGE` digest form is `pinned_images_are_digest_references` (T10).

**Platform.** The celld leg trusts the proxy certificate through `SSL_CERT_FILE`, which `reqwest` reads through
`rustls-platform-verifier` only on Linux, and the licensed comparison reads `/proc`: the guide says Linux and Step 5 runs
there. A missing Docker daemon or uncached image makes the test panic. CI runs only the non-ignored tests.

---

## Verified Facts: T8–T11 (at `0e595df3`)

- The eleven provider scripts are unchanged since `e0bf8402`. Node cases: 9 / 12 / 9 / 9 / 8 = 47. Callers outside
  `scripts/`: `test.yml` lines 355, 471, 495, 542-543, 604; `celld_generated_proof.rs` (doc, ignore reasons, 815-837);
  `native_aws_emulator_proof.rs` (doc, 83-96, 145-146, 1087-1089, ignore reasons); the three guides;
  `services/celld-store/README.md:103`; `ci_tooling.test.mjs:511-512` (scope assertion). CLAUDE.md, the harness README
  and SUITES name none.
- `celld_generated_proof.rs`: doc 1-7; `App::start` `env_clear` 269; `generate` 335; `generate_records` 446; `build` 559;
  `local_state_snapshot` 585; `generated_celld_default_off_kv_restart` 601-658; `StoreService` 682; `openssl req`
  arguments 728-745; "Inherit the runner's process group…" 792; celld `env_clear` 796; Node terminator 815-837; Linux
  ignore reasons 858, 923. Three tests, all ignored.
- `stock_records_interop.rs`: `LocalService` 51-65; `verify_official_binary` 67-86 (no `--help` check);
  `service_fixture` (88) returns `(endpoint, None)` before reading `CELLD_BIN` when `EDGEZERO_CELLD_RECORDS_ENDPOINT` is
  set (89-96); no guide names that variable.
- `native_aws_emulator_proof.rs:241` sends `Host: 127.0.0.1`; `dynamodb_records_local.rs`: `endpoint` 68,
  `isolated_child` 81-121, ignore reasons 272, 453.
- `test.yml`: workspace celld step 394-403; TLS step 491-495 after the release download 473-489; `native-aws-emulator-scope`
  524-552; `native-aws-emulator` 554-604 (Node setup 589-596).
- Root `Cargo.toml`: `base64 = "=0.23.1"` (53), `tokio` (130), `tokio-rustls = "=0.26.6"` (131). Root and geo locks each
  hold one base64 (0.23.1), tokio (1.54.1) and tokio-rustls (0.26.6), plus `ring`, `aws-lc-rs` and `rustls-platform-verifier`.
- `edgezero-store-celld` non-wasm dev-dependencies already include `tokio` (`io-util, macros, net, rt, sync, time`) and
  `tokio-rustls`; nothing it builds enables `rt-multi-thread`. `edgezero-store-aws` has `base64` and `serde_json` but no
  `tempfile`; geo has no `[lints]`.
- `clippy.toml` disallows `Command::spawn` and `Command::status`; every provider test carries
  `#![expect(clippy::disallowed_methods)]`. The `Drop` `missing_trait_methods` expectations were removed on main.
- `services/celld-store/src/index.js`: `LIMITS` 29-45, `applyWindowMs: 10_000` at 38. The official celld asset is
  `celld-x86_64-unknown-linux-gnu.gz` (`test.yml:478-489`).
- The gate and reaper snippets were run in scratch under macOS `/bin/sh` (bash) and `/bin/dash`: the gate exits 125 on
  EOF without running the program and execs it after `open` (a missing program exits 126 under bash, 127 under dash);
  a reader with `trap "" HUP INT TERM` ignores TERM and wakes with `read` status 1 when its pipe's writer is SIGKILLed;
  dash rejects `kill -KILL -- -<pgid>` ("Illegal number: -") and accepts `kill -s KILL -- -<pgid>`.
- Node's `http.request` sends `Host: <hostname>:<port>`; HTTP/1.1 servers answer 400 without `Host` (RFC 9112 §3.2).
  Not run against the pinned images while planning (no Docker); the clients send it regardless.
