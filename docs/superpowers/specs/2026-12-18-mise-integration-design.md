# mise-en-place Integration Design

## Status

Approved 2026-12-18 (revision 5). The per-app `edgezero.toml` opt-out was dropped.
Revision 6 (2026-12-18) removes every breaking change; see Compatibility.
Revision 7 (2026-12-18) adds the platform crate check.
Revision 8 (2026-12-18) adds the mise plugin, inherited tool versions,
manifest-generated tasks, per-adapter profiles, upgrade and local-link tasks,
safer deploys, the CI pin check and CI on mise. It is checked against
trusted-server, a hand-built app.
Revision 9 (2026-12-18) splits the plugin in three, reads the EdgeZero
version from `Cargo.toml`, and adds version-comparison rules.

## Problem

Working on EdgeZero means installing a different toolset for each adapter:

- Fastly: Fastly CLI and Viceroy (the stock release, plus the repaired build).
- Cloudflare: Wrangler, worker-build and wasm-bindgen-cli.
- Spin: Spin CLI and Wasmtime.
- Axum: celld, for the live KV store tests.

Every contributor also needs Rust with three wasm targets, and Node for the
docs and the scripts.

The versions for these tools are pinned in five different places. CI installs
each tool with its own hand-written step, and contributors repeat those steps
by hand. The repository's commands are scattered too: CI gates, `scripts/*.sh`
suites, smoke tests, and the demo's per-adapter build, serve and deploy. They
take different arguments, and nothing lists them.

## Goals

- `mise install` in a fresh checkout installs every tool for every adapter, at
  the version CI uses.
- Every supported repository command is a `mise run <task>`. Adapter-specific
  tasks take the adapter as an argument and run for all four adapters.
- No version is pinned twice. Each tool keeps its one existing pin source, and
  mise reads from it.
- Apps built with EdgeZero follow the same pins. `edgezero new` reads them
  from `.tool-versions` instead of hardcoded copies. New apps get a
  `mise.toml`. Existing apps are told when they drift, and can opt in to an
  update.
- Everything works for **hand-built apps** like trusted-server, not only for
  apps from `edgezero new`. That means apps with their own CLI, their own
  tools, a `rust-toolchain.toml`, and an EdgeZero dependency pinned to an
  older tag.
- CI runs the same mise tasks contributors run locally.
- Contributors who don't use mise lose nothing. Tasks wrap existing commands
  and scripts, and don't replace them.

## Non-goals

- The deploy actions keep resolving a downstream app's toolchain from its
  `.tool-versions` and `rust-toolchain*` files. Their contract with apps that
  don't use mise doesn't change.
- No container runtime management. The AWS emulator contracts still need
  Docker, which mise doesn't install.
- No changes to the deploy actions' toolchain resolution contract.
- No automatic changes to an existing app's files. Updating an app is always
  an explicit command.

## Tool inventory

| Adapter    | Tool               | Pin source today                                         | mise source                     |
| ---------- | ------------------ | -------------------------------------------------------- | ------------------------------- |
| all        | Rust 1.100.1       | `.tool-versions`                                         | `core:rust`                     |
| all        | wasm targets, rustfmt, clippy | CLAUDE.md / CI steps                          | rust settings                   |
| docs/scripts | Node 26.15.0     | `.tool-versions`                                         | `core:node`                     |
| Fastly     | Fastly CLI 17.3.0  | `.tool-versions` (checked against `versions.json`)       | `github:fastly/cli`             |
| Fastly     | Viceroy 0.23.0     | `.tool-versions`                                         | `github:fastly/Viceroy`         |
| Fastly     | repaired Viceroy   | `patches/viceroy/` + revision/hash file (see below)      | plugin tool `viceroy`           |
| Cloudflare | Wrangler ^4.172.1  | `crates/edgezero-adapter-cloudflare/package.json`        | `npm ci` there, on `PATH`       |
| Cloudflare | worker-build       | request-fidelity fixture `Cargo.toml` metadata           | `cargo:worker-build`, templated |
| Cloudflare | wasm-bindgen-cli   | `Cargo.lock` (`wasm-bindgen` version)                    | `cargo:wasm-bindgen-cli`, templated |
| Spin       | Spin 4.3.1         | `.tool-versions` (fixture `spin-cli` pin must match)     | `github:spinframework/spin`     |
| Spin       | Wasmtime 51.0.1    | `.tool-versions`                                         | `aqua:bytecodealliance/wasmtime` |
| Axum       | celld v0.6.3       | hardcoded in `test.yml`                                  | `github:denoland/celld`         |

Without aliases, mise maps `spin` to Spinnaker's unrelated `spin` and cannot
find `fastly` or `viceroy`. A dry run confirmed that the aliases below fix
this.

## Design

### Pins

- Tools already in `.tool-versions` stay there. `mise.toml` maps their names
  with `[tool_alias]` and doesn't repeat their versions.
- **celld** is the only tool pinned inline in a workflow. Its pin moves to
  `.tool-versions` as `celld 0.6.3`, and the `test.yml` step reads it with the
  same `awk` pattern the other steps use. This is the only CI change apart from
  the guard job.
- **worker-build** and **wasm-bindgen-cli** go in `[tools]`, with versions
  from `exec()` templates that read the existing pins (the fixture metadata and
  `Cargo.lock`). These are the same `awk` expressions `test.yml` uses. A
  `Cargo.lock` bump then updates the installed CLI with no edit.
- **Wrangler** stays an npm dependency. A `postinstall` hook runs `npm ci` in
  the Cloudflare adapter crate, and `[env] _.path` adds its
  `node_modules/.bin` to `PATH`.

### Committed `mise.toml`

```toml
[tool_alias]
spin = "github:spinframework/spin"
fastly = "github:fastly/cli"
viceroy = "github:fastly/Viceroy"
celld = "github:denoland/celld"

[tools]
"cargo:worker-build" = "{{exec(command='scripts/mise/pin.sh worker-build')}}"
"cargo:wasm-bindgen-cli" = "{{exec(command='scripts/mise/pin.sh wasm-bindgen')}}"

[settings]
rust.targets = ["wasm32-unknown-unknown", "wasm32-wasip1", "wasm32-wasip2"]
rust.components = ["rustfmt", "clippy"]

[env]
_.path = ["crates/edgezero-adapter-cloudflare/node_modules/.bin"]
RUSTUP_TOOLCHAIN = "{{exec(command='scripts/mise/pin.sh rust')}}"

[hooks]
postinstall = "npm ci --prefix crates/edgezero-adapter-cloudflare"
```

`scripts/mise/pin.sh <name>` is a small script with one case per pin source.
The workflows use the same `awk` expressions. Moving them into the script, and
having `test.yml` call it, is a follow-up. It is not part of this change.

Exact settings keys and template syntax are checked against the pinned mise
version during implementation. Where a setting isn't available, a `setup` task
does the same thing with `rustup`.

### Tasks

Tasks live in `mise.toml`, or in `mise-tasks/` when they are longer than one
line. Tasks that take an adapter use mise's `usage` spec to accept one of
`axum|fastly|cloudflare|spin`, and they reject anything else.

**CI gates** (same commands as CLAUDE.md):

| Task              | Runs                                                       |
| ----------------- | ---------------------------------------------------------- |
| `fmt`             | `cargo fmt --all -- --check`                               |
| `clippy`          | workspace clippy with `-D warnings`                        |
| `test`            | `cargo test --workspace --all-targets`                     |
| `test-doc`        | `cargo test -p edgezero-core --doc`                        |
| `check-features`  | `cargo check` with `fastly cloudflare spin`                |
| `check-spin-wasm` | spin adapter check for `wasm32-wasip2`                     |
| `harness`         | isolated test-harness workspace tests                      |
| `ci`              | all of the above in order                                  |
| `full`            | `scripts/run_tests.sh`, with `VICEROY_BIN` set to the repaired build |

**Per crate and adapter:**

| Task                              | Runs                                                       |
| --------------------------------- | ---------------------------------------------------------- |
| `test-crate <crate>`              | `cargo test -p <crate>`                                    |
| `adapter:test <adapter>`          | that adapter's contract and wasm tests, the same split as `adapter-wasm-tests` |
| `adapter:features`                | `scripts/check_adapter_feature_matrix.sh`                  |
| `integration <adapter> [suite]`   | `scripts/test_integration.sh --adapter <adapter> --suite <suite>` |
| `smoke <kind> [adapter]`          | `scripts/smoke_test_{config,kv,secrets,config_key_override}.sh` |

**Demo app** (`examples/app-demo`, through the EdgeZero CLI):

| Task                     | Runs                                                       |
| ------------------------ | ---------------------------------------------------------- |
| `demo`                   | `cargo run -p edgezero-cli --features demo-example -- demo` |
| `demo:build <adapter>`   | `edgezero build --adapter <adapter>` in the demo directory |
| `demo:serve <adapter>`   | `edgezero serve --adapter <adapter>` (`fastly compute serve` / `wrangler dev` / `spin up` / Axum) |
| `demo:deploy <adapter>`  | `edgezero deploy --adapter <adapter>`. Needs the platform's credentials. Never run in CI or by `ci` |
| `demo:provision <adapter>` | `edgezero provision --local --adapter <adapter>`         |

**Tooling and other:**

| Task              | Runs                                                      |
| ----------------- | --------------------------------------------------------- |
| `native:aws`      | `node scripts/run_native_aws_integration.mjs` (needs Docker) |
| `native:celld`    | `node scripts/run_native_celld_integration.mjs`           |
| `coverage`        | `scripts/run_coverage.sh`                                 |
| `docs`            | `npm ci && npm run dev` in `docs/`                        |
| `docs:lint`       | docs ESLint and Prettier, the same commands as CI         |
| `doctor`          | checks each installed tool against its pin, the wasm targets, and `VICEROY_BIN`. Prints what's missing |

`mise tasks` lists all of them with descriptions. That list is the place to
look for what's supported.

### Repaired Viceroy

The `edgezero-viceroy` mise plugin builds the repaired Viceroy (see
"EdgeZero mise plugins").

- **Pins:** `VICEROY_REVISION`, `VICEROY_LOCK_SHA256` and
  `VICEROY_PATCH_SHA256` move from `test.yml`'s `env` into
  `patches/viceroy/pins.env`. That file is the only copy, read by the plugin
  and by `scripts/ci_viceroy.sh`.
- **Build:** `scripts/ci_viceroy.sh` loses its dependence on
  `GITHUB_WORKSPACE` and `RUNNER_TEMP`. It takes a source root and a work
  directory as arguments, and the plugin's `PostInstall` calls it. Local and
  CI builds then run the same script. `ci_tooling.test.mjs` is updated and
  must pass.
- **Using it:** `VICEROY_BIN` comes from the tool's `EnvKeys`. `full` and the
  Fastly tasks need nothing else.

### Personal overrides

`.gitignore` gains `mise.local.toml`, which mise loads automatically. A
contributor can override any task there, for example to route builds through a
remote builder.

### CI on mise

CI uses mise, so CI and local runs install the same tools and run the same
tasks.

- **Setup:**
  - Every job installs mise with `jdx/mise-action`, pinned to a full commit
    SHA per `.github/zizmor.yml`, with a pinned mise version.
  - It sets `MISE_ENV=ci`, and `install_args` names only the tools that job
    needs. For example, the Spin wasm job installs `rust spin wasmtime`.
  - `GITHUB_TOKEN` is passed so `github:` backends aren't rate-limited.
- **`mise.ci.toml`** (committed, loaded through `MISE_ENV=ci`):
  - It turns off interactive prompts and auto-trust.
  - It requires `mise.lock`, so `mise install --locked` fails on any tool
    whose download or checksum isn't in the lockfile.
  - It points mise's cache at a directory that `actions/cache` saves. The
    cache key hashes `.tool-versions`, `mise.toml`, `mise.ci.toml` and
    `mise.lock`.
- **Steps replaced.** Each hand-written install step becomes `mise install`:
  - Rust setup (`actions-rust-lang/setup-rust-toolchain`) and Node setup.
  - The Wasmtime and Spin `curl` installs.
  - worker-build and wasm-bindgen-cli `cargo install`.
  - The celld download.
  - The stock and repaired Viceroy builds (`scripts/ci_viceroy.sh`), which
    move into the `edgezero-viceroy` plugin.
  Each gate step becomes `mise run <task>` with the same command it runs
  today.
- **Kept as they are:**
  - `fastly-installer-check.yml`, which tests the deploy action's own
    installer.
  - The deploy actions and their tests, which serve apps that may not use
    mise.
  - Docker for the AWS emulator job.
- **Verifying the swap is safe:** for one PR, each migrated job prints its
  tool versions (`mise ls --current`) next to the versions the old steps
  installed, and the gate results are compared. The old steps are deleted
  only after a green run.
- **Caching:** cargo's `target/` and registry caches stay as they are. Only
  the tool-install steps change.
- **The guard job goes away.** Every job runs `mise install --locked`, so a
  mapping that stops resolving fails everywhere at once.
- **Existing CI checks keep working:** `ci_tooling.test.mjs` and
  `check_ci_gate_docs.sh` are updated to read `mise run` steps, and the CI
  pin check (idea 8 below) covers the rest.

### Documentation

- A new guide page, `docs/guide/mise.md`, covers install, the task list
  grouped as above, the repaired Viceroy, `mise.local.toml`, and the minimum
  mise version.
- `README.md` gets a two-line pointer. `CLAUDE.md` and `AGENTS.md` get one
  line under Build & Test Commands. `scripts/check_ci_gate_docs.sh` runs to
  confirm the gate list stays consistent.

## mise features used

mise has four feature areas. This is how each maps to EdgeZero, both in this
repository and in generated apps.

| Feature   | Repository                                   | Generated apps                              |
| --------- | -------------------------------------------- | ------------------------------------------- |
| Tools     | yes (see Tool inventory)                     | yes, aliases only (see Downstream apps)     |
| Env       | yes, dev variables only                      | yes, dev variables and credential slots     |
| Tasks     | yes, with config tracking                    | yes, with config tracking                   |
| Bootstrap | yes, the system packages mise can't install as tools | no                                 |

### Env

- **Repository `[env]`:**
  - `RUSTUP_TOOLCHAIN` from `.tool-versions`.
  - `VICEROY_BIN` set to the repaired Viceroy's cache path, when it exists.
  - `PATH` additions for Wrangler.
  - `EDGEZERO_*` defaults that tests and scripts read today from ad-hoc
    exports, for example the generated-test target directory.
- **Credentials:**
  - `mise.local.toml` (git-ignored) is the documented place for
    `FASTLY_API_TOKEN`, `CLOUDFLARE_API_TOKEN` and similar values.
  - The committed `mise.toml` lists those names under `redactions`, so mise
    masks them in task output.
  - The committed file never holds a value.
  - Encrypted secrets (mise's sops/age support) are documented as an option,
    not required.
- **Provision-written env files are not loaded by mise.** These are
  `.edgezero/.env` (Axum), `.dev.vars` (Cloudflare) and Spin runtime config.
  `edgezero serve` already passes them to the child process with
  "existing env wins" semantics, and its `env_file.rs` avoids leaking them into
  the parent process. Loading them into the shell would make every value count
  as "existing", which silently overrides later provision writes. It would also
  expose secrets to every command run in that directory. The mise guide page
  explains why.
- **Manifest variables follow `edgezero.toml`.** mise can't read
  `[[environment.variables]]` itself, so the CLI turns it into a dotenv file
  that mise loads:
  - **New command:** `edgezero env --adapter <id> --format dotenv`.
    - It prints only entries with a literal `value`.
    - It leaves out entries that only reference an outside variable
      (`env = "..."`) and every `[[environment.secrets]]` entry. No secret
      reaches a file mise loads.
    - Entries scoped with `adapters = [...]` are printed only when the
      requested adapter is in the list. Without `--adapter`, only unscoped
      entries are printed.
    - It shares the manifest loader with `config validate`, and an invalid
      manifest makes it fail without writing anything.
    - `--output <path>` writes atomically, the same way `env_file.rs` does,
      and only when the content changed, so mise doesn't see a change when
      there isn't one.
    - Values that can't round-trip through dotenv are rejected with the same
      rules the Axum provision writer uses.
  - **Loading:** the `edgezero-env` plugin's env hook (see "EdgeZero mise
    plugins") runs `edgezero env --format json` and returns the variables
    through `MiseEnv`, with:
    - `watch_files`: `edgezero.toml`, the typed `<name>.toml`, and any
      `watch` globs passed as plugin options. mise runs the hook again when
      one of them changes, so values in the shell are never stale.
    - `redact = true` for any name on the plugin's `redact` list.
    It is configured as
    `_.edgezero-env = { tools = true, adapter = "fastly", watch = [...] }`.
    `tools = true` makes it run after the bundled `edgezero` binary is on
    `PATH`.
  - `--format dotenv` stays for people who don't use mise. No file is written
    for mise, and there's no `_.file` or `[[watch_files]]` hook.
  - **Adapter choice:** the `adapter` plugin option, or `EDGEZERO_ADAPTER`
    set in `mise.local.toml`. When neither is set, the manifest's default
    adapter is used if there is one, otherwise unscoped entries only.
  - **Precedence:** values set by the hook count as "existing" for
    `edgezero serve`'s existing-env-wins rule. They always come from the
    current manifest, so this matches what `serve` would read itself. Values
    a user sets explicitly in the shell or in `mise.local.toml` still win
    over both the hook and `.edgezero/.env`. This is unchanged behavior.
  - **Failure:** if the manifest is invalid, the hook logs the error and
    returns no variables instead of failing the shell prompt.
    `config:check` still fails loudly.
- **Generated apps** get the same `[env]` and `redactions` shape, limited to
  the selected adapters' credential names. `[[environment.variables]]` in
  `edgezero.toml` stays the source of truth for app runtime variables; mise
  doesn't duplicate them.

### Tasks and config tracking

The tracked config files are:

- `edgezero.toml`
- the typed `<name>.toml`
- each selected adapter's manifest (`fastly.toml`, `wrangler.toml`,
  `spin.toml`, `axum.toml`)
- `.tool-versions`
- `Cargo.toml` and `Cargo.lock`
- any files an app adds

Tracking uses mise's task `sources`/`outputs`. Everything is declared once, in
one task:

```toml
[tasks."config:check"]
description = "Validate tracked config; reruns only when a tracked file changes"
sources = [
  "edgezero.toml", "*.toml", "crates/*/fastly.toml", "crates/*/wrangler.toml",
  "crates/*/spin.toml", "crates/*/axum.toml", ".tool-versions",
  # App-owned files: add globs here.
]
outputs = [".edgezero/config.stamp"]
run = [
  "edgezero config validate",
  "edgezero tools check",
  "touch .edgezero/config.stamp",
]
```

- `build`, `serve`, `deploy`, `provision` and `config:push` `depends` on
  `config:check`, so a changed config is validated before anything uses it.
  When nothing changed, mise skips the check.
- **Apps add files** by appending globs to the `sources` of `config:check`,
  either in their committed `mise.toml` or for one person in
  `mise.local.toml`. They can also append extra `run` steps for their own
  validators. That is the only extension point, so tracking can't drift
  between tasks.
- **Watching:** `mise watch serve -- <adapter>` restarts serve when a source of
  `serve` changes. `serve` declares Rust sources plus the
  `.edgezero/config.stamp` output, so a config change also triggers a restart.
- **This repository** uses the same task, run against
  `examples/app-demo` (`dir = "examples/app-demo"`), and adds
  `.github/actions/deploy-fastly/versions.json` to its sources.
- `.edgezero/config.stamp` sits in the already git-ignored `.edgezero/`
  directory.

### Bootstrap

`mise bootstrap` sets up a whole machine. EdgeZero uses it only in this
repository, and only for what the tool backends can't provide:

- Docker or Podman, for the native AWS emulator contracts.
- The C toolchain and `pkg-config` that the cargo-built tools need.
- `jq` and `yq`, which `scripts/` calls (`install-yq.sh` stays as the CI
  path).

Generated apps don't get bootstrap config. Machine setup is the operator's
choice, and `mise install` already covers every tool an app needs. Bootstrap
config syntax is newer than the rest of mise, so it gets checked against the
pinned mise version during implementation. If it doesn't fit, these become a
`doctor` check that prints install hints.

## Downstream apps

EdgeZero is a library. Apps are created with `edgezero new` and depend on the
crates through git, since the crates are not published (`publish = false`).
Today, a generated app's `.tool-versions` is built from hardcoded copies:

- `rust 1.100.1` in `crates/edgezero-cli/src/generator.rs` (`build_tool_versions`).
- `AdapterBlueprint::tool_pins` in each adapter's `cli.rs`. Fastly has
  `["fastly 17.3.0", "viceroy 0.23.0"]`, Spin has `["spin 4.3.1"]`, and
  Cloudflare has `["nodejs 26.15.0"]`.

The only thing that keeps these in sync is a drift test,
`build_tool_versions_pins_track_repo_tool_versions`. A bump currently means
editing about five files.

### 1. One pin source for generated apps

- A new module in `edgezero-adapter`, `tool_versions`, embeds the repository's
  `.tool-versions` with `include_str!`. It parses the file once into a
  name-to-version map. This works because git dependencies check out the
  whole repository. If the crates are ever published, a `build.rs` copies the
  file into `OUT_DIR` and the module reads it from there. The module is new
  public API, so adding it breaks nothing.
- `AdapterBlueprint::tool_pins` keeps its name, type and meaning. Its entries
  gain one accepted form:
  - `"name version"` (today's form) is used as written. Third-party adapters
    are unaffected.
  - `"name"` (new form) means the version comes from the embedded
    `.tool-versions`.
- The four in-repo adapters switch to the name-only form: Fastly
  `["fastly", "viceroy"]`, Spin `["spin"]`, Cloudflare `["nodejs"]`, Axum
  `[]`. celld is a repository test tool only and is never pinned in generated
  apps.
- `build_tool_versions` gets `rust` from the map, and resolves each
  name-only entry the same way. A name with no pin is a test failure, not a
  runtime default.
- The drift test is replaced by a test that every tool an adapter names exists
  in `.tool-versions`.
- After this change, bumping a tool for every new app means editing
  `.tool-versions` only.

### 2. Generated `mise.toml`

A new template, `root/mise.toml.hbs`, renders for every generated app:

- `[tool_alias]` entries for the selected adapters' tools only (for example
  `spin = "github:spinframework/spin"`). The alias table lives in
  `edgezero-adapter::tool_versions`, so the repository's own `mise.toml` and the
  generated ones use one list. A test compares the two.
- No `[tools]` table. The generated `.tool-versions` stays the pin source, so
  the deploy actions' contract is unchanged.
- Tasks for each selected adapter. Existing commands run through the app's
  own CLI binary, as they do today: `build <adapter>`, `serve <adapter>`,
  `deploy <adapter>`, `provision <adapter>`, `config:push <adapter>`, plus
  `test`, `clippy`, `fmt` and `ci`.
- `config:check` and `tools:check` run `env` and `tools` through the
  **bundled** `edgezero` binary (see Compatibility). The app's CLI doesn't need
  those commands.
- The generated README gains a "Tooling" section. The existing `install_notes`
  comments in `.tool-versions` stay.

### 3. Drift check and opt-in sync for existing apps

Two new commands in the bundled `edgezero` binary. They are dispatched
without changing `Command` (see Compatibility):

- `edgezero tools check`
  - Reads the app's `.tool-versions` and compares each tool its configured
    adapters need against the map compiled into the running CLI.
  - Reports one line per tool: `ok`, `older`, `newer`, `missing` or
    `unpinned`. With `--format json` it prints the same as JSON, following
    the existing `--format` convention.
  - Exit codes: 0 when everything matches, 1 on drift with `--strict`,
    otherwise 0 with warnings.
- `edgezero tools sync`
  - Rewrites only the pinned lines for tools the app's adapters need. It keeps
    comments, ordering and any extra tools the app pins itself.
  - `--dry-run` prints a diff using the existing `diff.rs`.
  - If the app has no `mise.toml`, it offers `--with-mise` to add the
    generated one. It never overwrites an existing `mise.toml`; it prints the
    entries the app is missing instead.
  - Writes atomically, the same way `env_file.rs` does.
- The check runs only where someone asks for it: the `config:check` mise task
  and a direct `edgezero tools check`. `run_build`, `run_serve` and
  `run_deploy` don't change, so existing apps' CLI output is the same after
  they update EdgeZero. There is no environment variable to skip the check;
  not running the task is enough.
- "Newer than expected" is a warning, not an error. Apps may move ahead of
  EdgeZero.

### 4. Platform crate check

mise doesn't resolve Rust libraries; Cargo does. This check reads Cargo's
output, and it runs through mise like the rest: `config:check` and
`tools:check` call it. Nobody has to run it by hand.

**The problem.** Some adapters pin their platform SDKs exactly in the
workspace `Cargo.toml`, for example `fastly = "=0.13.3"`,
`spin-sdk = "=8.0.0"`, `worker = "=0.9.0"` and `hyper = "=1.13.1"`. An app
that also depends on one of these directly, at another version, gets one of
two results:
- With a compatible version, Cargo's resolution fails with a confusing
  error.
- With an incompatible version, Cargo builds two copies. Types from one
  copy don't match the other, and the platform's imports or link sections can
  clash at build or deploy time.

**What EdgeZero was tested with.**
- `edgezero-adapter::tool_versions` also embeds the workspace `Cargo.lock`
  with `include_str!`, in the same way and with the same publish fallback as
  `.tool-versions`.
- A table in the same module maps each adapter id to the crates it
  watches:
  - fastly: `fastly`, `fastly-shared`, `fastly-sys`
  - cloudflare: `worker`, `wasm-bindgen`
  - spin: `spin-sdk`
  - axum: `axum`, `hyper`, `tokio`
  The table lives in the module, not on `AdapterBlueprint`, so no struct
  changes. Third-party adapters can't add entries yet. Their absence just
  means nothing is checked for them.
- A unit test fails if a crate in the table is missing from the workspace
  lock, so the table can't drift from the dependencies.

**The check.** `edgezero tools check` (and `tools check --crates` on its
own) reads the app's `Cargo.lock` and, for each crate the app's adapters
watch, reports one of:
- `ok`: one copy, the same version as EdgeZero's lock.
- `differs`: one copy at another version. A warning, because Cargo accepted
  it and the app may need it, for example for a patch release.
- `duplicate`: more than one copy in the lock. This is an error with
  `--strict`, and the report names which dependency pulls in each copy.
- `absent`: the app doesn't use that adapter. This isn't reported.

The output uses the same line and `--format json` shapes as the tool check.

**No automatic fix.** `tools sync` doesn't touch `Cargo.toml` or
`Cargo.lock`. For a duplicate, the report prints the exact `cargo update -p`
command, or the version requirement to change. Changing dependencies stays
the app owner's choice.

**Missing lock.** If the app has no `Cargo.lock`, the check says so and
skips the crate part, without failing. `config:check` runs after
`cargo metadata` has produced one.

## Downstream apps in practice

### What trusted-server shows

trusted-server is a real EdgeZero app, and it wasn't generated by
`edgezero new`. It is the reference for this section:

- **Dependency:** EdgeZero through a git tag (`tag = "v1.0.0"`) on all eight
  crates.
- **Stale tool versions:** its `.tool-versions` has Fastly CLI 16.0.0,
  Viceroy 0.22.0, Spin 4.1.0 and Rust 1.98.1, against 17.3.0, 0.23.0, 4.3.1
  and 1.100.1 on EdgeZero main. Nothing reports the difference.
- **Rust pinned twice:** in `rust-toolchain.toml` and `.tool-versions`. The
  deploy actions prefer `rust-toolchain.toml`.
- **Its own tools:** `awscli`, `terraform`, and `wrangler` as a mise tool.
- **A hand-written `mise.toml`** with about 25 per-adapter tasks, a comment
  that `spin` resolves to Spinnaker, and cargo aliases (`check-fastly`, …)
  that repeat what `edgezero.toml` already describes.
- **Its own CLI (`ts`)** matches exhaustively on
  `edgezero_cli::args::Command`. This confirms the Compatibility rules.
- **Its own CI pin check**, `scripts/check-ci-node-pin.mjs`.
- **Config files:** a typed config (`trusted-server.toml`), a
  `.fastly.toml.edgezero-lock` file, and local config state in `.edgezero/`.

**Rule:** no feature may assume an app was generated. Every feature takes its
inputs from `edgezero.toml`, `Cargo.toml`/`Cargo.lock`, and plugin options.
Template layout is never assumed. A hand-built app turns features on by
adding the plugin and a few lines of `mise.toml`.

### 1. Inherited tool versions

Apps stop copying EdgeZero's tool versions and inherit them instead.

- **Which EdgeZero:** the `edgezero` tool plugin reads it from `Cargo.toml`
  (see "Version from `Cargo.toml`"). mise works out that version before it
  installs anything.
- **Finding the versions:** the inherited versions are the `.tool-versions`
  in that EdgeZero source. The source is located with `cargo metadata`, from
  the `edgezero-cli` package's manifest path, two directories up. This works
  the same for a git tag, a rev, a branch, a fork and a local path. The first
  run may fetch the git dependency, the same fetch `cargo build` would do.
- **Using them:**
  - In the app's `mise.toml`, an inherited tool is a template:
    `fastly = "{{exec(command='edgezero-pin fastly')}}"`.
  - `edgezero-pin` is a POSIX `sh` script shipped in the `edgezero` plugin
    (`bin/edgezero-pin`). It needs only `cargo`, `sed` and `awk`, not the
    `edgezero` binary, so there is no ordering problem. It prints the version,
    or fails with a message that names the tool and the source it read.
  - `tools sync --with-mise` writes these lines.
- **Spike first:** implementation starts by confirming how `exec()` finds the
  script before tools are installed: the plugin directory under
  `MISE_DATA_DIR`, or `mise where`.
  - If templates can't reach it, the fallback is a two-step install. The
    `edgezero` tool installs first; its `PostInstall` writes the inherited
    versions to `.edgezero/inherited.tool-versions`; and the app's
    `mise.toml` reads them through `exec(command='cat ...')`. A second
    `mise install` then completes.
  - The behavior is the same either way: an inherited tool means "the version
    my EdgeZero tested".
- **Overrides:**
  - A literal version in the app's `mise.toml` or `.tool-versions` wins.
  - `tools check` reports it as `pinned (EdgeZero tests X)`, a deliberate
    exception, and doesn't warn about it.
  - App-only tools (`awscli`, `terraform`) are written as normal and never
    checked.
- **Rust:**
  - `rust = "edgezero"` inherits the version as well.
  - If the app also has a `rust-toolchain.toml`, `tools check` reports when
    the two disagree (`toolchain-conflict`), because the deploy actions
    prefer that file.
  - `tools sync` can rewrite the `channel` in `rust-toolchain.toml` with
    `--rust-toolchain`, and only then.
- **Deploy actions:** they still read `.tool-versions`. For an app that
  inherits, `tools sync --materialize` writes the resolved versions into
  `.tool-versions` for the deploy actions to read, and
  `tools check --strict` fails when that file is stale. CI runs the check, so
  the file can't fall behind.
- **Result:** moving trusted-server from `v1.0.0` to `v1.1.0` moves its tool
  versions without any edit to its tool files.

### 2. EdgeZero mise plugins

A mise tool plugin provides exactly one tool, and a backend plugin (several
tools under one prefix) gets no `mise.lock` checksums. So EdgeZero ships
three plugins, each in `mise-plugin/<name>/`:

| Plugin             | Kind | Job                                                                                   |
| ------------------ | ---- | ------------------------------------------------------------------------------------- |
| `edgezero`         | tool | Version from `Cargo.toml`. Installs the bundled CLI from the matching source. Ships `bin/edgezero-pin`. |
| `edgezero-viceroy` | tool | The repaired Viceroy, from the same EdgeZero source.                                  |
| `edgezero-env`     | env  | Manifest variables, watched files and masking.                                       |

#### `edgezero` (tool)

- **Version from `Cargo.toml`.** `metadata.lua` declares
  `legacyFilenames = { "Cargo.toml" }`. The generated `mise.toml` turns this
  on with `idiomatic_version_file_enable_tools = ["edgezero"]`, because mise
  only reads idiomatic version files for tools it's told to.
  `ParseLegacyFile` then does the following:
  1. It runs `cargo metadata --no-deps --format-version 1 --offline` in the
     file's directory. The Lua modules have no TOML parser, and `--no-deps`
     reads only local manifests, with no fetch.
  2. It finds the dependency named `edgezero-cli` in any workspace member,
     with `workspace.dependencies` inheritance already resolved by cargo.
  3. It returns its source, as follows:

     | Source                                   | Version returned                          |
     | ---------------------------------------- | ----------------------------------------- |
     | `git+<url>?tag=v1.0.0`                   | `1.0.0`; the leading `v` is stripped, nothing else changes |
     | `git+<url>?rev=<sha>`                    | `ref:<sha>`                               |
     | `git+<url>?branch=<b>`                   | `ref:<b>`; `doctor` warns that a branch moves |
     | `path = "..."`                           | `path:<absolute dir>`                     |
     | a non-default `<url>` (a fork)           | the same forms, plus `EDGEZERO_SOURCE_URL` set from `EnvKeys` |
     | no `edgezero-cli` dependency             | error naming the `[workspace.dependencies]` line to add |

     The tag is passed through as an exact string, so `v0.0.12-rc-records.202611.2`
     becomes `0.0.12-rc-records.202611.2`. Nothing is compared or sorted in
     Lua (see "Version comparison").
- **`Available`** returns only the version `ParseLegacyFile` found, so there's
  nothing to sort. Choosing a newer EdgeZero is the upgrade task's job.
- **Install:** `PreInstall` returns no URL. `PostInstall` runs
  `cargo install --locked --root <install path>` with `--git <url> --tag/--rev`,
  or `--path` for a path source, with the app's Rust toolchain.
  `MiseInstallSatisfied` reinstalls when a path source's `edgezero-cli`
  sources are newer than the install.
- **Following edits:** changing the tag in `Cargo.toml` changes the resolved
  version, so `mise install` builds the matching CLI. Upgrading becomes "edit
  the tag, then `mise install`".

#### `edgezero-viceroy` (tool)

- **Version:** `0.23.0-edgezero.N`, read from `patches/viceroy/pins.env` in
  the EdgeZero source.
  - `N` is a counter in that file, bumped with every patch change.
  - There's no hash in the version. Hex digits would confuse mise's
    number-only version reading, and two builds could compare out of order
    or equal to stock 0.23.0.
  - The version is never equal to stock `0.23.0`, which keeps the rule in
    `patches/viceroy/README.md`.
- **Build:**
  - `PostInstall` calls `scripts/ci_viceroy.sh <source root> <work dir>`.
  - The patch, `VICEROY_REVISION`, `VICEROY_LOCK_SHA256` and
    `VICEROY_PATCH_SHA256` come from the source, not copies.
- **Checks:**
  - `MiseInstallSatisfied` re-checks the patch and lock hashes and reinstalls
    when they don't match.
  - Its `PreInstall` checksum lands in `mise.lock`.
- **Env:** `EnvKeys` sets `VICEROY_BIN` and puts the binary on `PATH` as
  `viceroy`.
- **Use:** apps write `[tools] edgezero-viceroy = "{{exec(command='edgezero-pin edgezero-viceroy')}}"`.
  Apps that want stock Viceroy use the `viceroy` alias instead.

#### `edgezero-env` (env)

- The manifest variables, as described in the Env section, configured as
  `_.edgezero-env = { tools = true, adapter = "...", watch = [...], redact = [...] }`.
- `watch_files` also includes `Cargo.toml` and `Cargo.lock`, so a tag change
  refreshes the variables along with the CLI.

#### Aliases

A plugin can't define `[tool_alias]` entries for other tools. The four alias
lines live in one table in `edgezero-adapter::tool_versions`, rendered into
the repository's and apps' `mise.toml` by `tools sync --with-mise`. A test
compares the two.

**Distribution:**
- **In this repository:** `[plugins]` points each name at
  `./mise-plugin/<name>`.
- **Release zips:** each EdgeZero release publishes one zip per plugin
  (`edgezero-mise-<name>.zip`), each with a SHA-256 file. Apps reference
  them in `[plugins]` by release URL, and `tools sync --with-mise` writes the
  URLs for the app's EdgeZero tag.
- **Branches and forks** link the plugins from their source checkout with
  `mise plugins link`. The upgrade and link tasks install or link all three
  together.

**Tests:**
- **Thin Lua:** hooks call `cargo`, `edgezero` or the build script and parse
  JSON. All logic stays in Rust or in the existing script, where it's
  tested.
- **`ParseLegacyFile` fixtures:** manifests for tag, rev, branch, path, fork,
  `workspace.dependencies` (trusted-server's layout) and a missing
  dependency. They run through `mise` in CI, against a fixture app in
  `crates/edgezero-test-harness/fixtures/mise-app/`.
- **No network:** a test runs `ParseLegacyFile` with networking blocked, to
  prove `cargo metadata --no-deps --offline` never fetches.
- **Fixture app in CI:** `mise install --locked`, `mise env` and
  `mise run config:check`.

**Trust:** `[plugins]` and `[env]` need `mise trust`. The guide says so, and
`doctor` reports an untrusted config.

#### Version comparison

mise's Lua `semver` module compares only the numbers in a version string.
Its docs say "This is not SemVer precedence". It treats `1.0.0-beta` as
equal to `1.0.0` and `1.0.0-beta.1` as greater. So:

- **No ordering in Lua.** No plugin calls `semver.compare`, `sort` or
  `sort_by`. Each `Available` returns a single version.
- **All comparisons in Rust**, using the `semver` crate as a direct
  dependency of `edgezero-cli`. That covers `tools check` older/newer, the
  crate check, and the upgrade task's tag selection.
- **Rules:**
  - A leading `v` is ignored.
  - SemVer precedence applies: `1.0.0-rc.1` is older than `1.0.0`.
  - A version that isn't SemVer (`0.23`, date tags, `ref:`/`path:`
    sources) is reported as `unknown`, never guessed as older or newer.
  - Under SemVer, `0.23.0-edgezero.N` is a pre-release and so sorts *below*
    stock `0.23.0`. `tools check` therefore never compares it with stock
    Viceroy. It compares the base version (`0.23.0`) with the `viceroy` pin
    and `N` with the counter in `pins.env`, and reports `ok`,
    `stale build` or `base differs`.
- **EdgeZero is identified by its tag or commit, never by crate version.**
  The crates are `0.1.0` while releases are tagged `v1.0.x`, so crate
  versions can't tell releases apart. Aligning them is noted as separate
  work and isn't done here.
- **Upgrade tag selection:**
  - Lists the remote's tags and keeps those that parse as SemVer after the
    `v` is stripped.
  - Skips pre-releases (`-rc-*` and others) unless `--pre` is passed.
  - Picks the highest by SemVer precedence when no tag is given.
- **Tests** cover the cases mise's module gets wrong: pre-release versus
  release, `v` prefixes, differing segment counts, and EdgeZero's
  `-rc-<area>.<yyyymm>.<n>` tags.

### 3. Tasks generated from `edgezero.toml`

- **Generation:** `config:check` runs `edgezero tools tasks`, which writes
  `.edgezero/mise-tasks.toml` (git-ignored). The file has one set of tasks
  per adapter in `[adapters.*]`:
  - `<adapter>:build`, `<adapter>:serve`, `<adapter>:deploy`: from
    `[adapters.<id>.commands]` when present (trusted-server and the demo
    define them), otherwise `edgezero <cmd> --adapter <id>`.
  - `<adapter>:provision` and `<adapter>:config-push`.
  - `<adapter>:check`, `<adapter>:clippy`, `<adapter>:test`, with the
    adapter's target triple and the crate named in
    `[adapters.<id>.adapter]`/`[adapters.<id>.build]`.
- **Loading:** the app's `mise.toml` loads it with
  `[task_config] includes = [".edgezero/mise-tasks.toml"]`.
  - Adding an adapter to the manifest adds its tasks. Removing one removes
    them.
  - App-defined tasks with the same name win, and generated tasks never
    overwrite them.
- **Which CLI runs them:** each generated task calls the app's own CLI when
  it has one (`app_cli = "ts"` plugin option for trusted-server), otherwise
  the bundled `edgezero`.
- **trusted-server would keep** its own tasks (`test-build-digest`,
  `clippy-codegen`, `install-cli`) and drop the repeated per-adapter list.
  Its cargo aliases keep working, because nothing removes them.
- **Freshness:** the generated file starts with a header that names
  `edgezero.toml`'s SHA-256. When the hash doesn't match, `config:check`
  regenerates it.

### 4. Per-adapter profiles

mise loads `mise.<env>.toml` when `MISE_ENV=<env>` is set.

- **Generated profiles:** `tools sync --with-mise` and `edgezero new` write
  `mise.fastly.toml`, `mise.cloudflare.toml`, `mise.spin.toml` and
  `mise.axum.toml`, for the adapters in the manifest.
  - Each one lists only that adapter's tools, with inherited versions, and
    sets `EDGEZERO_ADAPTER`.
  - The base `mise.toml` then holds only `rust` and app-only tools.
- **Using them:** `MISE_ENV=fastly mise install` installs the Fastly CLI and
  Viceroy, not Spin, Wasmtime, Wrangler or celld. `MISE_ENV=fastly,spin`
  combines two.
- **This repository** has the same profiles plus `ci` (see "CI on mise").
- **Without `MISE_ENV`,** the base file pulls in every profile's tools
  through `[tools]` templates. Running without a profile still installs
  everything, as before.

### 5. Upgrade task

`mise run edgezero:upgrade [<tag>]`, provided by the `edgezero` plugin as a
task file that apps include, runs these steps and stops at the first failure.
With no tag, it picks one using the rules in "Version comparison":

1. Checks that the working tree is clean and that `<tag>` exists.
2. Rewrites the `tag`/`rev` of every EdgeZero git dependency in the app's
   `Cargo.toml` files, using `cargo metadata` to find them.
   - A `workspace.dependencies` entry is updated once.
   - A dependency on a path or a fork is reported and left alone.
3. Runs `cargo update` for each EdgeZero package.
4. Runs `mise install`. The `edgezero` tool's version follows the
   `Cargo.toml` edit, and inherited tool versions follow the new source.
   `tools sync --materialize` refreshes `.tool-versions`, and
   `--rust-toolchain` is offered if the app has that file.
5. Runs `config:check`, which validates the manifest, runs the tool and crate
   checks, and regenerates the tasks.
6. Prints the `CHANGELOG.md` "Breaking" and "Added" entries between the old
   and new tags, read from the new checkout.
7. Prints a summary of the changed files. Nothing is committed.

`--dry-run` runs steps 1, 2 and 6 without writing anything.

### 6. Safer deploys

Each generated `<adapter>:deploy` task depends on `deploy:preflight`, which
runs, in order:

1. `config:check`.
2. The app CLI's `config diff --adapter <id>` against the live store (the
   app's typed CLI, `ts config diff` for trusted-server). The diff is printed
   with credentials masked. If there are changes, the task asks for
   confirmation, unless `--yes` is passed or `CI=true` is set together with
   `EDGEZERO_DEPLOY_APPROVED=1`.
3. A check that the adapter's `.<adapter>.toml.edgezero-lock` matches the
   current manifest. The lock is the one `edgezero provision` writes.
4. Printing the deploy target: service, account, environment.

Deploy tasks are still never part of composite tasks.

### 7. Building against a local EdgeZero

- **`mise run edgezero:link <path>`** adds a `[patch."https://github.com/IABTechLab/edgezero"]`
  entry for each EdgeZero package found by `cargo metadata` to the app's root
  `.cargo/config.toml`.
  - The entries go between `# edgezero:link begin` and `# edgezero:link end`
    marker comments. That file may be tracked, as in trusted-server, and cargo
    has no separate local config file it loads automatically.
  - The task runs `git update-index --skip-worktree` on the file while
    linked, so the patch isn't committed by accident.
  - It also links the plugin from `<path>/mise-plugin`, so tool versions,
    `viceroy` and `edgezero` follow the local checkout.
- **`edgezero:unlink`** removes the marked block, clears `skip-worktree`,
  unlinks the plugin, and runs `cargo update` for the EdgeZero packages.
- **CI safety:** `config:check` fails when the marker block is present and
  `CI=true`.
- **`doctor`** and every task print a one-line `linked to <path>` notice
  while a link is active, so nobody deploys a local build by accident.
  `deploy:preflight` refuses to run while linked, unless `--allow-linked` is
  passed.

### 8. CI pin check

`edgezero tools check --ci` generalizes trusted-server's
`check-ci-node-pin.mjs`.

- **What it reports:** a GitHub Actions job that runs one of the following
  before it has set up the pinned tools:
  - compiling Rust, or `worker-build`,
  - `npm` and `node` builds,
  - a platform CLI (`fastly`, `wrangler`, `spin`, `viceroy`).
- **What counts as setup:** a `mise install` / `jdx/mise-action` step, or a
  setup action that reads `.tool-versions`.
- **How it reads workflows:**
  - It walks `.github/workflows/*.yml` and inlines local composite actions.
  - It uses the same rules as trusted-server's script: which cargo
    subcommands count, and scripts that run cargo.
  - It is written in Rust, in `edgezero-cli`, with fixtures copied from
    trusted-server's tests.
- **Where it runs:**
  - EdgeZero's own CI runs it.
  - `config:check` runs it when `.github/workflows` exists.
  - trusted-server can replace its script once it upgrades.


### Compatibility

Nothing in this design breaks existing code, commands, output or apps.

- **`AdapterBlueprint`** has no field changes. `tool_pins` accepts one extra
  entry form, and the existing form behaves as before.
- **`edgezero_cli::args::Command` is not changed.** It isn't
  `#[non_exhaustive]`, so adding a variant would break exhaustive matches.
  Instead:
  - `env` and `tools` get their own `clap::Parser`, `ToolingCli`.
  - `main.rs` checks it first: when the first argument is `env` or `tools`,
    it parses with `ToolingCli`; otherwise `Args::parse()` runs exactly as
    today.
  - `edgezero --help` lists both through `after_help` on `Args`. Help text
    is the only change to existing output.
- **New public API only:** `run_env`, `run_tools_check` and
  `run_tools_sync`, with argument structs marked `#[non_exhaustive]` so they
  can grow later.
- **Existing apps' CLIs** stay as generated. `env` and `tools` read only
  `edgezero.toml` and `.tool-versions`, so they need no typed app config,
  the same as `config validate`. mise tasks run them through the bundled
  binary:
  - The `edgezero` tool plugin installs it (see "EdgeZero mise plugins").
    It finds the source with `cargo metadata`, so the version always matches
    what the app builds against. That holds for a git tag (trusted-server
    pins `v1.0.0`), a fork, or a local path, with no extra settings.
- **`tools sync --with-mise`** therefore works for apps generated before this
  change, with no edits to their `Cmd` enum.
- **No behavior change in existing commands:** `build`, `serve`, `deploy`,
  `new` (same versions, new source), `config *` and the deploy actions behave
  exactly as before. New files appear only when someone asks for them: in
  `edgezero new` output, or through `tools sync --with-mise`.
- **Costs:**
  - The bundled binary compiles once per EdgeZero revision on first
    `mise install`, which takes a few minutes. mise caches it.
  - The first `mise install` in an app needs `cargo metadata` to succeed, so
    the EdgeZero dependency must already resolve.

### Downstream verification

1. Changing `.tool-versions` changes `edgezero new` output with no other edit.
   A test generates an app for each adapter and asserts each pin matches the
   parsed file.
2. A generated app with all four adapters passes `mise install --dry-run`,
   `mise tasks`, and `mise run build <adapter>` for each adapter.
3. `tools check` reports correctly for an app with matching, older, newer,
   missing and extra pins, including the JSON output and `--strict` exit code.
4. `tools sync` keeps comments and app-owned tools, is idempotent, `--dry-run`
   writes nothing, and it never overwrites an existing `mise.toml`.
5. The deploy-core tests still pass against a synced app's `.tool-versions`.
5a. Compatibility:
    - A blueprint test with versioned `tool_pins` entries produces the same
      `.tool-versions` as before.
    - `edgezero` with every existing subcommand parses and dispatches as on
      `main`. A test runs each one's `--help` on both builds and compares.
    - An app generated from `main`, before this change, runs
      `tools sync --with-mise` and then `mise run config:check` with no
      change to its CLI crate.
5b. Crate check:
    - An app lock with matching versions reports `ok`.
    - A patch-level difference reports `differs`.
    - Two `fastly` copies report `duplicate`, name both dependents, and exit
      1 under `--strict`.
    - An adapter the app doesn't use reports nothing.
    - A missing `Cargo.lock` is skipped with a message.
    - `config:check` runs it, so a `Cargo.lock` change makes the next
      `mise run build` rerun it.
6. In a generated app, touching `edgezero.toml` makes `mise run build <adapter>`
   rerun `config:check`. A second run with no change skips it. An app-added
   glob triggers the same rerun, and an invalid `edgezero.toml` stops the
   build before compiling.
7. Credential values set in `mise.local.toml` show up redacted in task
   output.
8. `edgezero env`:
   - It prints literal values and leaves out `env =` references and secrets.
   - Adapter-scoped entries follow `--adapter`.
   - An invalid manifest writes nothing.
   - `--output` doesn't touch the file when nothing changed.
   - Unit tests in `edgezero-cli` cover all of this.
9. In a generated app with mise active:
   - Editing a value in `edgezero.toml` changes `mise env` on the next
     prompt, through `watch_files`, and the served process sees it.
   - A `secret` entry never reaches the environment.
10. trusted-server, on a branch, used as the reference:
    - Adding the plugin, `[tools] fastly = "edgezero"`, and the task include
      gives the right tool versions for its EdgeZero tag. `mise tasks` lists
      the generated `<adapter>:*` tasks next to its own.
    - `tools check` reports its stale pins and the conflict between
      `rust-toolchain.toml` and `.tool-versions`.
    - `edgezero:upgrade <newer tag> --dry-run` lists the right Cargo.toml
      edits.
    - `edgezero:link ../edgezero` builds against the local checkout, and
      `unlink` restores the tag.
    - `tools check --ci` reports the same jobs as its
      `check-ci-node-pin.mjs`.
11. Plugin:
    - The `viceroy` tool's hashes and version suffix are correct.
    - `MiseInstallSatisfied` reinstalls after a patch change.
    - The `edgezero` tool follows a git tag, a fork and a path dependency.
12. Deploy preflight:
    - It stops on a manifest/lock mismatch.
    - It refuses while linked.
    - It masks credentials in the diff output.
    - Tests use fake CLIs, with no network or accounts.
13. CI: every migrated job reports the same tool versions and gate results
    as the old steps on the comparison run, then the old steps are deleted.

## Risks and open questions

- **Release assets.** Each `github:` backend has to match the release archive
  names on linux and macOS (x64 and arm64). celld ships `.gz` single binaries.
  A real install on Linux is required; macOS is checked or the gap is
  documented.
- **Version tags.** Fastly CLI, Spin and celld use `v`-prefixed tags. This has
  to be checked during the real install.
- **Cargo-built tools** (worker-build, wasm-bindgen-cli) compile on first
  install and take minutes. That's acceptable; mise caches them.
- **Spin fixture pin.** `spin_version_guard.sh` and the fixture's `spin-cli`
  pin must keep matching `.tool-versions`. `doctor` reports a mismatch.
- **Inherited-version mechanism.** The `edgezero` version itself is solved:
  it comes from `Cargo.toml` as an idiomatic version file. What's still open
  is how `exec()` templates find `edgezero-pin` before tools install.
  Implementation spikes this first. The two-step install described in
  "Inherited tool versions" is the fallback.
- **Idiomatic version file setting.** Apps must set
  `idiomatic_version_file_enable_tools = ["edgezero"]`. Without it, mise
  ignores `Cargo.toml` and `edgezero` has no version. `doctor` and
  `tools check` report the missing setting.
- **Branch dependencies** move without a version change. `doctor` warns, and
  `edgezero:upgrade` offers to switch to a tag.
- **Plugin distribution.** The three release zips need a release job. Until the
  first release ships it, apps on a tag older than this change link the
  plugin from a checkout.
- **Task includes and profiles.** `[task_config] includes` and `MISE_ENV`
  profiles have to work with the pinned mise version. The spike covers both.
- **CI migration.** Moving every job at once is the biggest risk. Jobs move
  in groups (format/lint, then native tests, then wasm, then integration),
  each with a comparison run.
- **GitHub rate limits.** The `github:` backends call the GitHub API. CI
  passes `GITHUB_TOKEN`. Local users without a token may hit the anonymous
  limit, so the guide shows `MISE_GITHUB_TOKEN`.
- **Scope.** This touches `edgezero-adapter` (an additive module and entry
  form), all four adapter crates (their `tool_pins` values) and
  `edgezero-cli`. No public API breaks, and there's no `edgezero.toml` schema
  change. `CHANGELOG.md` lists the additions only.
- **Pre-parse dispatch.** `env` and `tools` become reserved first arguments
  of the bundled binary. No existing subcommand uses either name. A test pins
  this down so a later `Command` variant with one of those names fails CI.
- **Bundled binary source.** The `edgezero` tool needs `cargo metadata` to
  find `edgezero-cli`. An app that depends on EdgeZero only through adapter
  crates, without `edgezero-cli`, is reported by `doctor` with the line to
  add.
- **Local link.** A forgotten `edgezero:link` would build against local code.
  That's covered by the notice on every task and by `deploy:preflight`
  refusing to run.
- **Crate table upkeep.** A new platform SDK added to an adapter isn't
  checked until it is added to the table. The unit test only catches crates
  that disappear from the lock, not new ones. Reviewers have to look for
  this on dependency PRs, and the table's doc comment says so.
- **Deploy tasks** can reach real accounts. They are never included in
  composite tasks, and they print the target before running.

## Verification

1. In a clean `HOME`, `mise install` installs every tool in the inventory, and
   `mise run doctor` reports everything at its pinned version.
2. `mise run ci` passes.
3. For each adapter, `adapter:test`, `demo:build` and `demo:serve` run, and a
   request to the served root returns 200.
4. `mise install` builds the repaired `viceroy`, `VICEROY_BIN` points at it, and `mise run full` passes.
5. `integration <adapter> smoke` passes for all four adapters.
6. These pass unchanged: `ci_tooling.test.mjs`, `fastly-installer-check`,
   `deploy-core/tests/run.sh`, `check_ci_gate_docs.sh`, actionlint and zizmor.
