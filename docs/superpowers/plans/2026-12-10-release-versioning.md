# Release Versioning Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a maintainer release from GitHub's Releases page. After each `v*` tag, a workflow checks the tag and pushes one `Finish v<V>` commit to `main` that sets `X.Y.(Z+1)-dev` and, for a release, cuts the changelog. Ship the steps as three composite actions that Trusted Server can reuse.

**Architecture:** The actions are bash scripts in composite actions under `.github/actions/`, next to the deploy actions. Shared version code lives in `.github/actions/version-core/scripts/version-lib.sh`, which sources `deploy-core/scripts/common.sh`. Remote tags and branches are read with `git ls-remote` and `git fetch --depth 1`. The REST compare endpoint answers whether a tag's commit is on the base branch. `release.yml` has a `start` job on `v*` tag pushes, which dispatches a `finish` job on `main`. Only `finish` holds the release deploy key. `finish-release` reads with `github.token` and pushes over SSH with the key.

**Tech Stack:** bash, git, `cargo metadata`, curl, jq, ssh, GitHub Actions composite actions and workflows, actionlint 1.7.7, ShellCheck, zizmor 1.16.3, VitePress.

**Spec:** `docs/superpowers/specs/2026-12-10-release-versioning-design.md`. The owner approved its current revision on 2026-12-24. That revision replaces the release PRs of the revision approved at `eb823ec3`. On 2026-12-25 the owner chose a deploy key over the release App for the finish push, after weighing a PR-based finish and a manual version bump (spec decision 7).

## Starting point

#585 at `d9ace8f5` implemented the earlier revision. This plan reworks it. These parts stay as they are:

- `deploy-core`'s shared helpers: `github_api`, which Task 3 extends for paths from the API root, `github_error_text`, `warning`, `tests/harness.sh` and `tests/fake-github-curl.sh`.
- `require-github-environment`'s move to `github_api`.
- `version-core`'s version patterns and order, `vc_next_version`, `vc_next_dev_version`, the workspace and lockfile functions, the changelog cut and section reader, the credential and remote functions, and the fixture, `git` shim and fixture helpers under `version-core/tests/`.
- `main` at `1.1.1-dev`, the changelog split into `[1.0.0]`, `[1.0.1]`, `[1.1.0]` and `[Unreleased]`, `edgezero --version` with its tests, and the docs edits to `getting-started.md`, `adapters/overview.md`, the two deploy guides and `config.mts`.

Tasks 1 to 6, 8 and 9 are #585's code. Tasks 7, 10 and 11 are manual. An org or repository admin does Task 7 before #585 merges. #585 merges after the fork trial in Task 10. Task 11 is the first release, after which #584 closes. #585 says "Part of #584" and uses no closing keyword.

## Global Constraints

- Scripts start with `#!/usr/bin/env bash` and `set -euo pipefail`. They behave the same with GNU tools and with macOS's BSD tools and bash 3.2. No `sed -i` and no `sort -V`.
- The GitHub settings are `EDGEZERO__GITHUB__API_URL`, `EDGEZERO__GITHUB__REPOSITORY`, `EDGEZERO__GITHUB__TOKEN` and, for `finish-release` only, `EDGEZERO__GITHUB__DEPLOY_KEY`. Every other variable uses the prefix `EDGEZERO__VERSION__`.
- Release version `^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$`. Development version: the same with `-dev`. Candidate version: the same with `-rc\.([1-9][0-9]*)`. A release or candidate tag is `v` plus that version. Other tags never count.
- Next versions after a tag `P`: `vc_next_version P patch|minor|major` (the `semver.inc` rules already in the library), each also as a candidate `-rc.N` with `N` one above the greatest remote `v<core>-rc.<N>` other than the tag under check, or 1.
- After a tag for `X.Y.Z` or `X.Y.Z-rc.N`, the next development version is `X.Y.(Z+1)-dev`.
- The finish commit's message is `Finish v<V>`. Its default author is `github-actions[bot]`, `41898282+github-actions[bot]@users.noreply.github.com`.
- A push to the base branch is a plain fast-forward push. No `--force`, no `--force-with-lease` and no `+` refspec, because the deploy key may bypass the rule against non-fast-forward pushes. At most three attempts.
- Credentials: every `ls-remote` and `fetch` goes through `vc_git` with the token. Each action calls `vc_init_credentials` before its first remote command. `curl` runs only inside `github_api`. The token never appears in arguments, `.git/config` or logs.
- Only the push uses the deploy key, over SSH to `git@<host>:<owner>/<repo>.git`, as the spec's "Remote access and credentials" describes. It runs `git` itself, not through `vc_git`, so it carries no token. `GIT_SSH_COMMAND` and `GIT_SSH_VARIANT=ssh` are set in that one git command's environment, never exported and never written to `.git/config`. Known hosts come only from `GET /meta`, never from `ssh-keyscan` or `StrictHostKeyChecking=accept-new`. The script removes `EDGEZERO__GITHUB__DEPLOY_KEY` from its environment as soon as it reads it, so no process it starts sees the key. The key is masked before any git command, written only to a mode-600 `mktemp` file in a temporary directory outside the checkout, and never appears in arguments, `.git/config` or logs.
- Composite steps run `exec "$GITHUB_ACTION_PATH/scripts/<name>.sh"` with the inputs in `env:` and the provider-credential scrub list the existing actions use. Nothing is interpolated into `run:`. Step outputs are written only with `append_output <name> "<value>"`.
- Another action runs `set-workspace-version.sh` only through `vc_run_set_workspace_version`.
- Every `uses:` in a workflow that holds a secret is pinned to a full SHA with the tag in a comment. `.github/actions/deploy-core/tests/check-action-pins.sh` must pass. Checkouts use `persist-credentials: false`. zizmor must stay clean.
- Tests use no network and no credentials: the path-only fixture, a local bare remote, the fake `curl`, the logging `git` shim and a logging `ssh` shim that runs `git-receive-pack` against the bare remote. They reuse `deploy-core/tests/harness.sh`, `version-core/tests/fixture-helpers.sh` and the fake `curl`. Library functions run in a child shell, as the existing runners do.
- Each action's runner is listed in `.github/actions/deploy-core/tests/run.sh`: the action lists, `run_version_runners`, the stub list and the public-surface block. A task that changes an action's inputs or outputs updates its public surface in the same commit.
- Code comments and test names describe behavior. They never mention PRs, tasks, rounds or review.
- ShellCheck 0.10 and 0.11 pass on every script.
- No `Co-Authored-By` trailers or AI bylines in commits.

## Review Focus

1. **An annotated tag.** `git tag -a` pushed by hand. `ls-remote` gives the tag object's SHA, not the commit, so the compare call would ask about the wrong object. The check rejects it and says tags must be lightweight. Owner: Task 3.
2. **A tag typed with stray characters,** such as a trailing newline or space from the dispatch form. The form check rejects it before any remote access. `finish-release` reads `GET /meta` only after the tag check, so it makes no remote access for such a tag either. Owner: Tasks 3 and 4.
3. **A push GitHub declines,** for example when the ruleset doesn't have the bypass actor "Deploy keys" yet, or the key is read-only. That push fails at once with git's message and is not retried as if `main` had moved. Owner: Tasks 3 and 4.
4. **A base branch that says a release or candidate version,** set by hand. The finish run fails before writing and names the version. Owner: Task 4.
5. **A finish run for an older tag after a newer one exists.** It fails at step 3 of the tag check and pushes nothing. Owner: Task 3.
6. **The deploy key's value.** A value that isn't a private key fails without being printed. The key never reaches the logs, the workspace, `.git/config` or the environment of a process the script starts, and both temporary files are gone after every exit the shell handles. A temporary directory that ssh would read differently, or one inside the checkout, fails before either file exists. Owner: Tasks 3 and 4.
7. **The SSH host check.** Known hosts come only from `GET /meta`. A failed request, or one that lists no keys, fails before any push. Owner: Task 3.

---

### Task 1: Remove `open-release-pr` and the release PR workflows

**Files:**
- Delete: `.github/actions/open-release-pr/` (`action.yml`, `scripts/open-release-pr.sh`, `tests/run.sh`)
- Delete: `.github/workflows/release-prepare.yml`, `.github/workflows/release-tag-guard.yml`
- Modify: `.github/actions/deploy-core/tests/run.sh`: drop `open-release-pr` from both action lists, its public-surface block, `run_version_runners` and the stub list
- Modify: `.github/actions/version-core/tests/fixture-helpers.sh`: drop `run_open_release_pr` and its documentation lines

The library keeps the pull-request, cap and lease helpers for now, because the old `finish-release.sh` still calls them. Task 6 removes them.

- [ ] **Step 1:** Delete the files and edit the two runners as listed.
- [ ] **Step 2:** `bash .github/actions/deploy-core/tests/run.sh`. Expected: no failures. The version runners for `version-core`, `set-workspace-version`, `finish-release` and `verify-release-tag` still pass.
- [ ] **Step 3:** `grep -rn 'open-release-pr\|release-prepare\|release-tag-guard\|run_open_release_pr' .github scripts`. Expected: no output.
- [ ] **Step 4:** Commit: `Remove the release PR action and its workflows`.

### Task 2: `set-workspace-version` without the changelog

**Files:**
- Modify: `.github/actions/set-workspace-version/action.yml`: drop the `changelog` input and `EDGEZERO__VERSION__CHANGELOG`; the description no longer mentions the changelog
- Modify: `.github/actions/set-workspace-version/scripts/set-workspace-version.sh`: drop `changelog`, `EDGEZERO__VERSION__RELEASE_DATE`, the changelog preflight and the cut
- Modify: `.github/actions/set-workspace-version/tests/run.sh`
- Modify: `.github/actions/version-core/scripts/version-lib.sh`: `vc_check_release_run` no longer exports `EDGEZERO__VERSION__CHANGELOG`. `vc_read_workspace_version` and `vc_write_workspace_version` share one awk function, `version_line`, in `VC_AWK_VERSION_LINE`. It accepts a `version` line with any spacing and an optional comment that sets a one-line string in double or single quotes. It refuses a multi-line string and a double-quoted string with a backslash. The write keeps the line's spacing, quotes and comment. Both take a line that starts with `[` after any spaces or tabs as a table header
- Modify: `.github/actions/version-core/tests/run.sh`: `test_version_spellings`, `test_unsupported_version_strings` and `test_indented_headers`
- Modify: `.github/actions/version-core/tests/fixture-helpers.sh`: `commit_version` cuts the changelog for a release version itself, with `vc_cut_changelog` on `RELEASE_DATE`, so the old `finish-release` runner keeps passing until Task 4
- Modify: `.github/actions/deploy-core/tests/run.sh`: the `set-workspace-version` public surface is `in version true none` and `out version`

**Interfaces:**
- Produces: `set-workspace-version.sh <version>` (or `EDGEZERO__VERSION__VERSION`) sets the version and refreshes lockfiles, and never reads or writes a changelog.

- [ ] **Step 1: Tests.** In `set-workspace-version/tests/run.sh`: `test_release_version` asserts that a release version leaves `CHANGELOG.md` byte for byte unchanged. Delete `test_heading_collision`, `test_changelog_skipped` and `test_release_date`. `test_compact_version_line` sets `1.0.2-dev` on a manifest whose line reads `version="0.1.0"`, and the line then reads `version="1.0.2-dev"`. In `version-core/tests/run.sh`, `test_version_spellings` checks `version="0.1.0"`, `version = '0.1.0'` and an indented line with a tab and a comment. Cargo reads `0.1.0` before the write and the new version after it, and the write changes only the version. `test_unsupported_version_strings` checks that `version = """0.1.0"""` and `version = "0.1.\u0030"`, which Cargo reads as `0.1.0`, make the read return 1 and the write fail with `Cargo.toml` unchanged. `test_indented_headers` removes `[workspace.package]`'s version and indents the next header, `[workspace.metadata.example]`, whose table says `version = "0.1.0"`. The read returns 1 and the write fails with `Cargo.toml` unchanged. Under an indented `  [workspace.package]  # shared` header, Cargo reads `0.1.0`, the read prints it, and the write changes only the version line. `test_action_environment` asserts that the action passes no `EDGEZERO__VERSION__CHANGELOG` or `EDGEZERO__VERSION__RELEASE_DATE`.
- [ ] **Step 2:** `bash .github/actions/set-workspace-version/tests/run.sh`. Expected: `test_release_version` fails, because the script still cuts.
- [ ] **Step 3:** Make the script, action and library edits listed above. The header comment says what the script does now.
- [ ] **Step 4:** `bash .github/actions/deploy-core/tests/run.sh`. Expected: no failures.
- [ ] **Step 5:** Commit: `Leave the changelog to finish-release`.

### Task 3: The tag check and a fast-forward push in `version-core`

**Files:**
- Modify: `.github/actions/version-core/scripts/version-lib.sh`
- Modify: `.github/actions/version-core/tests/run.sh`
- Modify: `.github/actions/version-core/tests/fixture-helpers.sh`
- Modify: `.github/actions/deploy-core/scripts/common.sh`: `github_api` requests a path that starts with `/` as `$api_url$path` instead of `$api_url/repos/$repository/$path`
- Modify: `.github/actions/deploy-core/tests/run.sh`: a test for that path
- Create: `.github/actions/version-core/tests/ssh-shim.sh`: a logging `ssh` that runs `git-receive-pack` against the bare remote, so the SSH push runs offline, and logs the key file's mode and the known_hosts lines but never the key
- Modify: `.github/actions/version-core/tests/git-shim.sh`: logs `GIT_SSH_COMMAND` and `GIT_SSH_VARIANT`, flags a line of the test's deploy key, `FAKE_DEPLOY_KEY`, in any argument, and logs `DEPLOY-KEY-ENV` when `EDGEZERO__GITHUB__DEPLOY_KEY` is in its environment
- Modify: `.github/actions/deploy-core/tests/fake-github-curl.sh`: flags a line of `FAKE_DEPLOY_KEY` in any argument, and logs `DEPLOY-KEY-ENV` the same way. The ssh shim does both too

**Interfaces:**
- Produces:
  - `vc_tag_commit <tag>`: prints the commit SHA of `refs/tags/<tag>` on origin, or nothing when the tag is absent. Fails, naming the tag, when it is annotated (origin also lists `refs/tags/<tag>^{}`): "release and candidate tags must be lightweight".
  - `vc_check_tag <tag> <base>`: runs the spec's tag check and prints the version without its `v`. It reads the remote version tags once and excludes the tag under check once, for step 3, for the previous tag `P` and for the candidate number.
  - `vc_init_deploy_key <key file>`: reads `EDGEZERO__GITHUB__DEPLOY_KEY` and unsets it at once, so no process started after it sees the key. It checks the key without printing it. Unless it is non-empty and has a line matching `-----BEGIN .*PRIVATE KEY-----`, it fails with "deploy-key must be a private key". It prints `::add-mask::` for each non-empty line, then writes the key to `<key file>` with mode 600, without CRs and with exactly one final newline. It runs in the script's own shell, before any git command, and runs no git itself.
  - `vc_write_known_hosts <file>`: writes one `<host> <key>` line to `<file>` for each entry of `.ssh_keys[]` from `github_api GET /meta`. A failed request, or a list that is empty or holds anything but one-line strings, fails.
  - `vc_ssh_host`: prints the host of `GITHUB_SERVER_URL` (default `https://github.com`). It fails unless the URL is `https://` followed by a hostname.
  - `vc_push_fast_forward <key file> <known_hosts file> <local ref> <remote ref>`: runs `git push --porcelain git@<host>:<owner>/<repo>.git <local>:<remote>` itself, not through `vc_git`, with `<host>` from `vc_ssh_host` and `<owner>/<repo>` from `EDGEZERO__GITHUB__REPOSITORY`. Only that git command gets `GIT_SSH_COMMAND`, the spec's `ssh -F /dev/null -i <key file> -o IdentitiesOnly=yes -o IdentityAgent=none -o BatchMode=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile=<known_hosts file> -o GlobalKnownHostsFile=/dev/null -o ConnectTimeout=30` with both paths quoted by `printf %q`, and `GIT_SSH_VARIANT=ssh`. It fails unless both files are non-empty. It never forces, and refuses an empty local ref or one that starts with `+`. Returns 0 on success. Returns 3 when the remote refused it because the branch moved: a `[rejected]` line with `(fetch first)` or `(non-fast-forward)`. Anything else prints git's output and fails with "could not push <local> to <remote> on git@<host>:<owner>/<repo>.git", including `[remote rejected]`.
  - Fixture helpers: `tag_remote <tag> [ref]` makes a lightweight tag in the copy's remote at `<ref>` (default `main`). `serve_compare <tag> <status> [ref]` serves `GET compare/<tag commit>...<ref tip>` with `{"status":"<status>"}` (default ref `main`). `publish <tag> [ref]` does both, with status `ahead`, or `identical` when the tag is on the tip.

`vc_check_tag` order, each failure naming the tag:

1. Form: `v` plus a release or candidate version. No remote access before this passes.
2. The tag exists on origin (`vc_tag_commit`), the base tip exists (`vc_remote_ref_sha refs/heads/<base>`), and `github_api GET "compare/<tag commit>...<tip>"` reports `.status` `ahead` or `identical`. Any other status fails with "<tag> is not on <base>". A 404 or other API failure goes through `vc_require_api_success` and is reported as an API error.
3. No other remote release or candidate tag sorts above it (`vc_semver_gt`).
4. With `P` the newest other tag: the version equals `vc_next_version P <choice>` for some choice, or is `<that>-rc.N` with `N` the next candidate number of that core. With no other tag, it passes.

Failures of steps 3 and 4 add: "A repository admin can delete the tag and its release; the next release needs the right tag."

- [ ] **Step 1: Tests** in `version-core/tests/run.sh`, on `build_dev_template` (origin has `v1.0.1`, `main` says `1.0.2-dev`):
  - `test_check_tag_form`: `1.1.0`, `v1.1`, `v1.1.0-rc.0`, `v1.1.0-dev`, `v1.1.0-beta.1`, `v01.1.0`, `"v1.1.0 "`, `$'v1.1.0\n'` and the empty string fail, with `assert_no_remote_access`.
  - `test_check_tag_absent`: an untagged `v1.1.0` fails with "origin has no tag v1.1.0".
  - `test_check_tag_annotated`: an annotated `v1.1.0` fails with "lightweight".
  - `test_check_tag_off_branch`: compare `behind` and `diverged` each fail with "not on main".
  - `test_check_tag_compare_error`: a 404 compare fails as an API error, not "not on main".
  - `test_check_tag_each_next`: `v1.0.2`, `v1.1.0`, `v2.0.0` and each with `-rc.1` pass and print the version. Each sits on `main`'s tip, whose manifest says `1.0.2-dev`, so a tag passes whatever its manifest says.
  - `test_check_tag_skipped`: `v1.0.3`, `v1.2.0`, `v3.0.0` and `v1.1.0-rc.2` fail, naming the admin fix.
  - `test_check_tag_candidates`: with `v1.1.0-rc.1` on origin, `v1.1.0-rc.2`, `v1.1.0` and `v2.0.0` pass, and `v1.1.0-rc.3` and `v1.1.1` fail.
  - `test_check_tag_not_newest`: with `v1.1.0` and `v1.1.1` on origin, `v1.1.0` fails step 3.
  - `test_check_tag_first`: on a remote with no version tags, `v0.3.0` on `main` passes.
  - `test_push_fast_forward`: a push onto an unchanged branch returns 0. A push after the remote branch moved returns 3. A push declined by a `pre-receive` hook in the bare remote fails with the hook's message and names the SSH URL. The `git` shim's log shows no `--force`, no `--force-with-lease` and no refspec that starts with `+`. The push goes to the SSH URL with the spec's ssh command, both files in it, and `GIT_SSH_VARIANT=ssh`. A git command run after the push in the same shell has neither SSH variable, and `.git/config` gets neither. A missing key file or an empty known_hosts file fails before any push.
  - `test_init_deploy_key`: a key without a final newline, with one, with CRLF and no final newline, and with CRLF and extra final newlines is each written without CRs, with one final newline and mode 600, and each non-empty line is masked. An empty value, one without a private-key line, and one whose `BEGIN` marker is split across lines fail with "deploy-key must be a private key", don't print the value and write nothing. A git run before `vc_init_deploy_key` sees `EDGEZERO__GITHUB__DEPLOY_KEY`; one run after it, from the same shell, doesn't.
  - `test_write_known_hosts`: `GET /meta` gives one `<host> <key>` line per entry of `ssh_keys`, requested from the API root. No `ssh_keys`, an empty list, a string instead of a list, an entry that isn't a string, an entry with a line break, a body that isn't JSON, a failed request and a 404 each fail.
  - `test_ssh_host`: without `GITHUB_SERVER_URL` the host is `github.com`, and a trailing slash is dropped. `http://`, a path, a port, a user, a leading `-` and an empty label each fail.
  - `test_set_workspace_version_credentials`: `vc_run_set_workspace_version` passes the child neither the token nor the deploy key, while the child still sees the other `EDGEZERO__GITHUB__` settings.
  - `deploy-core/tests/run.sh` checks that `github_api GET /meta` requests `<api url>/meta`.
- [ ] **Step 2:** `bash .github/actions/version-core/tests/run.sh`. Expected: the new tests fail, because the functions don't exist.
- [ ] **Step 3:** Implement the functions above, the `github_api` change and the fixture helpers. Capture the real `--porcelain` lines from the fixture before writing the pattern.
- [ ] **Step 4:** `bash .github/actions/deploy-core/tests/run.sh`. Expected: no failures.
- [ ] **Step 5:** Commit: `Check a typed tag against the previous tag`.

### Task 4: `finish-release` moves the base branch after a tag

**Files:**
- Rewrite: `.github/actions/finish-release/action.yml`, `scripts/finish-release.sh`, `tests/run.sh`
- Modify: `.github/actions/version-core/scripts/version-lib.sh`: `vc_preflight_changelog <file>` checks only the `[Unreleased]` heading and the link definition's form
- Modify: `.github/actions/version-core/tests/run.sh`: drop `test_preflight_other_version` and `test_preflight_rerun`
- Modify: `.github/actions/version-core/tests/fixture-helpers.sh`: `run_finish_release <dir> <tag> [NAME=value...]` runs as a dispatch on `main` (`GITHUB_REF=refs/heads/main`, `GITHUB_SHA` the dir's `HEAD`, `RELEASE_DATE`). `REF`, `SHA`, `BASE_BRANCH` and `CHANGELOG` pass through.
- Modify: `.github/actions/deploy-core/tests/run.sh`: the `finish-release` public surface

**Interfaces:**
- Consumes: `vc_check_tag`, `vc_init_deploy_key`, `vc_write_known_hosts`, `vc_push_fast_forward`, `vc_branch_tip_version`, `vc_changelog_section_at_ref`, `vc_changelog_section`, `vc_changelog_has_heading`, `vc_preflight_changelog`, `vc_cut_changelog`, `vc_run_set_workspace_version`, `vc_next_dev_version`, `vc_release_core`, `vc_is_release_version`, `vc_is_dev_version`, `vc_version_gt`, `vc_require_clean_root`, `vc_init_credentials`, and deploy-core's `cleanup_sensitive_temps`, `canonical_path` and `is_under`.
- Produces: inputs `tag` (required), `deploy-key` (required, "Private key of a deploy key with write access that may push to the base branch past its rules."), `github-token` (default `${{ github.token }}`, "Token that can read the repository's contents."), `base-branch` (default `main`), `changelog` (default `CHANGELOG.md`, empty skips it), `release-date` (default empty, meaning today in UTC), `git-user-name`, `git-user-email`. Outputs `version`, `tag`, `next-version`, and `commit`: the SHA of the `Finish` commit this run pushed, empty when it pushed nothing. Variables `EDGEZERO__GITHUB__DEPLOY_KEY` (from `deploy-key`), `EDGEZERO__VERSION__TAG`, `__BASE_BRANCH`, `__CHANGELOG`, `__RELEASE_DATE`, `__GIT_USER_NAME`, `__GIT_USER_EMAIL`.

The script follows the spec's `finish-release` steps 1 to 7. These are the parts the spec leaves open:

- Before any remote command, it checks the inputs: the tag is present, the base branch matches `VC_BRANCH_PATTERN`, and a non-empty `release-date` matches `^[0-9]{4}-[0-9]{2}-[0-9]{2}$`. It requires `git`, `curl`, `jq`, `cargo` and `ssh`.
- Before anything else, right after `set -euo pipefail`, it runs `export -n EDGEZERO__GITHUB__DEPLOY_KEY`, so no command it starts, `dirname`, `date`, `realpath` and `mktemp` included, inherits the key before `vc_init_deploy_key` unsets it.
- It installs an EXIT trap that removes the key file and the known_hosts file with `cleanup_sensitive_temps` on every exit the shell handles. A SIGKILL leaves them in `RUNNER_TEMP`. The temporary directory is `RUNNER_TEMP`, or `TMPDIR`, or `/tmp`. Before it creates either file, it fails unless that directory matches `^/[A-Za-z0-9._/-]+$`, because ssh expands `%`, `~` and whitespace in the paths it is given. It also fails when `canonical_path` of the directory `is_under` `canonical_path .`, the checkout's root, which `vc_require_clean_root` then checks against `git rev-parse --show-toplevel`, or `is_under` `canonical_path "$GITHUB_WORKSPACE"` when `GITHUB_WORKSPACE` is set, so a run started below the checkout's root fails before the key is written too. That check runs no git, because no git command may run before the masks. Then it makes both files with `mktemp`.
- It runs `vc_init_deploy_key` on the key file, `vc_init_credentials`, `vc_require_clean_root` and the trigger check, in that order, because `vc_init_credentials` already runs `git`. `vc_check_release_run` and `vc_commit_version` are no longer called.
- After the tag check, and after it reads `[Unreleased]` at the tag, it runs `vc_write_known_hosts` on the other file, just before the push loop. So a run from another ref, or with a malformed tag, makes no remote access. Each attempt pushes to `refs/heads/<base>` with `vc_push_fast_forward`, passing both files.
- `vc_run_set_workspace_version` removes `EDGEZERO__GITHUB__DEPLOY_KEY` from the child's environment, as it removes the token.
- For a release with a changelog, it reads `[Unreleased]` at `refs/tags/<tag>` once, before the push loop.
- Each attempt reads the tip, checks out its SHA detached, and runs `set-workspace-version` only when the next version's core is greater than the tip's. Then, if the heading is missing, it runs `vc_preflight_changelog` and compares the two `[Unreleased]` sections. It commits with `commit -a` only when something changed.
- When `vc_push_fast_forward` returns 3, it notices that the branch moved and starts the next attempt. After the third, it fails: "<base> moved during three attempts; re-run this run".
- When `[Unreleased]` differs, it writes the outputs, then fails: "[Unreleased] at <tag> differs from <base>, so the run cut no changelog section. Move the entries <tag> shipped under ## [V] - <date> in a pull request, then re-run this run."

- [ ] **Step 1: Tests.** Replace `finish-release/tests/run.sh` with these, each on `build_dev_template`:
  - `test_release`: `publish v1.1.0`, run. One push. Origin's `main` has a commit `Finish v1.1.0` whose parent is the old tip, authored by the default bot. `main` says `1.1.1-dev` with refreshed lockfiles. `## [1.1.0] - <RELEASE_DATE>` holds `FIRST_ENTRY`, and `## [Unreleased]` is empty. The outputs are `version=1.1.0`, `tag=v1.1.0`, `next-version=1.1.1-dev` and `commit=<origin main>`.
  - `test_patch_release`: `v1.0.2` moves `main` to `1.0.3-dev`.
  - `test_candidate`: `v1.1.0-rc.1` moves `main` to `1.1.1-dev` and leaves the changelog unchanged.
  - `test_release_after_candidate`: after the candidate run, `v1.1.0` only cuts the changelog. The version stays `1.1.1-dev`.
  - `test_rerun`: a second run of the same tag succeeds, pushes nothing, and writes `commit=` empty.
  - `test_base_moved_once`: a `BEFORE_PUSH` hook pushes one commit to `main` before the first push. The run succeeds in two push attempts. The `Finish` commit's parent is the moved tip, and the moved commit's change is kept.
  - `test_base_moved_unreleased_changed`: the hook's commit also adds an entry to `[Unreleased]`. The second attempt reads the changelog again, so the run pushes `1.1.1-dev` on the moved tip without a `## [1.1.0]` heading, writes its outputs and fails with "differs".
  - `test_base_keeps_moving`: the hook moves `main` before every push. The run fails after exactly three push attempts.
  - `test_push_declined`: a `pre-receive` hook declines every push. The run fails after one attempt with the hook's message, and the key file and known_hosts that ssh was given are gone.
  - `test_unreleased_changed`: after `publish v1.1.0`, a commit adds an entry to `[Unreleased]` on `main`. The run pushes `1.1.1-dev` without a `## [1.1.0]` heading, writes its outputs and fails with "differs".
  - `test_unreleased_changed_after_candidate`: the same after a candidate run. Nothing is pushed, and the run fails.
  - `test_heading_present`: a `## [1.1.0]` heading already on `main` means no cut and success.
  - `test_no_changelog`: `CHANGELOG=` moves the version and touches no changelog.
  - `test_default_release_date`: an empty `release-date` dates the heading today in UTC.
  - `test_other_ref`: `REF=refs/heads/other` fails with no remote access. `SHA=` set to another commit fails with no remote access.
  - `test_bad_inputs`: a missing tag, a `base-branch` outside `VC_BRANCH_PATTERN` such as `main&per_page=1`, and a malformed tag such as `'v1.1.0 '` each fail with no remote access.
  - `test_temp_dir`: a `RUNNER_TEMP` with a space, `%` or `~`, or a relative one, fails with no remote access, and so does a `TMPDIR` inside the checkout without `RUNNER_TEMP`, which leaves nothing in the checkout, and a `TMPDIR` inside `GITHUB_WORKSPACE` for a run started in a subdirectory of it, which leaves no key file there.
  - `test_bad_tag`: `publish v1.2.0` fails the tag check and writes nothing.
  - `test_base_not_dev`: `main` set to `1.1.0` fails, naming it, and writes nothing.
  - `test_bad_release_date`: `RELEASE_DATE=2026-1-2` fails with no remote access.
  - `test_token`: the token stays out of arguments and `.git/config`, `ls-remote` and `fetch` carry the scoped header, and the logs hold the token only on its masks.
  - `test_deploy_key`: ssh runs once, for `git-receive-pack` on `git@<host>:<owner>/<repo>.git`, with the spec's ssh command and no token header. The key file and known_hosts are made in `RUNNER_TEMP`, the key file with mode 600 and one final newline, and known_hosts holds `GET /meta`'s keys for that host. Both are gone after the run. No other git command has the SSH variables. No `git`, `ssh` or `curl` the run starts has `EDGEZERO__GITHUB__DEPLOY_KEY` in its environment, and neither do `dirname`, `mktemp` and `realpath`, which run before the key is read. No argument, output, log line other than its mask, file in the clone, or `.git/config` holds the key, and the run's log starts with the key's masks.
  - `test_key_without_newline`: a key without a final newline is written with one.
  - `test_default_server`: without `GITHUB_SERVER_URL` the push goes to `git@github.com`, and known_hosts names `github.com`.
  - `test_bad_deploy_key`: an empty `deploy-key`, and one that isn't a private key, fail with no remote access and print none of the value.
  - `test_meta_without_keys`: a `GET /meta` with no `ssh_keys`, and one with an empty list, fail before any push. ssh never runs and `main` is unchanged.
  - `test_meta_request_fails`: a `GET /meta` that answers 503, and one curl can't make, fail before any push. ssh never runs and `main` is unchanged.
  - `test_git_user`, `test_nested_outputs` and `test_action_wiring`, kept from the old runner and adjusted to the new inputs. `test_action_wiring` checks the `EDGEZERO__VERSION__` variables and that `deploy-key` reaches `EDGEZERO__GITHUB__DEPLOY_KEY`. The public-surface test in `deploy-core/tests/run.sh` checks that `github-token` defaults to `${{ github.token }}`. `test_nested_outputs` checks that `version` is the tag's version, not the child's.
  - `test_no_force`, last: across the runs above, no logged push has `--force`, `--force-with-lease` or a `+` refspec, and every push is `HEAD:refs/heads/main` to the repository's SSH URL.
  - Every run, passed or failed, leaves nothing in `RUNNER_TEMP`.
- [ ] **Step 2:** `bash .github/actions/finish-release/tests/run.sh`. Expected: failures, because the script is still the old one.
- [ ] **Step 3:** Rewrite `finish-release.sh`, `action.yml` and `vc_preflight_changelog`. Update the `finish-release` public surface in `deploy-core/tests/run.sh`.
- [ ] **Step 4:** `bash .github/actions/deploy-core/tests/run.sh`. Expected: no failures.
- [ ] **Step 5:** Commit: `Finish a release by moving main after its tag`.

### Task 5: `verify-release-tag` runs the tag check

**Files:**
- Rewrite: `.github/actions/verify-release-tag/action.yml`, `scripts/verify-release-tag.sh`, `tests/run.sh`
- Modify: `.github/actions/deploy-core/tests/run.sh`: its public surface

**Interfaces:**
- Consumes: `vc_check_tag`, `vc_init_credentials`.
- Produces: inputs `tag` (default `${{ github.ref_name }}`), `github-token` (default `${{ github.token }}`), `base-branch` (default `main`). Output `version`. It needs a checkout of the repository, made with `persist-credentials: false`, because it reads `origin`. It reads no `Cargo.toml`.

- [ ] **Step 1: Tests** on `build_dev_template`, in a shallow clone without tags:
  - `test_accepted`: `publish v1.1.0`. The action passes and writes `version=1.1.0`.
  - `test_skipped`: `publish v1.2.0` fails, naming the admin fix.
  - `test_malformed`: `1.1.0` fails with no remote access.
  - `test_off_branch`: compare `diverged` fails.
  - `test_manifest_ignored`: the clone's `Cargo.toml` says `1.0.2-dev` and the tag passes.
  - `test_token` (`assert_token_hygiene`) and `test_action_wiring` (`assert_version_wiring`, `assert_github_wiring`).
- [ ] **Step 2:** `bash .github/actions/verify-release-tag/tests/run.sh`. Expected: failures.
- [ ] **Step 3:** Rewrite the script and `action.yml`.
- [ ] **Step 4:** `bash .github/actions/deploy-core/tests/run.sh`. Expected: no failures.
- [ ] **Step 5:** Commit: `Verify a release tag with the shared check`.

### Task 6: Remove the library code nothing calls

**Files:**
- Modify: `.github/actions/version-core/scripts/version-lib.sh`, `tests/run.sh`, `tests/fixture-helpers.sh`

- [ ] **Step 1:** List every `vc_` function and constant in `version-lib.sh` that no action script reaches, directly or through another library function. Expected to include `vc_api_json_request`, `vc_cap_body`, `vc_find_open_pr`, `vc_list_release_prs`, `vc_open_pr`, `vc_open_pr_or_recover`, `vc_update_pr_body`, `vc_push_lease`, `vc_push_or_recover`, `vc_check_release_run`, `vc_commit_version`, `vc_commit_parents`, `vc_newest_release_tag`, `vc_newest_tag`, `vc_next_candidate_number` and `VC_BODY_LIMIT`.
- [ ] **Step 2:** Delete them, their tests, and the fixture helpers and constants only they used, such as the pull-request, release and cap helpers, `PULLS`, `RELEASES`, `PR_URL` and `push_entries`. `commit_version` stops cutting the changelog if no runner needs that any more. The library's header comment no longer mentions pull requests.
- [ ] **Step 3:** Re-run the step 1 listing. Expected: nothing unreached. Then `bash .github/actions/deploy-core/tests/run.sh`. Expected: no failures.
- [ ] **Step 4:** Commit: `Remove the release PR helpers`.

### Task 7: Repository settings (manual, org or repository admin)

Done once by an org or repository admin before #585 merges. Nothing in #585 depends on them until the first tag.

- [ ] **Step 1:** Generate a key pair with no passphrase, with `ssh-keygen -t ed25519 -N "" -C "IABTechLab/edgezero release" -f release-deploy-key`.
- [ ] **Step 2:** In the repository's Settings, under Deploy keys, add `release-deploy-key.pub` with the title `Release` and "Allow write access".
- [ ] **Step 3:** Create the `release` environment. Its deployment-branch policy admits only `main`. Add the secret `RELEASE_DEPLOY_KEY` to that environment, holding the contents of `release-deploy-key`. Store it only there, never as a repository or organization secret named `RELEASE_DEPLOY_KEY`, because a job on any branch could read one of those without the environment's branch policy. Then delete both local files.
- [ ] **Step 4:** Add the bypass actor "Deploy keys" to the `main` ruleset, with bypass mode "always", the only mode GitHub offers for deploy keys. It admits every deploy key with write access, so the release key stays the repository's only write key. The existing `EDGEZERO_DEPLOY_KEY` is read-only and can't push.
- [ ] **Step 5:** Create the tag ruleset "Release tags are permanent": target `tag`, include `refs/tags/v*`, rules `update` and `deletion`, with the role "Repository admin" as its only bypass actor. The release key can then create a `v*` tag but can't move or delete one.
- [ ] **Step 6:** Read back the deploy keys, the environment and both rulesets with `gh api`, and record the results on #585.

**Rotation.** Later, generate a new pair, add the new public key, replace the secret in the `release` environment, then delete the old deploy key and both new local key files.

### Task 8: EdgeZero's release workflow

**Files:**
- Rewrite: `.github/workflows/release.yml`
- Modify: `.github/actions/finish-release/tests/run.sh`: `test_start_job_date`

**Interfaces:**
- Consumes: `./.github/actions/finish-release` from Task 4.

The workflow is named `Release`. Its triggers are `push` of tags `v*`, and `workflow_dispatch` with the inputs `tag` (required string) and `release-date` (optional string, default empty). Workflow-level `permissions: {}`.

- `start`: `if: github.event_name == 'push'`, `permissions: actions: write`, no checkout. One step reads its own run's creation time with `gh api "repos/$GH_REPO/actions/runs/$GITHUB_RUN_ID" --jq .created_at`. Unless that starts with a `YYYY-MM-DDT` date, it prints an `::error::` and exits 1 without dispatching. Then it runs `gh workflow run release.yml --ref main -f tag="$TAG" -f release-date="${created:0:10}"`. `GH_TOKEN: ${{ github.token }}`, `GH_REPO: ${{ github.repository }}` and `TAG: ${{ github.ref_name }}` are in `env:`. A comment says that the run's creation date, unlike the clock, stays the push's date when the job waits past midnight UTC or is re-run.
- `finish`: `if: github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'`, `environment: release`, `permissions: contents: read`, and job-level `concurrency: { group: release, cancel-in-progress: false }`, so `start` runs never join the group. The steps are the current file's checkout, Rust version and toolchain steps, with the same SHA pins, and no token step. Then `./.github/actions/finish-release` with `tag: ${{ inputs.tag }}`, `release-date: ${{ inputs.release-date }}` and `deploy-key: ${{ secrets.RELEASE_DEPLOY_KEY }}`, and no `github-token`, so the default `github.token` does the reads under `contents: read`.
- The header comment says that the deploy key never runs on the tag event, and why. It says that the `release` environment admits only `main` and holds the secret `RELEASE_DEPLOY_KEY`, and that a missing environment is created without policy or key, so `finish-release` fails on the empty `deploy-key` before any write.

- [ ] **Step 1:** Write the workflow.
- [ ] **Step 2:** `test_start_job_date` in `finish-release/tests/run.sh`, skipped without `yq`, runs the start step with `bash --noprofile --norc -eo pipefail`, as GitHub's bash shell does. A `gh` stub answers the run lookup with `2026-12-25T23:59:58Z` and logs its calls, and a `date` stub says `2026-12-26`. The step dispatches `release-date=2026-12-25`. With an empty `created_at` it exits 1 and dispatches nothing. The guide's start job, from the first yaml block after "Finish a release", equals the workflow's as JSON.
- [ ] **Step 3:** Run `actionlint -shellcheck='shellcheck -S warning'` (1.7.7), `.github/actions/deploy-core/tests/check-action-pins.sh` and `zizmor --offline .github` (1.16.3). Expected: all clean.
- [ ] **Step 4:** Commit: `Finish each release from main after its tag`.

### Task 9: Documentation

**Files:**
- Rewrite: `docs/guide/release-actions.md`
- Modify: `docs/guide/versioning.md`, `docs/guide/cli-reference.md`, `CHANGELOG.md`
- Check: `docs/guide/getting-started.md`, `docs/guide/deploy-github-actions.md`, `docs/guide/deploy-action-adoption.md`, `docs/guide/adapters/overview.md`, `docs/.vitepress/config.mts`

- [ ] **Step 1: `release-actions.md`.** Cover each item of the spec's Documentation bullet for this page:
  - How to cut a release from the Releases page.
  - How to cut a candidate.
  - Publish one release at a time.
  - How to recover a failed finish run, what to do when `[Unreleased]` changed, and how an admin removes a wrong tag.
  - What a calling repository needs, the deploy key, environment and ruleset setup with the key's rotation, and one example workflow per action, pinned by full SHA with the tag in a comment.
  - Trusted Server as the worked example.
  - That no tag before the first release after #585 contains the actions.
  - The inputs and outputs tables, matching the `action.yml` files.
- [ ] **Step 2: `versioning.md`.**
  - A section on what the manifest at a tag says (decision 2), with both consequences for git dependencies.
  - "Pin a version" shows pins without a `version` key.
  - "What a version holds" says `edgezero --version` tells a build of `main` from another build, not which tag it came from.
  - "What vouches for a tag" follows decision 10.
- [ ] **Step 3: `cli-reference.md`.** The `edgezero --version` text says that a build of a tag prints the development version `main` had when the tag was made.
- [ ] **Step 4: `CHANGELOG.md`.** Rewrite the "Release versioning" entries under `[Unreleased]`. Name the three actions, the Releases-page process and `release.yml`. Drop the claim that tags match the manifest.
- [ ] **Step 5:** Grep the docs for `open-release-pr`, `release-prepare`, `release-tag-guard`, `Start ` PR and "matches the workspace version". Expected: no stale mentions outside the spec and this plan.
- [ ] **Step 6:** In `docs/`, run `npm ci`, `npm run lint`, `npm run format` and `npm run build`. Expected: all pass, and `git status` shows no formatter changes.
- [ ] **Step 7:** Commit: `Document releasing from the Releases page`.

### Task 10: Trial on a fork (manual)

On a fork with its own deploy key with write access, a `release` environment holding it, a copy of the `main` ruleset's rules with the bypass actor "Deploy keys", and the tag ruleset, check each workflow bullet of the spec's Verification section:

- [ ] **Step 1:** Publish a release with no candidate before it from the Releases page, such as the next minor version. `start` starts `finish` on `main`, and `main` gets one `Finish vX.Y.Z` commit, pushed with the deploy key, that both sets `X.Y.(Z+1)-dev` and cuts the `[X.Y.Z]` section. Check that:
  - the deploy-key bypass lets that push through the copy of `main`'s ruleset.
  - that push starts `main`'s `on: push` CI.
  - the known_hosts that `finish-release` builds from `GET /meta` lets SSH verify the host with `StrictHostKeyChecking=yes`.
- [ ] **Step 2:** Publish a candidate of the next version. `main` gets one `Finish` commit with the next development version and an unchanged changelog.
- [ ] **Step 3:** Publish that candidate's release. The `Finish` commit only cuts the changelog.
- [ ] **Step 4:** Publish a skipped version, such as a mistyped tag. The finish run fails and `main` is unchanged. An admin deletes the tag. A non-admin cannot move or delete any `v*` tag.
- [ ] **Step 5:** Re-run a successful finish run. It pushes nothing.
- [ ] **Step 6:** Test the environment's branch policy itself. On a branch other than `main`, add a workflow with one `workflow_dispatch` job that declares `environment: release` and has no `if`, and dispatch it on that branch with `gh workflow run <file> --ref <branch>`. GitHub dispatches only a workflow whose file is also on the default branch, so commit the same file to the fork's `main` first. GitHub refuses the job because the branch may not deploy to `release`, and none of its steps runs.
- [ ] **Step 7:** Dispatch `Release` from a branch other than `main`. Its `finish` job is skipped.
- [ ] **Step 8:** Record the run links on #585.

### Task 11: The first release (manual)

- [ ] **Step 1:** After #585 merges and Task 7 is done, check that `v1.1.0` is still the newest tag and `main` says `1.1.1-dev`.
- [ ] **Step 2:** Choose the size from `[Unreleased]`. The actions and `edgezero --version` make it at least `minor`. Publish `v1.2.0`, or `v2.0.0` if a breaking entry is listed, from the Releases page, targeting `main`.
- [ ] **Step 3:** Check the Release run. `main` says the published version's next development version, `1.2.1-dev` after `v1.2.0` or `2.0.1-dev` after `v2.0.0`, and that version's section is cut. Then close #584.

## Final verification

Run at the head that will be pushed, after Tasks 1 to 6, 8 and 9:

- `bash .github/actions/deploy-core/tests/run.sh` and each version runner, under the runner's bash and under macOS's `/bin/bash` 3.2, and in the Linux validation container as a non-root user.
- `shellcheck -e SC1091` over `.github/actions/*/scripts/*.sh`, `.github/actions/*/tests/*.sh` and `.github/actions/deploy-core/tests/*.sh`, with ShellCheck 0.10 and with `koalaman/shellcheck:v0.11.0`.
- `actionlint -shellcheck='shellcheck -S warning'` (1.7.7), `check-action-pins.sh` and `zizmor --offline .github` (1.16.3).
- The docs gates of Task 9 step 6.
- The repository's full prescribed suite, `scripts/run_tests.sh` with `VICEROY_BIN`, and the six Rust CI gates, because #585 changes Rust code and lockfiles.
