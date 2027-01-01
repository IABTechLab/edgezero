# Developing EdgeZero with mise

EdgeZero's development tools are managed by [mise](https://mise.jdx.dev). One
`mise install` gives you the pinned Rust toolchain (with `rustfmt`, `clippy`
and the three wasm targets), Node.js, the Fastly CLI, Viceroy, Spin, Wasmtime,
celld, [Forge](https://github.com/0xtlt/forge), and the linters the CI gates use.
Every gate is a mise task.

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
checksums, for Linux and macOS on x64 and arm64, except that celld and Forge
are unavailable on macOS x64.

## Local Rust development

The contributor tasks use Forge for workspace tests, individual crates,
feature and Spin checks, CLI builds and the demo. This is the Rust build tool
from `0xtlt/forge`, not Foundry. It reuses compiled dependencies across
worktrees. Leave each checkout's `target/` private.

```sh
mise run test-crate edgezero-core
mise exec -- forge test -p edgezero-core --lib defaults_when_nothing_provided
mise run check:features
mise exec -- forge doctor
```

`mise exec` works without shell activation. No alias replaces `cargo`.
For a Cargo comparison, run `EDGEZERO_RUST_DRIVER=cargo mise run test-crate edgezero-core`.
`mise run ci` selects Cargo, as do GitHub Actions. Formatting, Clippy, doctests
and the standalone harness keep their Cargo commands. Apps including
`mise/edgezero.toml` do not inherit Forge.

## Where versions live

| File                         | Holds                                                      | Edit it?          |
| ---------------------------- | ---------------------------------------------------------- | ----------------- |
| `.tool-versions`             | every tool version                                         | yes, the only one |
| `patches/viceroy/pins.env`   | the repaired Viceroy's revision and hashes                 | yes               |
| `mise/edgezero.toml`         | the versions apps include, generated from `.tool-versions` | no                |
| `mise/repo-tools.toml`       | this repository's own tools, generated                     | no                |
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
  repaired Viceroy (below).
- The old names still work: `clippy`, `check-features`, `check-spin-wasm`,
  `test-doc`, `harness`, `docs`, `docs:lint`.
- File gates run only on tracked files, and fail instead of passing when git
  cannot list them.
- `mise tasks ls` lists everything, including `test-crate <crate>`,
  `adapter:features <adapter>`, `integration <adapter>`, `smoke <kind>`,
  `demo`, `native:aws` and `native:celld`.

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
in Docker, job by job, and prints a table: `pass`, `FAIL`, or `skip` with the reason
it didn't run.

```sh
mise run ci-gates:list                           # the jobs it would run
mise run ci-gates                                # every job; slow
scripts/ci_gates.sh --all --job mise-gates format.yml
```

- `.actrc` pins the runner image by digest. `.github/act/pull_request.json`
  is the event, so `if:` conditions and path filters behave as on a pull
  request. Path-filtered workflows run only when their paths changed against
  `main`, unless you pass `--all`. Jobs that depend on what changed compare the
  whole pull request, including uncommitted edits.
- `.github/act/skip.txt` lists the jobs and workflows left out, and the known act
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
