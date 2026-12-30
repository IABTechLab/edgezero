# Developing EdgeZero with mise

EdgeZero's development tools are managed by [mise](https://mise.jdx.dev). One
`mise install` gives you the pinned Rust toolchain (with `rustfmt`, `clippy`
and the three wasm targets), Node.js, the Fastly CLI, Viceroy, Spin, Wasmtime,
celld, and the linters the CI gates use. Every gate is a mise task.

mise is optional. Every task runs a command documented in `CLAUDE.md` or a
script under `scripts/`, so you can run those directly.

## Setup

```sh
curl https://mise.run | sh   # or your package manager; needs 2026.12.9 or newer
mise trust                   # once per checkout
mise install
mise doctor project          # checks the setup and prints a fix for each failure
```

`mise install --locked` installs exactly what `mise.lock` records, with
checksums, for Linux and macOS on x64 and arm64, except that celld is unavailable
on macOS x64.

## Where versions live

| File                         | Holds                                                      | Edit it?          |
| ---------------------------- | ---------------------------------------------------------- | ----------------- |
| `.tool-versions`             | every tool version                                         | yes, the only one |
| `patches/viceroy/pins.env`   | the repaired Viceroy's revision and hashes                 | yes               |
| `mise/edgezero.toml`         | the versions apps include, generated from `.tool-versions` | no                |
| `mise/repo-tools.toml`       | this repository's own linters, generated                   | no                |
| `mise/edgezero-viceroy.toml` | the repaired Viceroy tool, generated from `pins.env`       | no                |
| `mise.lock`                  | download URLs and checksums for every platform             | `mise lock`       |

After changing `.tool-versions` or `pins.env`:

```sh
scripts/render_mise_shared.sh
mise lock --platform linux-x64,linux-arm64,macos-x64,macos-arm64
```

`mise run check` fails (through `render_mise_shared.sh --check`), and so does a
unit test in `edgezero-adapter`, if the generated files are out of date. The
same check compares `pins.env` with the copies in
`.github/workflows/test.yml`, so change both.

## Gates

Every gate is a verb, and each verb covers every language in the repository.
`mise run <verb>` runs all of them, and `mise run <verb>:<lang>` runs one.

| Task               | `rust`                               | `sh`                     | `js`           | `md`           | `gha`              | `docs`            |
| ------------------ | ------------------------------------ | ------------------------ | -------------- | -------------- | ------------------ | ----------------- |
| `fmt`, `fmt:check` | `cargo fmt` (all workspaces)         | `shfmt`                  | Prettier       | Prettier       |                    | Prettier          |
| `lint`             | clippy `-D warnings`, as CI runs it  | ShellCheck               | ESLint         | Prettier check | actionlint, zizmor | ESLint            |
| `check`            | feature checks, Spin wasm, contracts | `bash -n`                | `node --check` |                |                    | `vitepress build` |
| `test`             | workspace tests, doctests, harness   | action and script suites | `node --test`  |                |                    |                   |

- `mise run ci` runs `fmt:check`, `lint`, `check` and `test` in that order.
- `mise run full` runs `ci`, then `scripts/run_tests.sh`. It needs the
  repaired Viceroy (below), Python 3 and ShellCheck. The script mirrors the
  portable `host-tests` steps without requiring mise; it repeats some `ci` gates.
- The old names still work: `clippy`, `check-features`, `check-spin-wasm`,
  `test-doc`, `harness`, `docs`, `docs:lint`.
- File gates run only on tracked files, and fail instead of passing when git
  cannot list them.
- `mise tasks ls` lists everything, including `test-crate <crate>`,
  `adapter:features <adapter>`, `integration <adapter>`, `smoke <kind>`,
  `demo`, `native:aws` and `native:celld`.

Use `mise run smoke config axum` for one app-demo check, or
`mise run integration axum demo-smoke` for all groups on that adapter.
`smoke kv`, `smoke config` and `smoke secrets` default to Axum;
`smoke config_key_override` defaults to all four adapters. The live AWS
and celld proofs are separate from `ci`; see [AWS](native-aws-stores.md)
and [celld](native-celld-stores.md) for prerequisites.

Before running demo smoke on a fresh checkout, run
`cargo fetch --locked --manifest-path examples/app-demo/Cargo.toml`. The demo
builds offline. For Cloudflare also run
`npm ci --prefix crates/edgezero-test-harness/fixtures/request-fidelity` and
use worker-build pinned by that fixture's Cargo manifest and wasm-bindgen
matching the demo lockfile. When using mise shims outside a mise task, set
`WORKER_BUILD_BIN`, `SPIN_BIN` or `WASMTIME_BIN` to the corresponding
executable from `mise which`.

Formatting config lives in `.editorconfig` (shfmt), `.prettierrc` and
`.prettierignore`. Prettier and ESLint come from `docs/package-lock.json`, so
the docs site and the repository use the same versions.

## The repaired Viceroy

The Fastly suite needs Viceroy with EdgeZero's readiness patch
(`patches/viceroy/README.md`). The `edgezero-viceroy` mise plugin builds it
from the pinned source revision, verifying the source archive, `Cargo.lock`
and the patch by SHA-256. It sets `VICEROY_BIN` and adds `viceroy-repaired` to
`PATH`, leaving the stock `viceroy` alone.

Until `edgezero-mise-plugins` is published, enable it from a local checkout of
that repository in your gitignored `mise.local.toml`:

```toml
include = ["./mise/edgezero-viceroy.toml"]

[plugins]
edgezero-viceroy = "/path/to/edgezero-mise-plugins/edgezero-viceroy"
```

Then run `mise install`. The first build takes several minutes; later installs
skip it until the revision or the patch changes.

## Running the real workflows: `ci-gates`

`mise run ci` runs the gate commands directly. `mise run ci-gates` runs the
pull-request workflows themselves under [act](https://github.com/nektos/act),
in Docker, job by job, and prints a pass/fail table.

```sh
mise run ci-gates:list                           # the jobs it would run
mise run ci-gates                                # every job; slow
scripts/ci_gates.sh --all --job mise-gates format.yml
```

- `.actrc` pins the runner image by digest. `.github/act/pull_request.json`
  is the event, so `if:` conditions and path filters behave as on a pull
  request. Path-filtered workflows run only when their paths changed against
  `main`, unless you pass `--all`.
- `.github/act/skip.txt` lists the jobs that are skipped, and the known act
  differences, each with a reason.
- Jobs get no access to your Docker. The ones that need it run only with
  `--with-docker-jobs`, which gives those jobs control of it.
- `GITHUB_TOKEN` is `MISE_GITHUB_TOKEN` when you set it, otherwise
  `gh auth token`. act doesn't apply a workflow's `permissions:`, so the jobs get
  everything that token can do: set a read-only one before running code you
  haven't reviewed.
- Logs are written to `~/.cache/edgezero/act/<workflow>-<job>.log`.
- Worktrees work: the script mounts the git directory into the job.

act is optional. `mise install` skips it, and the `ci-gates` tasks install the
pinned version (0.2.99, set in `mise.toml`) the first time you run one.

act doesn't reproduce GitHub's runners exactly, so `ci-gates` is the "will my
pull request pass" check, not a replacement for CI.

## Personal overrides

Put anything personal in `mise.local.toml`, which is gitignored: extra tools,
credentials for the deploy tasks, plugin paths. Don't pin a different `rust`
there unless you mean it: mise sets `RUSTUP_TOOLCHAIN`, so that override wins
over the repository's pin everywhere mise runs.
