# Release Versioning Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship four reusable composite actions that keep a Cargo workspace's version equal to its release tags and move the base branch to the next `-dev` version after each release, and adopt them in EdgeZero.

**Architecture:** The actions are bash scripts in composite actions under `.github/actions/`, next to the deploy actions. Shared functions live in `.github/actions/version-core/scripts/version-lib.sh`. Git does the tag and branch work. The GitHub REST API, called with `curl`, handles only pull requests and releases. EdgeZero calls the actions by local path from three thin workflows. Downstream projects pin them by EdgeZero tag.

**Tech Stack:** bash, git, `cargo metadata`, curl, jq, GitHub Actions composite actions, actionlint, zizmor, yq (for the pin checker). One Rust change in `edgezero-cli` (clap).

**Spec:** `docs/superpowers/specs/2026-12-10-release-versioning-design.md`

**Assumed decisions:** The owner has not answered the spec's decisions yet. This plan assumes every recommendation is accepted: composite actions with a `-dev` bump, `main` at `1.1.0-dev`, `X.(Y+1).0-dev` after a release, no release-candidate path, Keep a Changelog headings, and lightweight tags. Because the token is an action input, whether to create a GitHub App changes only the workflows in Task 7. If the owner picks release-plz instead, stop and re-plan.

**Delivery:** Tasks 1 to 3 form the first implementation PR. Tasks 4 to 8 form the second. Task 9 is the trial run before `v1.1.0`. Each PR says "Part of #584". The last one says "Closes #584".

## Global Constraints

- Scripts start with `#!/usr/bin/env bash` and `set -euo pipefail`.
- No `sed -i` and no `sort -V`. Scripts must behave the same with GNU tools (Ubuntu runners) and BSD tools (macOS).
- Environment variables use the prefix `EDGEZERO__VERSION__`. `EDGEZERO__RELEASE__` belongs to the application-release actions.
- The version pattern is `^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-dev)?$`. A release version is the same pattern without `-dev`.
- The release tag pattern is `^v[0-9]+\.[0-9]+\.[0-9]+$`. Tags are lightweight.
- After releasing `X.Y.Z`, the next version is `X.(Y+1).0-dev`.
- Changelog headings are `## [Unreleased]` and `## [X.Y.Z] - YYYY-MM-DD`.
- Branch and PR names:
  - the release branch is `release/vX.Y.Z`, with PR title `Release vX.Y.Z`.
  - the bump branch is `release/start-N`, with PR title `Start N development`.
- The default commit author is `github-actions[bot]` with email `41898282+github-actions[bot]@users.noreply.github.com`.
- Every `uses:` is pinned to a version tag or a full SHA. `.github/actions/deploy-core/tests/check-action-pins.sh` enforces this.
- Checkouts use `persist-credentials: false`. Inputs reach scripts through `env:` and are never interpolated into `run:`. zizmor must stay clean.
- Composite steps run `exec "$GITHUB_ACTION_PATH/scripts/<name>.sh"`, as `require-github-environment` does. They load the shared library from `$GITHUB_ACTION_PATH/../version-core/scripts/version-lib.sh`.
- Pushes go through `vc_git_push`. It passes the token as a per-command `http.extraheader` and never writes it to `.git/config`.
- Tests use no network and no credentials. They run against a path-only fixture workspace and a local bare remote, with `curl` faked through `PATH`.
- No `Co-Authored-By` trailers or AI bylines in commits or PR bodies.

## Review Focus

1. **Shallow checkout without tags.** The default `actions/checkout` fetches no tags. A lower-bound check against local tags would pass vacuously, so it must read remote tags. Owner: Tasks 1 and 5.
2. **Brackets before `version` in a TOML section, and `version =` lines in other sections.** Only the `[workspace.package]` line may change. Trusted Server has `authors = []` before `version`. Owner: Task 1.
3. **A changelog heading for the target version already exists.** Trusted Server already has `## [1.2.0]`. The cut must fail, unless the workspace already says that version, which means a re-run. Owner: Task 1.
4. **`GITHUB_SHA` differs from the checked-out `HEAD`.** The run must fail before pushing any ref. Owner: Task 5.
5. **A lockfile inside a member directory**, like Trusted Server's codegen crate. It must be skipped with a warning that names it, and every other lockfile is still refreshed. Owner: Task 1.

---

### Task 1: `version-core` library

**Files:**
- Create: `.github/actions/version-core/scripts/version-lib.sh`
- Create: `.github/actions/version-core/tests/make-fixture.sh`
- Create: `.github/actions/version-core/tests/fake-curl`
- Create: `.github/actions/version-core/tests/run.sh`

**Interfaces:**
- Produces. Every function is in `version-lib.sh`. A function returns non-zero and prints `::error::<reason>` to stderr on failure.
  - `vc_is_version <v>` returns 0 when `v` matches the version pattern.
  - `vc_is_release_version <v>` returns 0 when `v` is a version without `-dev`.
  - `vc_version_gt <a> <b>` returns 0 when release version `a` is greater than `b`, comparing each component as a number.
  - `vc_next_dev_version <X.Y.Z>` prints `X.(Y+1).0-dev`.
  - `vc_read_workspace_version` reads a manifest on stdin and prints `[workspace.package] version`. It returns 1 if that is missing.
  - `vc_write_workspace_version <manifest> <version>` replaces only that line, through a temporary file and `mv`.
  - `vc_check_members <root> <version>` checks every package from `cargo metadata --no-deps` and fails, naming each one that reports another version.
  - `vc_lockfile_workspaces <root>` prints the relative directories to refresh, one per line. It prints `::warning::skipping <path>: not a workspace root` to stderr for every skipped file.
  - `vc_refresh_lockfiles <root>` runs `cargo metadata --format-version 1 >/dev/null`, without `--offline`, in each directory.
  - `vc_cut_changelog <file> <version> <date> <previous_version>` does the step 5 cut from the spec.
  - `vc_changelog_section <file> <version>` prints the body of `## [version]` up to the next `## [`.
  - `vc_remote_release_tags` prints the `vX.Y.Z` tags on `origin`, using `git ls-remote --tags` and dropping `^{}` entries.
  - `vc_newest_release_tag` prints the greatest of those tags by `vc_version_gt`, or nothing.
  - `vc_manifest_at_ref <ref>` runs `git fetch --depth 1 origin <ref>` and prints `Cargo.toml` from `FETCH_HEAD`.
  - `vc_git_push <refspec>` pushes to `origin` with `EDGEZERO__VERSION__GITHUB_TOKEN` as a basic-auth `http.extraheader`.
  - `vc_github_api <method> <path> [json]` prints the response body. It returns 0 for 2xx, 4 for 404, and 1 otherwise. It reads `EDGEZERO__VERSION__API_URL`, `EDGEZERO__VERSION__REPOSITORY` and `EDGEZERO__VERSION__GITHUB_TOKEN`.
  - `vc_find_open_pr <branch>` prints the URL of the open PR whose head is that branch, or nothing.
  - `vc_open_pr <branch> <base> <title> <body>` prints the new PR's URL.
- `make-fixture.sh <dir>` creates three things:
  - `<dir>/remote.git`, a bare remote.
  - `<dir>/work`, a clone that tracks it with `main` pushed. It contains:
    - a root `Cargo.toml` with members `crates/alpha` and `crates/beta`, `exclude = ["examples/nested"]`, and `[workspace.package]` containing `authors = []`, `edition = "2021"` and `version = "0.1.0"`, in that order.
    - a `[workspace.metadata.example]` section with `version = "0.1.0"`.
    - `examples/nested`, its own workspace, with a path dependency on `alpha`.
    - a stale `crates/beta/Cargo.lock`.
    - `CHANGELOG.md` with `## [Unreleased]`, one entry, then `## [0.0.9] - 2026-01-01`.
  - Every lockfile comes from `cargo generate-lockfile` and is committed.
  - It copies the repository's `.tool-versions` into `<dir>/work` and `<dir>/work/examples/nested`. Under asdf, `cargo` in a directory without one fails to pick a toolchain.
- `fake-curl` serves canned responses from `$FAKE_GH_DIR/<METHOD><path with / as _>.json` and `.status`, where a missing file means 404. It appends `METHOD URL BODY` to `$FAKE_GH_LOG`.

- [ ] **Step 1: Write the failing tests in `tests/run.sh`.** Use the pass and fail counters from `require-github-environment/tests/run.sh`. Each test runs in a fresh fixture.
  - `version pattern accepts 1.2.3 and 1.2.3-dev and rejects v1.2.3, 1.2, 01.2.3, 1.2.3-rc.1`
  - `version_gt compares numerically` checks that `1.10.0 > 1.9.0` and that `1.0.0 > 1.0.0` is false.
  - `next dev version of 1.1.0 is 1.2.0-dev`
  - `write changes only the workspace.package line`: after writing `1.1.0-dev`, `git diff --unified=0 Cargo.toml` shows exactly one removed and one added line, and `[workspace.metadata.example]` still says `0.1.0`.
  - `write fails when [workspace.package] has no version`
  - `check_members names a member that does not inherit`: set `crates/beta` to `version = "0.0.1"` and expect a failure whose stderr contains `beta`.
  - `lockfile discovery picks root and nested, skips member-internal`: the output is exactly `.` and `examples/nested`, and stderr contains `skipping crates/beta/Cargo.lock`.
  - `refresh rewrites only member version lines`: after a write and a refresh, every changed line in `Cargo.lock` and `examples/nested/Cargo.lock` matches `^[-+]version = `.
  - `cut moves unreleased entries under the dated heading`: with date `2026-12-10`, the file has `## [Unreleased]`, a blank line, then `## [1.1.0] - 2026-12-10` followed by the entry.
  - `cut fails when the heading exists and the workspace is at another version`
  - `cut is a no-op when the heading exists and the workspace is already at that version`
  - `cut fails without an Unreleased heading`
  - `changelog_section prints only that section's body`
  - `newest release tag reads remote tags from a shallow clone`: push `v0.0.9`, `v0.0.10` and `ts-x` to the remote, clone with `--depth 1 --no-tags`, and expect `v0.0.10`.
  - `manifest_at_ref reads a tag's Cargo.toml in a shallow clone`
  - `github_api maps 404 to exit 4 and logs the request`

- [ ] **Step 2: Run the tests and confirm they fail.**
  Run: `bash .github/actions/version-core/tests/run.sh`
  Expected: failures, with `version-lib.sh: No such file`.

- [ ] **Step 3: Implement `version-lib.sh` with the signatures above.** Track TOML sections with `awk`: on each line matching `^\[`, record the current section, and replace `^version = ` only inside `[workspace.package]`. To detect a path entry in a lockfile, read it in blank-line-separated records (`awk 'BEGIN{RS=""}'`) and match a record that has `name = "<member>"` and no `source = ` line. A directory counts as a workspace root when `cargo metadata --no-deps` run there reports `workspace_root` equal to that directory.

- [ ] **Step 4: Run the tests on macOS and confirm they pass.**
  Run: `bash .github/actions/version-core/tests/run.sh`
  Expected: every test passes and the script exits 0. The Linux run happens in CI in Task 7.

- [ ] **Step 5: Commit.**
  `git add .github/actions/version-core && git commit -m "Add version-core library for release version actions"`

### Task 2: `set-workspace-version` action

**Files:**
- Create: `.github/actions/set-workspace-version/action.yml`
- Create: `.github/actions/set-workspace-version/scripts/set-workspace-version.sh`
- Create: `.github/actions/set-workspace-version/tests/run.sh`
- Modify: `.github/actions/deploy-core/tests/run.sh`. Add `test_version_release_actions()` next to `test_release_producer_and_environment_preflight()` (defined at about line 2311). It runs the `version-core` tests and each action's `tests/run.sh` that exists. Call it right after the call at about line 3886. Tasks 4 to 6 add their suites to this function.

**Interfaces:**
- Consumes: from Task 1, `vc_is_version`, `vc_read_workspace_version`, `vc_write_workspace_version`, `vc_check_members`, `vc_refresh_lockfiles` and `vc_cut_changelog`.
- Produces:
  - `set-workspace-version.sh <version>`, run from the repository root. It reads `EDGEZERO__VERSION__CHANGELOG` (default `CHANGELOG.md`, where empty means skip) and `EDGEZERO__VERSION__RELEASE_DATE` (default today's UTC date). Tasks 3, 4 and 5 call it.
  - The action has inputs `version` (required) and `changelog` (default `CHANGELOG.md`), and output `version`.

- [ ] **Step 1: Write the failing tests in `tests/run.sh`.**
  - `sets 1.1.0-dev without touching the changelog`
  - `sets 1.1.0 and cuts the changelog with the injected date`
  - `second run with the same release version changes nothing` checks that `git status --porcelain` is empty after a commit and a re-run.
  - `rejects 1.1` and leaves the tree unchanged.
  - `changelog '' skips the cut`
  - `action.yml passes inputs through env only`: `yq '.runs.steps[].run' action.yml` contains no `${{`.

- [ ] **Step 2: Run them and confirm they fail.**
  Run: `bash .github/actions/set-workspace-version/tests/run.sh`

- [ ] **Step 3: Implement the script and `action.yml`.** The script reads the previous version, then writes, checks members, refreshes lockfiles and cuts the changelog, in that order. `action.yml` follows `require-github-environment/action.yml`, including blanking the provider credential variables.

- [ ] **Step 4: Run the action tests and the dispatcher.**
  Run: `bash .github/actions/set-workspace-version/tests/run.sh && bash .github/actions/deploy-core/tests/run.sh`
  Expected: both exit 0, and the dispatcher lists the new section.

- [ ] **Step 5: Commit.**
  `git add .github/actions && git commit -m "Add set-workspace-version action"`

### Task 3: Align EdgeZero to `1.1.0-dev` and add `edgezero --version`

**Files:**
- Modify: `Cargo.toml:29` and the six lockfiles, all written by the script.
- Modify: `CHANGELOG.md`. Rename the heading `## Unreleased` to `## [1.0.0] - 2026-12-07`, then add `## [Unreleased]` above it. Do this by hand. The script does not cut for `-dev` versions.
- Modify: `docs/guide/adapters/overview.md:91`. Change the link text "Unreleased migration table" to "1.0.0 migration table".
- Modify: `crates/edgezero-cli/src/args.rs:14`. Add `version` to `#[command(...)]`.
- Test: `crates/edgezero-cli/src/args.rs`, in its existing `#[cfg(test)]` module, or a new one if it has none.

The parser is `pub struct Args` at `args.rs:15`. Generated app CLIs declare their own `Args` in `templates/cli/src/main.rs.hbs`, so this change does not reach them.

- [ ] **Step 1: Write the failing test** `version_flag_prints_package_version`. It runs `Args::try_parse_from(["edgezero", "--version"])`, expects `Err(e)` with `e.kind() == clap::error::ErrorKind::DisplayVersion`, and expects `e.to_string()` to contain `env!("CARGO_PKG_VERSION")`.
- [ ] **Step 2: Run it and confirm it fails.**
  Run: `cargo test -p edgezero-cli version_flag_prints_package_version`
  Expected: FAIL, because the kind is `UnknownArgument`.
- [ ] **Step 3: Add `version` to the command attribute.**
- [ ] **Step 4: Run the script.**
  Run: `.github/actions/set-workspace-version/scripts/set-workspace-version.sh 1.1.0-dev`
  Then run `git diff --stat`. Expected: `Cargo.toml` plus exactly the six lockfiles named in the spec. Task 9 repeats the run on a fresh runner with an empty Cargo cache.
- [ ] **Step 5: Edit the changelog and the overview link text.**
- [ ] **Step 6: Run the full prescribed suite.** This is the first prerelease version to go through every gate.
  Run: `VICEROY_BIN=<repaired viceroy> scripts/run_tests.sh`, with Viceroy built per `patches/viceroy/README.md`. The suite includes the five CI gates, the feature matrices, `examples/app-demo`, the harness and `check_outbound_docs_contract.mjs`.
  Then run `bash .github/actions/deploy-core/tests/run.sh`.
  Expected: both pass, and `cargo run -p edgezero-cli -- --version` prints `edgezero 1.1.0-dev`.
- [ ] **Step 7: Commit.**
  `git commit -am "Align main to 1.1.0-dev and add edgezero --version"`

### Task 4: `open-release-pr` action

**Files:**
- Create: `.github/actions/open-release-pr/action.yml`
- Create: `.github/actions/open-release-pr/scripts/open-release-pr.sh`
- Create: `.github/actions/open-release-pr/tests/run.sh`

**Interfaces:**
- Consumes: `set-workspace-version.sh` from Task 2. From Task 1, `vc_is_release_version`, `vc_newest_release_tag`, `vc_version_gt`, `vc_remote_release_tags`, `vc_find_open_pr`, `vc_open_pr`, `vc_git_push` and `vc_changelog_section`.
- Produces:
  - Inputs: `version`, `github-token`, `base-branch` (default `main`), `changelog`, `git-user-name` and `git-user-email`.
  - Output: `pr-url`.
  - The PR body is the changelog section for the version, or `Release v<version>` when the changelog is skipped.

- [ ] **Step 1: Write the failing tests.** Use the Task 1 fixture, cloned with `--depth 1 --no-tags`, and the fake `curl`.
  - `opens a PR for 1.1.0`: the remote has branch `release/v1.1.0` with one commit titled `Release v1.1.0`, and the fake log has `POST .../pulls` with `"base":"main"`.
  - `rejects 1.1.0-dev`
  - `rejects a version not above the newest remote tag`: the remote has `v2.0.0` and the request is `1.5.0`.
  - `rejects an existing tag`
  - `returns the open PR and changes nothing on a re-run`: the fake serves one open PR, and the log has no `POST`.
  - `re-run after a failed PR request replaces the branch and opens the PR`: the remote already has `release/v1.1.0` and there is no open PR. Expect a force-push of the branch and one `POST .../pulls`.
  - `never writes the token to .git/config`: after the run, `git config --get-regexp extraheader` prints nothing.
- [ ] **Step 2: Run them and confirm they fail.**
- [ ] **Step 3: Implement the script and `action.yml`.**
- [ ] **Step 4: Run the tests and confirm they pass,** then run the dispatcher.
- [ ] **Step 5: Commit.**
  `git add .github/actions/open-release-pr && git commit -m "Add open-release-pr action"`

### Task 5: `finish-release` action

**Files:**
- Create: `.github/actions/finish-release/action.yml`
- Create: `.github/actions/finish-release/scripts/finish-release.sh`
- Create: `.github/actions/finish-release/tests/run.sh`

**Interfaces:**
- Consumes: `set-workspace-version.sh`, plus the Task 1 functions used in Task 4 and `vc_manifest_at_ref`, `vc_next_dev_version` and `vc_github_api`.
- Produces:
  - Inputs: `github-token`, `create-release` (default `true`), `base-branch` (default `main`), `changelog`, `git-user-name` and `git-user-email`.
  - Outputs: `version`, `tag`, `tag-created` (`true` or `false`) and `next-version-pr-url`.
  - It reads `GITHUB_SHA`.

- [ ] **Step 1: Write the failing tests.** The fixture's `main` says `1.1.0`, the changelog has been cut, and the clone has no tags.
  - `does nothing on a -dev version` checks that the log is empty and no tags are pushed.
  - `fails when GITHUB_SHA is not HEAD` checks that the remote has no `v1.1.0`.
  - `fails when the version is not above the newest remote tag`
  - `creates a lightweight tag at GITHUB_SHA`: in the remote, `git cat-file -t v1.1.0` prints `commit` and the tag resolves to `GITHUB_SHA`.
  - `creates the release from the changelog section`: the log has `POST .../releases` whose body contains the section text.
  - `create-release false makes no release request`
  - `skips the release when one exists`: the fake serves `GET .../releases/tags/v1.1.0` with status 200.
  - `fails when an existing tag's manifest disagrees`
  - `re-run after success changes nothing` checks that there is no new `POST` and the tag is unchanged.
  - `opens Start 1.2.0-dev development from release/start-1.2.0-dev`: the branch's `Cargo.toml` says `1.2.0-dev` and its changelog is unchanged.
  - `skips the bump PR when main already moved` sets the remote `main` to `1.2.0-dev` first.
  - `skips the bump PR when one is open`
  - `re-run after a failed bump PR request replaces the branch and opens the PR`
- [ ] **Step 2: Run them and confirm they fail.**
- [ ] **Step 3: Implement the five steps in the spec's order.** Each step checks whether its result exists before acting.
- [ ] **Step 4: Run the tests and confirm they pass,** then run the dispatcher.
- [ ] **Step 5: Commit.**
  `git add .github/actions/finish-release && git commit -m "Add finish-release action"`

### Task 6: `verify-release-tag` action

**Files:**
- Create: `.github/actions/verify-release-tag/action.yml`
- Create: `.github/actions/verify-release-tag/scripts/verify-release-tag.sh`
- Create: `.github/actions/verify-release-tag/tests/run.sh`

**Interfaces:**
- Consumes: `vc_read_workspace_version` and the release tag pattern.
- Produces: input `tag`, default `${{ github.ref_name }}`, passed through `env:`.

- [ ] **Step 1: Write the failing tests.**
  - `passes v1.1.0 on a 1.1.0 tree`
  - `fails v1.1.1 on a 1.1.0 tree`
  - `fails v1.1.0-rc.1`
  - `fails ts-axum-rc-20261111`
- [ ] **Step 2: Run them and confirm they fail.** Then implement, run them again, and confirm they pass.
- [ ] **Step 3: Commit.**
  `git add .github/actions/verify-release-tag && git commit -m "Add verify-release-tag action"`

### Task 7: EdgeZero release workflows

**Files:**
- Create: `.github/workflows/release-prepare.yml`. It runs on `workflow_dispatch` with a required `version` input. It needs `contents: write` and `pull-requests: write`. Its steps are checkout, the toolchain from `.tool-versions` as in `test.yml:47-51`, and `./.github/actions/open-release-pr`.
- Create: `.github/workflows/release.yml`. It runs on `push` to `main` with `paths: [Cargo.toml]`, under `concurrency: { group: release, cancel-in-progress: false }`, with the same permissions. Its steps are checkout, the toolchain, and `./.github/actions/finish-release` with `create-release: true`.
- Create: `.github/workflows/release-tag-guard.yml`. It runs on `push` of tags `v*` with `contents: read`, and its steps are checkout and `./.github/actions/verify-release-tag`.
- Each workflow gets its token through one step:
  - With the App (decision 5), the step uses `actions/create-github-app-token` pinned to a SHA, with `vars.RELEASE_APP_ID` and `secrets.RELEASE_APP_PRIVATE_KEY`.
  - Without it, the step passes `github.token`.

- [ ] **Step 1: Write the three workflows.**
- [ ] **Step 2: Run the static checks the `static-checks` job runs.**
  Run each of these and expect all to exit 0:
  - `actionlint -shellcheck='shellcheck -S warning'`
  - `.github/actions/deploy-core/tests/check-action-pins.sh`
  - `zizmor --offline .github`
  - `bash .github/actions/deploy-core/tests/run.sh`
- [ ] **Step 3: Commit.**
  `git add .github/workflows/release*.yml && git commit -m "Add EdgeZero release workflows"`
- [ ] **Step 4: Ask an org admin for the repository settings.** This applies only if decisions 5 and 6 are accepted.
  - Create the release GitHub App with contents and pull-requests write access.
  - Store its ID as the variable `RELEASE_APP_ID` and its key as the secret `RELEASE_APP_PRIVATE_KEY`.
  - Add a tag ruleset that restricts creation of `refs/tags/v*`, with the App as its only bypass actor.
  - Verify with `gh api repos/IABTechLab/edgezero/rulesets`. Expected: a ruleset with `target: tag`.

### Task 8: Downstream guide

**Files:**
- Create: `docs/guide/release-actions.md`. It covers four things:
  - the requirements on a calling repository, copied from the spec.
  - one workflow example per action, pinned `@v1.1.0`.
  - the Trusted Server setup: `create-release: false`, an App token, and `verify-release-tag` before `build`.
  - the note that no tag before `v1.1.0` contains the actions.
- Modify: `docs/.vitepress/config.mts`. Add the page next to the `deploy-github-actions` entry at about line 77.
- Modify: `CHANGELOG.md`. Add an entry under `## [Unreleased]` for the actions and `edgezero --version`.

- [ ] **Step 1: Write the guide and the sidebar entry.**
- [ ] **Step 2: Run the docs checks.**
  Run: `cd docs && npm run lint && npm run format && npm run build`
  Expected: all three pass.
- [ ] **Step 3: Commit.**
  `git add docs CHANGELOG.md && git commit -m "Document the release version actions for downstream projects"`

### Task 9: Trial on a fork

This task is manual and produces no code. Record each result in the second PR's description.

- [ ] **Step 1: Prepare the fork.** Fork `IABTechLab/edgezero` and push the second PR's branch to the fork's `main`.
- [ ] **Step 2: Release once.** Dispatch `release-prepare.yml` with version `1.1.0` and squash-merge the PR it opens.
  Expected:
  - `release-prepare.yml` refreshes the lockfiles on a fresh runner with an empty Cargo cache, and the PR's `--locked` checks pass.
  - `release.yml` creates the lightweight tag `v1.1.0` on the squash commit.
  - It creates a release whose notes equal the changelog section.
  - It opens `Start 1.2.0-dev development`.
  - The required checks on both PRs run. Without the App, they need an approval click.
- [ ] **Step 3: Re-run.** Re-run both workflows.
  Expected: no new tag, release or PR.
- [ ] **Step 4: Check the tag guard.** Create a tag by hand, `v9.9.9` on a commit that says `1.2.0-dev`.
  Expected: `release-tag-guard.yml` fails.
