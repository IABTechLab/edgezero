# mise-en-place Integration Design

## Status

Approved 2026-12-18 (revision 15). Revision 16 records the implementation.

Revision 10 rebuilds the design around mise's built-in features: config
`include`, shared task includes, the `cargo:` backend, `[doctor.checks]`, Rust
tool options and `mise.lock`. Revisions up to 9 relied on three custom Lua
plugins and helper scripts. Those are gone, except for one small env plugin.
No feature reads or watches `Cargo.lock`.
Revision 11 makes `fmt` cover shell, JavaScript and Markdown as well as Rust.
Revision 12 applies the same idea to every gate: `fmt`, `lint`, `check` and
`test` each cover every language, with one subtask per language.
Revision 13 adds `ci-gates`, which runs the real CI workflows locally with
`act`.
Revision 14 makes `edgezero:link` sync the app's tool versions to the linked
EdgeZero, and specifies the app guide.
Revision 15 adds three mise plugins in a new `edgezero-mise-plugins`
repository: the repaired Viceroy as a tool plugin, Spin plugins as a package
manager plugin, and the existing env plugin. It also records the results of
the Phase 1 real-install test.

Revision 16 records the implementation (Phases 1 to 10 on the
`vett/integrate-mise-en-place` branch) and where it differs from this design:
- The Spin package-manager plugin is written and tested but not wired up: no
  task installs Spin plugins yet.
- `edgezero-mise-plugins` exists only as a local repository. Until it is
  published with releases, the repaired Viceroy is enabled per checkout in
  `mise.local.toml` (documented in `docs/guide/mise.md`), and the committed
  config has no `[plugins]` pins and no `_.edgezero-env` directive.
- Per-adapter profiles (`mise/edgezero.<adapter>.toml`) are deferred; the
  single shared file covers every adapter.
- With a `path` dependency on EdgeZero, the bundled-CLI `cargo:` tool falls
  back to `branch:main`, because a mise `cargo:` tool cannot build from a
  local path.
- `edgezero:upgrade` prints the release-notes URL instead of the changelog
  text, syncs `.tool-versions` before it checks, and never picks an older tag
  by itself.
- `edgezero:preflight` has no lock check: `.<adapter>.toml.edgezero-lock` is an
  empty file that serializes writers, with nothing to compare. Its config diff
  goes by the app CLI's `config diff --exit-code` status and is skipped, with a
  message, when `EDGEZERO__TASKS__APP_CLI` is not set.
- `tools sync --with-mise` also sets `experimental = true` in the app's
  `mise.toml`. mise 2026.12.9 skips a `git::` task include without it.
- `.git-blame-ignore-revs` is not committed. Pull requests are squash-merged, so
  the formatter-only commit's id never reaches `main`.
- `edgezero --help` does not list `env` and `tools`, because they are parsed
  before the main `Command` enum so that enum stays unchanged.
- CI migration covers the first group: `format.yml`'s `format` job, a new
  `mise-gates` job, and `deploy-action.yml`'s `static-checks`. `test.yml` and
  the remaining jobs keep their current setup steps.
- File gates go through `scripts/tracked.sh`, which fails when git cannot list
  files. Under act in a git worktree the gates otherwise passed with no files.
- Under act, `static-checks`' provider-neutral `run-app-cli.sh` contract
  cases fail in the root container. They pass on the host and are recorded in
  `.github/act/skip.txt` as a known act difference.
- `mise/edgezero.toml` does not set `idiomatic_version_file_enable_tools`.
  That setting would not help an app with a `rust-toolchain.toml`: a `rust` in
  any `mise.toml`, including an included one, ranks above the file. Such an app
  adds a `[tools]` entry that reads its channel from the file, as
  `docs/guide/mise-apps.md` describes.
- `edgezero:check` always runs. mise compares modification times, so a cached
  check was also skipped after `EDGEZERO_MANIFEST` moved to an older file, and
  the three CLI checks take about 20 ms. There is no `EDGEZERO__TASKS__TRACK`.
- `edgezero:provision` runs only `edgezero tools check` first. `config validate`
  needs the adapter manifests, and provisioning creates the ones an app doesn't
  commit, such as Spin's `spin.toml`.
- `edgezero:deploy` doesn't deploy Fastly apps that declare stores. They need a
  packaged release, which holds no typed config for preflight to compare. They
  use the deploy actions or `edgezero deploy --application-release`.
- `edgezero:upgrade` moves every `[workspace.dependencies]` entry from
  `edgezero-cli`'s repository, through `edgezero tools upgrade`. It stops when one
  of them has no tag or a workspace member pins EdgeZero itself.
- `edgezero:unlink` also refuses when a linked `Cargo.toml` entry was edited, by
  comparing it with a copy of what `edgezero:link` wrote.
- The bundled CLI's `cargo:` tool uses the dependency's own git URL, and
  `tools check` reports `other remote` when they differ.
- This repository sets `[task_config] includes = []`. `mise/tasks` is a default
  mise task directory, so the app tasks would otherwise be listed here too.

Phase 1 results (real installs on Linux x64, mise 2026.12.9):
- `mise install` installed Fastly CLI 17.3.0, Spin 4.3.1, Viceroy 0.23.0,
  celld 0.6.3 and Wasmtime 51.0.1 through the `[tool_alias]` mappings. mise
  verified celld's GitHub artifact attestations. Fastly reports its version
  with `fastly version`, not `--version`.
- The `rust` tool installed 1.100.1 with `rustfmt`, `clippy` and the three
  wasm targets from its `components`/`targets` options.
- `[deps.npm]` runs only when a lockfile exists. It ran `npm ci` in a
  test project with `package-lock.json`.
  `crates/edgezero-adapter-cloudflare` has only `package.json`, so this
  design uses the fallback `wrangler:install` task instead (see Committed
  `mise.toml`).
- `"cargo:https://github.com/IABTechLab/edgezero" = { version = "tag:v1.0.1",
  crate = "edgezero-cli", locked = true }` built and installed the bundled
  CLI in 97 seconds (6.5 CPU-minutes), and `edgezero --help` ran.
- Tera's `trim_end_matches` is deprecated in mise templates (removal in
  2027.4.0). The include template uses `trim_end(pat=...)`.

Facts checked locally against mise 2026.12.9, and against the mise
documentation of the same date:
- An `include` path accepts Tera templates, and `read_toml()` can read the
  app's `Cargo.toml`. One template turned each `edgezero-cli` dependency form
  into the right include: a tag, a rev, a branch, a fork, no ref (default
  branch), and a local `path`. Editing the tag switched the included file
  immediately.
- Without `[tool_alias]` entries, `spin` resolves to Spinnaker's unrelated
  tool, and `fastly` and `viceroy` are not found. With aliases, all of
  `.tool-versions` resolves (dry run only).

## Problem

Working on EdgeZero, or on an app built with it, means installing a different
toolset for each adapter:

| Adapter    | Tools                                                     |
| ---------- | --------------------------------------------------------- |
| all        | Rust with wasm targets, rustfmt and clippy                |
| Fastly     | Fastly CLI, Viceroy (stock, plus a repaired build for tests) |
| Cloudflare | Wrangler, worker-build, wasm-bindgen-cli                  |
| Spin       | Spin CLI, Wasmtime                                        |
| Axum       | celld, for the live KV store tests                        |
| docs/scripts | Node                                                    |

- **Pins in many places.** The versions live in five places in this
  repository. CI installs each tool with its own hand-written step, and
  contributors repeat those steps by hand.
- **Commands scattered.** CI gates, `scripts/*.sh` suites, smoke tests, and
  the demo's per-adapter commands each take different arguments, and nothing
  lists them.
- **Apps fall behind.** Downstream apps copy EdgeZero's tool versions and
  drift. trusted-server, a hand-built app on EdgeZero `v1.0.0`, pins Fastly
  CLI 16.0.0, Viceroy 0.22.0, Spin 4.1.0 and Rust 1.98.1, against 17.3.0,
  0.23.0, 4.3.1 and 1.100.1 on main. Nothing tells it.
- **Apps rewrite the same tasks.** trusted-server keeps about 25 hand-written
  per-adapter tasks and its own CI pin check.

## Goals

- `mise install` in a fresh checkout installs every tool for every adapter,
  at the version CI uses, and `mise run ci` runs the same gates as CI.
- CI runs the same mise tasks contributors run locally.
- Apps inherit EdgeZero's tool versions, tool mappings and shared tasks
  through one `include` line that follows their EdgeZero dependency in
  `Cargo.toml`. Their own entries still win.
- `.tool-versions` remains the single source of EdgeZero's pins.
- Everything works for hand-built apps like trusted-server, not only apps
  from `edgezero new`.
- Nothing breaks: no public API change, no changed command output, no
  `edgezero.toml` schema change, no automatic edits to app files.
- Contributors who don't use mise lose nothing. Tasks wrap existing commands.

## Non-goals

- The deploy actions keep resolving an app's toolchain from its
  `.tool-versions` and `rust-toolchain*` files, for apps that don't use mise.
- No container runtime management. The AWS emulator contracts still need
  Docker.
- No backend plugins. The three plugins this design adds are a tool plugin,
  a package manager plugin and an env plugin.
- Nothing reads, parses or watches `Cargo.lock`.
- Prebuilt `edgezero` CLI binaries are out of scope. The `cargo:` backend
  builds from source; binaries can come later without changing this design.

## Part A: this repository

### Pins

- **`.tool-versions` stays the source** for `rust`, `nodejs`, `fastly`,
  `viceroy`, `spin` and `wasmtime`.
- **`celld`** moves from an inline `version=v0.6.3` in `test.yml` into
  `.tool-versions` as `celld 0.6.3`.
- **`worker-build`** keeps its pin in the request-fidelity fixture's
  `[package.metadata.request-fidelity]`. `mise.toml` reads it with
  `read_toml()`, so there's no second copy.
- **`wasm-bindgen-cli`** has to match the `wasm-bindgen` version in
  `Cargo.lock`. Because nothing here reads `Cargo.lock`, it stays outside
  mise: its existing CI step remains, and the guide documents the local
  command.
- **Wrangler** stays an npm dependency of the Cloudflare adapter crate.
- **The repaired Viceroy's** `VICEROY_REVISION`, `VICEROY_LOCK_SHA256` and
  `VICEROY_PATCH_SHA256` move from `test.yml`'s `env` into
  `patches/viceroy/pins.env`, their only copy.

### Shared config: `mise/edgezero.toml`

A committed file that both this repository and apps include. It holds only
what an included file may contain (`[tools]`, `[tool_alias]`, `[env]`,
`[vars]`, `[hooks]`, `[plugins]`, `min_version`):

```toml
min_version = "2026.12.9"

[tool_alias]
spin = "github:spinframework/spin"
fastly = "github:fastly/cli"
viceroy = "github:fastly/Viceroy"
celld = "github:denoland/celld"

[tools]
rust = { version = "1.100.1", components = ["rustfmt", "clippy"],
         targets = ["wasm32-unknown-unknown", "wasm32-wasip1", "wasm32-wasip2"] }
node = "26.15.0"
fastly = "17.3.0"
viceroy = "0.23.0"
spin = "4.3.1"
wasmtime = "51.0.1"
"cargo:https://github.com/IABTechLab/edgezero" = { version = "…", crate = "edgezero-cli", locked = true }
```

- **Versions are generated.** An included file's relative paths resolve
  against the *including* file, so `mise/edgezero.toml` can't read
  `.tool-versions` when an app includes it. Its `[tools]` versions are
  therefore written out:
  - `scripts/render_mise_shared.sh` writes them from `.tool-versions`.
  - A test in `edgezero-adapter::tool_versions` (which embeds
    `.tool-versions` already) fails when the two differ, so CI catches a
    bump that didn't regenerate.
  - `.tool-versions` stays the only file a person edits.
- **The bundled CLI.** The `cargo:` backend installs `edgezero-cli` from git
  (`cargo install --git … --locked`).
  - In this repository the line is absent; contributors use
    `cargo run -p edgezero-cli`.
  - For apps, the `version` is the same ref the include uses (Part B).
- **Rust tool options** replace the rust settings the earlier draft guessed.
  `targets` and `components` are documented options of the `rust` tool.
- **`min_version`** fails clearly on a mise too old for templated includes.

### Committed `mise.toml`

```toml
include = ["./mise/edgezero.toml"]

[tools]
"cargo:worker-build" = "{% set f = read_toml(path='crates/edgezero-test-harness/fixtures/request-fidelity/Cargo.toml') %}{{ f.package.metadata['request-fidelity']['worker-build'] }}"

[env]
_.path = ["crates/edgezero-adapter-cloudflare/node_modules/.bin"]
_.edgezero-env = { tools = true, manifest = "examples/app-demo/edgezero.toml" }

[task_config]
includes = []
```

- **Wrangler:** a `wrangler:install` task runs
  `npm install --no-save` in `crates/edgezero-adapter-cloudflare`. Its
  `sources` are the crate's `package.json` and its `outputs` are
  `node_modules/.package-lock.json`, and the Cloudflare tasks depend on it.
  `[deps.npm]` would do this automatically, but it stays inactive without a
  lockfile, and committing one would pin Wrangler more tightly than
  `package.json` does today. That is a separate decision.
- **Tasks:** this repository's own tasks are in `mise.toml`. **`mise/tasks/`**
  holds the shared tasks that only apps include (Part B).

### Tasks (this repository)

Adapter tasks use a `usage` spec that accepts `axum|fastly|cloudflare|spin`
and rejects anything else.

**Gates by verb and language.** Every gate is a verb, and each verb covers
every language the repository has. `mise run <verb>` runs all of its
languages; `mise run <verb>:<lang>` runs one. The language suffixes are
`rust`, `sh`, `js` (JS and MJS), `md`, `gha` (GitHub workflows and actions)
and `docs` (the VitePress site).

| Task | `rust` | `sh` | `js` | `md` | `gha` | `docs` |
| ---- | ------ | ---- | ---- | ---- | ----- | ------ |
| `fmt` / `fmt:check` | `cargo fmt --all` | `shfmt` | `prettier` | `prettier` | — | `prettier` (docs config) |
| `lint` | workspace `clippy -D warnings` | `shellcheck -x --severity=warning` on every tracked shell file | `eslint` with a root config extending `docs/eslint.config.js` | `prettier --check` only (no separate Markdown linter) | `actionlint`, then `zizmor --offline .github` | `eslint` |
| `check` | `check-features` and `check-spin-wasm`, plus the repo contract scripts (`check_*.sh`: shared dep pins, placeholder pins, legacy typed reads, outbound legacy API, native store and geo dependency contracts, adapter feature matrix) | `bash -n` on every shell file | `node --check` on every JS/MJS file | — | — | `vitepress build` |
| `test` | `cargo test --workspace --all-targets`, core doctests, and the isolated harness | the shell test suites: every `.github/actions/*/tests/run.sh` and `scripts/test_*.sh` | `node --test` on every `*.test.mjs` | — | — | — |

- **Coverage of today's CI:** every command CI runs today as a lint, check or
  test step is mapped to exactly one cell. `check_ci_gate_docs.sh` is
  extended to fail if a workflow runs a gate command that no task covers.
- **New tools, pinned like the others:**
  - `shfmt` and `shellcheck` go in `.tool-versions`.
  - `actionlint` and `zizmor` go in `.tool-versions` too, replacing the
    install scripts and runner downloads CI uses now.
  - `prettier` and `eslint` come from `docs/package-lock.json` through
    `read_json()`.
- **Today's narrower scopes widen:**
  - `shellcheck` runs on all tracked shell files, not only `scripts/`.
  - `eslint` runs on `scripts/` as well as `docs/`.
  - New findings are fixed in the one-time cleanup commit, or listed in the
    tools' own ignore files with a reason. They are never silently skipped.
- **Composite tasks:**
  - `mise run ci` = `fmt:check`, then `lint`, `check`, `test`, in that
    order, sequentially (parallel Cargo runs contend on its lock). The
    non-Cargo subtasks run in parallel with each other.
  - `mise run full` = `ci` plus `scripts/run_tests.sh`, which depends on
    the `edgezero-viceroy` tool.
- **Skipping work:** each subtask declares its files as `sources`, so a
  second run with nothing changed is skipped. For example, `lint:sh` reruns
  only after a shell file changed.
- **Old names stay as aliases:** `clippy` (`lint:rust`), `test-doc`,
  `check-features`, `check-spin-wasm` and `harness` stay available, so the
  commands in CLAUDE.md keep working.
- **Apps:** the shared app tasks add `edgezero:lint`, `edgezero:check` and
  `edgezero:test`, which only cover Rust and the manifest. An app adds its
  own languages by defining `lint:<lang>` and the like; the generated
  `mise.toml` shows the pattern.

**Per crate and adapter:**

| Task                            | Runs                                                       |
| ------------------------------- | ---------------------------------------------------------- |
| `test-crate <crate>`            | `cargo test -p <crate>`                                    |
| `adapter:test <adapter>`        | that adapter's contract and wasm tests, as in `adapter-wasm-tests` |
| `adapter:features`              | `scripts/check_adapter_feature_matrix.sh`                  |
| `integration <adapter> [suite]` | `scripts/test_integration.sh --adapter <adapter> --suite <suite>` |
| `smoke <kind> [adapter]`        | `scripts/smoke_test_{config,kv,secrets,config_key_override}.sh` |

**Demo app** (`examples/app-demo`): the shared app tasks from Part B, run with
`dir = "examples/app-demo"`: `demo:build`, `demo:serve`, `demo:deploy`,
`demo:provision`, plus `demo` (`cargo run -p edgezero-cli --features
demo-example -- demo`). `demo:deploy` needs credentials and is never part of a
composite task.

**Tooling:** `native:aws` (needs Docker), `native:celld`, `coverage`, `docs`,
`docs:lint`.

`mise tasks ls` lists all of them with descriptions.

### Running the real workflows: `ci-gates`

`mise run ci` runs the gate commands directly. It's fast, but it doesn't
exercise the workflow files themselves: job setup, matrices, `if:`
conditions, caching steps and `mise-action`. `mise run ci-gates` runs the
actual workflows locally with [`act`](https://github.com/nektos/act), in
Docker, as a pull request would trigger them.

- **What runs:** every job that runs on `pull_request` in `format.yml`,
  `test.yml`, `fastly-installer-check.yml` and `deploy-action.yml`, with
  every matrix entry. `mise run ci-gates:<workflow>` runs one workflow, and
  `mise run ci-gates -- -j <job>` runs one job.
- **What's skipped, and why:** each skip is listed in `.github/act/skip.txt`
  with a reason, and the task prints the list before it starts:
  - `codeql.yml`, which needs GitHub's code-scanning upload.
  - `deploy-docs.yml`, which runs on push only.
  - `axum-container.yml`, whose jobs pass images between jobs that build and
    run containers, one of them on arm64.
  - Any job that needs a real platform account or GitHub-only service. Jobs
    are added to the list only after they've been tried under `act`, never
    pre-emptively.
- **Pinned:**
  - `act` goes in `.tool-versions`, installed through mise's registry.
  - The runner image is pinned by digest in a committed `.actrc`
    (`-P ubuntu-latest=ghcr.io/catthehacker/ubuntu:act-24.04@sha256:…`).
  - On Apple Silicon, `.actrc` also sets
    `--container-architecture linux/amd64`, matching GitHub's runners.
- **Event:** a committed `.github/act/pull_request.json` gives the workflows
  a pull-request payload against `main`, so `if:` conditions and path
  filters behave as on a real PR. Path-filtered workflows such as
  `fastly-installer-check.yml` run only when their paths changed against
  `main`, as on GitHub. `--all` forces them.
- **Token:** `GITHUB_TOKEN` is passed from `gh auth token` when `gh` is
  signed in, otherwise from `MISE_GITHUB_TOKEN`, so `mise-action` and the
  `github:` backends aren't rate-limited. The value is never written to disk,
  and `act`'s output masks it.
- **Caches and artifacts:**
  - `act`'s built-in cache server backs `actions/cache`. Its data lives
    under `$XDG_CACHE_HOME/edgezero/act/`.
  - `--artifact-server-path` points to the same place, so
    `upload-artifact`/`download-artifact` work between jobs.
- **Docker-in-Docker:** the `native-aws-emulator` job needs Docker inside the
  job. The task mounts the host Docker socket only for that job (`act`'s
  `--container-daemon-socket`). This gives the job control of the host's
  Docker, so it's off by default and enabled with `--with-docker-jobs`.
- **Requirements:** Docker. `mise doctor project` gains an `act` check that
  Docker is running and the pinned image is pulled, with the pull command as
  its hint.
- **Results:** the task prints a pass/skip/fail table per workflow and job, and
  exits non-zero if any job failed. `act` exits 0 for a job it didn't run, so a
  pass needs the job's own success in the log.
- **Relation to `ci`:** `ci` stays the quick inner loop. `ci-gates` is the
  "will my PR pass" check before pushing. It is slow, so it's never part of
  another composite task.
- **Known limits:** `act` doesn't reproduce GitHub's hosted runner exactly:
  preinstalled software, service containers and some contexts differ.
  Differences found while making the jobs pass are fixed in the workflow
  when that's correct for GitHub too. Otherwise they're recorded in
  `skip.txt` or in the guide, never with `if: ${{ !env.ACT }}` scattered
  through workflows.

### Formatting

`mise run fmt` formats every language the repository has, in place.
`mise run fmt:check` runs the same tools in check mode, and CI runs it.

| Files                     | Tool and command                                      | Tracked files today |
| ------------------------- | ----------------------------------------------------- | ------------------- |
| Rust                      | `cargo fmt --all` (`-- --check` in check mode)        | workspace           |
| Shell (`*.sh`, `*.bash`)  | `shfmt -w` (`-d` in check mode), with `-i 2 -ci`      | 85                  |
| JS/MJS (`*.js`, `*.mjs`)  | `prettier --write` (`--check` in check mode)          | 26                  |
| Markdown (`*.md`)         | the same `prettier` run                               | 192                 |

- **Pins:**
  - `shfmt` is added to `.tool-versions` and to `mise/edgezero.toml`'s
    generated `[tools]`, through mise's registry.
  - `prettier` is installed as `"npm:prettier"`. Its version comes from
    `docs/package-lock.json` through `read_json()`, so the docs site and the
    repo-wide run use the same Prettier, with no second pin.
- **Config:**
  - Prettier gets a root `.prettierrc` matching `docs/.prettierrc`, and a
    root `.prettierignore`. The ignore file keeps every exclusion from
    `docs/.prettierignore`, including `docs/superpowers/` specs and plans,
    whose wrapped prose Prettier mangles. It also skips `target/`,
    `node_modules/`, generated and fixture files, Handlebars templates, and
    `CHANGELOG.md` if its format is release-tooling-owned.
  - `shfmt` options live in a root `.editorconfig` (`[*.sh]` section), so
    editors agree.
  - The ignore lists are settled during implementation by running check mode
    and reviewing each hit; anything whose bytes matter (fixtures, golden
    files, test inputs) is excluded instead of reformatted.
- **One-time reformat:** the first run reformats existing shell, JS and
  Markdown files. That lands as its own commit containing only formatter
  output, listed in `.git-blame-ignore-revs`, so reviews and `git blame` stay
  readable.
- **Shell safety:** after the reformat, `shellcheck` (existing CI step),
  `ci_tooling.test.mjs`, and the script test suites must pass unchanged.
  `shfmt` only changes whitespace and layout, but heredocs and embedded
  scripts are checked by those suites anyway.
- **Docs site:** `docs/package.json`'s `format` scripts keep working; they
  use the same version and config.
- **Apps:** the shared tasks don't include `fmt`. Formatting choices belong to
  each app.

### mise plugins: `edgezero-mise-plugins`

A new repository, `IABTechLab/edgezero-mise-plugins`, holds three plugins,
one per top-level folder. mise loads a plugin from the root of a git
repository or a zip, so each folder is published as a release zip,
`<plugin>-<version>.zip`, with a SHA-256 file. The plugins have their own
versions and are pinned by EdgeZero, not the other way round.

- **Pinning:** `mise/edgezero.toml` pins each plugin by release zip URL in
  `[plugins]`. An EdgeZero tag therefore selects exact plugin versions, and
  apps get them through the include.
- **This repository:** while developing, `mise.local.toml` can point
  `[plugins]` at a local checkout of `edgezero-mise-plugins`. The committed
  config always uses release zips.
- **`edgezero:link`** also links the plugins from
  `<path>/../edgezero-mise-plugins` when that checkout exists, and says so.
- **Tests and CI:** each plugin has a test project run by
  `edgezero-mise-plugins`' own CI on Linux and macOS, as mise's plugin
  docs recommend. That covers install, executable, environment, an
  unsupported platform, a missing checksum and a path with spaces.
- **Versions in Lua** are opaque strings. No plugin sorts or compares them
  (see "Version comparison").

#### `edgezero-viceroy` (tool plugin): the repaired Viceroy

- **Options:** the plugin is generic, and every EdgeZero-specific value comes
  in as tool options. `scripts/render_mise_shared.sh` writes them into
  `mise/edgezero.toml` from `patches/viceroy/pins.env`:

  ```toml
  edgezero-viceroy = { version = "0.23.0-edgezero.1", revision = "<sha>",
    source_sha256 = "<sha256>", lock_sha256 = "<sha256>",
    patch_url = "https://raw.githubusercontent.com/IABTechLab/edgezero/<ref>/patches/viceroy/0.23.0-body-readiness.patch",
    patch_sha256 = "<sha256>" }
  ```

  In this repository, `patch_url` is replaced by `patch_path`, the local
  file.
- **Hooks:**
  - **`Available`** returns only the requested version, because the version
    is fixed by the options.
  - **`PreInstall`** returns the GitHub source archive URL for `revision`,
    with `source_sha256`. mise downloads and verifies it, and records it in
    `mise.lock`.
  - **`PostInstall`** fetches and verifies the patch against
    `patch_sha256`, checks `Cargo.lock` against `lock_sha256`, applies the
    patch, and runs `cargo build --release --locked` with the project's
    Rust. Any mismatch raises an error; nothing continues with a missing
    checksum.
  - **`MiseInstallSatisfied`** rebuilds when the recorded patch hash or
    revision differs from the options.
  - **`EnvKeys`** sets `VICEROY_BIN` and adds the binary to `PATH` as
    `viceroy-repaired`. The stock `viceroy` stays as it is, per
    `patches/viceroy/README.md`.
- **`metadata.lua`:**
  - `depends = { "rust" }`.
  - `systemDependencies` lists `cc`, `pkg-config` and `make`, with package
    names for apt, dnf, brew and pacman, so a new machine reports or
    installs what's missing.
- **Replaces:**
  - The `viceroy:repaired` task.
  - The `ci_viceroy.sh` call in CI.
  - `full` and the Fastly tasks read `VICEROY_BIN` from the tool.
- **`ci_viceroy.sh` stays** as the documented manual path, and
  `ci_tooling.test.mjs` keeps passing.

#### `edgezero-env` (env plugin)

The env plugin from the Env section moves here unchanged.

#### `spin` (package manager plugin): Spin's own plugins

The Spin adapter runs `spin cloud key-value set` for `config push`, and the
guides use `spin cloud login`/`link`, which need Spin's `cloud` plugin.
Nothing installs it today.

- **`mise.plugin.toml`:** `[package-manager] requires = ["spin"]`,
  `supports_version_pins = true`, `os = ["linux", "macos"]`.
- **`PackageInstalled`** reads `spin plugins list --installed`.
- **`PackageInstall`/`PackageUpgrade`** run
  `spin plugins install <name> --version <v> --yes`, passing names through
  environment variables, never spliced into the command line.
- **`PackageUninstall`** runs `spin plugins uninstall <name>`.
- **Config:** `mise/edgezero.spin.toml` (the Spin profile) adds
  `[bootstrap.packages] "spin:cloud" = "<pinned>"`, with the version tracked
  in `.tool-versions` as `spin-cloud`.
- **Limit:** bootstrap packages install with
  `mise bootstrap packages apply`, not `mise install`. A doctor check,
  `spin-cloud`, reports when the plugin is missing or at another version,
  with that command as its hint.

### Doctor checks

`[doctor.checks]` in this repository's `mise.toml`, run by
`mise doctor project`:

| Check            | Command                                               | Hint                                     |
| ---------------- | ----------------------------------------------------- | ---------------------------------------- |
| `shared-pins`    | `scripts/render_mise_shared.sh --check`               | run the script and commit                |
| `wasm-targets`   | `rustup target list --installed` contains all three   | `mise install`                           |
| `viceroy`        | `$VICEROY_BIN` exists and the tool is installed       | `mise install`                           |
| `spin-cloud`     | Spin's `cloud` plugin is installed at the pinned version | `mise bootstrap packages apply`       |
| `spin-fixture`   | the fixture's `spin-cli` pin equals `.tool-versions`  | update the fixture pin                   |
| `docker`         | `docker info` (Linux and macOS only)                  | needed only for `native:aws`             |

`[doctor]` can't be shared through `include`, so apps get their own in Part B.

### Personal overrides

`.gitignore` gains `mise.local.toml`, which mise loads automatically, for
credentials and personal task overrides (for example remote builders).

### CI on mise

- **Setup:** every job uses `jdx/mise-action@v5`, pinned to a full commit SHA
  per `.github/zizmor.yml`, with a pinned mise version, `MISE_ENV=ci`, and
  `install_args` limited to the tools that job needs. `GITHUB_TOKEN` is
  passed so the `github:` backends aren't rate-limited.
- **Lockfile:** `mise.lock` is committed and generated with
  `mise lock --platform linux-x64,linux-arm64,macos-x64,macos-arm64`. CI runs
  `mise install --locked`, which fails for any tool not in the lockfile.
- **Cache downloads, not installs.** mise documents that a restored install
  cache is trusted without being checked against `mise.lock`. Following its
  CI guide, CI caches downloads, which mise does check.
- **`mise.ci.toml`** (loaded by `MISE_ENV=ci`) turns off prompts and sets the
  lockfile to strict mode.
- **Steps replaced:** the Rust and Node setup actions; the Wasmtime, Spin and
  celld downloads; the `worker-build` install; and the Viceroy builds. Each
  gate becomes `mise run <task>`.
- **Kept as they are:**
  - `fastly-installer-check.yml`.
  - The deploy actions and their tests.
  - The `wasm-bindgen-cli` step, because its version comes from
    `Cargo.lock`.
  - Docker for the AWS emulator job.
- **Migration in groups:** format/lint first, then native tests, then wasm,
  then integration. For each group, one run compares `mise ls --current` and
  the gate results with the old steps. The old steps are deleted only after
  it is green.
- **Existing checks:** `ci_tooling.test.mjs` and `check_ci_gate_docs.sh` learn
  to read `mise run` steps.

### Documentation

- A guide page, `docs/guide/mise.md`, covers install, trust, the task list,
  the repaired Viceroy, `mise.local.toml`, `mise doctor project`, profiles,
  and the minimum mise version.
- A second page, `docs/guide/mise-apps.md`, is the app integration guide
  (Part B), with sections:
  - Prerequisites: mise version, Docker for `ci-gates`, and trust.
  - Adding mise to an app with `tools sync --with-mise`, and what it writes.
  - Tool versions: inheriting, overriding, `rust-toolchain.toml`.
  - Shared tasks and config tracking.
  - Upgrading EdgeZero, and building against a local EdgeZero
    (link/unlink).
  - Deploying with preflight.
  - Troubleshooting.
  - A worked trusted-server example, with before/after `mise.toml` and
    `.tool-versions`.

  It's linked from the VitePress sidebar and `README.md`, and passes
  `lint:docs` and `fmt:check`.
- `README.md` gets a pointer. `CLAUDE.md` and `AGENTS.md` get one line under
  Build & Test Commands.

## Part B: apps

### What trusted-server shows

trusted-server is the reference app. Every feature below has to work for it.

- **Dependency:** EdgeZero through `[workspace.dependencies]` with
  `git = "https://github.com/IABTechLab/edgezero", tag = "v1.0.0"`.
- **Stale tools,** as listed under Problem.
- **Rust pinned twice:** `rust-toolchain.toml` and `.tool-versions`.
- **Own tools:** `awscli`, `terraform`, and `wrangler` as a mise tool.
- **A hand-written `mise.toml`** with about 25 tasks, a comment that `spin`
  resolves to Spinnaker, and cargo aliases per adapter.
- **Its own CLI (`ts`)** matches exhaustively on `edgezero_cli::args::Command`.
- **Its own CI pin check,** `scripts/check-ci-node-pin.mjs`.

**Rule:** no feature assumes an app was generated. Inputs come from
`edgezero.toml`, the app's `Cargo.toml`, and the app's `mise.toml`.

### The include line

An app adds one line to its `mise.toml`:

```toml
include = ["{% set c = read_toml(path='Cargo.toml') %}{% set d = c.workspace.dependencies['edgezero-cli'] %}{% if d.path is defined %}{{ d.path }}/../../mise/edgezero.toml{% else %}{% if d.tag is defined %}{% set r = d.tag %}{% elif d.rev is defined %}{% set r = d.rev %}{% elif d.branch is defined %}{% set r = d.branch %}{% else %}{% set r = 'main' %}{% endif %}git::{{ d.git | trim_end(pat='.git') }}.git//mise/edgezero.toml?ref={{ r }}{% endif %}"]
```

That template was tested against all six dependency forms (see Status).

- **Input:** the `edgezero-cli` entry in the app's root
  `[workspace.dependencies]`, where trusted-server has it. An app that
  declares it elsewhere edits one path in each template; the app guide shows
  the variant for a plain `[dependencies]` entry.
- **What it follows:**
  - A tag, rev or branch gives `git::<url>.git//mise/edgezero.toml?ref=<ref>`.
  - A fork's `git` URL is used as is.
  - A `path` dependency includes `<path>/mise/edgezero.toml` from the local
    checkout. No separate setting is needed for local development.
- **What the app gets:** the tool versions EdgeZero tested, the tool
  mappings (so `spin` is Fermyon's), the bundled `edgezero` CLI at the same
  ref, `VICEROY_BIN`, and `min_version`. Moving trusted-server from `v1.0.0`
  to `v1.1.0` in `Cargo.toml` moves all of them, with no other edit.
- **Overrides:** anything the app sets itself wins. An app line
  `fastly = "16.0.0"` beats the included `17.3.0`. The app's own tools
  (`awscli`, `terraform`) are listed as usual.
- **Rust and `rust-toolchain.toml`:** an app with a `rust-toolchain.toml` adds
  a `rust` entry to its own `[tools]` that reads the channel from that file. The
  app's entry wins over the included `rust`, so the app keeps one Rust pin, and
  the deploy actions read the same file.
- **Lockfile:** included tools are locked in the app's own `mise.lock`.
- **Caching and trust:**
  - mise caches the included file. A tag or branch is refreshed after
    `fetch_remote_versions_cache` by `mise install`, `use` or `upgrade`; shell
    activation uses the cached copy.
  - The include runs with the app's trust, so an untrusted app never fetches
    it.
  - Paranoid mode needs a full commit SHA, so an app that uses paranoid mode
    pins `rev = "<40-char sha>"` in `Cargo.toml`.
- **No ref:** an EdgeZero dependency with no tag, rev or branch includes
  `main`, matching what cargo resolves. `tools check` warns that this moves.

### Shared tasks

Apps add the shared tasks with the same ref:

```toml
[task_config]
includes = ["<same template as include, ending in //mise/tasks?ref=<ref>>"]
```

(`[task_config]` is not allowed inside an included file, so this line lives
in the app's own `mise.toml`.) The tasks live in `mise/tasks/` as file tasks
with `usage` specs, so they need no generation step:

| Task                            | Does                                                          |
| ------------------------------- | ------------------------------------------------------------- |
| `edgezero:build <adapter>`      | the manifest's `[adapters.<id>.commands].build` if set, otherwise the CLI's `build` |
| `edgezero:serve <adapter>`      | same pattern for `serve`                                      |
| `edgezero:deploy <adapter>`     | same pattern for `deploy`, after `edgezero:preflight`         |
| `edgezero:provision <adapter>`  | `provision`                                                   |
| `edgezero:config-push <adapter>`| the app CLI's `config push`                                   |
| `edgezero:check`                | config tracking (below)                                       |
| `edgezero:preflight <adapter>`  | safer deploys (below)                                         |
| `edgezero:upgrade [<tag>]`      | upgrade (below)                                               |
| `edgezero:link <path>` / `unlink` | local EdgeZero (below)                                      |

- **Adapter choices** come from the manifest. The `usage` spec's completion
  lists `[adapters.*]` from `edgezero.toml`, and a task given an adapter the
  manifest doesn't declare fails with the declared list.
- **Which CLI:** tasks that need the app's typed config (`config-push`,
  preflight's diff) call `$EDGEZERO__TASKS__APP_CLI`, set in the app's `[env]`
  (`ts` for trusted-server). Everything else calls the bundled `edgezero`.
- **App tasks win:** a task with the same name in the app's own config takes
  precedence. trusted-server keeps `test-build-digest`, `clippy-codegen`,
  `install-cli`, and its cargo aliases.

### Config tracking

`edgezero:check` validates the config every time it runs:

- **Runs:**
  - `edgezero config validate --manifest $EDGEZERO_MANIFEST`. Every task that
    calls a CLI uses that manifest.
  - `edgezero tools check`, and `tools check --ci` with GitHub workflows.
  - Any commands in `$EDGEZERO__TASKS__CHECK_EXTRA` (the app's own validators).
- **Who depends on it:** `build`, `serve`, `deploy` and `config-push`.

### Env

- **Repository `[env]`:** `PATH` for Wrangler, `VICEROY_BIN`, and
  `EDGEZERO_*` defaults scripts read today.
- **Credentials:**
  - They go in `mise.local.toml`.
  - Their names are listed under `redactions` in each project's own
    `mise.toml`. `redactions` can't come through `include`.
  - The committed files never hold a value.
- **Provision-written env files are not loaded.** That covers
  `.edgezero/.env`, `.dev.vars` and Spin runtime config. `edgezero serve`
  passes them only to the child process, with existing-env-wins rules.
- **Manifest variables:** `[env]` keys can't be templated, so mise can't
  turn `[[environment.variables]]` into variables by itself. One small env
  plugin does it, `edgezero-env`, in `edgezero-mise-plugins`:
  - **Hook:** `MiseEnv` runs `edgezero env --format json` and returns the
    variables with `watch_files` set to `edgezero.toml` and the typed config,
    and `redact` for listed names.
  - **Configuration:** the shared config declares it under `[plugins]`, at
    the same ref, and apps configure it with
    `_.edgezero-env = { tools = true, adapter = "fastly" }`.
  - **What `edgezero env` prints:** only entries with a literal `value`.
    Never `env =` references or `[[environment.secrets]]`. Adapter-scoped
    entries only for the requested adapter.
  - **Invalid manifest:** the hook logs it and returns nothing. It never
    breaks the shell prompt.

### `edgezero tools check` and `tools sync`

New commands of the bundled CLI (see Compatibility for how they're added).

- **`tools check`** compares each tool the app actually resolves (from
  `mise ls --current --json`, falling back to `.tool-versions` without mise)
  with the versions in the EdgeZero source that the include points at. It
  reports one of:
  - `ok`.
  - `older`, `newer`, or `unknown` (not SemVer).
  - `override` (the app pins it on purpose, in `mise.toml`).
  - `missing`.
  - `toolchain-conflict` (`rust-toolchain.toml` against another Rust pin).
  - `floating ref` (a branch or no ref).

  It supports `--format json` and `--strict`.
- **`tools check --ci`** reports workflow jobs that compile Rust, build
  npm, or run a platform CLI before a step pins that tool. It parses the
  workflows as YAML, follows local composite actions, and tracks Rust, Node,
  Fastly and Spin separately. A setup step counts only when it names a version.
  This generalizes trusted-server's `check-ci-node-pin.mjs`. `edgezero:check`
  runs it when `.github/workflows` exists.
- **`tools sync`** has two jobs:
  - It writes the resolved versions into `.tool-versions`, for the deploy
    actions and for people without mise. With `--rust-toolchain`, it also
    updates `rust-toolchain.toml`.
  - With `--with-mise`, it adds the include line, the `[task_config]` line,
    the plugin config and `[doctor.checks]` to an app's `mise.toml`, without
    overwriting what is there. Anything it can't merge is printed instead.

  It supports `--dry-run`.
- **Version comparison** happens in Rust with the `semver` crate: a leading
  `v` is ignored, SemVer precedence applies (`1.0.0-rc.1` is older than
  `1.0.0`), and anything else is `unknown`. Nothing compares versions in
  Lua or Tera.

### Doctor checks for apps

`tools sync --with-mise` adds `[doctor.checks]` to the app's `mise.toml`:

- `edgezero-include` passes when the include resolves (`mise config ls`).
- `edgezero-tools` runs `edgezero tools check --strict`.
- `edgezero-manifest` runs `edgezero config validate` on `$EDGEZERO_MANIFEST`.
- `rust-toolchain` reports a `toolchain-conflict`.
- `linked` reports when an `edgezero:link` is active.

### Per-adapter profiles

mise loads `mise.<env>.toml` when `MISE_ENV=<env>` is set.

- **This repository and the shared config** provide profiles
  `fastly`, `cloudflare`, `spin` and `axum`.
  - They live in the repository as `mise/edgezero.<adapter>.toml`.
  - Apps reference them with a second templated include:
    `…//mise/edgezero.{{ get_env(name='MISE_ENV', default='all') }}.toml`.
    The `all` file pulls in every adapter.
- **Effect:** each profile lists only its adapter's tools.
  `MISE_ENV=fastly mise install` installs the Fastly CLI and Viceroy, not
  Spin, Wasmtime, Wrangler or celld.
- **Base file:** `mise/edgezero.toml` keeps `rust`, `node` and the CLI.
- **This repository** adds `ci`.

### Safer deploys

`edgezero:deploy <adapter>` depends on `edgezero:preflight <adapter>`, which
runs, in order:

1. `edgezero:check`.
2. `$EDGEZERO__TASKS__APP_CLI config diff --manifest $EDGEZERO_MANIFEST
   --adapter <id>` against the live store,
   with credentials masked. If anything changed, the `confirm` prompt runs,
   unless `--yes` is passed or `CI=true` with `EDGEZERO__TASKS__DEPLOY_APPROVED=1`.
3. A check that the adapter's `.<adapter>.toml.edgezero-lock` matches the
   manifest.
4. Printing the target: service, account, environment.
5. A refusal while `edgezero:link` is active, unless `--allow-linked` is
   passed.

### Upgrade

`edgezero:upgrade [<tag>]` runs these steps and stops at the first failure:

1. Checks that the working tree is clean.
2. Chooses the target tag: the remote's tags, kept when they parse as
   SemVer after the `v` is stripped, with pre-releases only under `--pre`,
   highest by SemVer. The comparison is done by the bundled CLI
   (`edgezero tools latest`).
3. Rewrites `tag = "…"` on the `edgezero-*` entries in the app's
   `[workspace.dependencies]` with `toml_edit`, keeping formatting. Path and
   fork entries are reported and left alone.
4. Runs `cargo update` for the EdgeZero packages. That is the only Cargo
   command touching dependencies, and nothing reads its lockfile output.
5. Runs `mise install`. The include follows the new tag, and so do the tools
   and the CLI.
6. Runs `edgezero:check` and `edgezero tools sync` (writing `.tool-versions`).
7. Prints the `CHANGELOG.md` "Breaking" and "Added" entries between the two
   tags, read from the cached include checkout.
8. Lists the changed files. Nothing is committed.

`--dry-run` runs steps 1 to 3 and 7 without writing.

### Building against a local EdgeZero

**`edgezero:link <path>`** makes the app build and run against a local
EdgeZero checkout:

1. Refuses on a dirty working tree unless `--allow-dirty` is passed. Linking
   the same path again does nothing; linking a different path asks for
   `unlink` first.
2. Saves the app's `.tool-versions` and `rust-toolchain.toml` (when present)
   to `.edgezero/link-backup/`, in the git-ignored `.edgezero/` directory.
3. Rewrites every `edgezero-*` entry in `[workspace.dependencies]` from
   `git`/`tag` to `path = "<path>/crates/<crate>"` with `toml_edit`, keeping
   formatting. Each old value stays in a trailing `# edgezero:link was …`
   comment, so an entry that isn't a one-line inline table stops the link
   before anything is written.
4. Rewrites the app's `.tool-versions` to match `<path>/.tool-versions` for
   every tool EdgeZero pins. App-only tools (`awscli`, `terraform`), their
   order and comments stay.
5. Sets `rust-toolchain.toml`'s `channel` to the linked Rust version, when the
   app has that file.
6. Runs `mise install`, then `edgezero:check`.
7. Prints every file and line it changed.

The include template sees `path` and switches to the local
`mise/edgezero.toml`, so tools, tasks and the env plugin follow the checkout.

**`edgezero:unlink`** reverses it:

- **Restores:** `Cargo.toml` from the trailing comments, then
  `.tool-versions` and `rust-toolchain.toml` from the backup, which it then
  deletes.
- **Refreshes:** runs `cargo update` for the EdgeZero packages and
  `mise install`.
- **Refuses** when the backup is missing or the files changed since linking.
  `--force` restores anyway.

**Safety:**
- Every shared task prints `linked to <path>` while a link is active.
- Preflight refuses to deploy.
- `edgezero:check` fails when `CI=true`, unless `--allow-linked` is passed.
  Preflight passes its own flag on.

### Generated apps

- **`edgezero new`** writes `.tool-versions` as before, with versions now
  read from the embedded `.tool-versions` (next section).
- With `--mise`, it also writes a `mise.toml` with the include line, the
  `[task_config]` line, the plugin config, `redactions` and
  `[doctor.checks]`.
- `edgezero-cli` goes into `[workspace.dependencies]` so the include
  template's default path works.

### One pin source for `edgezero new`

- A new module, `edgezero-adapter::tool_versions`, embeds the repository's
  `.tool-versions` with `include_str!`. Git dependencies check out the whole
  repository, so the file is present; if the crates are ever published, a
  `build.rs` copies it into `OUT_DIR`.
- **`AdapterBlueprint::tool_pins` keeps its name, type and meaning.** A
  `"name version"` entry is used as written, so third-party adapters are
  unaffected. A bare `"name"` entry takes its version from the embedded
  file.
- **The four in-repo adapters** switch to bare names.
- **Tests:** the drift test becomes "every named tool has a pin", and a test
  fails when `mise/edgezero.toml` and `.tool-versions` differ.

## Compatibility

Nothing in this design breaks existing code, commands, output or apps.

- **`AdapterBlueprint`:** no field changes; one extra entry form.
- **`edgezero_cli::args::Command` is not changed.**
  - It isn't `#[non_exhaustive]`, and trusted-server matches on it
    exhaustively.
  - The new `env` and `tools` commands get their own parser, `ToolingCli`.
    `main.rs` uses it when the first argument is `env` or `tools`; otherwise
    `Args::parse()` runs as today.
  - `--help` lists them through `after_help`. That is the only change to
    existing output.
- **New public API only:** `run_env`, `run_tools_check`, `run_tools_sync`
  and `run_tools_latest`, with `#[non_exhaustive]` argument structs.
- **Existing app CLIs** stay as they are. Shared tasks call the bundled
  `edgezero` for `env` and `tools`, and the app CLI only for commands it
  already has.
- **No behavior change** in `build`, `serve`, `deploy`, `new` (same output
  without `--mise`), `config *` or the deploy actions.
- **No new files** unless asked for, through `edgezero new --mise` or
  `tools sync --with-mise`.

## Risks and open questions

- **Release assets and tags.** The `github:` backends must match each
  project's release file names on Linux and macOS, and its `v`-prefixed tags.
  The dry run only resolved versions; a real install on Linux is the first
  implementation step.
- **Templated include across mise versions.** Tested on 2026.12.9;
  `min_version` enforces it.
- **`[workspace.dependencies]` assumption.** The include template reads one
  location. Apps that declare `edgezero-cli` elsewhere edit the template.
  `doctor` reports a template that fails to render.
- **Generated versions file.** `mise/edgezero.toml` repeats the versions in
  `.tool-versions`. A test and a doctor check keep them equal, but a release
  tagged without regenerating would ship stale versions. The release
  checklist runs the check.
- **Floating refs.** A branch, or no ref, makes the include move with the
  branch. `tools check` and `doctor` warn.
- **Source archive bytes.** `edgezero-viceroy` verifies GitHub's source
  archive against a pinned SHA-256. If GitHub ever changes the archive's
  bytes, the install fails loudly, and `pins.env` gets the new hash after a
  review.
- **A separate plugins repository** means two places to release. EdgeZero
  pins plugin versions, so a plugin release never changes an existing
  EdgeZero tag's behavior.
- **Spin plugin installs** are machine-wide and run through `mise bootstrap`,
  not `mise install`. The doctor check makes the gap visible.
- **`[deps]` and daemons are experimental.** `[deps.npm]` was considered in
  this repository, and daemons are not used. If `[deps]` changes, the
  fallback is a `wrangler:install` task with `sources`/`outputs`.
- **Env plugin trust.** `[plugins]` needs `mise trust`. The guide says so,
  and `doctor` reports an untrusted config.
- **CI migration.** Done in groups, with a comparison run each.
- **GitHub rate limits.** CI passes `GITHUB_TOKEN`. The guide shows
  `MISE_GITHUB_TOKEN` for local use.
- **`act` fidelity.** Some jobs may behave differently in `act` than on
  GitHub. Each difference is fixed or listed with a reason. `ci-gates`
  doesn't replace GitHub CI.
- **`act` and Docker resources.** The full matrix is heavy: many containers
  and large images. The guide documents running a single workflow or job.
- **Deploy tasks** reach real accounts. They are never part of composite
  tasks, and preflight prints the target.

## Verification

1. **Fresh install.** In a clean `HOME`, `mise install` installs every tool,
   and `mise doctor project` passes. `spin --version` reports Fermyon 4.3.1,
   and `rustup target list --installed` includes the three wasm targets.
2. **Gates.** `mise run ci` passes. `mise install` builds the repaired Viceroy, then
   `mise run full`, passes.
3. **Per adapter.** `adapter:test`, `demo:build` and `demo:serve` run, and a
   request to the served root returns 200.
3c. **`ci-gates`.**
    - `mise run ci-gates` runs every non-skipped `pull_request` job and
      matrix entry and prints the result table.
    - Its results match the GitHub run of the same commit.
    - A job forced to fail locally makes the task exit non-zero.
    - `skip.txt` gives a reason for every skipped job.
3b. **Gates by language.**
    - Each `<verb>:<lang>` cell runs the documented command.
    - `mise run ci` runs the same commands as today's workflows, and
      `check_ci_gate_docs.sh` finds no uncovered gate.
    - A second `mise run lint` with no changes skips every subtask.
3a. **Formatting.**
    - `mise run fmt:check` passes after the one-time reformat commit.
    - It fails on a misformatted `.sh`, `.mjs` and `.md` fixture.
    - Files under `docs/superpowers/` are never changed by `mise run fmt`.
    - `shellcheck` and the script test suites pass after the reformat.
4. **Shared pins.** Changing a version in `.tool-versions` without
   regenerating `mise/edgezero.toml` fails the test and the doctor check.
5. **Include template.** It renders for a tag, rev, branch, fork, no ref and
   a path, in a fixture app under
   `crates/edgezero-test-harness/fixtures/mise-app/`. The path form loads the
   local file.
6. **trusted-server, on a branch:**
   - Adding the include and the task include gives EdgeZero's tool versions
     for the tag it depends on, its own overrides still win, and a `rust`
     entry that reads `rust-toolchain.toml` gives mise and the deploy actions
     the same Rust.
   - `mise tasks ls` shows the `edgezero:*` tasks next to its own.
   - `edgezero:upgrade --dry-run` lists the right `Cargo.toml` edit, and
     `edgezero:link ../edgezero` sets its `.tool-versions` and
     `rust-toolchain.toml` to the checkout's versions, and `unlink`
     round-trips `Cargo.toml`, `.tool-versions` and `rust-toolchain.toml`
     byte for byte.
   - `tools check --ci` reports no job, because each pins its tools first.
7. **Config tracking.** `edgezero:build` runs `edgezero:check` every time, on
   the manifest `EDGEZERO_MANIFEST` names. An invalid manifest stops the build.
8. **Env plugin.** Editing a manifest value changes `mise env` on the next
   prompt. A secret never appears. An invalid manifest leaves the prompt
   working.
9. **Preflight.** It stops on a lock mismatch, refuses while linked, and
   masks credentials. Tests use fake CLIs, with no network or accounts.
10. **Compatibility.**
    - A blueprint with versioned `tool_pins` produces the same
      `.tool-versions` as before.
    - Every existing subcommand's `--help` matches `main`.
    - trusted-server's `ts` builds unchanged against the branch.
11. **CI.** Each migrated group reports the same tool versions and gate
    results as the old steps before they're deleted. `actionlint` and zizmor
    pass.
12. **Unchanged suites.** `fastly-installer-check`, `deploy-core/tests/run.sh`,
    `ci_tooling.test.mjs` and `check_ci_gate_docs.sh` pass.
