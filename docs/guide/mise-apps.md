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
change `c.workspace.dependencies` to `c.dependencies` in both lines.

The included file sets EdgeZero's tool versions, the tool mappings (so `spin`
is Fermyon's Spin, not Spinnaker) and `min_version`. Anything your own
`mise.toml` sets wins: `fastly = "16.0.0"` beats EdgeZero's pin.

### Rust and `rust-toolchain.toml`

If your app has a `rust-toolchain.toml`, let mise read it, so the app keeps a
single Rust pin:

```toml
[settings]
idiomatic_version_file_enable_tools = ["rust"]
```

Set this in the app's `mise.toml`, not globally. mise sets `RUSTUP_TOOLCHAIN`,
which rustup ranks above `rust-toolchain.toml`, so without this setting
EdgeZero's included `rust` (or someone's global one) silently wins.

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

| Task                                      | Does                                                                          |
| ----------------------------------------- | ----------------------------------------------------------------------------- |
| `edgezero:build <adapter>`                | `edgezero build`, after `edgezero:check`                                      |
| `edgezero:serve <adapter>`                | `edgezero serve`, after `edgezero:check`                                      |
| `edgezero:provision <adapter>`            | `edgezero provision`, after `edgezero:check`                                  |
| `edgezero:config-push <adapter>`          | `$EDGEZERO__TASKS__APP_CLI config push`, after `edgezero:check`               |
| `edgezero:deploy <adapter>`               | `edgezero deploy`, after `edgezero:preflight`                                 |
| `edgezero:preflight <adapter>`            | link check, config diff with confirmation, target                             |
| `edgezero:check`                          | `config validate`, `tools check`, `tools check --ci`, your extras             |
| `edgezero:upgrade [tag]`                  | moves the `edgezero-*` tags, then `cargo update`, `mise install`, sync, check |
| `edgezero:link <path>`, `edgezero:unlink` | build against a local EdgeZero checkout, and back                             |

Tasks reject an adapter that `edgezero.toml` doesn't declare. A task with the
same name in your own `mise.toml` takes precedence.

Settings, in your `[env]`:

| Variable                       | Default                 | Use                                                        |
| ------------------------------ | ----------------------- | ---------------------------------------------------------- |
| `EDGEZERO__TASKS__CLI`         | `edgezero`              | the `edgezero` binary the tasks run                        |
| `EDGEZERO__TASKS__APP_CLI`     | `$EDGEZERO__TASKS__CLI` | your app's CLI, for `config push` and `config diff`        |
| `EDGEZERO_MANIFEST`            | `edgezero.toml`         | the manifest the tasks read the adapters from              |
| `EDGEZERO__TASKS__TRACK`       |                         | extra comma-separated files `edgezero:check` watches       |
| `EDGEZERO__TASKS__CHECK_EXTRA` |                         | a command `edgezero:check` also runs (your own validators) |

The tasks remove the `EDGEZERO__TASKS__*` settings before they build, serve,
provision, push config or deploy, so your app never sees them.

`edgezero:check` is skipped when none of its tracked files changed.

The bundled `edgezero` can't push or diff an app's typed config, so without
`EDGEZERO__TASKS__APP_CLI`, `edgezero:config-push` fails and
`edgezero:preflight` skips the config diff and says so. Preflight runs
`$EDGEZERO__TASKS__APP_CLI config diff --adapter <adapter> --exit-code` and
reads only the exit code: `0` is no changes, `1` is changes to confirm, and
anything else stops the deploy. The CLI `edgezero new` generates already works this way. In CI
(`CI=true`), changes need `--yes` or `EDGEZERO__TASKS__DEPLOY_APPROVED=1`.

`edgezero:upgrade` without a tag never moves to an older version. Name the tag
to do that.

## The bundled CLI

`tools sync --with-mise` adds the CLI as a mise `cargo:` tool, at the same ref
as the include:

```toml
[tools]
"cargo:https://github.com/IABTechLab/edgezero" = { version = "<template: tag:…>", crate = "edgezero-cli", locked = true }
```

The first install compiles it (about a minute and a half on a laptop).

## Tooling commands

| Command                                                            | Does                                                                                                                                             |
| ------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| `edgezero tools check [--strict] [--format json]`                  | compares your tools with EdgeZero's pins: `ok`, `older`, `newer`, `unknown`, `override`, `missing`, `toolchain-conflict`, `floating ref`         |
| `edgezero tools check --ci`                                        | finds workflow jobs that run cargo, npm or a platform CLI before setting up pinned tools                                                         |
| `edgezero tools sync [--rust-toolchain] [--with-mise] [--dry-run]` | writes EdgeZero's versions into `.tool-versions` (and `rust-toolchain.toml`), and the mise lines into `mise.toml`, keeping what is already there |
| `edgezero tools latest [--remote URL] [--pre]`                     | the highest SemVer tag                                                                                                                           |
| `edgezero tools link <path>`, `tools unlink`                       | the Cargo.toml and tool-file half of `edgezero:link`                                                                                             |
| `edgezero env [--adapter A] [--format json]`                       | the manifest's literal `[[environment.variables]]`                                                                                               |

Versions are compared by SemVer, with a leading `v` ignored. Anything that
isn't SemVer is reported as `unknown`, never guessed.

## Building against a local EdgeZero

```sh
mise run edgezero:link ../edgezero
# … work on both …
mise run edgezero:unlink
```

`edgezero:link`:

1. Refuses on uncommitted changes, unless you pass `--allow-dirty`.
2. Backs up `.tool-versions` and `rust-toolchain.toml` to `.edgezero/link-backup/`.
3. Points every git `edgezero-*` dependency at `<path>/crates/<crate>`, and
   keeps the old value in a `# edgezero:link was …` comment.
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

`edgezero:preflight` refuses to deploy while you're linked, unless you pass
`--allow-linked`. `edgezero:unlink` restores the original `Cargo.toml` lines and
tool files exactly, removes a tool file that linking created, then runs
`cargo update` and `mise install`. If you edited a tool file while linked, it
stops and names the file; `--force` discards those edits.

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

trusted-server depends on EdgeZero at `tag = "v1.0.0"` in
`[workspace.dependencies]`, has its own `ts` CLI and pins Rust in
`rust-toolchain.toml`.

1. Move the `edgezero-*` dependencies to a tag that contains
   `mise/edgezero.toml` (see [Quick start](#quick-start)); `v1.0.0` doesn't.
2. Run `edgezero tools sync --with-mise --dry-run` and review the output, then
   run it without `--dry-run`.
3. Keep trusted-server's own tools (`awscli`, `terraform`, `wrangler`) in its
   `mise.toml`. Delete its `spin` alias comment: the include maps `spin`.
4. Add `idiomatic_version_file_enable_tools = ["rust"]` under `[settings]`.
5. Set `EDGEZERO__TASKS__APP_CLI = "ts"` in `[env]`. `ts config diff` must follow the
   [exit codes](#shared-tasks) preflight reads.
6. Keep the tasks that only it has, such as `test-build-digest` and
   `install-cli`. Replace the build, serve and deploy tasks with
   `edgezero:*`, or keep them: your tasks win.
7. Run `edgezero tools check` and decide, for each `older` tool, whether to
   upgrade (`edgezero tools sync`) or to pin it on purpose in `mise.toml`, which
   reports it as `override`.

To move trusted-server to a newer EdgeZero later, run
`mise run edgezero:upgrade`.
