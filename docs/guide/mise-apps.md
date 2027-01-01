# mise for EdgeZero apps

An app that depends on EdgeZero can get EdgeZero's tested tool versions, the
bundled `edgezero` CLI and shared `edgezero:*` tasks through mise, at the same
EdgeZero version its `Cargo.toml` uses. When you move the app to a new
EdgeZero tag, the tools, the CLI and the tasks move with it.

Nothing here is required. Apps without mise keep working, and nothing changes
until you add the lines below.

## Quick start

Your `edgezero-cli` dependency must point at a tag, branch or commit that
contains `mise/edgezero.toml`. `v1.1.0` and earlier don't, and mise stops with an
error in that directory when an include is missing, so move the app to a newer
tag first.

```sh
edgezero tools sync --with-mise   # adds the includes, the setting they need and doctor checks to mise.toml
mise trust && mise install
mise doctor project
mise run edgezero:check
```

`edgezero new --mise` does the same for a new app.

On a fresh clone, provision first any adapter whose manifest is not committed,
such as Spin's `spin.toml`: `mise run edgezero:provision spin -- --local`.
`edgezero:check`, and every task that runs it, needs that file.

## The include line

```toml
include = ["{% set c = read_toml(path='Cargo.toml') %}{% set d = c.workspace.dependencies['edgezero-cli'] %}{% if d.path is defined %}{{ d.path }}/../../mise/edgezero.toml{% else %}{% if d.tag is defined %}{% set r = d.tag %}{% elif d.rev is defined %}{% set r = d.rev %}{% elif d.branch is defined %}{% set r = d.branch %}{% else %}{% set r = 'main' %}{% endif %}git::{{ d.git | trim_end(pat='.git') }}.git//mise/edgezero.toml?ref={{ r }}{% endif %}"]
```

It reads the `edgezero-cli` entry in your root `[workspace.dependencies]`:

| `edgezero-cli` entry                       | mise includes                           |
| ------------------------------------------ | --------------------------------------- |
| `git = …, tag = "v1.2.0"`                  | `mise/edgezero.toml` from that tag      |
| `git = …, rev = "<sha>"`                   | the same file at that commit            |
| `git = …, branch = "dev"`                  | the branch (moves; `tools check` warns) |
| `git = …` only                             | `main` (moves; `tools check` warns)     |
| a fork's `git` URL                         | the fork's file                         |
| `path = "../edgezero/crates/edgezero-cli"` | your local checkout's file              |

If your app declares `edgezero-cli` in a plain `[dependencies]` table instead,
change `c.workspace.dependencies` to `c.dependencies` in all three templates: the
config include, the task include and the bundled CLI version under `[tools]`.
`edgezero:upgrade` and `edgezero:link` work only with `[workspace.dependencies]`.

The included file sets EdgeZero's tool versions, the tool mappings (so `spin`
is Fermyon's Spin, not Spinnaker) and `min_version`. Anything your own
`mise.toml` sets wins: `fastly = "16.0.0"` beats EdgeZero's pin.

### Rust and `rust-toolchain.toml`

If your app has a `rust-toolchain.toml`, make it the app's only Rust pin by
reading the version from it in `mise.toml`:

```toml
[tools]
rust = { version = "{% set t = read_toml(path='rust-toolchain.toml') %}{{ t.toolchain.channel }}", components = ["rustfmt", "clippy"], targets = ["wasm32-wasip1"] }
```

List the components and targets your app needs: this entry replaces EdgeZero's
`rust`, including its three wasm targets. mise and the deploy actions then use
the same compiler, and `edgezero tools check` reports `rust` as `override` while
it differs from EdgeZero's.

Without this entry, EdgeZero's `rust` wins. mise sets `RUSTUP_TOOLCHAIN`, which
rustup ranks above `rust-toolchain.toml`. mise's
`idiomatic_version_file_enable_tools` setting doesn't change that: a version in
any `mise.toml`, including an included one, still ranks above the file.

## Shared tasks

```toml
[task_config]
includes = ["<the same template, ending in //mise/tasks?ref={{ r }}>"]

[settings]
experimental = true
```

`edgezero tools sync --with-mise` writes the include, the task include and the
setting for you. mise treats loading tasks from a git repository as
experimental: without the setting, it prints a warning and lists no
`edgezero:*` tasks.

| Task                                      | Does                                                                                            |
| ----------------------------------------- | ----------------------------------------------------------------------------------------------- |
| `edgezero:build <adapter>`                | `edgezero build`, after `edgezero:check`                                                        |
| `edgezero:serve <adapter>`                | `edgezero serve`, after `edgezero:check`                                                        |
| `edgezero:provision <adapter>`            | `edgezero provision`, after `edgezero tools check`                                              |
| `edgezero:config-push <adapter>`          | `$EDGEZERO__TASKS__APP_CLI config push`, after `edgezero:check`                                 |
| `edgezero:deploy <adapter>`               | `edgezero deploy`, after `edgezero:preflight`; [not for every Fastly app](#deploying-to-fastly) |
| `edgezero:preflight <adapter>`            | link check, config diff with confirmation, target                                               |
| `edgezero:check`                          | `config validate`, `tools check`, `tools check --ci`, your extras; fails in CI while linked     |
| `edgezero:upgrade [tag]`                  | moves the `edgezero-*` tags, then `cargo update`, `mise install`, sync, check                   |
| `edgezero:link <path>`, `edgezero:unlink` | build against a local EdgeZero checkout, and back                                               |

Tasks reject an adapter that `edgezero.toml` doesn't declare. A task with the
same name in your own `mise.toml` takes precedence.

Settings, in your `[env]`:

| Variable                       | Default                 | Use                                                        |
| ------------------------------ | ----------------------- | ---------------------------------------------------------- |
| `EDGEZERO__TASKS__CLI`         | `edgezero`              | the `edgezero` binary the tasks run                        |
| `EDGEZERO__TASKS__APP_CLI`     | `$EDGEZERO__TASKS__CLI` | your app's CLI, for `config push` and `config diff`        |
| `EDGEZERO_MANIFEST`            | `edgezero.toml`         | the manifest every task uses                               |
| `EDGEZERO__TASKS__CHECK_EXTRA` |                         | a command `edgezero:check` also runs (your own validators) |

The tasks remove the `EDGEZERO__TASKS__*` settings before they build, serve,
provision, push config or deploy, so your app never sees them.

To use another manifest, set `EDGEZERO_MANIFEST`; don't pass `--manifest` after
`--`. The tasks already pass it, so the command would refuse the second one.

The bundled `edgezero` can't push or diff an app's typed config, so without
`EDGEZERO__TASKS__APP_CLI`, `edgezero:config-push` fails and
`edgezero:preflight` skips the config diff and says so. Preflight runs
`$EDGEZERO__TASKS__APP_CLI config diff --manifest $EDGEZERO_MANIFEST --adapter <adapter> --exit-code`
and reads only the exit code: `0` is no changes, `1` is changes to confirm, and
anything else stops the deploy. The CLI `edgezero new` generates already works this way. In CI
(`CI=true`), changes need `--yes` or `EDGEZERO__TASKS__DEPLOY_APPROVED=1`.

`edgezero:upgrade` moves every dependency in `[workspace.dependencies]` that
comes from the same repository as `edgezero-cli`. It stops, without changing
anything, when one of them isn't pinned by tag or when a workspace member pins
EdgeZero itself instead of using `workspace = true`. Without a tag it never moves
to an older version; name the tag to do that.

### Deploying to Fastly

A Fastly app that declares a Config, KV or Secret Store can only be deployed
from a packaged application release, and `edgezero:deploy` has no option for one.
It stops with `managed Fastly deployment requires --application-release`. Use the
[deploy actions](./deploy-github-actions.md), or package a release and run
[`edgezero deploy --application-release`](./adapters/fastly.md#deployment) yourself.

`edgezero:deploy` covers Fastly apps without stores, and the other adapters.

## The bundled CLI

`tools sync --with-mise` adds the CLI as a mise `cargo:` tool, from the same git
URL and at the same ref as your `edgezero-cli` dependency, so a fork builds its
own CLI:

```toml
[tools]
"cargo:https://github.com/IABTechLab/edgezero" = { version = "<template: tag:…>", crate = "edgezero-cli", locked = true }
```

The first install compiles it (about a minute and a half on a laptop). If you
later move the dependency to another repository, change the URL here too:
`edgezero tools check` reports `other remote` until they match.

## Tooling commands

| Command                                                            | Does                                                                                                                                                     |
| ------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `edgezero tools adapters [--manifest PATH]`                        | each adapter in the manifest, a tab, and the path of its own manifest                                                                                    |
| `edgezero tools check [--strict] [--format json]`                  | compares your tools with EdgeZero's pins: `ok`, `older`, `newer`, `unknown`, `override`, `missing`, `toolchain-conflict`, `floating ref`, `other remote` |
| `edgezero tools check --ci`                                        | finds workflow jobs that run cargo, npm or a platform CLI before a step pins that tool's version                                                         |
| `edgezero tools sync [--rust-toolchain] [--with-mise] [--dry-run]` | writes EdgeZero's versions into `.tool-versions` (and `rust-toolchain.toml`), and the mise lines into `mise.toml`, keeping what is already there         |
| `edgezero tools latest [--remote URL] [--pre]`                     | the highest SemVer tag                                                                                                                                   |
| `edgezero tools upgrade [tag] [--pre] [--dry-run]`                 | the Cargo.toml half of `edgezero:upgrade`                                                                                                                |
| `edgezero tools link <path>`, `tools unlink`                       | the Cargo.toml and tool-file half of `edgezero:link`                                                                                                     |
| `edgezero env [--adapter A] [--format json]`                       | the manifest's literal `[[environment.variables]]`                                                                                                       |

Versions are compared by SemVer, with a leading `v` ignored. Anything that
isn't SemVer is reported as `unknown`, never guessed.

`tools check --ci` reads each job's steps in order, including your own composite
actions, and tracks Rust, Node, Fastly and Spin separately. A tool is pinned by
`jdx/mise-action` or `mise install` (see below), `actions/setup-node`, `dtolnay/rust-toolchain`,
`actions-rust-lang/setup-rust-toolchain`, `rustup toolchain install`,
`fastly/compute-actions/setup` or `fermyon/actions/spin/setup`, when that step
names a version. `stable`, `latest` and `lts/*` are not versions.

`mise install node@26.15.0` pins Node. For a tool named without a version, and for
an install that names no tools, the version has to come from your mise config,
your `.tool-versions` or the EdgeZero include. `mise.local.toml` and your personal
config don't count, because CI doesn't have them.

It recognizes a command only at the start of a line or after `&&`, so
`VAR=1 cargo build` and commands inside your scripts are not seen. It doesn't
evaluate a step's `if:`. A workflow that isn't valid YAML is an error, with or
without `--strict`.

## Building against a local EdgeZero

```sh
mise run edgezero:link ../edgezero
# … work on both …
mise run edgezero:unlink
```

`edgezero:link`:

1. Refuses on uncommitted changes, unless you pass `--allow-dirty`.
2. Backs up `.tool-versions` and `rust-toolchain.toml` to `.edgezero/link-backup/`,
   and records there what it wrote.
3. Points every git `edgezero-*` dependency in `[workspace.dependencies]` at
   `<path>/crates/<crate>`, and keeps the old value in a `# edgezero:link was …`
   comment. Each one has to be on a single line, as `name = { git = … }`, and your
   crates have to use `workspace = true`. Otherwise it stops before changing
   anything and names the entries to fix.
4. Runs the linked checkout's `tools sync --rust-toolchain`, so your tool
   versions match that checkout.
5. Runs `mise install` and `edgezero:check`, then lists the changed files.

The include follows the path dependency, so the tools and tasks come from the
local checkout too. The bundled CLI doesn't: mise can't build a `cargo:` tool from
a path, so while you're linked it comes from EdgeZero's `main`. To use the
checkout's own CLI, build it and point `EDGEZERO__TASKS__CLI` at the binary:

```sh
cargo build --manifest-path ../edgezero/Cargo.toml -p edgezero-cli
export EDGEZERO__TASKS__CLI="$PWD/../edgezero/target/debug/edgezero"
```

`edgezero:preflight` refuses to deploy while you're linked, and with `CI=true`
`edgezero:check` and the tasks that run it fail, because they would test your local
checkout instead of the EdgeZero version you pinned. Pass `--allow-linked` to
`edgezero:check`, `edgezero:preflight` or `edgezero:deploy` to go ahead anyway.

`edgezero:unlink` restores the original `Cargo.toml` lines and
tool files exactly, removes a tool file that linking created, then runs
`cargo update` and `mise install`. If you edited a linked dependency or a tool file
in the meantime, it stops before changing anything and names it; `--force`
discards those edits. Other changes to `Cargo.toml` are kept.

## Manifest variables in your shell

The `edgezero-env` mise plugin exports `edgezero.toml`'s literal variable
values:

```toml
[env]
_.edgezero-env = { tools = true, adapter = "fastly" }
```

It exports only entries with a literal `value`, never `env =` references or
secrets. A broken manifest exports nothing and doesn't break your prompt. To
hide a value in mise's output, list its name under `redactions`.

## Worked example: trusted-server

trusted-server depends on EdgeZero by tag in `[workspace.dependencies]`, has its
own `ts` CLI, declares stores and pins Rust in `rust-toolchain.toml`.

1. Move the `edgezero-*` dependencies to a tag that contains
   `mise/edgezero.toml` (see [Quick start](#quick-start)).
2. Run `edgezero tools sync --with-mise --dry-run` and review the output, then
   run it without `--dry-run`.
3. Keep trusted-server's own tools (`awscli`, `terraform`, `wrangler`) in its
   `mise.toml`. Delete its `spin` alias comment: the include maps `spin`.
4. Add the `rust` entry from
   [Rust and `rust-toolchain.toml`](#rust-and-rust-toolchain-toml) under `[tools]`.
   `tools sync` also writes EdgeZero's Rust to `.tool-versions`, where
   trusted-server's `setup-rust` action reads it. Make that action read
   `rust-toolchain.toml` instead, so CI uses the same compiler.
5. Set `EDGEZERO__TASKS__APP_CLI = "ts"` in `[env]`. `ts config diff` must follow the
   [exit codes](#shared-tasks) preflight reads.
6. Keep the tasks that only it has, such as `test-build-digest` and
   `install-cli`, and its Fastly deploy, because the app
   [declares stores](#deploying-to-fastly). Replace the build and serve tasks
   and the other adapters' deploys with `edgezero:*`, or keep them: your tasks
   win.
7. Run `edgezero tools check` and decide, for each `older` tool, whether to
   upgrade (`edgezero tools sync`) or to pin it on purpose in `mise.toml`, which
   reports it as `override`.

To move trusted-server to a newer EdgeZero later, run
`mise run edgezero:upgrade`.
