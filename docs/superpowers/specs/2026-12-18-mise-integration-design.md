# mise-en-place Integration Design

## Status

Approved 2026-12-18 (revision 5). The per-app `edgezero.toml` opt-out was dropped.
Revision 6 (2026-12-18) removes every breaking change; see Compatibility.
Revision 7 (2026-12-18) adds the platform crate check.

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
- Contributors who don't use mise lose nothing. Tasks wrap existing commands
  and scripts, and don't replace them.

## Non-goals

- CI workflows keep their own install steps. They don't move to
  `jdx/mise-action`; a guard job (below) keeps mise and CI in sync.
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
| Fastly     | repaired Viceroy   | `test.yml` env + `patches/viceroy/`                      | task `viceroy-patched`          |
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
| `viceroy-patched` | builds the repaired Viceroy through `scripts/ci_viceroy.sh` logic, outside CI paths |
| `native:aws`      | `node scripts/run_native_aws_integration.mjs` (needs Docker) |
| `native:celld`    | `node scripts/run_native_celld_integration.mjs`           |
| `coverage`        | `scripts/run_coverage.sh`                                 |
| `docs`            | `npm ci && npm run dev` in `docs/`                        |
| `docs:lint`       | docs ESLint and Prettier, the same commands as CI         |
| `doctor`          | checks each installed tool against its pin, the wasm targets, and `VICEROY_BIN`. Prints what's missing |

`mise tasks` lists all of them with descriptions. That list is the place to
look for what's supported.

### Repaired Viceroy

`scripts/ci_viceroy.sh` requires `GITHUB_WORKSPACE` and `RUNNER_TEMP`. Instead
of copying the script, `viceroy-patched` sets those two variables to the repo
root and `${XDG_CACHE_HOME:-~/.cache}/edgezero`. It sets the expected hashes
by reading them from `test.yml`, then calls the script. If the script relies on
other CI-only state, the small change to make it run locally is part of this
work, and the `ci_tooling.test.mjs` tests must still pass. The task then
prints the binary's path. `full` and `adapter:test fastly` set `VICEROY_BIN`
to it.

### Personal overrides

`.gitignore` gains `mise.local.toml`, which mise loads automatically. A
contributor can override any task there, for example to route builds through a
remote builder.

### CI guard

A new job in `format.yml` installs mise at a pinned version and checks:

1. `mise install --dry-run` resolves every tool.
2. `scripts/mise/pin.sh` agrees with the versions the workflow steps read, so
   the two can't drift.
3. `mise tasks` parses, and every task's script path exists.

The job doesn't install tools or run tasks. The existing jobs already cover
that. Its actions are pinned per `.github/zizmor.yml`.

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
  - **Loading:** `mise.toml` sets `_.file = ".edgezero/mise.env"`. The file
    sits in the already git-ignored `.edgezero/` directory. mise re-reads it
    whenever its content changes; this was checked against mise 2026.12.9.
  - **Refreshing:**
    - A `[[watch_files]]` hook on `edgezero.toml` runs
      `edgezero env --output .edgezero/mise.env` in activated shells. That
      hook may need mise's experimental mode; implementation confirms this,
      and the docs state it if so.
    - `config:check` runs the same command. Every `mise run build`, `serve`,
      `deploy`, `provision` or `config:push` therefore refreshes the file
      after a manifest change, whether or not the shell hook is active.
  - **Adapter choice:** `EDGEZERO_ADAPTER`, set in `mise.local.toml`, picks
    the adapter. When it is unset, the manifest's default adapter is used if
    there is one, otherwise unscoped entries only.
  - **Precedence:** values loaded into the shell count as "existing" for
    `edgezero serve`'s existing-env-wins rule. That is correct only while the
    file is fresh, which is why `config:check` refreshes it before `serve`.
    Values a user sets explicitly in the shell or in `mise.local.toml` still
    win over both the file and `.edgezero/.env`. This is unchanged behavior.
  - **Edge cases:** if `.edgezero/mise.env` is missing, `_.file` has nothing
    to load. mise must treat that as empty; if it treats it as an error,
    `edgezero env` writes an empty file on first `mise install` through the
    `postinstall` hook.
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
  - The generated `mise.toml` installs it with mise's `cargo:` backend from
    the EdgeZero git repository.
  - The commit is the `edgezero-cli` source revision in the app's
    `Cargo.lock`. An `exec()` template in the generated `mise.toml` reads it
    with `awk`, because the bundled binary can't be used to find its own
    revision. The
    bundled binary therefore always matches the EdgeZero version the app
    builds against.
  - Apps on a fork or a path dependency set `EDGEZERO_BIN` in
    `mise.local.toml`, and the tasks use it instead.
- **`tools sync --with-mise`** therefore works for apps generated before this
  change, with no edits to their `Cmd` enum.
- **No behavior change in existing commands:** `build`, `serve`, `deploy`,
  `new` (same versions, new source), `config *` and the deploy actions behave
  exactly as before. New files appear only when someone asks for them: in
  `edgezero new` output, or through `tools sync --with-mise`.
- **Costs:**
  - The bundled binary compiles once per EdgeZero revision on first
    `mise install`, which takes a few minutes. mise caches it.
  - Fork and path users have to set `EDGEZERO_BIN` once.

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
5b. Crate check:
    - An app lock with matching versions reports `ok`.
    - A patch-level difference reports `differs`.
    - Two `fastly` copies report `duplicate`, name both dependents, and exit
      1 under `--strict`.
    - An adapter the app doesn't use reports nothing.
    - A missing `Cargo.lock` is skipped with a message.
    - `config:check` runs it, so a `Cargo.lock` change makes the next
      `mise run build` rerun it.
5a. Compatibility:
    - A blueprint test with versioned `tool_pins` entries produces the same
      `.tool-versions` as before.
    - `edgezero` with every existing subcommand parses and dispatches as on
      `main`. A test runs each one's `--help` on both builds and compares.
    - An app generated from `main`, before this change, runs
      `tools sync --with-mise` and then `mise run config:check` with no
      change to its CLI crate.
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
   - Editing a value in `edgezero.toml` and running `mise run serve <adapter>`
     shows the new value in `mise env` and in the served process.
   - A `secret` entry never appears in `.edgezero/mise.env`.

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
- **Shell freshness.** Without the watch hook, a shell keeps stale manifest
  values until the next task run. The docs tell users to run a task, or
  `edgezero env --output .edgezero/mise.env`, after editing by hand.
- **Scope.** This touches `edgezero-adapter` (an additive module and entry
  form), all four adapter crates (their `tool_pins` values) and
  `edgezero-cli`. No public API breaks, and there's no `edgezero.toml` schema
  change. `CHANGELOG.md` lists the additions only.
- **Pre-parse dispatch.** `env` and `tools` become reserved first arguments
  of the bundled binary. No existing subcommand uses either name. A test pins
  this down so a later `Command` variant with one of those names fails CI.
- **Bundled binary revision.** If an app's `Cargo.lock` has no git source for
  `edgezero-cli`, for example with a path dependency, the task stops and
  names `EDGEZERO_BIN`, instead of guessing a revision.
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
4. `mise run viceroy-patched`, then `mise run full`, passes.
5. `integration <adapter> smoke` passes for all four adapters.
6. These pass unchanged: `ci_tooling.test.mjs`, `fastly-installer-check`,
   `deploy-core/tests/run.sh`, `check_ci_gate_docs.sh`, actionlint and zizmor.
