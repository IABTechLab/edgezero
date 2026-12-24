# Release Versioning Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship four reusable composite actions that keep a Cargo workspace's version equal to its release and candidate tags, compute each version from a `patch`, `minor` or `major` choice, and move the base branch to the next patch `-dev` version after every tag, then adopt them and document the policy in EdgeZero.

**Architecture:** The actions are bash scripts in composite actions under `.github/actions/`, next to the deploy actions. Version functions live in `.github/actions/version-core/scripts/version-lib.sh`. It sources `deploy-core/scripts/common.sh` for the helpers every action uses, including the GitHub REST helper that Task 0 moves out of `require-github-environment`. Git does the tag and branch work. The GitHub REST API handles only pull requests and releases. EdgeZero calls the actions by local path from three thin workflows. Downstream projects pin them by EdgeZero commit SHA or tag.

**Tech Stack:** bash, git, `cargo metadata`, curl, jq, GitHub Actions composite actions, actionlint, ShellCheck, zizmor, yq (for the pin checker), VitePress for the docs. One Rust change in `edgezero-cli` (clap).

**Spec:** `docs/superpowers/specs/2026-12-10-release-versioning-design.md`

**Decisions:** The owner settled the spec's decisions on 2026-12-11, revised them on 2026-12-17 and 2026-12-18, and approved the spec at `eb823ec3` on 2026-12-18. This plan follows them: composite actions with a `-dev` bump; `main` at `X.Y.(Z+1)-dev` after the newest hand-made release, which is `1.1.1-dev` after `v1.1.0`; `X.Y.(Z+1)-dev` after every release or candidate tag; a `patch`, `minor` or `major` choice from which the version is computed; candidates `X.Y.Z-rc.N` through release PRs on `main`, approved by PR review; no tags on integration branches; a re-run that refreshes a stale release PR; one maintainer may release alone; a release App whose key lives in a `main`-only `release` environment; two tag rulesets without immutable releases, once the seven irregular tags are gone, which they were by 2026-12-23; lightweight, unsigned tags; a raised toolchain minimum is at least `minor`; only the newest release gets fixes; Keep a Changelog headings with today's text split into `[1.0.0]`, `[1.0.1]`, `[1.1.0]` and `[Unreleased]`; and the documentation the spec lists.

**Delivery:** The owner chose on 2026-12-23 to land the whole implementation in #585, the PR that carries this plan and the spec.

- Tasks 0 to 6, 8 and 9 are #585's code.
- Task 7 is the repository settings, done by an org admin before #585 merges.
- #585 merges after the fork trial in Task 10.
- Task 11 is the first release through the process, after which #584 closes.

#585 says "Part of #584" and uses no closing keyword.

## Global Constraints

- Scripts start with `#!/usr/bin/env bash` and `set -euo pipefail`.
- No `sed -i` and no `sort -V`. Scripts must behave the same with GNU tools (Ubuntu runners) and BSD tools (macOS).
- The GitHub API settings are `require-github-environment`'s `EDGEZERO__GITHUB__API_URL`, `EDGEZERO__GITHUB__REPOSITORY` and `EDGEZERO__GITHUB__TOKEN`. Every other variable uses the prefix `EDGEZERO__VERSION__`. `EDGEZERO__RELEASE__` belongs to the application-release actions.
- Release version: `^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$`. Development version: the same with `-dev` appended.
- Candidate version: `^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)-rc\.([1-9][0-9]*)$`.
- Tags are lightweight and are `v` plus a release or candidate version. "Newest release tag" considers only release tags. "Newest tag" considers release and candidate tags in semver order. Tags without a leading `v`, and tags matching neither pattern, are ignored everywhere.
- Semver order: compare `X.Y.Z` numerically; for the same `X.Y.Z`, a candidate sorts below the release and candidates sort by `N` numerically.
- Next version from the newest tag `T` and a choice, following `semver.inc` in npm's `semver` 7.8.5. For a release `T = X.Y.Z`: `patch` → `X.Y.(Z+1)`, `minor` → `X.(Y+1).0`, `major` → `(X+1).0.0`. For a candidate `T = X.Y.Z-rc.N`: `patch` → `X.Y.Z`; `minor` → `X.Y.0` when `Z` is 0, else `X.(Y+1).0`; `major` → `X.0.0` when `Y` and `Z` are 0, else `(X+1).0.0`.
- A candidate is that version plus `-rc.N`, with `N` one higher than the greatest `N` among remote tags `v<X.Y.Z>-rc.<N>`, or 1.
- After a tag for `X.Y.Z` or `X.Y.Z-rc.N`, the next development version is `X.Y.(Z+1)-dev`.
- Rollout baseline: the real rollout values in Tasks 3, 10 and 11 assume `v1.1.0` is EdgeZero's newest release tag, as it was on 2026-12-23. Each of those tasks starts by checking it with `git ls-remote --tags --refs --sort=-v:refname origin | sed 's#.*refs/tags/##' | grep -Ex 'v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)' | head -1`. If that prints a newer tag `vX.Y.Z`, recompute the task's values from it with the rules above: the aligned version is `X.Y.(Z+1)-dev`, the changelog gets a `## [X.Y.Z]` section for each newer release, and each trial or first-release version moves up the same way. The tests in Tasks 1, 2 and 4 to 6 keep their own versions, such as the seeded `v1.0.1`, because they build their own fixture repositories.
- Realignment: hand-made releases end when Task 7 step 3 puts on the creation ruleset, before #585 merges. If one lands before then, #585's `-dev` version is below it and its entries are still under `[Unreleased]`, so the first release would ship them twice. Task 7 step 3 and Task 10 step 1 check for it. When one finds a tag newer than the one #585 was aligned to, stop and revise #585 first: run Task 3 step 4 with that tag's `X.Y.(Z+1)-dev` and move the entries first present at that tag from `[Unreleased]` into `## [X.Y.Z] - <its UTC publication date>`, checked as in Task 3 step 5. Continue after that revision is reviewed. Task 11 step 1 checks once more, after #585 merged. There a newer tag means one got past the creation ruleset, and a PR realigns `main` the same way before the release.
- Version parts are compared as numbers with `$((10#$a))`, so a stray leading zero can never be read as octal.
- Changelog headings are `## [Unreleased]` and `## [X.Y.Z] - YYYY-MM-DD`.
- Branch and PR names:
  - the release branch is `release/v<V>`, for a release or a candidate, with PR title `Release v<V>`. The PR body's first line is `<choice>: <T> to <V>`, for example `minor: v1.0.1 to 1.1.0`.
  - the bump branch is `release/start-<N>`, with PR title `Start <N> development`.
- The default commit author is `github-actions[bot]` with email `41898282+github-actions[bot]@users.noreply.github.com`.
- Every `uses:` is pinned to a version tag or a full SHA. `.github/actions/deploy-core/tests/check-action-pins.sh` enforces this.
- Checkouts use `persist-credentials: false`. Inputs reach scripts through `env:` and are never interpolated into `run:`. zizmor must stay clean.
- Composite steps run `exec "$GITHUB_ACTION_PATH/scripts/<name>.sh"`, as `require-github-environment` does. Each script finds its siblings from its own path, never from `GITHUB_ACTION_PATH`, with `SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)` as every existing action script does. It sources only `$SCRIPT_DIR/../../version-core/scripts/version-lib.sh`. That library sets `VERSION_CORE_DIR` from its own path and sources `$VERSION_CORE_DIR/../../deploy-core/scripts/common.sh`, the way `fastly-common/scripts/common.sh` does, and leaves the caller's `SCRIPT_DIR` alone.
- Use the `deploy-core/scripts/common.sh` helpers instead of new code: `fail` and `notice` for annotations, `warning` from Task 0, `require_cmd` for `git`, `curl`, `jq` and `cargo`, `require_input_matching` for action inputs, `canonical_path` for paths, and `github_api` for REST calls. Step outputs are written only with `append_output <name> "<value>"`. `test_action_output_contracts` greps each step script for that exact call.
- Another action runs `set-workspace-version.sh` only through `vc_run_set_workspace_version <version>` from Task 2. That runs it under `env -u` for `GITHUB_ENV`, `GITHUB_OUTPUT`, `GITHUB_PATH`, `GITHUB_STATE`, `GITHUB_STEP_SUMMARY` and `EDGEZERO__GITHUB__TOKEN`, so the child's `version` output cannot overwrite the caller's. The five `GITHUB_*` names are the list `exec_with_cleared_provider_env` in `build-app-cli/scripts/common.sh` strips.
- Credentials:
  - every `ls-remote`, `fetch` and `push` goes through `vc_git`, which sets `http.$GITHUB_SERVER_URL/.extraheader` for that one command through `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_0` and `GIT_CONFIG_VALUE_0`.
  - the token and its base64 header value never appear in any command's arguments or in `.git/config`.
  - `vc_init_credentials` registers both with `::add-mask::` and fails if any `http.*.extraheader` is configured. Each action calls it before its first remote command.
  - `curl` runs only inside `github_api`, which sends the token on standard input: `printf 'Authorization: Bearer %s\n' "$token" | curl --header @- ...`.
- A parent check after a `--depth 1` fetch reads the `parent` lines of `git cat-file commit`, because `git rev-list --parents` shows none for such a commit.
- Workspace-root comparisons resolve both paths with `canonical_path`, which follows symlinks.
- Tests use no network and no credentials. They run against a path-only fixture workspace and a local bare remote, with `curl` and a logging `git` shim placed first on `PATH`. Every clone made by a test uses a `file://` URL. Every test that relies on a shallow clone asserts `git rev-parse --is-shallow-repository` prints `true` first.
- Tests reuse Task 0's files:
  - each `tests/run.sh` sources `deploy-core/tests/harness.sh`, ends with `finish_tests`, and links `deploy-core/tests/fake-github-curl.sh` as `curl`.
  - the harness's `fail` counts and `common.sh`'s `fail` exits, so tests call library functions in a child shell, `bash -c 'source "$1"; shift; "$@"' _ <library> <function> <args>`, as `deploy-core/tests/run.sh` does.
  - each runner exports `GIT_CONFIG_GLOBAL=/dev/null` and `GIT_CONFIG_NOSYSTEM=1`, so a developer's signing, hooks and default branch reach neither the fixture nor the actions' own commits. Fixture commits use the fixed dates and `Test <test@example.com>` identity of `setup-rust-build-cache/tests/make-fixture.sh`.
- No `Co-Authored-By` trailers or AI bylines in commits or PR bodies.

## Review Focus

1. **A `Cargo.toml` push that did not set the version,** while the tag is still missing. It must fail without tagging, and re-running the run of the push that set it must tag the right commit, whether the PR was squashed, rebased or merged. Owner: Task 5.
2. **A stale release PR.** `main` moved after the PR opened, or someone pressed **Update branch**. A re-run must rebuild the branch on the new tip and cut the changelog again. A PR that is still current gets no push, only its body written again, so a body update that failed is repaired. A branch that another push moved is accepted only if it is current. Owner: Task 4.
3. **Irregular and candidate tags in the version computation.** `v0.0.12-rc-axum.202611.1`, `v1.08.0` and `ts-axum-rc-20261111` must never become the newest tag, and `rc.10` must sort above `rc.9`. Owner: Task 1.
4. **Shallow checkout without tags.** The default `actions/checkout` fetches no tags. A check against local tags would pass vacuously, so every check reads remote tags. Owner: Tasks 1 and 5.
5. **The token leaking.** It must never reach a command's arguments, `.git/config` or a log line, and must be sent only to `GITHUB_SERVER_URL`. Owner: Tasks 0 and 1, with a check in each action's tests.

---

### Task 0: Shared GitHub API helper and test files

The release actions need a GitHub REST call, test assertions and a fake GitHub `curl`. `deploy-core` and `require-github-environment` already have each of them. This task moves those pieces where every action can use them and moves the existing callers onto them. No action's inputs or outputs change, and `require-github-environment` still fails in the same cases.

**Files:**
- Create: `.github/actions/deploy-core/tests/harness.sh`
- Create: `.github/actions/deploy-core/tests/fake-github-curl.sh`
- Modify: `.github/actions/deploy-core/scripts/common.sh`
- Modify: `.github/actions/deploy-core/tests/run.sh`
- Modify: `.github/actions/require-github-environment/scripts/require-environment.sh`
- Modify: `.github/actions/require-github-environment/tests/run.sh`

**Interfaces:**
- Produces:
  - `harness.sh` holds the counters, `pass`, `skip`, `fail`, `assert_succeeds`, `assert_fails`, `assert_fails_with`, `assert_equals` and `section`, moved unchanged from the top of `deploy-core/tests/run.sh`. It adds `finish_tests`, which prints the `Passed: %d  Failed: %d  Skipped: %d` line from that file's `main` and returns 1 if any test failed.
  - `warning <message>` in `common.sh` prints `::warning::<message>` to stderr, escaped the way `notice` escapes.
  - `github_api <method> <path> [body-file]` in `common.sh` requests `$EDGEZERO__GITHUB__API_URL/repos/$EDGEZERO__GITHUB__REPOSITORY/<path>`. `EDGEZERO__GITHUB__API_URL` defaults to `https://api.github.com`.
    - it first checks the repository, token and URL the way `require-environment.sh` lines 15-20 do.
    - it sends the token on standard input with the `curl` flags `require-environment.sh` uses, plus `--request <method>`, and for a body `--data-binary @<body-file>` with `Content-Type: application/json`. The URL is the last argument.
    - it prints the response body and returns 0 for 2xx, 4 for 404 and 5 for 422. Any other status, or a `curl` failure, calls `fail` naming the method, path and status.
  - `fake-github-curl.sh`, linked into a test's `bin` directory as `curl`:
    - it reads the method from `--request` (default `GET`), the URL from its last argument and the body from the `--data-binary @` file.
    - it appends `METHOD URL BODY` to `$FAKE_GH_LOG`. It also appends `ARGV-LEAK` when any argument contains `$EDGEZERO__GITHUB__TOKEN`, and `NO-AUTH` when standard input is not `Authorization: Bearer $EDGEZERO__GITHUB__TOKEN`.
    - `<key>` is the method followed by the URL's path and query, with `/` as `_`. It writes `$FAKE_GH_DIR/<key>.json` to the `--output` file and prints the status from `<key>.status`, as `--write-out '%{http_code}'` does. A missing `.status` means 404.
    - when `<key>.exit` exists, it prints nothing and exits with the code in it, like a network failure.

- [ ] **Step 1: Move the harness.** Cut the "Tiny assertion harness" block from `deploy-core/tests/run.sh` into `harness.sh`, source it there, and end `main` with `finish_tests`.
  Run: `bash .github/actions/deploy-core/tests/run.sh`
  Expected: the same `Passed`, `Failed` and `Skipped` counts as on the base commit.
- [ ] **Step 2: Write the failing tests.** Add a `test_github_api` section to `deploy-core/tests/run.sh`. Put the fake first on `PATH`, and make each call through `bash -c 'source "$1"; shift; "$@"' _ "$CORE_SCRIPTS/common.sh" github_api ...`.
  - `200 prints the body and returns 0`, `404 returns 4` and `422 returns 5`
  - `403 fails naming the status`, and `a curl exit of 7 fails`
  - `POST sends the body file`: the log line has the method, the URL and the body.
  - `the token goes only to standard input`: the log has no `ARGV-LEAK` and no `NO-AUTH`.
  - `a line-breaking token, a bad repository or a non-https API URL fails before curl runs`: the log stays empty.
  - `warning escapes like notice`: `warning $'a\nb'` prints `::warning::a%0Ab`.
  - In `test_no_inline_action_scripts`, add `no action run: line contains ${{`, checked over every `.github/actions/*/action.yml`. It replaces a per-action check in the later tasks.
- [ ] **Step 3: Run them and confirm they fail.**
  Run: `bash .github/actions/deploy-core/tests/run.sh`
  Expected: the `github_api` and `warning` tests fail. The `${{` check passes already, because no action interpolates in `run:` today.
- [ ] **Step 4: Implement `warning` and `github_api`,** then run the dispatcher again. Expected: every test passes.
- [ ] **Step 5: Move `require-environment.sh` onto `github_api`.** It keeps its environment-name check, its 404 message and its check of the response's `name`. Run its existing tests unchanged first. Their inline fake still works, because it reads the last argument as the URL.
  Run: `bash .github/actions/require-github-environment/tests/run.sh`
  Expected: `GitHub Environment preflight tests passed`.
- [ ] **Step 6: Move its tests onto the shared files.** Replace the inline fake with `fake-github-curl.sh` and one canned response per case: success, missing, forbidden, malformed, mismatch and network. Keep the exact `%2F` URL assertion, checked against `$FAKE_GH_LOG`, and turn the checks into harness assertions.
  Run: `bash .github/actions/require-github-environment/tests/run.sh && bash .github/actions/deploy-core/tests/run.sh`, then the `ShellCheck action scripts` command from `deploy-action.yml`.
  Expected: all exit 0, and the first prints every case as `ok`.
- [ ] **Step 7: Commit.**
  `git add .github/actions/deploy-core .github/actions/require-github-environment && git commit -m "Share the GitHub API helper and test harness across actions"`

### Task 1: `version-core` library

**Files:**
- Create: `.github/actions/version-core/scripts/version-lib.sh`
- Create: `.github/actions/version-core/tests/make-fixture.sh`
- Create: `.github/actions/version-core/tests/git-shim.sh`
- Create: `.github/actions/version-core/tests/run.sh`

**Interfaces:**
- Produces. Every function is in `version-lib.sh`. A function reports a fatal error with `fail`. The codes a caller acts on are 3 from `vc_push_lease`, returned without a message, and 5 from `vc_open_pr`, returned after it prints GitHub's error text.
  - `vc_is_release_version <v>`, `vc_is_dev_version <v>` and `vc_is_candidate_version <v>` each return 0 when `v` matches that pattern. `vc_release_core <v>` prints the `X.Y.Z` part of any of them.
  - `vc_version_gt <a> <b>` returns 0 when release version `a` is greater than `b`.
  - `vc_semver_gt <a> <b>` returns 0 when release-or-candidate version `a` sorts above `b` in semver order.
  - `vc_next_version <T> <patch|minor|major>` prints the next release version from release-or-candidate version `T` by the Global Constraints rules, and fails on any other choice.
  - `vc_next_dev_version <v>` prints `X.Y.(Z+1)-dev` from the `X.Y.Z` part of `v`.
  - `vc_read_workspace_version` reads a manifest on stdin and prints `[workspace.package] version`. It returns 1 if that is missing.
  - `vc_write_workspace_version <manifest> <version>` replaces only that line, through a temporary file and `mv`.
  - `vc_check_inheritance <root>` reads each member's `manifest_path` from `cargo metadata --no-deps` and fails, naming each member whose `[package]` section has neither `version.workspace = true` nor `version = { workspace = true }`.
  - `vc_check_members <root> <version>` checks every package from `cargo metadata --no-deps` and fails, naming each one that reports another version.
  - `vc_lockfile_workspaces <root>` prints the relative directories to refresh, one per line. It calls `warning "skipping <path>: not a workspace root"` for every skipped file.
  - `vc_refresh_lockfiles <root>` runs `cargo metadata --format-version 1 >/dev/null`, without `--offline`, in each of those directories.
  - `vc_preflight_changelog <file> <version> <current_version>` runs the spec's changelog preflight checks and writes nothing.
  - `vc_cut_changelog <file> <version> <date>` does the spec's changelog cut, including the link definitions.
  - `vc_changelog_section <file> <heading>` prints the body under `## [<heading>]` up to the next `## [`. `<heading>` is a version or `Unreleased`.
  - `vc_init_credentials` emits `::add-mask::` for `EDGEZERO__GITHUB__TOKEN` and its encoded header value, and fails if any `http.*.extraheader` is configured.
  - `vc_git <git args...>` runs git with the scoped header injected through the environment.
  - `vc_remote_version_tags` prints the release and candidate versions tagged on `origin`, without the `v`, one per line, using `vc_git ls-remote --tags` and dropping `^{}` entries and every tag that matches neither pattern.
  - `vc_newest_release_tag` and `vc_newest_tag` print the greatest release version, or the greatest release-or-candidate version, from that list, or nothing.
  - `vc_next_candidate_number <X.Y.Z>` prints one more than the greatest `N` among those candidate versions for `X.Y.Z`, or 1.
  - `vc_remote_ref_sha <ref>` prints the SHA of `<ref>` on `origin`, or nothing when it is absent.
  - `vc_manifest_at_ref <ref-or-sha>` runs `vc_git fetch --depth 1 origin <ref-or-sha>` and prints `Cargo.toml` from `FETCH_HEAD`. `vc_file_at_ref <ref-or-sha> <path>` does the same for any path.
  - `vc_commit_parents <commit>` prints the SHAs on the `parent` lines of `git cat-file commit <commit>`, one per line.
  - `vc_push_lease <local-ref> <remote-ref> <expected-sha>` pushes with `--force-with-lease=<remote-ref>:<expected-sha>`. An empty SHA means the ref must be absent. It returns 3 when the lease rejects the push.
  - `vc_find_open_pr <branch> <base>` requests `pulls?state=open&head=<owner>:<branch>` and prints `<number> <url>` of the returned PR whose `head.ref` is `<branch>`, whose `head.repo.full_name` is the repository and whose `base.ref` is `<base>`, or nothing.
  - `vc_list_release_prs <base>` requests `pulls?state=open&base=<base>&per_page=100&page=<n>` from page 1 until a page has fewer than 100 entries, and prints `<number> <head.ref> <url>` for each PR whose `head.repo.full_name` is the repository and whose `head.ref` starts with `release/v`.
  - `vc_open_pr <branch> <base> <title> <body>` prints the new PR's `<number> <url>`. It returns 5 on 422. `vc_update_pr_body <number> <body>` sends `PATCH pulls/<number>`.
  - These four PR functions call `github_api` from Task 0 and make no `curl` call of their own.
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
- The test runner links Task 0's `fake-github-curl.sh` and this task's `git-shim.sh` into a temporary `bin` directory as `curl` and `git`, placed first on `PATH`. The `.sh` name puts the shim under the ShellCheck globs.
- `git-shim.sh` appends each call's arguments and its `GIT_CONFIG_KEY_0` value to `$FAKE_GIT_LOG`, plus `ARGV-LEAK` when any argument contains the token or its encoding. Before a `push` it runs `$FAKE_GIT_BEFORE_PUSH` when that is set, so tests can move a remote ref between a lookup and a push. Then it runs the real git, found through `$FAKE_GIT_REAL`.

- [ ] **Step 1: Write the failing tests in `tests/run.sh`.** Follow the test rules in Global Constraints. Each test runs in a fresh fixture.
  - `sourcing version-lib keeps the caller's SCRIPT_DIR`, as `test_fastly_release_action_wiring` checks for `fastly-common`.
  - `version patterns`: release accepts `1.2.3` and rejects `v1.2.3`, `1.2` and `01.2.3`. Dev accepts `1.2.3-dev`. Candidate accepts `1.2.3-rc.1` and `1.2.3-rc.12`, and rejects `1.2.3-rc`, `1.2.3-rc.0`, `1.2.3-rc.01`, `1.2.3-rc-axum.1`, `1.2.3-beta.1` and `1.2.3-dev`.
  - `version_gt compares numerically` checks that `1.10.0 > 1.9.0`, that `1.0.0 > 1.0.0` is false, and that `1.8.0 > 1.7.0` succeeds without an octal error.
  - `semver order`: each of `1.4.0`, `1.4.1`, `1.5.0-rc.1`, `1.5.0-rc.2`, `1.5.0-rc.10`, `1.5.0` is `vc_semver_gt` every earlier one and no later one.
  - `next version table`, matching `semver.inc`:
    - from `1.0.1`: `patch` `1.0.2`, `minor` `1.1.0`, `major` `2.0.0`.
    - from `1.4.0`: `1.4.1`, `1.5.0`, `2.0.0`.
    - from `1.5.0-rc.1`: `1.5.0`, `1.5.0`, `2.0.0`.
    - from `1.4.1-rc.1`, `minor` gives `1.5.0`. From `1.0.0-rc.1`, `major` gives `1.0.0`.
    - `vc_next_version 1.0.1 1.1.0` fails.
  - `next dev version`: `1.0.1` gives `1.0.2-dev`, and `1.5.0-rc.1` gives `1.5.1-dev`.
  - `write changes only the workspace.package line`: after writing `1.0.2-dev`, `git diff --unified=0 Cargo.toml` shows exactly one removed and one added line, and `[workspace.metadata.example]` still says `0.1.0`.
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
  - `changelog_section prints only that section's body`, for both a version and `Unreleased`.
  - `newest tags read remote tags from a shallow clone`:
    - push `v0.0.9`, `v0.0.10`, `v1.08.0`, `v0.1.0-rc.1`, `v0.0.12-rc-axum.202611.1` and `ts-x` to the remote.
    - clone from `file://<dir>/remote.git` with `--depth 1 --no-tags`, and assert the clone is shallow.
    - expect `vc_newest_release_tag` to print `0.0.10` and `vc_newest_tag` to print `0.1.0-rc.1`.
  - `next candidate number`: with `v1.5.0-rc.1`, `v1.5.0-rc.2`, `v1.5.0-rc.10` and `v1.4.0-rc.7` on the remote, `1.5.0` gives `11` and `1.6.0` gives `1`.
  - `manifest_at_ref reads a tag's Cargo.toml in a shallow clone`
  - `manifest_at_ref reads a commit by SHA in a shallow clone`: the SHA is not a branch tip.
  - `commit_parents reads the parent of a depth-1 fetch`: fetch a non-root commit with `--depth 1`, assert `git rev-list --parents -n 1 FETCH_HEAD` prints one field, and expect `vc_commit_parents FETCH_HEAD` to print the real parent.
  - `remote commands carry the scoped header only in the environment`:
    - run `vc_remote_version_tags`, `vc_manifest_at_ref main` and `vc_push_lease` with `GITHUB_SERVER_URL=https://github.example`.
    - the git shim logs `http.https://github.example/.extraheader` as `GIT_CONFIG_KEY_0` for `ls-remote`, `fetch` and `push`.
    - the log has no `ARGV-LEAK`, and `git config --get-regexp extraheader` prints nothing.
  - `init_credentials masks the token and its encoding`: stdout has `::add-mask::<token>` and `::add-mask::<base64 of x-access-token:<token>>`.
  - `init_credentials fails when an extraheader is configured`
  - `push_lease refuses when the remote ref moved`: it returns 3, and the remote ref keeps the other commit.
  - `find_open_pr filters by owner and checks the head repository`: the logged URL contains `head=<owner>:release/v1.1.0`. A served PR whose `head.repo.full_name` is a fork prints nothing.
  - `list_release_prs follows pages and filters`: page 1 has 100 entries, among them a fork's `release/v1.0.2` and the repository's `feature/x`; page 2 has the repository's `release/v1.1.0`. The output is exactly the `release/v1.1.0` line, and the log has requests for `page=1` and `page=2` only.

- [ ] **Step 2: Run the tests and confirm they fail.**
  Run: `bash .github/actions/version-core/tests/run.sh`
  Expected: failures, with `version-lib.sh: No such file`.

- [ ] **Step 3: Implement `version-lib.sh` with the signatures above.** Track TOML sections with `awk`: on each line matching `^\[`, record the current section, and replace `^version = ` only inside `[workspace.package]`. To detect a path entry in a lockfile, read it in blank-line-separated records (`awk 'BEGIN{RS=""}'`) and match a record that has `name = "<member>"` and no `source = ` line. A directory counts as a workspace root when `workspace_root` from `cargo metadata --no-deps` run there equals `canonical_path <dir>`. `vc_newest_tag` folds the tag list with `vc_semver_gt`; it does not sort.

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
  - add `test_version_release_actions()` next to `test_release_producer_and_environment_preflight()`. It runs the `version-core` tests and each action's `tests/run.sh` that exists. Call it right after the call to `test_release_producer_and_environment_preflight`.
  - add a `set-workspace-version public surface` assertion to `test_action_public_surface()`, with the inputs, required flags, defaults and outputs from the spec's actions table.
  - add `set-workspace-version` to the first two action lists in `test_workspace_step_scrub()`, the `BASH_ENV` and `ENV` list and the Fastly-alias list, as `require-github-environment` is. The third list is only for actions with a `Prepare action workspace` step.
  - Tasks 4 to 6 add their actions in the same three places.
- Modify: `.github/actions/version-core/scripts/version-lib.sh`. Add `vc_run_set_workspace_version`.

**Interfaces:**
- Consumes: from Task 1, `vc_is_release_version`, `vc_is_dev_version`, `vc_is_candidate_version`, `vc_read_workspace_version`, `vc_write_workspace_version`, `vc_check_inheritance`, `vc_check_members`, `vc_preflight_changelog`, `vc_refresh_lockfiles` and `vc_cut_changelog`.
- Produces:
  - `set-workspace-version.sh <version>`, run from the repository root. It reads `EDGEZERO__VERSION__CHANGELOG` (default `CHANGELOG.md`, where empty means skip) and `EDGEZERO__VERSION__RELEASE_DATE` (default today's UTC date). Task 3 runs it by hand. Tasks 4 and 5 run it through `vc_run_set_workspace_version`.
  - `vc_run_set_workspace_version <version>` runs `$VERSION_CORE_DIR/../../set-workspace-version/scripts/set-workspace-version.sh <version>` under the `env -u` list from Global Constraints.
  - The action has inputs `version` (required) and `changelog` (default `CHANGELOG.md`), and output `version`, written with `append_output version`.

- [ ] **Step 1: Write the failing tests in `tests/run.sh`.**
  - `sets 1.0.2-dev without touching the changelog`
  - `sets 1.1.0 and cuts the changelog with the injected date`
  - `sets 1.1.0-rc.1 without touching the changelog`
  - `second run with the same release version changes nothing` checks that `git status --porcelain` is empty after a commit and a re-run.
  - `rejects 1.1 and 1.1.0-rc-axum.1` and leaves the tree unchanged.
  - `a heading collision fails twice and leaves the tree unchanged`: the workspace is at `0.1.0`, the changelog has `## [1.2.0]`, and both runs of `1.2.0` fail with `git status --porcelain` empty.
  - `a non-inheriting member fails before anything is written`
  - `a member with a literal version equal to the current one fails before anything is written`
  - `changelog '' skips the cut`
  - `runs from a checkout with GITHUB_ACTION_PATH unset`
  - `the nested call leaves the caller's outputs alone`: with `GITHUB_OUTPUT` naming a file, `vc_run_set_workspace_version 1.0.2-dev` leaves the file empty. No test claims the token is hidden from Cargo, because the parent shell still holds it.

- [ ] **Step 2: Run them and confirm they fail.**
  Run: `bash .github/actions/set-workspace-version/tests/run.sh`

- [ ] **Step 3: Implement the script and `action.yml`.** The script validates, reads the current version, runs every preflight check, then writes, checks members, refreshes lockfiles and cuts the changelog, in that order. `action.yml` follows `require-github-environment/action.yml`, including blanking `BASH_ENV`, `ENV` and the provider credential variables.

- [ ] **Step 4: Run the action tests, the dispatcher and the standalone ShellCheck gate.**
  Run: `bash .github/actions/set-workspace-version/tests/run.sh && bash .github/actions/deploy-core/tests/run.sh`
  Then run the `ShellCheck action scripts` command from `deploy-action.yml`: `shellcheck -e SC1091 .github/actions/*/scripts/*.sh .github/actions/*/tests/*.sh .github/actions/deploy-core/tests/*.sh scripts/install-actionlint.sh scripts/install-yq.sh`
  Expected: all three exit 0. The dispatcher lists the new section, the public-surface and scrub assertions for `set-workspace-version`, and passes `test_action_output_contracts`.

- [ ] **Step 5: Commit.**
  `git add .github/actions && git commit -m "Add set-workspace-version action"`

### Task 3: Align EdgeZero to `1.1.1-dev`, add `edgezero --version`, and document the policy

**Files:**
- Modify: `Cargo.toml` (`[workspace.package] version`) and the six lockfiles, all written by the script.
- Modify: `CHANGELOG.md`. Split the text under `## Unreleased` into `## [Unreleased]`, `## [1.1.0] - 2026-12-23`, `## [1.0.1] - 2026-12-16` and `## [1.0.0] - 2026-12-07`, by hand. Each date is the GitHub release's UTC publication date. The script does not cut for `-dev` versions.
- Modify: `docs/guide/adapters/overview.md`. The link text "Unreleased migration table" becomes "1.0.0 migration table".
- Modify: `scripts/check_outbound_docs_contract.mjs`. Its two failure messages that say "Unreleased" ("Unreleased changelog must contain the focused design migration table exactly" and "adapter overview must link to the Unreleased migration table") name `1.0.0` instead.
- Modify: `crates/edgezero-cli/src/args.rs`. Add `version` to the `#[command(name = "edgezero", about = "EdgeZero CLI")]` attribute above `pub struct Args`, without `propagate_version`.
- Test: `crates/edgezero-cli/src/args.rs`, in its existing `#[cfg(test)] mod tests`.
- Create: `docs/guide/versioning.md`.
- Modify: `docs/guide/cli-reference.md`, `docs/guide/getting-started.md` and `docs/.vitepress/config.mts`.

Generated app CLIs declare their own `Args` in `templates/cli/src/main.rs.hbs`, so the flag does not reach them.

- [ ] **Step 0: Check the rollout baseline.** Run the newest-release-tag command from Global Constraints.
  Expected: `v1.1.0`. If it prints a newer tag, use the version and changelog sections it gives in Steps 4, 5 and 9 and in the commit message.
- [ ] **Step 1: Write the failing tests.**
  - `version_flag_prints_package_version`: `Args::try_parse_from(["edgezero", "--version"])` gives `Err(e)` with `e.kind() == clap::error::ErrorKind::DisplayVersion`, and `e.to_string()` contains `env!("CARGO_PKG_VERSION")`.
  - `healthcheck_keeps_its_service_version_flag`: `Args::try_parse_from(["edgezero", "healthcheck", "--adapter", "fastly", "--service-id", "svc", "--domain", "example.com", "--version", "3"])` is `Ok`, its command is `Command::Healthcheck(args)`, and `args.version == "3"`.
- [ ] **Step 2: Run them one at a time and confirm the first fails.** `cargo test` takes one name filter, so each test gets its own command. `args` is a module of the library only, so each command runs one test, in the library's test binary.
  Run: `cargo test -p edgezero-cli version_flag_prints_package_version`
  Expected: `0 passed; 1 failed`, because the kind is `UnknownArgument`.
  Run: `cargo test -p edgezero-cli healthcheck_keeps_its_service_version_flag`
  Expected: `1 passed; 0 failed`.
- [ ] **Step 3: Add `version` to the command attribute.** Run the same two commands again. Expected: each prints `1 passed; 0 failed`.
- [ ] **Step 4: Run the script.**
  Run: `.github/actions/set-workspace-version/scripts/set-workspace-version.sh 1.1.1-dev`
  Then run `git diff --stat`. Expected: `Cargo.toml` plus exactly the six lockfiles named in the spec.
- [ ] **Step 5: Split the changelog by tag.** Put each entry under the first tag whose `CHANGELOG.md` contains it: `git show v1.0.0:CHANGELOG.md` text under `[1.0.0]`, text first present in `git show v1.0.1:CHANGELOG.md` under `[1.0.1]`, text first present in `git show v1.1.0:CHANGELOG.md` under `[1.1.0]`, and everything later under `[Unreleased]`, keeping each entry under its `###` heading. `v1.1.0` added a bullet to `v1.0.1`'s `### Toolchain and dependency upgrades` list, so that heading appears under both `[1.0.1]` and `[1.1.0]`. A released section keeps the text its tag shipped. #571 (`d8312547`) reworded two bullets under `### Outbound client identities (mTLS)` that `v1.0.0` shipped, so `[1.0.0]` gets their `v1.0.0` wording back, and #571's change becomes new entries under the same `###` heading in `[Unreleased]`, worded from its diff.
  Check that each released heading, together with everything below it, holds exactly the text of its tag apart from headings: `for t in 1.0.0 1.0.1 1.1.0; do diff <(git show "v$t:CHANGELOG.md" | grep -v -e '^#' -e '^$' | LC_ALL=C sort) <(awk -v h="## [$t]" 'index($0, h) == 1 {f = 1} f' CHANGELOG.md | grep -v -e '^#' -e '^$' | LC_ALL=C sort) || echo "mismatch at v$t"; done`
  Expected: no output. Then read `[Unreleased]` against `git diff v1.1.0 d8312547 -- CHANGELOG.md`: it describes every change made after `v1.1.0` and nothing else.
- [ ] **Step 6: Edit the overview link text and the two contract-script messages.**
- [ ] **Step 7: Write `docs/guide/versioning.md`** with the eight topics the spec's Documentation section lists for it:
  - the semver policy, the public API it covers, and the toolchain-minimum rule (at least `minor`, with a changelog entry).
  - what each kind of version means.
  - the order, and the note on `main` after a candidate.
  - how to pin, with no `version` key next to `git`.
  - which releases get fixes: only the newest.
  - where to read what a version holds.
  - what vouches for a tag in place of a signature.
  - the irregular pre-policy tags `v1.0.0`, `v1.0.1` and `v1.1.0`.

  Then edit the other docs:
  - add `edgezero --version` to `docs/guide/cli-reference.md`.
  - change the two examples that install `main` to release pins: `cargo install --git https://github.com/IABTechLab/edgezero.git --tag vX.Y.Z edgezero-cli` in `docs/guide/getting-started.md`, and `tag = "vX.Y.Z"` in the `edgezero-cli = { git = ... }` example in `docs/guide/cli-reference.md`. Each says to use the newest release from the releases page, and links to `versioning.md`.
  - add a `Versioning` entry to the guide sidebar in `docs/.vitepress/config.mts`, next to `CLI Reference`.
- [ ] **Step 8: Run the formatting, lint, script and docs gates.**
  Run: `cargo fmt --all -- --check && cargo clippy --workspace --all-targets --all-features -- -D warnings`
  Then run the standalone ShellCheck command from Task 2 step 4 again.
  Then run: `cd docs && npm ci && npm run lint && npm run format && npm run build`
  Expected: every command exits 0.
- [ ] **Step 9: Run the full prescribed suite.** This is the first development version to go through every gate.
  Run: `VICEROY_BIN=<repaired viceroy> scripts/run_tests.sh`, with Viceroy built per `patches/viceroy/README.md`. It runs the workspace tests, the native harness, the feature compilation checks, the adapter feature matrices and integration suites, the generated project, `examples/app-demo` and the outbound documentation contracts. It does not run `cargo fmt` or `cargo clippy`, which is why Step 8 runs them.
  Then run `bash .github/actions/deploy-core/tests/run.sh`.
  Expected: both pass, and `cargo run -p edgezero-cli --bin edgezero -- --version` prints `edgezero 1.1.1-dev`.
- [ ] **Step 10: Commit.**
  `git add -A Cargo.toml Cargo.lock CHANGELOG.md crates docs examples scripts && git commit -m "Align main to 1.1.1-dev, add edgezero --version and document versioning"`

### Task 4: `open-release-pr` action

**Files:**
- Create: `.github/actions/open-release-pr/action.yml`
- Create: `.github/actions/open-release-pr/scripts/open-release-pr.sh`
- Create: `.github/actions/open-release-pr/tests/run.sh`
- Modify: `.github/actions/deploy-core/tests/run.sh` in the three places from Task 2.

**Interfaces:**
- Consumes: `vc_run_set_workspace_version` from Task 2. From Task 1: `vc_init_credentials`, `vc_is_dev_version`, `vc_newest_tag`, `vc_newest_release_tag`, `vc_next_version`, `vc_next_candidate_number`, `vc_release_core`, `vc_version_gt`, `vc_remote_version_tags`, `vc_remote_ref_sha`, `vc_manifest_at_ref`, `vc_file_at_ref`, `vc_commit_parents`, `vc_find_open_pr`, `vc_list_release_prs`, `vc_open_pr`, `vc_update_pr_body`, `vc_push_lease` and `vc_changelog_section`.
- Produces:
  - Inputs: `bump` (required: `patch`, `minor` or `major`), `prerelease` (default `false`), `github-token`, `base-branch` (default `main`), `changelog`, `git-user-name` and `git-user-email`.
  - Outputs: `version` and `pr-url`, written with `append_output`.

- [ ] **Step 1: Write the failing tests.** Use the Task 1 fixture, cloned from `file://` with `--depth 1 --no-tags`, Task 0's fake `curl` and the git shim. The remote's `main` says `1.0.2-dev`, its changelog has one entry under `[Unreleased]`, and the remote has the tag `v1.0.1`, unless a test says otherwise.
  - `minor opens Release v1.1.0`: the remote has branch `release/v1.1.0` with one commit titled `Release v1.1.0`, whose parent is `main`'s tip, whose `Cargo.toml` says `1.1.0` and whose changelog has the cut. The log has `POST .../pulls` with `"base":"main"`, and the body's first line is `minor: v1.0.1 to 1.1.0`. The `version` output is `1.1.0`.
  - `patch gives 1.0.2 and major gives 2.0.0`, each in a fresh fixture.
  - `prerelease minor opens Release v1.1.0-rc.1 without cutting the changelog`: the PR body has the `[Unreleased]` entry.
  - `a second candidate gets rc.2`: the remote has `v1.1.0-rc.1` and `main` says `1.1.1-dev`. `prerelease` with `minor` gives `1.1.0-rc.2`.
  - `the release after a candidate is 1.1.0`: same remote, and both `patch` and `minor` give `1.1.0`.
  - `irregular tags are ignored`: adding `v0.0.12-rc-axum.202611.1`, `ts-axum-rc-20261111` and `v1.08.0` to the remote still gives `1.1.0` for `minor`.
  - `rejects a bump outside patch, minor and major`: `1.1.0` fails, and nothing is pushed or posted.
  - `rejects a base that is not a development version`: with `main` at `1.1.0`, and again at `1.1.0-rc.1`, the run fails naming that version, and nothing is pushed or posted.
  - `fails while another release PR is open`: the prefix lookup serves an open PR from `release/v1.0.2`. A `minor` run fails naming that PR, with no push.
  - `returns a current PR without pushing`: the remote has `release/v1.1.0` from an earlier run, and the fake serves its open PR. The log has the `head=<owner>:release/v1.1.0` lookup and one `PATCH .../pulls/<number>` whose body equals the earlier run's, and no `POST` or `push`.
  - `refreshes a PR that main moved past`: after `release/v1.1.0` and its PR exist, a commit that adds a second `[Unreleased]` entry is pushed to `main`. The run pushes with the lease on the old branch SHA. The new branch's only parent is the new tip, its `[1.1.0]` section has both entries, the log has `PATCH .../pulls/<number>` with the new body and no `POST`, and the job summary says the branch was rebuilt.
  - `a failed body update is repaired by the next run`: in the setup of the previous test, the fake answers `PATCH .../pulls/<number>` with 500. The run pushes the rebuilt branch and then fails. Run again with the `PATCH` answered 200. The second run's log has no `push` and no `POST`, its `PATCH` body has both entries, and the `pr-url` output is the same PR's URL.
  - `refreshes a PR updated with Update branch`: a merge commit from `main` is pushed on top of `release/v1.1.0`. The run rebuilds the branch as in the previous test.
  - `re-run after a failed PR request replaces the branch and opens the PR`: the remote already has `release/v1.1.0` and there is no open PR. Expect a push with the lease on the existing SHA and one `POST .../pulls`.
  - `a competing current branch is accepted`: in the setup of `refreshes a PR that main moved past`, `FAKE_GIT_BEFORE_PUSH` pushes to `release/v1.1.0`, from a second clone, a rebuild like the action's: one commit whose only parent is `main`'s new tip, whose `Cargo.toml` says `1.1.0` and whose `[1.1.0]` section has both entries. The lease rejects this run's push. The remote keeps the other commit, the log has a `PATCH` whose body has both entries and no `POST`, and the `pr-url` output is the PR the fake serves on the second lookup.
  - `a branch moved without a rebuild fails and keeps the commit`: in the same setup, `FAKE_GIT_BEFORE_PUSH` pushes another commit on top of the old `release/v1.1.0`. The lease rejects this run's push. The run fails with a message that names `release/v1.1.0`, the new SHA and `run the workflow again`. The remote keeps that commit, and the log has no `POST` or `PATCH`.
  - `a 422 on the PR request returns the PR found on the second lookup`
  - `the token stays out of arguments and .git/config`: the git shim and fake `curl` logs have no `ARGV-LEAK`, and `git config --get-regexp extraheader` prints nothing.
  - `the nested call leaves the step outputs alone`: after `minor opens Release v1.1.0`, the file at `GITHUB_OUTPUT` has exactly two lines, `version=1.1.0` and `pr-url=<the PR URL>`.
- [ ] **Step 2: Run them and confirm they fail.**
  Run: `bash .github/actions/open-release-pr/tests/run.sh`
- [ ] **Step 3: Implement the script and `action.yml` in the spec's order.** `action.yml` sets `EDGEZERO__GITHUB__API_URL` from `github.api_url`, `EDGEZERO__GITHUB__REPOSITORY` from `github.repository` and `EDGEZERO__GITHUB__TOKEN` from the `github-token` input, as `require-github-environment/action.yml` does. A PR is current when the branch tip, fetched with `--depth 1`, has exactly one parent from `vc_commit_parents` and it equals `vc_remote_ref_sha refs/heads/<base>`. Step 9 reads the branch SHA, the base tip and the PR again before applying that check. One function builds the body for steps 5 and 8 from the first line `<choice>: <T> to <V>` and a changelog file. Step 5 passes it the changelog from `vc_file_at_ref <branch SHA> <changelog>`.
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
- Consumes: `vc_run_set_workspace_version`, the Task 1 functions used in Task 4, `vc_is_release_version`, `vc_is_candidate_version`, `vc_next_dev_version` and `vc_file_at_ref`, and `github_api` from Task 0.
- Produces:
  - Inputs: `github-token`, `create-release` (default `true`), `base-branch` (default `main`), `changelog`, `git-user-name` and `git-user-email`.
  - Outputs: `version`, `tag`, `tag-created` (`true` or `false`) and `next-version-pr-url`, each written with `append_output`.
  - It reads `GITHUB_EVENT_NAME`, `GITHUB_REF`, `GITHUB_SHA`, and `.before` from the JSON file at `GITHUB_EVENT_PATH`.

- [ ] **Step 1: Write the failing tests.** The fixture's remote has the tag `v1.0.1`, and its `main` has a `1.0.2-dev` commit followed by the release commit, which says `1.1.0` with the changelog cut. The test clone is a shallow `file://` clone with no tags, `GITHUB_EVENT_NAME=push`, `GITHUB_REF=refs/heads/main`, `GITHUB_SHA` is the release commit, and `GITHUB_EVENT_PATH` names a file whose `before` is the `1.0.2-dev` commit, unless a test says otherwise.
  - `does nothing on a -dev version when the base is -dev` checks that the curl log is empty and no tag is pushed.
  - `fails on a -dev version when the base says an untagged release`: the run's tree says `1.0.2-dev`, the remote `main` says `1.1.0`, and the error names `1.1.0`.
  - `fails on a -dev version when the base says an untagged candidate`: as above with `1.1.0-rc.1`.
  - `an older stable run's retry fails while a newer release is untagged`: the run's tree says `1.1.0`, `v1.1.0` and its release exist, and the remote `main` says `1.2.0` with no `v1.2.0`. The run fails naming `1.2.0`, with no `POST` and no push.
  - `fails when the event is not push`, and `fails when GITHUB_REF is not refs/heads/main`. In both, the remote has no `v1.1.0`.
  - `fails when GITHUB_SHA is not HEAD`
  - `fails on a candidate of a released version`: the release commit says `1.0.1-rc.1` instead, and the run fails because `1.0.1` is not above `v1.0.1`.
  - `fails without tagging when GITHUB_SHA did not set the version`: a later commit that edits `Cargo.toml` but keeps `1.1.0` is `GITHUB_SHA`, and `before` is the release commit. The run fails, the error names `1.1.0`, and the remote has no `v1.1.0`.
  - `tags the tip of a rebase-merged release with two commits`: the release commit is followed by a changelog edit, `GITHUB_SHA` is the edit, and `before` is the `1.0.2-dev` commit. The tag points at the edit.
  - `fails when before is all zeros`
  - `creates a lightweight tag at GITHUB_SHA`: in the remote, `git cat-file -t v1.1.0` prints `commit` and the tag resolves to `GITHUB_SHA`.
  - `a later commit's run after tagging does nothing new`
  - `creates the release from the changelog section`: the log has `POST .../releases` whose body contains the `[1.1.0]` section text and `"prerelease":false`.
  - `release notes come from the tagged commit`: the tag exists and the release does not. A later commit edits the `[1.1.0]` section without changing the version, and its run creates the release with the tagged text.
  - `a candidate gets a prerelease with the Unreleased notes`: the release commit says `1.1.0-rc.1` with the changelog uncut. The log has `POST .../releases` with the `[Unreleased]` text and `"prerelease":true`, and the bump PR is `Start 1.1.1-dev development`.
  - `a 422 on the release request succeeds when the release now exists`
  - `create-release false makes no release request`
  - `skips the release when one exists`: the fake serves `GET .../releases/tags/v1.1.0` with status 200.
  - `fails when an existing tag's manifest disagrees`
  - `re-run after success changes nothing` checks that there is no new `POST` and the tag is unchanged.
  - `opens Start 1.1.1-dev development from release/start-1.1.1-dev`: the branch's `Cargo.toml` says `1.1.1-dev` and its changelog is unchanged.
  - `the release after a candidate replaces the merged bump branch`: the remote still has `release/start-1.1.1-dev` from the candidate, with no open PR. The run pushes with the lease on that branch's SHA and opens one PR.
  - `skips the bump PR when main already moved` sets the remote `main` to `1.1.1-dev` first.
  - `skips the bump PR when one is open`
  - `re-run after a failed bump PR request replaces the branch and opens the PR`
  - `the token stays out of arguments and .git/config`, as in Task 4.
  - `the nested bump leaves the step outputs alone`: after a run that opens `Start 1.1.1-dev development`, the only `version=` line in the file at `GITHUB_OUTPUT` is `version=1.1.0`, and it has `tag=v1.1.0`, `tag-created=true` and a `next-version-pr-url=` line.
- [ ] **Step 2: Run them and confirm they fail.**
  Run: `bash .github/actions/finish-release/tests/run.sh`
- [ ] **Step 3: Implement the five steps in the spec's order.** `action.yml` sets the three `EDGEZERO__GITHUB__` variables as in Task 4. Each step checks whether its result exists before acting. Step 4 reads the changelog with `vc_file_at_ref v<V> <changelog>`.
- [ ] **Step 4: Run the tests and confirm they pass,** then run `bash .github/actions/deploy-core/tests/run.sh`.
- [ ] **Step 5: Commit.**
  `git add .github/actions && git commit -m "Add finish-release action"`

### Task 6: `verify-release-tag` action

**Files:**
- Create: `.github/actions/verify-release-tag/action.yml`
- Create: `.github/actions/verify-release-tag/scripts/verify-release-tag.sh`
- Create: `.github/actions/verify-release-tag/tests/run.sh`
- Modify: `.github/actions/deploy-core/tests/run.sh` in the three places from Task 2.

**Interfaces:**
- Consumes: `vc_read_workspace_version`, `vc_is_release_version` and `vc_is_candidate_version`.
- Produces: input `tag`, default `${{ github.ref_name }}`, passed through `env:`.

- [ ] **Step 1: Write the failing tests.**
  - `passes v1.1.0 on a 1.1.0 tree`
  - `passes v1.1.0-rc.1 on a 1.1.0-rc.1 tree`
  - `fails v1.1.1 on a 1.1.0 tree`
  - `fails v1.1.0-beta.1`, `fails v1.08.0`, `fails v1.1.0-dev` and `fails v1.1.0-rc-axum.1`
  - `fails ts-axum-rc-20261111`
  - `runs with no cargo on PATH`
- [ ] **Step 2: Run them and confirm they fail.** Then implement, run them again, and confirm they pass. Run `bash .github/actions/deploy-core/tests/run.sh`.
- [ ] **Step 3: Commit.**
  `git add .github/actions && git commit -m "Add verify-release-tag action"`

### Task 7: Repository settings

This task is done by an org admin, before Task 8's workflows merge. It produces no code.

- [ ] **Step 0: Confirm the seven irregular tags are gone,** before the tag rulesets exist. The owner chose to delete them on 2026-12-18, and none was on the remote on 2026-12-23.
  Run: `git ls-remote --tags origin | grep -c -E 'refs/tags/(ts-axum-rc-|v0\.0\.12-rc-)'`
  Expected: `0`. If it prints more, delete only the tags it lists, with `git push origin --delete <tag>`, and run it again. Deletion can't be undone. An older clone still holds the tags locally, so never run `git push --tags` from one.
- [ ] **Step 1: Create the release App.** Give it repository permissions contents (write) and pull requests (write), and install it on `IABTechLab/edgezero`.
- [ ] **Step 2: Create the `release` environment.** Set its deployment-branch policy to selected branches, with `main` only. Add the environment variable `RELEASE_APP_CLIENT_ID`, with the App's client ID, and the environment secret `RELEASE_APP_PRIVATE_KEY`.
- [ ] **Step 3: Add the two tag rulesets.**
  - "Release tag creation": target `tag`, include `refs/tags/v*`, rule `creation`, bypass actor the App with mode `always`.
  - "Release tags are permanent": target `tag`, include `refs/tags/v*`, rules `update` and `deletion`, no bypass actors.
  - Then run the newest-release-tag command from Global Constraints. Expected: the tag #585 was aligned to, `v1.1.0` unless #585 was realigned. If it prints a newer one, realign #585 as Global Constraints says before it merges.
- [ ] **Step 4: Verify.**
  Run: `gh api repos/IABTechLab/edgezero/rulesets --jq '.[] | {name, target}'`
  Expected: the two branch rulesets plus the two tag rulesets.
  Run: `gh api repos/IABTechLab/edgezero/environments/release --jq .deployment_branch_policy` and `gh api repos/IABTechLab/edgezero/environments/release/deployment-branch-policies --jq '.branch_policies[].name'`
  Expected: `custom_branch_policies` is `true`, and the only policy is `main`.
  Run: `gh api repos/IABTechLab/edgezero/rulesets/13333642 --jq '.bypass_actors | length'`
  Expected: `0`. The actions rely on nobody being able to push to `main` without a PR.
- [ ] **Step 5: Apply the approval count from the fork trial.** This step waits for Task 10 step 2. If the App's PRs needed one approval there, change nothing. If they needed two, untick **Require an additional approval for unattributed Copilot pull requests** in the `main` ruleset, as spec decision 4 says. That keeps the owner's one-maintainer choice, and it also drops the extra approval for Copilot's unattributed PRs.
  Run: `gh api repos/IABTechLab/edgezero/rulesets/13333642 --jq '.rules[] | select(.type == "pull_request") | .parameters.require_extra_approval_for_unattributed_changes'`
  Expected: `true` after a one-approval trial, `false` after a two-approval trial.

### Task 8: EdgeZero release workflows

**Files:**
- Create: `.github/workflows/release-prepare.yml`. It runs on `workflow_dispatch` with a required `bump` input of type `choice` (`patch`, `minor`, `major`) and a `prerelease` input of type `boolean`, default `false`, under `concurrency: { group: release-prepare, cancel-in-progress: false }`. Its steps are checkout, the token, the toolchain from `.tool-versions` as `test.yml` installs it, and `./.github/actions/open-release-pr`.
- Create: `.github/workflows/release.yml`. It runs on `push` to `main` with `paths: [Cargo.toml]`, under `concurrency: { group: release, cancel-in-progress: false }`. Its steps are checkout, the token, the toolchain, and `./.github/actions/finish-release` with `create-release: true`.
- Create: `.github/workflows/release-tag-guard.yml`. It runs on `push` of tags `v*` with `contents: read`, and its steps are checkout and `./.github/actions/verify-release-tag`.

The two token-minting jobs:
- declare `environment: release` and `if: github.ref == 'refs/heads/main'`.
- set workflow permissions to `contents: read`, because the App token carries the write access.
- do not run `require-github-environment`. Its preflight job guards an environment name built from inputs. Here the name is fixed, and the App key lives only in that environment, so a missing environment leaves the token step without a key, and it fails before any write.
- get the token from `actions/create-github-app-token` pinned to a full SHA, with `client-id: ${{ vars.RELEASE_APP_CLIENT_ID }}` (its `app-id` input is deprecated), `private-key: ${{ secrets.RELEASE_APP_PRIVATE_KEY }}`, `permission-contents: write` and `permission-pull-requests: write`.

- [ ] **Step 1: Write the three workflows.**
- [ ] **Step 2: Run every check the `static-checks` job in `deploy-action.yml` runs.**
  Run each of these and expect all to exit 0:
  - `actionlint -shellcheck='shellcheck -S warning'`
  - `.github/actions/deploy-core/tests/check-action-pins.sh`
  - `zizmor --offline .github`
  - `shellcheck -e SC1091 .github/actions/*/scripts/*.sh .github/actions/*/tests/*.sh .github/actions/deploy-core/tests/*.sh scripts/install-actionlint.sh scripts/install-yq.sh`
  - `bash .github/actions/deploy-core/tests/run.sh`
- [ ] **Step 3: Commit.**
  `git add .github/workflows/release*.yml && git commit -m "Add EdgeZero release workflows"`

### Task 9: Release guide and pin notes

**Files:**
- Create: `docs/guide/release-actions.md`, with the nine topics the spec's Documentation section lists for it. In short:
  - cutting a release and choosing `patch`, `minor` or `major` from `[Unreleased]`, with changelog wording done in ordinary PRs first.
  - cutting a candidate.
  - re-running the workflow, not **Update branch**, when `main` moves past a release PR. **Update branch** is safe for a `Start <N> development` PR, which cuts no changelog.
  - that one maintainer may release alone, and how many approvals the App's PRs needed in the fork trial.
  - recovering a tagging run, and what a wrong tag takes to fix.
  - the calling-repository requirements, including:
    - the **Allow GitHub Actions to create and approve pull requests** setting when the token is `GITHUB_TOKEN`.
    - a base branch whose rules require a PR and have no bypass actors, because `finish-release` tags any push that sets a new version.
    - every other string that reports the product's version taken from the workspace version at build time, because a refresh replaces any commit pushed to the release branch by hand.

    Then the App and `release` environment setup, and one workflow example per action, pinned by full SHA with the tag in a comment, with the reason.
  - Trusted Server as the worked example of those requirements. Link to [Trusted Server's adoption spec](https://github.com/IABTechLab/trusted-server/blob/82a614632aef934cc2add01e5058f2fb6cfc85a3/docs/superpowers/specs/2026-12-19-release-versioning-adoption-design.md) (IABTechLab/trusted-server#1904) for its own choices, or to the merged copy on its `main` if there is one by then, rather than repeating them. Name the one choice that changes how an action is called. Trusted Server passes `create-release: ${{ vars.RELEASE_PUBLICATION_ENABLED != 'true' }}`, so exactly one of `finish-release` and its own publisher creates each release.
  - that no tag before the first release through the process contains the actions.
- Modify: `docs/guide/deploy-github-actions.md` and `docs/guide/deploy-action-adoption.md`. Where `@<ref>` first appears, say once that `<ref>` is the full SHA of a release tag, and link to `versioning.md`.
- Modify: `docs/.vitepress/config.mts`. Add the page next to the `deploy-github-actions` entry.
- Modify: `CHANGELOG.md`. Add an entry under `## [Unreleased]` for the release actions, `edgezero --version` and the versioning page.

- [ ] **Step 1: Write the guide, the two notes and the sidebar entry.**
- [ ] **Step 2: Run the docs checks.**
  Run: `cd docs && npm run lint && npm run format && npm run build`
  Expected: all three pass.
- [ ] **Step 3: Commit.**
  `git add docs CHANGELOG.md && git commit -m "Document the release actions for maintainers and downstream projects"`

### Task 10: Trial on a fork

This task is manual and produces no code. It needs an account or organization where the person running it can create a GitHub App, an environment and tag rulesets, usually the owner or an org admin. Record each result in #585's description.

- [ ] **Step 1: Prepare the fork.**
  - Fork `IABTechLab/edgezero`, push #585's branch to the fork's `main`, and make sure the fork has EdgeZero's release tags. Run the newest-release-tag command from Global Constraints in a clone of the fork. Expected: `v1.1.0`, or the tag #585 was realigned to. If it prints a tag newer than that, stop and realign #585 first (Global Constraints), then push its branch to the fork again. Every version below moves up the same way as the baseline.
  - Create a test App with the Task 7 permissions, and install it on the fork.
  - Repeat Task 7 steps 2 and 3 on the fork.
  - Turn on **Automatically delete head branches**, as `IABTechLab/edgezero` and `IABTechLab/trusted-server` have it. A fork doesn't copy that setting.
  - Copy the `main` ruleset's rules verbatim: `gh api repos/IABTechLab/edgezero/rulesets/13333642 --jq '{name, target, enforcement, conditions, rules}' > main-ruleset.json`, then `gh api -X POST repos/<fork>/rulesets --input main-ruleset.json`. This keeps `require_extra_approval_for_unattributed_changes` and `required_review_thread_resolution`.
- [ ] **Step 2: Cut a candidate.** Dispatch `release-prepare.yml` with `minor` and `prerelease` set, and squash-merge the PR it opens.
  Expected:
  - `release-prepare.yml` refreshes the lockfiles on a fresh runner with an empty Cargo cache, and the PR's `--locked` checks pass.
  - The required checks on the PR start without an approval.
  - Record how many approvals the App-opened `Release v1.2.0-rc.1` and `Start 1.2.1-dev development` PRs need before they can merge. GitHub documents `require_extra_approval_for_unattributed_changes` only for PRs Copilot opens without a person, so expect one. If either needs two, untick the setting in the fork's ruleset and check that the next App PR then merges with one approval. Record that in #585's description, so Task 7 step 5 makes the same change on EdgeZero and the release guide states it.
  - `release.yml` creates the lightweight tag `v1.2.0-rc.1` on the squash commit and a GitHub prerelease, and opens `Start 1.2.1-dev development`, whose checks also start on their own.
  - `release-tag-guard.yml` passes.
  - Merge the bump PR, then cut a second candidate the same way. Expected: `Release v1.2.0-rc.2`, tagged after it merges, followed by `Start 1.2.1-dev development` again. Merge that bump PR too.
- [ ] **Step 3: Refresh a stale release PR.** Dispatch `release-prepare.yml` with `minor`. It opens `Release v1.2.0`. Merge another PR that adds a changelog entry, so the release PR falls behind `main`. Dispatch `release-prepare.yml` with `minor` again.
  Expected: the same PR is rebuilt on the new tip, its `[1.2.0]` section has the new entry, and dispatching once more pushes nothing and leaves the PR's body as it was. Squash-merge it. `release.yml` tags `v1.2.0`, creates a release whose notes equal the section, unless the section is over the 60,000-byte cap, and opens `Start 1.2.1-dev development`. The fork deleted the candidate's merged `release/start-1.2.1-dev`, so this is a new branch. Task 5's tests cover replacing a merged branch that still exists.
- [ ] **Step 4: Re-run.**
  - Re-run `release.yml`. Expected: no new tag, release or PR.
  - Before merging the bump PR, dispatch `release-prepare.yml` with `patch`. Expected: it fails because `main` says `1.2.0`, and nothing is pushed. Then merge the bump PR.
- [ ] **Step 5: Recover a cancelled release run.**
  - Dispatch `release-prepare.yml` with `patch` and merge `Release v1.2.1`.
  - Cancel the `release.yml` run before it tags.
  - Merge a PR that edits `Cargo.toml` without changing the version.
  - Expected: that PR's run fails and names `1.2.1`.
  - Re-run the cancelled run. Expected: it tags the release commit and opens `Start 1.2.2-dev development`.
- [ ] **Step 6: Refresh across a workflow change.** Spec decision 5 leaves open whether GitHub accepts the App's force-push of a release branch onto a `main` that changed a file under `.github/workflows/`. It runs before step 7, whose `v9.9.9` tag can't be deleted and would become the newest release tag. First merge step 5's `Start 1.2.2-dev development` PR, if it is still open.
  - Dispatch `release-prepare.yml` with `patch`. It opens `Release v1.2.2`.
  - Merge a PR that changes only a comment in a file under `.github/workflows/`, so the release PR falls behind `main`.
  - Dispatch `release-prepare.yml` with `patch` again, and record the outcome in #585's description. There are two:
    - **Accepted:** the same PR is rebuilt on the new tip. The question is closed, and nothing changes. Squash-merge it, and record whether `release.yml` then pushes `release/start-1.2.3-dev` and opens its PR. The fork deletes merged branches (step 1), so that push creates a new branch rather than replacing one.
    - **Refused:** the run fails, and git's output contains `refusing to allow a GitHub App to create or update workflow` and names the missing `workflows` permission. A lease rejection reads differently: `stale info`. Record the message. #585 does not merge, and the spec goes back to review to choose a fix, as decision 5 says. Close the release PR.
- [ ] **Step 7: Check the protections.**
  - Push `v9.9.9` by hand. Expected: the creation ruleset rejects it.
  - Try to move or delete `v1.2.0`. Expected: rejected.
  - Disable the creation ruleset, push `v9.9.9` on a commit whose `Cargo.toml` says a `-dev` version, then enable the ruleset again. Expected: `release-tag-guard.yml` fails.
  - Dispatch `release-prepare.yml` on a branch other than `main`. Expected: its job is skipped by `if: github.ref == 'refs/heads/main'`, so nothing runs. A skip doesn't test the environment.
  - Test the environment separately, with a push trigger, because `workflow_dispatch` runs only workflows that already exist on the default branch. Create a branch `env-probe` from the fork's `main`, and add a throwaway workflow that runs `on: push` for `env-probe` only, whose only job declares `environment: release` with no `if`. Push the branch. Expected: the run fails at the `release` environment's branch policy before any step of the job runs. Delete the branch afterwards.

### Task 11: The first release through the process

This task runs on `IABTechLab/edgezero` after #585 merges and produces no code.

- [ ] **Step 1: Choose the size.** Run the newest-release-tag command from Global Constraints. Expected: the tag #585 aligned `main` to, `v1.1.0` unless #585 was realigned. If it prints a newer one, stop and realign first (Global Constraints). Read `[Unreleased]`. The actions and `edgezero --version` make it at least `minor`, which gives `v1.2.0` from `v1.1.0`. Any breaking entry makes it `major`, `v2.0.0`.
- [ ] **Step 2: Release.** Dispatch `release-prepare.yml` with that choice, check the version and section in the PR it opens, and squash-merge it. If `main` moves first, dispatch again with the same choice.
- [ ] **Step 3: Confirm.**
  Run: `git ls-remote --tags origin v<V>` and `gh release view v<V> --repo IABTechLab/edgezero --json tagName,isPrerelease`
  Expected: the tag points at the squash commit, the release exists and is not a prerelease, and `Start <V's X.Y.(Z+1)>-dev development` is open.
- [ ] **Step 4: Merge the bump PR.**
- [ ] **Step 5: Close #584** with a comment that names the tag and its commit.
