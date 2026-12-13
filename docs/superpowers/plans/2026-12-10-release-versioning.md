# Release Versioning Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship five reusable composite actions that keep a Cargo workspace's version equal to its release and prerelease tags and move the base branch to the next `-dev` version after each release, and adopt them in EdgeZero.

**Architecture:** The actions are bash scripts in composite actions under `.github/actions/`, next to the deploy actions. Shared functions live in `.github/actions/version-core/scripts/version-lib.sh`. Git does the tag and branch work. The GitHub REST API, called with `curl`, handles only pull requests and releases. EdgeZero calls the actions by local path from four thin workflows. Downstream projects pin them by EdgeZero commit SHA or tag.

**Tech Stack:** bash, git, `cargo metadata`, curl, jq, GitHub Actions composite actions, actionlint, ShellCheck, zizmor, yq (for the pin checker). One Rust change in `edgezero-cli` (clap).

**Spec:** `docs/superpowers/specs/2026-12-10-release-versioning-design.md`

**Decisions:** The owner settled the spec's seven decisions on 2026-12-11. They are recorded in the spec's Decisions section, and this plan follows them: composite actions with a `-dev` bump, `main` at `1.1.0-dev`, `X.(Y+1).0-dev` after a release with patch releases only from `main`, a branch-snapshot prerelease path where every tag starts with `v`, a release App whose key lives in `main`-only `release` and `release-candidate` environments, with every candidate run approved by a reviewer for one exact commit, candidates on no branch with no GitHub release and no Trusted Server adoption for now, two tag rulesets without immutable releases, and Keep a Changelog headings with today's section relabeled `1.0.0`.

**Delivery:**

- Tasks 1 to 3 form the first implementation PR.
- Task 8 is the repository settings, done by an org admin before the second PR merges.
- Tasks 4 to 7, 9 and 10 form the second implementation PR. It merges after the fork trial in Task 11.
- Task 12 is the real `v1.1.0` release, after which #584 closes.

Both PRs say "Part of #584". Neither uses a closing keyword.

## Global Constraints

- Scripts start with `#!/usr/bin/env bash` and `set -euo pipefail`.
- No `sed -i` and no `sort -V`. Scripts must behave the same with GNU tools (Ubuntu runners) and BSD tools (macOS).
- Environment variables use the prefix `EDGEZERO__VERSION__`. `EDGEZERO__RELEASE__` belongs to the application-release actions.
- Release version: `^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$`. Development version: the same with `-dev` appended.
- Prerelease version: `^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)-rc(-[a-z0-9]+)*(\.(0|[1-9][0-9]*))+$`.
- Tags are lightweight and are `v` plus a release or prerelease version. "Newest release tag" considers only `v` plus a release version. Tags without a leading `v` are ignored everywhere.
- Version parts are compared as numbers with `$((10#$a))`, so a stray leading zero can never be read as octal.
- After releasing `X.Y.Z`, the next version is `X.(Y+1).0-dev`.
- Changelog headings are `## [Unreleased]` and `## [X.Y.Z] - YYYY-MM-DD`.
- Branch and PR names:
  - the release branch is `release/vX.Y.Z`, with PR title `Release vX.Y.Z`.
  - the bump branch is `release/start-N`, with PR title `Start N development`.
  - a candidate commit is titled `Prerelease vX.Y.Z-rc...` and is on no branch.
- The default commit author is `github-actions[bot]` with email `41898282+github-actions[bot]@users.noreply.github.com`.
- Every `uses:` is pinned to a version tag or a full SHA. `.github/actions/deploy-core/tests/check-action-pins.sh` enforces this.
- Checkouts use `persist-credentials: false`. Inputs reach scripts through `env:` and are never interpolated into `run:`. zizmor must stay clean.
- Composite steps run `exec "$GITHUB_ACTION_PATH/scripts/<name>.sh"`, as `require-github-environment` does. Each script finds its siblings from its own path, never from `GITHUB_ACTION_PATH`: `script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"`. It sources `$script_dir/../../version-core/scripts/version-lib.sh` and `$script_dir/../../deploy-core/scripts/common.sh`.
- Step outputs are written only with `append_output <name> "<value>"` from `deploy-core/scripts/common.sh`. `test_action_output_contracts` greps each step script for that exact call.
- Credentials:
  - every `ls-remote`, `fetch` and `push` goes through `vc_git`, which sets `http.$GITHUB_SERVER_URL/.extraheader` for that one command through `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_0` and `GIT_CONFIG_VALUE_0`.
  - the token and its base64 header value never appear in any command's arguments or in `.git/config`.
  - `vc_init_credentials` registers both with `::add-mask::` and fails if any `http.*.extraheader` is configured. Each action calls it before its first remote command.
  - `curl` gets the token on standard input: `printf 'Authorization: Bearer %s\n' "$token" | curl --header @- ...`.
- Workspace-root comparisons resolve both paths with `pwd -P`.
- Tests use no network and no credentials. They run against a path-only fixture workspace and a local bare remote, with `curl` and a logging `git` shim placed first on `PATH`. Every clone made by a test uses a `file://` URL. Every test that relies on a shallow clone asserts `git rev-parse --is-shallow-repository` prints `true` first.
- No `Co-Authored-By` trailers or AI bylines in commits or PR bodies.

## Review Focus

1. **A `Cargo.toml` push that did not set the version,** while the tag is still missing. It must fail without tagging, and re-running the release push's own run must tag the right commit, whether the release PR was squashed, rebased or merged. Owner: Task 5.
2. **Shallow checkout without tags.** The default `actions/checkout` fetches no tags. A lower-bound check against local tags would pass vacuously, so every check reads remote tags. Owner: Tasks 1 and 5.
3. **The token leaking.** It must never reach a command's arguments, `.git/config` or a log line, and must be sent only to `GITHUB_SERVER_URL`. Owner: Task 1, with a check in each action's tests.
4. **A failure partway through `set-workspace-version`.** A changelog heading collision or a non-inheriting member must fail before anything is written, and a retry must fail the same way. Owner: Tasks 1 and 2.
5. **Paths and lockfiles that differ by platform or layout.** Examples are a lockfile inside a member directory, like Trusted Server's codegen crate, and macOS's symlinked temporary directory. The first gets a warning that names it. Neither may stop the other lockfiles from refreshing. Owner: Task 1.

---

### Task 1: `version-core` library

**Files:**
- Create: `.github/actions/version-core/scripts/version-lib.sh`
- Create: `.github/actions/version-core/tests/make-fixture.sh`
- Create: `.github/actions/version-core/tests/fake-curl.sh`
- Create: `.github/actions/version-core/tests/git-shim.sh`
- Create: `.github/actions/version-core/tests/cargo-shim.sh`
- Create: `.github/actions/version-core/tests/run.sh`

**Interfaces:**
- Produces. Every function is in `version-lib.sh`. A function returns non-zero and prints `::error::<reason>` to stderr on failure.
  - `vc_is_release_version <v>`, `vc_is_dev_version <v>` and `vc_is_prerelease_version <v>` each return 0 when `v` matches that pattern. `vc_release_core <v>` prints the `X.Y.Z` part of any of them.
  - `vc_version_gt <a> <b>` returns 0 when release version `a` is greater than `b`.
  - `vc_next_dev_version <X.Y.Z>` prints `X.(Y+1).0-dev`.
  - `vc_read_workspace_version` reads a manifest on stdin and prints `[workspace.package] version`. It returns 1 if that is missing.
  - `vc_write_workspace_version <manifest> <version>` replaces only that line, through a temporary file and `mv`.
  - `vc_check_inheritance <root>` reads each member's `manifest_path` from `cargo metadata --no-deps` and fails, naming each member whose `[package]` section has neither `version.workspace = true` nor `version = { workspace = true }`.
  - `vc_check_members <root> <version>` checks every package from `cargo metadata --no-deps` and fails, naming each one that reports another version.
  - `vc_lockfile_workspaces <root>` prints the relative directories to refresh, one per line. It prints `::warning::skipping <path>: not a workspace root` to stderr for every skipped file.
  - `vc_refresh_lockfiles <root>` runs `cargo metadata --format-version 1 >/dev/null`, without `--offline`, in each of those directories.
  - `vc_preflight_changelog <file> <version> <current_version>` runs the changelog checks of spec step 2 and writes nothing.
  - `vc_cut_changelog <file> <version> <date>` does spec step 6, including the link definitions.
  - `vc_changelog_section <file> <version>` prints the body of `## [version]` up to the next `## [`.
  - `vc_init_credentials` emits `::add-mask::` for `EDGEZERO__VERSION__GITHUB_TOKEN` and its encoded header value, and fails if any `http.*.extraheader` is configured.
  - `vc_git <git args...>` runs git with the scoped header injected through the environment.
  - `vc_remote_release_tags` prints the release tags on `origin`, using `vc_git ls-remote --tags` and dropping `^{}` entries and everything that does not match the release tag pattern.
  - `vc_newest_release_tag` prints the greatest of those by `vc_version_gt`, or nothing.
  - `vc_remote_ref_sha <ref>` prints the SHA of `<ref>` on `origin`, or nothing when it is absent.
  - `vc_manifest_at_ref <ref-or-sha>` runs `vc_git fetch --depth 1 origin <ref-or-sha>` and prints `Cargo.toml` from `FETCH_HEAD`.
  - `vc_push_lease <local-ref> <remote-ref> <expected-sha>` pushes with `--force-with-lease=<remote-ref>:<expected-sha>`. An empty SHA means the ref must be absent. It returns 3 when the lease rejects the push.
  - `vc_github_api <method> <path> [json]` prints the response body. It returns 0 for 2xx, 4 for 404, 5 for 422 and 1 otherwise. It reads `EDGEZERO__VERSION__API_URL`, `EDGEZERO__VERSION__REPOSITORY` and `EDGEZERO__VERSION__GITHUB_TOKEN`.
  - `vc_find_open_pr <branch>` requests `pulls?state=open&head=<owner>:<branch>` and prints the URL of the returned PR whose `head.ref` is `<branch>` and whose `head.repo.full_name` is the repository, or nothing.
  - `vc_open_pr <branch> <base> <title> <body>` prints the new PR's URL. It returns 5 on 422.
- `make-fixture.sh <dir>` creates the following:
  - `<dir>/.tool-versions`, copied from the repository. Under asdf, `cargo` in a directory without one fails to pick a toolchain, so every clone goes under `<dir>/`.
  - `<dir>/remote.git`, a bare remote.
  - `<dir>/work`, cloned from `file://<dir>/remote.git` with `main` pushed. It contains:
    - a root `Cargo.toml` with members `crates/alpha` and `crates/beta`, `exclude = ["examples/nested"]`, and `[workspace.package]` containing `authors = []`, `edition = "2021"` and `version = "0.1.0"`, in that order.
    - a `[workspace.metadata.example]` section with `version = "0.1.0"`.
    - `examples/nested`, its own workspace, with a path dependency on `alpha`.
    - `crates/beta/Cargo.lock`, a committed copy of an older root lockfile. Cargo never writes a lockfile there.
    - `CHANGELOG.md` with `## [Unreleased]`, one entry, then `## [0.0.9] - 2026-01-01`, ending with `[Unreleased]: https://example.invalid/compare/v0.0.9...HEAD` and `[0.0.9]: https://example.invalid/releases/tag/v0.0.9`.
  - The root and nested lockfiles come from `cargo generate-lockfile` and are committed.
- The test runner links the three shims into a temporary `bin` directory as `curl`, `git` and `cargo`, placed first on `PATH`. Their `.sh` names put them under the ShellCheck globs.
- `fake-curl.sh` serves canned responses from `$FAKE_GH_DIR/<METHOD><path with / as _>.json` and `.status`, where a missing file means 404. It appends `METHOD URL BODY` to `$FAKE_GH_LOG`, with the URL's query string included. It also appends `ARGV-LEAK` to the log when any argument contains the token.
- `git-shim.sh` appends each call's arguments and its `GIT_CONFIG_KEY_0` value to `$FAKE_GIT_LOG`, plus `ARGV-LEAK` when any argument contains the token or its encoding. Before a `push` it runs `$FAKE_GIT_BEFORE_PUSH` when that is set, so tests can move a remote ref between a lookup and a push. Then it runs the real git, found through `$FAKE_GIT_REAL`.
- `cargo-shim.sh` appends `TOKEN-IN-ENV` to `$FAKE_CARGO_LOG` when `EDGEZERO__VERSION__GITHUB_TOKEN` is set, then runs the real cargo, found through `$FAKE_CARGO_REAL`.

- [ ] **Step 1: Write the failing tests in `tests/run.sh`.** Use the pass and fail counters from `require-github-environment/tests/run.sh`. Each test runs in a fresh fixture.
  - `version patterns`: release accepts `1.2.3` and rejects `v1.2.3`, `1.2` and `01.2.3`. Dev accepts `1.2.3-dev`. Prerelease accepts `1.2.3-rc.1` and `1.2.3-rc-axum.202612.1`, and rejects `1.2.3-rc`, `1.2.3-rc.01`, `1.2.3-beta.1` and `1.2.3-dev`.
  - `version_gt compares numerically` checks that `1.10.0 > 1.9.0`, that `1.0.0 > 1.0.0` is false, and that `1.8.0 > 1.7.0` succeeds without an octal error.
  - `next dev version of 1.1.0 is 1.2.0-dev`
  - `write changes only the workspace.package line`: after writing `1.1.0-dev`, `git diff --unified=0 Cargo.toml` shows exactly one removed and one added line, and `[workspace.metadata.example]` still says `0.1.0`.
  - `write fails when [workspace.package] has no version`
  - `check_members names a member that reports another version`: set `crates/beta` to `version = "0.0.1"` and expect a failure whose stderr contains `beta`.
  - `check_inheritance names a member with a literal version equal to the workspace's`: set `crates/beta` to `version = "0.1.0"` and expect a failure whose stderr contains `beta`.
  - `check_inheritance accepts both inheritance spellings`: `crates/alpha` uses `version.workspace = true` and `crates/beta` uses `version = { workspace = true }`.
  - `lockfile discovery picks root and nested, skips member-internal`: the fixture is reached through a symlinked directory (`<dir>/link -> <dir>/real`). The output is exactly `.` and `examples/nested`, and stderr contains `skipping crates/beta/Cargo.lock`.
  - `refresh rewrites only member version lines`: after a write and a refresh, every changed line in `Cargo.lock` and `examples/nested/Cargo.lock` matches `^[-+]version = `.
  - `preflight fails on an existing heading at another version`: add `## [1.2.0] - 2025-01-01`, then expect failure for `1.2.0` with the workspace at `0.1.0`.
  - `preflight passes on an existing heading when the workspace already says it`
  - `preflight fails without an Unreleased heading`
  - `preflight fails on an [Unreleased] definition that is not a compare link`
  - `cut moves unreleased entries under the dated heading`: with date `2026-12-10`, the file has `## [Unreleased]`, a blank line, then `## [1.1.0] - 2026-12-10` followed by the entry.
  - `cut maintains link definitions`: afterwards the file has `[Unreleased]: https://example.invalid/compare/v1.1.0...HEAD`, followed directly by `[1.1.0]: https://example.invalid/compare/v0.0.9...v1.1.0`.
  - `cut without link definitions adds none`
  - `changelog_section prints only that section's body`
  - `newest release tag reads remote tags from a shallow clone`:
    - push `v0.0.9`, `v0.0.10`, `v1.08.0`, `v0.1.0-rc.1` and `ts-x` to the remote.
    - clone from `file://<dir>/remote.git` with `--depth 1 --no-tags`, and assert the clone is shallow.
    - expect `v0.0.10`.
  - `manifest_at_ref reads a tag's Cargo.toml in a shallow clone`
  - `manifest_at_ref reads a commit by SHA in a shallow clone`: the SHA is not a branch tip.
  - `remote commands carry the scoped header only in the environment`:
    - run `vc_remote_release_tags`, `vc_manifest_at_ref main` and `vc_push_lease` with `GITHUB_SERVER_URL=https://github.example`.
    - the git shim logs `http.https://github.example/.extraheader` as `GIT_CONFIG_KEY_0` for `ls-remote`, `fetch` and `push`.
    - the log has no `ARGV-LEAK`, and `git config --get-regexp extraheader` prints nothing.
  - `init_credentials masks the token and its encoding`: stdout has `::add-mask::<token>` and `::add-mask::<base64 of x-access-token:<token>>`.
  - `init_credentials fails when an extraheader is configured`
  - `push_lease refuses when the remote ref moved`: it returns 3, and the remote ref keeps the other commit.
  - `github_api maps 404 to 4 and 422 to 5, and never puts the token in curl's arguments`
  - `find_open_pr filters by owner and checks the head repository`: the logged URL contains `head=<owner>:release/v1.1.0`. A served PR whose `head.repo.full_name` is a fork prints nothing.

- [ ] **Step 2: Run the tests and confirm they fail.**
  Run: `bash .github/actions/version-core/tests/run.sh`
  Expected: failures, with `version-lib.sh: No such file`.

- [ ] **Step 3: Implement `version-lib.sh` with the signatures above.** Track TOML sections with `awk`: on each line matching `^\[`, record the current section, and replace `^version = ` only inside `[workspace.package]`. To detect a path entry in a lockfile, read it in blank-line-separated records (`awk 'BEGIN{RS=""}'`) and match a record that has `name = "<member>"` and no `source = ` line. A directory counts as a workspace root when `workspace_root` from `cargo metadata --no-deps` run there equals `$(cd <dir> && pwd -P)`.

- [ ] **Step 4: Run the tests on macOS and confirm they pass.**
  Run: `bash .github/actions/version-core/tests/run.sh`
  Expected: every test passes and the script exits 0. The Linux run happens in CI.

- [ ] **Step 5: Commit.**
  `git add .github/actions/version-core && git commit -m "Add version-core library for release version actions"`

### Task 2: `set-workspace-version` action

**Files:**
- Create: `.github/actions/set-workspace-version/action.yml`
- Create: `.github/actions/set-workspace-version/scripts/set-workspace-version.sh`
- Create: `.github/actions/set-workspace-version/tests/run.sh`
- Modify: `.github/actions/deploy-core/tests/run.sh` in four places:
  - add `test_version_release_actions()` next to `test_release_producer_and_environment_preflight()` (line 2311). It runs the `version-core` tests and each action's `tests/run.sh` that exists. Call it right after the call at line 3886.
  - add a `set-workspace-version public surface` assertion to `test_action_public_surface()` (line 2127), with the inputs, required flags, defaults and outputs from the spec's actions table.
  - add `set-workspace-version` to the action list in `test_workspace_step_scrub()` (lines 817-818).
  - Tasks 4 to 7 add their actions in the same three places.

**Interfaces:**
- Consumes: from Task 1, `vc_is_release_version`, `vc_is_dev_version`, `vc_is_prerelease_version`, `vc_read_workspace_version`, `vc_write_workspace_version`, `vc_check_inheritance`, `vc_check_members`, `vc_preflight_changelog`, `vc_refresh_lockfiles` and `vc_cut_changelog`.
- Produces:
  - `set-workspace-version.sh <version>`, run from the repository root. It reads `EDGEZERO__VERSION__CHANGELOG` (default `CHANGELOG.md`, where empty means skip) and `EDGEZERO__VERSION__RELEASE_DATE` (default today's UTC date). Tasks 3 to 6 call it.
  - The action has inputs `version` (required) and `changelog` (default `CHANGELOG.md`), and output `version`, written with `append_output version`.

- [ ] **Step 1: Write the failing tests in `tests/run.sh`.**
  - `sets 1.1.0-dev without touching the changelog`
  - `sets 1.1.0 and cuts the changelog with the injected date`
  - `sets 1.1.0-rc.1 without touching the changelog`
  - `second run with the same release version changes nothing` checks that `git status --porcelain` is empty after a commit and a re-run.
  - `rejects 1.1` and leaves the tree unchanged.
  - `a heading collision fails twice and leaves the tree unchanged`: the workspace is at `0.1.0`, the changelog has `## [1.2.0]`, and both runs of `1.2.0` fail with `git status --porcelain` empty.
  - `a non-inheriting member fails before anything is written`
  - `a member with a literal version equal to the current one fails before anything is written`
  - `changelog '' skips the cut`
  - `runs from a checkout with GITHUB_ACTION_PATH unset`
  - `action.yml passes inputs through env only`: `yq '.runs.steps[].run' action.yml` contains no `${{`.

- [ ] **Step 2: Run them and confirm they fail.**
  Run: `bash .github/actions/set-workspace-version/tests/run.sh`

- [ ] **Step 3: Implement the script and `action.yml`.** The script validates, reads the current version, runs every preflight check, then writes, checks members, refreshes lockfiles and cuts the changelog, in that order. `action.yml` follows `require-github-environment/action.yml`, including blanking `BASH_ENV`, `ENV` and the provider credential variables.

- [ ] **Step 4: Run the action tests, the dispatcher and the standalone ShellCheck gate.**
  Run: `bash .github/actions/set-workspace-version/tests/run.sh && bash .github/actions/deploy-core/tests/run.sh`
  Then run the `ShellCheck action scripts` command from `deploy-action.yml`: `shellcheck -e SC1091 .github/actions/*/scripts/*.sh .github/actions/*/tests/*.sh .github/actions/deploy-core/tests/*.sh scripts/install-actionlint.sh scripts/install-yq.sh`
  Expected: all three exit 0. The dispatcher lists the new section, the public-surface and scrub assertions for `set-workspace-version`, and passes `test_action_output_contracts`.

- [ ] **Step 5: Commit.**
  `git add .github/actions && git commit -m "Add set-workspace-version action"`

### Task 3: Align EdgeZero to `1.1.0-dev` and add `edgezero --version`

**Files:**
- Modify: `Cargo.toml:29` and the six lockfiles, all written by the script.
- Modify: `CHANGELOG.md`. Relabel the `v1.0.0` text as `## [1.0.0] - 2026-12-07`, then add `## [Unreleased]` above it. Do this by hand. The script does not cut for `-dev` versions.
- Modify: `docs/guide/adapters/overview.md:91`. Change the link text "Unreleased migration table" to "1.0.0 migration table".
- Modify: `crates/edgezero-cli/src/args.rs:14`. Add `version` to `#[command(...)]`.
- Test: `crates/edgezero-cli/src/args.rs`, in its existing `#[cfg(test)]` module (line 700).

The parser is `pub struct Args` at `args.rs:15`. Generated app CLIs declare their own `Args` in `templates/cli/src/main.rs.hbs`, so this change does not reach them.

- [ ] **Step 1: Write the failing test** `version_flag_prints_package_version`. It runs `Args::try_parse_from(["edgezero", "--version"])`, expects `Err(e)` with `e.kind() == clap::error::ErrorKind::DisplayVersion`, and expects `e.to_string()` to contain `env!("CARGO_PKG_VERSION")`.
- [ ] **Step 2: Run it and confirm it fails.**
  Run: `cargo test -p edgezero-cli version_flag_prints_package_version`
  Expected: FAIL, because the kind is `UnknownArgument`.
- [ ] **Step 3: Add `version` to the command attribute.**
- [ ] **Step 4: Run the script.**
  Run: `.github/actions/set-workspace-version/scripts/set-workspace-version.sh 1.1.0-dev`
  Then run `git diff --stat`. Expected: `Cargo.toml` plus exactly the six lockfiles named in the spec.
- [ ] **Step 5: Check that the changelog is still the `v1.0.0` text.**
  Run: `git fetch origin --tags && git diff --quiet v1.0.0 -- CHANGELOG.md`
  Expected: exit 0. Then relabel the whole section. If it exits 1, the changelog changed after `v1.0.0`. Move only the text that `git show v1.0.0:CHANGELOG.md` contains under `## [1.0.0] - 2026-12-07`, and keep every later addition or edit under `## [Unreleased]`.
- [ ] **Step 6: Edit the overview link text.**
- [ ] **Step 7: Run the formatting, lint and script gates.**
  Run: `cargo fmt --all -- --check && cargo clippy --workspace --all-targets --all-features -- -D warnings`
  Then run the standalone ShellCheck command from Task 2 step 4 again, because this is the first PR's last change.
  Expected: all three exit 0.
- [ ] **Step 8: Run the full prescribed suite.** This is the first prerelease version to go through every gate.
  Run: `VICEROY_BIN=<repaired viceroy> scripts/run_tests.sh`, with Viceroy built per `patches/viceroy/README.md`. It runs the workspace tests, the native harness, the feature compilation checks, the adapter feature matrices and integration suites, the generated project, `examples/app-demo` and the outbound documentation contracts. It does not run `cargo fmt` or `cargo clippy`, which is why Step 7 runs them.
  Then run `bash .github/actions/deploy-core/tests/run.sh`.
  Expected: both pass, and `cargo run -p edgezero-cli -- --version` prints `edgezero 1.1.0-dev`.
- [ ] **Step 9: Commit.**
  `git commit -am "Align main to 1.1.0-dev and add edgezero --version"`

### Task 4: `open-release-pr` action

**Files:**
- Create: `.github/actions/open-release-pr/action.yml`
- Create: `.github/actions/open-release-pr/scripts/open-release-pr.sh`
- Create: `.github/actions/open-release-pr/tests/run.sh`
- Modify: `.github/actions/deploy-core/tests/run.sh` in the three places from Task 2.

**Interfaces:**
- Consumes: `set-workspace-version.sh` from Task 2. From Task 1: `vc_init_credentials`, `vc_is_release_version`, `vc_is_dev_version`, `vc_newest_release_tag`, `vc_version_gt`, `vc_remote_ref_sha`, `vc_manifest_at_ref`, `vc_find_open_pr`, `vc_open_pr`, `vc_push_lease` and `vc_changelog_section`.
- Produces:
  - Inputs: `version`, `github-token`, `base-branch` (default `main`), `changelog`, `git-user-name` and `git-user-email`.
  - Output: `pr-url`, written with `append_output pr-url`.
  - The PR body is the changelog section for the version, or `Release v<version>` when the changelog is skipped.

- [ ] **Step 1: Write the failing tests.** Use the Task 1 fixture, cloned from `file://` with `--depth 1 --no-tags`, the fake `curl` and the git shim.
  - `opens a PR for 1.1.0`: the remote's `main` says `1.1.0-dev`. Afterwards the remote has branch `release/v1.1.0` with one commit titled `Release v1.1.0`, and the fake log has `POST .../pulls` with `"base":"main"`.
  - `rejects 1.1.0-dev and 1.1.0-rc.1`
  - `rejects a version not above the newest remote tag`: the remote has `v2.0.0` and the request is `1.5.0`.
  - `rejects an existing tag`
  - `rejects a base that is not a development version`: the remote's `main` says `1.1.0`, and nothing is pushed or posted.
  - `returns the open PR and changes nothing on a re-run`: the fake serves one open PR, the logged lookup has `head=<owner>:release/v1.1.0`, and the log has no `POST` and no `push`.
  - `re-run after a failed PR request replaces the branch and opens the PR`: the remote already has `release/v1.1.0` and there is no open PR. Expect a push with the lease on the existing SHA and one `POST .../pulls`.
  - `a branch that moves after the lookup is not overwritten`: `FAKE_GIT_BEFORE_PUSH` pushes another commit to `release/v1.1.0`. The push is rejected, the remote keeps that commit, and the run returns the PR the fake serves on the second lookup.
  - `a 422 on the PR request returns the PR found on the second lookup`
  - `the token stays out of arguments and .git/config`: the git shim and fake `curl` logs have no `ARGV-LEAK`, and `git config --get-regexp extraheader` prints nothing.
- [ ] **Step 2: Run them and confirm they fail.**
  Run: `bash .github/actions/open-release-pr/tests/run.sh`
- [ ] **Step 3: Implement the script and `action.yml` in the spec's order.**
- [ ] **Step 4: Run the tests and confirm they pass,** then run `bash .github/actions/deploy-core/tests/run.sh`.
- [ ] **Step 5: Commit.**
  `git add .github/actions && git commit -m "Add open-release-pr action"`

### Task 5: `finish-release` action

**Files:**
- Create: `.github/actions/finish-release/action.yml`
- Create: `.github/actions/finish-release/scripts/finish-release.sh`
- Create: `.github/actions/finish-release/tests/run.sh`
- Modify: `.github/actions/deploy-core/tests/run.sh` in the three places from Task 2.

**Interfaces:**
- Consumes: `set-workspace-version.sh`, plus the Task 1 functions used in Task 4 and `vc_is_prerelease_version`, `vc_next_dev_version` and `vc_github_api`.
- Produces:
  - Inputs: `github-token`, `create-release` (default `true`), `base-branch` (default `main`), `changelog`, `git-user-name` and `git-user-email`.
  - Outputs: `version`, `tag`, `tag-created` (`true` or `false`) and `next-version-pr-url`, each written with `append_output`.
  - It reads `GITHUB_EVENT_NAME`, `GITHUB_REF`, `GITHUB_SHA`, and `.before` from the JSON file at `GITHUB_EVENT_PATH`.

- [ ] **Step 1: Write the failing tests.** The fixture's remote `main` has a `1.1.0-dev` commit followed by the release commit, which says `1.1.0` with the changelog cut. The test clone is a shallow `file://` clone with no tags, `GITHUB_EVENT_NAME=push`, `GITHUB_REF=refs/heads/main`, `GITHUB_SHA` is the release commit, and `GITHUB_EVENT_PATH` names a file whose `before` is the `1.1.0-dev` commit, unless a test says otherwise.
  - `does nothing on a -dev version when the base is -dev` checks that the curl log is empty and no tag is pushed.
  - `fails on a -dev version when the base says an untagged release`: the run's tree says `1.1.0-dev`, the remote `main` says `1.1.0`, and the error names `1.1.0`.
  - `fails on a prerelease version`
  - `an older stable run's retry fails while a newer release is untagged`: the run's tree says `1.1.0`, `v1.1.0` and its release exist, and the remote `main` says `1.2.0` with no `v1.2.0`. The run fails naming `1.2.0`, with no `POST` and no push.
  - `fails when the event is not push`, and `fails when GITHUB_REF is not refs/heads/main`. In both, the remote has no `v1.1.0`.
  - `fails when GITHUB_SHA is not HEAD`
  - `fails when the version is not above the newest remote tag`
  - `fails without tagging when GITHUB_SHA did not set the version`: a later commit that edits `Cargo.toml` but keeps `1.1.0` is `GITHUB_SHA`, and `before` is the release commit. The run fails, the error names `1.1.0`, and the remote has no `v1.1.0`.
  - `tags the tip of a rebase-merged release with two commits`: the release commit is followed by a changelog edit, `GITHUB_SHA` is the edit, and `before` is the `1.1.0-dev` commit. The tag points at the edit.
  - `fails when before is all zeros`
  - `creates a lightweight tag at GITHUB_SHA`: in the remote, `git cat-file -t v1.1.0` prints `commit` and the tag resolves to `GITHUB_SHA`.
  - `a later commit's run after tagging does nothing new`
  - `creates the release from the changelog section`: the log has `POST .../releases` whose body contains the section text.
  - `a 422 on the release request succeeds when the release now exists`
  - `create-release false makes no release request`
  - `skips the release when one exists`: the fake serves `GET .../releases/tags/v1.1.0` with status 200.
  - `fails when an existing tag's manifest disagrees`
  - `re-run after success changes nothing` checks that there is no new `POST` and the tag is unchanged.
  - `opens Start 1.2.0-dev development from release/start-1.2.0-dev`: the branch's `Cargo.toml` says `1.2.0-dev` and its changelog is unchanged.
  - `a patch release moves main back to the next minor -dev`: the base was `1.2.0-dev`, the release commit says `1.1.1`, and the bump PR's branch says `1.2.0-dev`.
  - `skips the bump PR when main already moved` sets the remote `main` to `1.2.0-dev` first.
  - `skips the bump PR when one is open`
  - `re-run after a failed bump PR request replaces the branch and opens the PR`
  - `the token stays out of arguments and .git/config`, as in Task 4.
- [ ] **Step 2: Run them and confirm they fail.**
  Run: `bash .github/actions/finish-release/tests/run.sh`
- [ ] **Step 3: Implement the five steps in the spec's order.** Each step checks whether its result exists before acting.
- [ ] **Step 4: Run the tests and confirm they pass,** then run `bash .github/actions/deploy-core/tests/run.sh`.
- [ ] **Step 5: Commit.**
  `git add .github/actions && git commit -m "Add finish-release action"`

### Task 6: `tag-prerelease` action

**Files:**
- Create: `.github/actions/tag-prerelease/action.yml`
- Create: `.github/actions/tag-prerelease/scripts/tag-prerelease.sh`
- Create: `.github/actions/tag-prerelease/tests/run.sh`
- Modify: `.github/actions/deploy-core/tests/run.sh` in the three places from Task 2.

**Interfaces:**
- Consumes: `set-workspace-version.sh`, found from the action's own path. From Task 1: `vc_init_credentials`, `vc_is_prerelease_version`, `vc_is_dev_version`, `vc_release_core`, `vc_newest_release_tag`, `vc_version_gt`, `vc_remote_ref_sha`, `vc_manifest_at_ref` and `vc_git`.
- Produces:
  - Inputs: `version`, `branch` and `source-sha` (all required), `github-token`, `git-user-name` and `git-user-email`.
  - Outputs: `tag` and `commit`, written with `append_output`.

- [ ] **Step 1: Write the failing tests.** The fixture's remote has `main` and `integration/axum`, both at `1.1.0-dev`, and the tag `v1.0.0`. The action runs from a clone of `main`, and `source-sha` is the tip of `integration/axum` unless a test says otherwise.
  - `tags a snapshot of the approved commit`: for `1.1.0-rc-axum.202612.1`, the remote gets a lightweight tag whose commit says that version and whose parent is `source-sha`. `integration/axum` is unchanged, no branch was pushed, the changelog in the tagged commit is unchanged, and the curl log is empty.
  - `tags the approved SHA after the branch advanced`: a commit is pushed to `integration/axum` after `source-sha` is taken. The tag's parent is still `source-sha`.
  - `uses the action's own scripts, not the snapshot's`: on `integration/axum`, `.github/actions/set-workspace-version/scripts/set-workspace-version.sh` writes a marker file and exits 1, and in a second case `.github/actions/` is deleted. Both runs succeed, no marker exists, and the caller's clone has an unchanged `HEAD` and an empty `git status --porcelain`.
  - `the token is not in set-workspace-version's environment`: the cargo shim's log has no `TOKEN-IN-ENV`.
  - `rejects 1.1.0, 1.1.0-dev, 1.1.0-rc and 1.1.0-beta.1`
  - `rejects a candidate whose release is not above the newest tag`: with `v1.1.0` on the remote, `1.1.0-rc.2` fails.
  - `rejects a source commit that is not a development version`
  - `re-run for the same source-sha does nothing`: a second run with the same `version` and `source-sha` succeeds, pushes nothing, and outputs the existing tag's commit.
  - `fails when the existing tag's manifest disagrees`.
  - `fails when the existing tag was made from another source`: after a successful run, a commit is pushed to `integration/axum`, and a run with the same `version` and the new tip as `source-sha` fails. Its message says to choose a new candidate version, and the remote tag keeps its commit.
  - `a tag that appears before the push gets the existing-tag check`: `FAKE_GIT_BEFORE_PUSH` pushes `v1.1.0-rc.1` before the action's push, which is rejected. Three cases. On a commit whose manifest disagrees, the run fails. On a commit that says `1.1.0-rc.1` and whose parent is another commit, the run fails. On a commit that says `1.1.0-rc.1` and whose only parent is `source-sha`, the run succeeds and outputs that commit. The remote tag keeps the pushed commit every time.
  - `the token stays out of arguments and .git/config`, as in Task 4.
- [ ] **Step 2: Run them and confirm they fail.** Then implement the spec's steps, run them again, and confirm they pass. The existing-tag check reads the tag's parents with `git cat-file commit FETCH_HEAD`, from its `parent` lines, after `vc_manifest_at_ref`. That fetch has depth 1, and `git rev-list --parents` shows no parent for a commit fetched that way. Run `bash .github/actions/deploy-core/tests/run.sh`.
- [ ] **Step 3: Commit.**
  `git add .github/actions && git commit -m "Add tag-prerelease action"`

### Task 7: `verify-release-tag` action

**Files:**
- Create: `.github/actions/verify-release-tag/action.yml`
- Create: `.github/actions/verify-release-tag/scripts/verify-release-tag.sh`
- Create: `.github/actions/verify-release-tag/tests/run.sh`
- Modify: `.github/actions/deploy-core/tests/run.sh` in the three places from Task 2.

**Interfaces:**
- Consumes: `vc_read_workspace_version`, `vc_is_release_version` and `vc_is_prerelease_version`.
- Produces: input `tag`, default `${{ github.ref_name }}`, passed through `env:`.

- [ ] **Step 1: Write the failing tests.**
  - `passes v1.1.0 on a 1.1.0 tree`
  - `passes v1.1.0-rc.1 on a 1.1.0-rc.1 tree`
  - `fails v1.1.1 on a 1.1.0 tree`
  - `fails v1.1.0-beta.1`, `fails v1.08.0` and `fails v1.1.0-dev`
  - `fails ts-axum-rc-20261111`
  - `runs with no cargo on PATH`
- [ ] **Step 2: Run them and confirm they fail.** Then implement, run them again, and confirm they pass. Run `bash .github/actions/deploy-core/tests/run.sh`.
- [ ] **Step 3: Commit.**
  `git add .github/actions && git commit -m "Add verify-release-tag action"`

### Task 8: Repository settings

This task is done by an org admin, before Task 9's workflows merge. It produces no code.

- [ ] **Step 1: Create the release App.** Give it repository permissions contents (write) and pull requests (write), and install it on `IABTechLab/edgezero`.
- [ ] **Step 2: Create the `release` and `release-candidate` environments.** Set each one's deployment-branch policy to selected branches, with `main` only. Add the environment variable `RELEASE_APP_CLIENT_ID`, with the App's client ID, and the environment secret `RELEASE_APP_PRIVATE_KEY` to each. Give `release-candidate` required reviewers: the maintainers who may approve a candidate.
- [ ] **Step 3: Add the two tag rulesets.**
  - "Release tag creation": target `tag`, include `refs/tags/v*`, rule `creation`, bypass actor the App with mode `always`.
  - "Release tags are permanent": target `tag`, include `refs/tags/v*`, rules `update` and `deletion`, no bypass actors.
- [ ] **Step 4: Verify.**
  Run: `gh api repos/IABTechLab/edgezero/rulesets --jq '.[] | {name, target}'`
  Expected: the two branch rulesets plus the two tag rulesets.
  Run: `gh api repos/IABTechLab/edgezero/environments/release --jq .deployment_branch_policy`
  Expected: `custom_branch_policies` is `true`. `gh api repos/IABTechLab/edgezero/environments/release/deployment-branch-policies --jq '.branch_policies[].name'` prints `main`. The same two calls for `release-candidate` give the same results, and `gh api repos/IABTechLab/edgezero/environments/release-candidate --jq '.protection_rules[].type'` includes `required_reviewers`.

### Task 9: EdgeZero release workflows

**Files:**
- Create: `.github/workflows/release-prepare.yml`. It runs on `workflow_dispatch` with a required `version` input, under `concurrency: { group: release-prepare, cancel-in-progress: false }`. Its steps are checkout, the token, the toolchain from `.tool-versions` as in `test.yml:45-55`, and `./.github/actions/open-release-pr`.
- Create: `.github/workflows/release.yml`. It runs on `push` to `main` with `paths: [Cargo.toml]`, under `concurrency: { group: release, cancel-in-progress: false }`. Its steps are checkout, the token, the toolchain, and `./.github/actions/finish-release` with `create-release: true`.
- Create: `.github/workflows/release-candidate.yml`. It runs on `workflow_dispatch` with required `version` and `branch` inputs, under `concurrency: { group: release-candidate, cancel-in-progress: false }`. It has two jobs:
  - `resolve`, with `contents: read`, no environment and no secrets. It runs `gh api "repos/$GITHUB_REPOSITORY/commits/$BRANCH" --jq .sha` with `GH_TOKEN: ${{ github.token }}`, writes the branch, SHA and version to `$GITHUB_STEP_SUMMARY`, and outputs `sha`.
  - `tag`, which needs `resolve`. Its steps are checkout of `main`, the token, the toolchain, and `./.github/actions/tag-prerelease` with `source-sha: ${{ needs.resolve.outputs.sha }}`.
- Create: `.github/workflows/release-tag-guard.yml`. It runs on `push` of tags `v*` with `contents: read`, and its steps are checkout and `./.github/actions/verify-release-tag`.

The three token-minting jobs:
- declare `environment: release`, or `environment: release-candidate` in `release-candidate.yml`, and `if: github.ref == 'refs/heads/main'`.
- set workflow permissions to `contents: read`, because the App token carries the write access.
- get the token from `actions/create-github-app-token` pinned to a full SHA, with `client-id: ${{ vars.RELEASE_APP_CLIENT_ID }}` (its `app-id` input is deprecated), `private-key: ${{ secrets.RELEASE_APP_PRIVATE_KEY }}` and `permission-contents: write`, plus `permission-pull-requests: write` in `release-prepare.yml` and `release.yml`.

- [ ] **Step 1: Write the four workflows.**
- [ ] **Step 2: Run every check the `static-checks` job in `deploy-action.yml` runs.**
  Run each of these and expect all to exit 0:
  - `actionlint -shellcheck='shellcheck -S warning'`
  - `.github/actions/deploy-core/tests/check-action-pins.sh`
  - `zizmor --offline .github`
  - `shellcheck -e SC1091 .github/actions/*/scripts/*.sh .github/actions/*/tests/*.sh .github/actions/deploy-core/tests/*.sh scripts/install-actionlint.sh scripts/install-yq.sh`
  - `bash .github/actions/deploy-core/tests/run.sh`
- [ ] **Step 3: Commit.**
  `git add .github/workflows/release*.yml && git commit -m "Add EdgeZero release workflows"`

### Task 10: Downstream guide

**Files:**
- Create: `docs/guide/release-actions.md`. It covers these topics:
  - the requirements on a calling repository, copied from the spec, including the **Allow GitHub Actions to create and approve pull requests** setting when the token is `GITHUB_TOKEN`, and the concurrency groups.
  - the App setup: `release` and `release-candidate` environments limited to the base branch, required reviewers on `release-candidate`, `environment:` on the token jobs, and a narrowed token.
  - one workflow example per action, pinned by full SHA with the tag in a comment, and the reason: the actions receive write tokens.
  - how to recover a cancelled or failed release run.
  - the Trusted Server setup from the spec, in its adoption order. It covers `## [Unreleased]` and #1799, moving `main` to a `-dev` version above every tag and changelog heading before `release-finish.yml` lands, and enabling publication or creating the release by hand. It also covers `verify-release-tag` in the `checks` job of `release-build.yml` with `if: ${{ startsWith(github.ref, 'refs/tags/v') && !contains(github.ref_name, '-') }}`, and the `phase1.test.mjs` assertion it must relax.
  - why Trusted Server does not adopt `tag-prerelease` yet: its build refuses tags on commits outside every branch, and candidate commits are on no branch.
  - how a caller of `tag-prerelease` resolves `source-sha` in an unprivileged job before the approval-gated job, and that a candidate version belongs to one commit: re-running the same approval is safe, and a new commit needs a new candidate version.
  - the note that no tag before `v1.1.0` contains the actions.
- Modify: `docs/.vitepress/config.mts`. Add the page next to the `deploy-github-actions` entry at about line 77.
- Modify: `CHANGELOG.md`. Add an entry under `## [Unreleased]` for the actions and `edgezero --version`.

- [ ] **Step 1: Write the guide and the sidebar entry.**
- [ ] **Step 2: Run the docs checks.**
  Run: `cd docs && npm run lint && npm run format && npm run build`
  Expected: all three pass.
- [ ] **Step 3: Commit.**
  `git add docs CHANGELOG.md && git commit -m "Document the release version actions for downstream projects"`

### Task 11: Trial on a fork

This task is manual and produces no code. Record each result in the second PR's description.

- [ ] **Step 1: Prepare the fork.**
  - Fork `IABTechLab/edgezero`, and push the second PR's branch to the fork's `main`.
  - Create a test App with the Task 8 permissions, and install it on the fork.
  - Repeat Task 8 steps 2 and 3 on the fork.
  - Copy the `main` ruleset, with its required checks.
- [ ] **Step 2: Release once.** Dispatch `release-prepare.yml` with version `1.1.0` and squash-merge the PR it opens.
  Expected:
  - `release-prepare.yml` refreshes the lockfiles on a fresh runner with an empty Cargo cache, and the PR's `--locked` checks pass.
  - The required checks on the release PR start without an approval.
  - `release.yml` creates the lightweight tag `v1.1.0` on the squash commit.
  - It creates a release whose notes equal the changelog section.
  - It opens `Start 1.2.0-dev development`, whose checks also start on their own.
- [ ] **Step 3: Re-run.**
  - Re-run `release.yml`. Expected: no new tag, release or PR.
  - Dispatch `release-prepare.yml` with `1.1.0` again. Expected: the run fails because `v1.1.0` exists, and nothing is pushed.
- [ ] **Step 4: Recover a cancelled release run.**
  - Merge the bump PR, then release `1.2.0`.
  - Cancel the `release.yml` run before it tags.
  - Merge a PR that edits `Cargo.toml` without changing the version.
  - Expected: that PR's run fails and names `1.2.0`.
  - Re-run the cancelled run. Expected: it tags the release commit and opens the bump PR.
  - Merge the bump PR, then release `1.3.0` with a rebase merge of a release PR that has a second commit editing the changelog. Expected: the tag points at that second commit. Merge the `1.4.0-dev` bump PR.
- [ ] **Step 5: Tag a candidate.** Push a branch `integration/x` from `main`, then dispatch `release-candidate.yml` on `main` with `branch: integration/x` and `version: 1.4.0-rc-x.1`.
  Expected:
  - The resolve job's summary shows `integration/x`, its SHA and the version.
  - The tag job waits for a reviewer's approval, and nothing is tagged before it. Push one more commit to `integration/x` while it waits, then approve.
  - `v1.4.0-rc-x.1` points at a commit whose parent is the SHA from the summary and whose `Cargo.toml` says `1.4.0-rc-x.1`.
  - `integration/x` is unchanged.
  - `release-tag-guard.yml` passes.
  - Dispatch again with the same version and approve. Expected: the resolve job shows the newer SHA, the tag job fails and says to choose a new candidate version, and `v1.4.0-rc-x.1` keeps its commit.
  - Dispatching the workflow on `integration/x` itself fails, because the `release-candidate` environment rejects the job.
- [ ] **Step 6: Check the tag protection.**
  - Push `v9.9.9` by hand. Expected: the creation ruleset rejects it.
  - Try to move or delete `v1.1.0`. Expected: rejected.
  - Disable the creation ruleset, push `v9.9.9` on a commit that says `1.4.0-dev`, then enable the ruleset again. Expected: `release-tag-guard.yml` fails.

### Task 12: Release `v1.1.0`

This task runs on `IABTechLab/edgezero` after the second PR merges and produces no code.

- [ ] **Step 1: Release.** Dispatch `release-prepare.yml` with version `1.1.0`, review the changelog section in the PR it opens, and squash-merge it.
- [ ] **Step 2: Confirm.**
  Run: `git ls-remote --tags origin v1.1.0` and `gh release view v1.1.0 --repo IABTechLab/edgezero --json tagName,isPrerelease`
  Expected: the tag points at the squash commit, the release exists, and `Start 1.2.0-dev development` is open.
- [ ] **Step 3: Merge the bump PR.**
- [ ] **Step 4: Close #584** with a comment that names the `v1.1.0` tag and its commit.
