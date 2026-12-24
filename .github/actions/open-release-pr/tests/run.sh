#!/usr/bin/env bash
set -euo pipefail

# Tests for the open-release-pr action. They need git, cargo and jq, and use no
# network or credentials: each test copies the version-core fixture, whose
# remote is a local bare repository, and runs the action in a shallow clone of
# it with the fake GitHub curl and a logging git first on PATH.

TESTS_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ACTION_DIR=$(cd -- "$TESTS_DIR/.." && pwd)
CORE_DIR=$(cd -- "$ACTION_DIR/../version-core" && pwd)
SET_VERSION_DIR=$(cd -- "$ACTION_DIR/../set-workspace-version" && pwd)
WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/edgezero-open-release-pr-test.XXXXXX")
REAL_GIT=$(command -v git)
readonly TESTS_DIR ACTION_DIR CORE_DIR SET_VERSION_DIR WORK_DIR REAL_GIT
readonly SCRIPT="$ACTION_DIR/scripts/open-release-pr.sh"
readonly SET_VERSION="$SET_VERSION_DIR/scripts/set-workspace-version.sh"
readonly LIB="$CORE_DIR/scripts/version-lib.sh"
readonly BIN="$WORK_DIR/bin"
trap 'rm -rf -- "$WORK_DIR"' EXIT

export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
# A runner's own settings and step files must not reach the code under test.
unset GITHUB_ACTION_PATH GITHUB_ENV GITHUB_OUTPUT GITHUB_PATH GITHUB_STATE GITHUB_STEP_SUMMARY \
  EDGEZERO__GITHUB__API_URL EDGEZERO__GITHUB__REPOSITORY EDGEZERO__GITHUB__TOKEN \
  EDGEZERO__VERSION__BUMP EDGEZERO__VERSION__PRERELEASE EDGEZERO__VERSION__BASE_BRANCH \
  EDGEZERO__VERSION__CHANGELOG EDGEZERO__VERSION__GIT_USER_NAME EDGEZERO__VERSION__GIT_USER_EMAIL \
  EDGEZERO__VERSION__RELEASE_DATE EDGEZERO__VERSION__VERSION

# shellcheck source=../../deploy-core/tests/harness.sh
source "$ACTION_DIR/../deploy-core/tests/harness.sh"
# shellcheck source=../../version-core/tests/fixture-helpers.sh
source "$CORE_DIR/tests/fixture-helpers.sh"

readonly TOKEN='test-token-9f2c'
# base64 of x-access-token:test-token-9f2c
readonly ENCODED_TOKEN='eC1hY2Nlc3MtdG9rZW46dGVzdC10b2tlbi05ZjJj'
readonly REPOSITORY='example/application'
readonly SERVER_URL='https://github.example'
readonly API_URL='https://api.github.test'
readonly PULLS='repos/example/application/pulls'
readonly PR_URL='https://github.example/example/application/pull'
readonly RELEASE_DATE='2030-02-03'
readonly FIRST_ENTRY='- Add the example entry.'
readonly SECOND_ENTRY='- Add the second entry.'

link_fake_github_curl "$BIN"
ln -s "$CORE_DIR/tests/git-shim.sh" "$BIN/git"
if [[ ! -x "$BIN/git" ]]; then
  fail "the git shim is executable"
  exit 1
fi

# The fixture's main moves to 1.0.2-dev in a commit on top of the seed commit,
# which gets the tag v1.0.1. The changelog keeps the fixture's one entry under
# [Unreleased].
prepare_template() {
  local work="$WORK_DIR/template/work"
  (cd -- "$work" && EDGEZERO__VERSION__RELEASE_DATE="$RELEASE_DATE" "$SET_VERSION" 1.0.2-dev) &&
    commit_all "$work" "Start 1.0.2 development" &&
    git -C "$work" tag v1.0.1 HEAD~1 &&
    git -C "$work" push -q origin main v1.0.1
}

build_fixture_template
if ! prepare_template >"$WORK_DIR/template.log" 2>&1; then
  cat "$WORK_DIR/template.log" >&2
  fail "the fixture's main moves to 1.0.2-dev"
  exit 1
fi

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

# new_fixture: copy_fixture with empty logs and no open release PR.
new_fixture() {
  copy_fixture
  reset_logs
  serve GET "$PULLS?state=open&base=main&per_page=100&page=1" 200 '[]'
}

reset_logs() {
  # shellcheck disable=SC2153  # copy_fixture sets TEST_DIR
  : >"$TEST_DIR/git.log"
  : >"$TEST_DIR/gh.log"
}

# serve <METHOD> <url-path-and-query> <status> [body]: the fake curl's answer.
serve() {
  fake_github_response "$TEST_DIR/canned" "$@"
}

# serve_later: like serve, but the answer only takes effect when BEFORE_PUSH
# runs $SWAP_ANSWERS, so the action's lookups before and after its push differ.
serve_later() {
  fake_github_response "$TEST_DIR/later" "$@"
}

swap_answers() {
  printf "cp -R '%s/later/.' '%s/canned/'" "$TEST_DIR" "$TEST_DIR"
}

head_lookup() {
  printf '%s?state=open&head=example:release/v%s' "$PULLS" "$1"
}

# serve_new_pr <version>: no PR is open from release/v<version>, and opening one gives PR 9.
serve_new_pr() {
  serve GET "$(head_lookup "$1")" 200 '[]'
  serve POST "$PULLS" 201 "$(pull_json 9 "release/v$1")"
}

# serve_open_pr <version> <number>: PR <number> is open from release/v<version>.
serve_open_pr() {
  serve GET "$(head_lookup "$1")" 200 "[$(pull_json "$2" "release/v$1")]"
  serve PATCH "$PULLS/$2" 200 "$(pull_json "$2" "release/v$1")"
}

# release <clone> <bump>: makes $FIXTURE/<clone> a shallow clone of the
# fixture's remote, checks that it is shallow, and runs the action there.
release() {
  new_clone "$1"
  run_action "$FIXTURE/$1" "$2"
}

new_clone() {
  shallow_clone "$1"
  assert_shallow "$FIXTURE/$1" "the $1 clone is shallow"
}

# run_action <dir> <bump>: runs the action from <dir>. PRERELEASE, CHANGELOG,
# BASE_BRANCH and BEFORE_PUSH pass through. RUN_STATUS is its exit status,
# and $TEST_DIR/run.log has its output.
RUN_STATUS=0
run_action() {
  : >"$TEST_DIR/output"
  : >"$TEST_DIR/summary"
  RUN_STATUS=0
  (cd -- "$1" && env PATH="$BIN:$PATH" \
    FAKE_GIT_REAL="$REAL_GIT" \
    FAKE_GIT_LOG="$TEST_DIR/git.log" \
    FAKE_GIT_BEFORE_PUSH="${BEFORE_PUSH-}" \
    FAKE_GH_DIR="$TEST_DIR/canned" \
    FAKE_GH_LOG="$TEST_DIR/gh.log" \
    RUNNER_TEMP="$TEST_DIR" \
    GITHUB_SERVER_URL="$SERVER_URL" \
    GITHUB_OUTPUT="$TEST_DIR/output" \
    GITHUB_STEP_SUMMARY="$TEST_DIR/summary" \
    EDGEZERO__GITHUB__API_URL="$API_URL" \
    EDGEZERO__GITHUB__REPOSITORY="$REPOSITORY" \
    EDGEZERO__GITHUB__TOKEN="$TOKEN" \
    EDGEZERO__VERSION__BUMP="$2" \
    EDGEZERO__VERSION__PRERELEASE="${PRERELEASE-false}" \
    EDGEZERO__VERSION__BASE_BRANCH="${BASE_BRANCH-main}" \
    EDGEZERO__VERSION__CHANGELOG="${CHANGELOG-CHANGELOG.md}" \
    EDGEZERO__VERSION__RELEASE_DATE="$RELEASE_DATE" \
    "$SCRIPT") >"$TEST_DIR/run.log" 2>&1 || RUN_STATUS=$?
}

show_run_log() {
  sed 's/^/      /' "$TEST_DIR/run.log" >&2
}

assert_run_succeeds() {
  if ((RUN_STATUS == 0)); then
    pass "$1"
  else
    fail "$1 (exit $RUN_STATUS)"
    show_run_log
  fi
}

# assert_run_fails <description> <needle>...: the last run failed, and its
# output contains every needle.
assert_run_fails() {
  local description="$1" needle
  shift
  if ((RUN_STATUS == 0)); then
    fail "$description (expected non-zero exit)"
    return
  fi
  for needle in "$@"; do
    if ! grep -qF -- "$needle" "$TEST_DIR/run.log"; then
      fail "$description (failed, but not with: $needle)"
      show_run_log
      return
    fi
  done
  pass "$description"
}

output_value() {
  awk -v name="$1" 'index($0, name "=") == 1 { print substr($0, length(name) + 2) }' "$TEST_DIR/output"
}

# requests <METHOD> [url-path]: the logged requests whose URL starts with <url-path>.
requests() {
  awk -v prefix="$1 $API_URL/${2-}" 'index($0, prefix) == 1' "$TEST_DIR/gh.log"
}

# request_json <METHOD> <url-path-and-query>: the JSON sent with each request
# to exactly that URL.
request_json() {
  awk -v prefix="$1 $API_URL/$2 " 'index($0, prefix) == 1 { print substr($0, length(prefix) + 1) }' \
    "$TEST_DIR/gh.log"
}

request_bodies() {
  request_json "$@" | jq -r '.body'
}

pushes() {
  grep '^push ' "$TEST_DIR/git.log" || true
}

remote() {
  git -C "$FIXTURE/remote.git" "$@"
}

# The SHA of <ref> on the remote, or nothing when it is absent.
remote_sha() {
  remote rev-parse -q --verify "$1" || true
}

# The parents of <ref> on the remote, space-separated.
parents() {
  remote rev-list --parents -n 1 "$1" -- 2>/dev/null | cut -s -d' ' -f2-
}

remote_version() {
  # shellcheck disable=SC2016  # "$1" expands in the child shell
  remote show "$1:Cargo.toml" | bash -c 'source "$1"; vc_read_workspace_version' _ "$LIB"
}

# remote_section <ref> <heading>: that changelog section at <ref> on the remote.
remote_section() {
  remote show "$1:CHANGELOG.md" >"$TEST_DIR/changelog.at-ref"
  # shellcheck disable=SC2016  # "$1" and "$@" expand in the child shell
  bash -c 'source "$1"; vc_changelog_section "$2" "$3"' _ "$LIB" "$TEST_DIR/changelog.at-ref" "$2"
}

# set_main_version <version>: pushes a commit that sets main's workspace version.
set_main_version() {
  # shellcheck disable=SC2153  # copy_fixture sets WORK
  if ! { (cd -- "$WORK" && "$SET_VERSION" "$1") >"$TEST_DIR/set-version.log" 2>&1 &&
    commit_all "$WORK" "Set version $1" && git -C "$WORK" push -q origin main; }; then
    cat "$TEST_DIR/set-version.log" >&2
    fail "main moves to $1"
  fi
}

# A candidate v1.1.0-rc.1 is tagged, and main moves on to 1.1.1-dev.
after_first_candidate() {
  git -C "$WORK" tag v1.1.0-rc.1
  git -C "$WORK" push -q origin v1.1.0-rc.1
  set_main_version 1.1.1-dev
}

# Pushes a commit to main that adds a second [Unreleased] entry.
add_second_entry() {
  replace_line "$WORK/CHANGELOG.md" "$FIRST_ENTRY" "$FIRST_ENTRY\n\n$SECOND_ENTRY"
  commit_all "$WORK" "Add the second entry"
  git -C "$WORK" push -q origin main
}

# open_first_release: an earlier run opens Release v1.1.0 as PR 9, which stays
# open. FIRST_SHA is its branch tip and FIRST_BODY its body; the logs start
# empty again. It returns 1 when that run failed, so the test stops there.
FIRST_SHA=""
FIRST_BODY=""
open_first_release() {
  serve_new_pr 1.1.0
  release first minor
  assert_run_succeeds "an earlier run opens Release v1.1.0"
  FIRST_SHA=$(remote_sha refs/heads/release/v1.1.0)
  FIRST_BODY=$(request_bodies POST "$PULLS")
  serve_open_pr 1.1.0 9
  reset_logs
  [[ -n "$FIRST_SHA" ]]
}

readonly BOTH_ENTRIES="$FIRST_ENTRY"$'\n\n'"$SECOND_ENTRY"
readonly BODY_WITH_BOTH=$'minor: v1.0.1 to 1.1.0\n\n'"$BOTH_ENTRIES"

# assert_rebuilt <old branch SHA>: the last run rebuilt release/v1.1.0 on main's
# tip over <old branch SHA> and refreshed PR 9.
assert_rebuilt() {
  assert_succeeds "it pushes with the lease on the old branch SHA" \
    grep -qF -- "--force-with-lease=refs/heads/release/v1.1.0:$1 " "$TEST_DIR/git.log"
  assert_equals "the new branch's only parent is main's new tip" \
    "$(remote_sha main)" "$(parents refs/heads/release/v1.1.0)"
  assert_equals "its [1.1.0] section has both entries" "$BOTH_ENTRIES" \
    "$(remote_section refs/heads/release/v1.1.0 1.1.0)"
  assert_equals "PATCH .../pulls/9 sends the new body" "$BODY_WITH_BOTH" "$(request_bodies PATCH "$PULLS/9")"
  assert_equals "no PR is opened" "" "$(requests POST)"
  assert_succeeds "the job summary says the branch was rebuilt" \
    grep -qF 'release/v1.1.0 was rebuilt' "$TEST_DIR/summary"
  assert_equals "the pr-url output is PR 9" "$PR_URL/9" "$(output_value pr-url)"
}

# ---------------------------------------------------------------------------
# Versions
# ---------------------------------------------------------------------------

test_minor() {
  section "minor opens Release v1.1.0"
  new_fixture
  serve_new_pr 1.1.0
  release clone minor
  assert_run_succeeds "minor opens Release v1.1.0"
  local branch=refs/heads/release/v1.1.0
  assert_equals "the branch has one commit titled Release v1.1.0" "Release v1.1.0" \
    "$(remote log -1 --format=%s "$branch")"
  assert_equals "its only parent is main's tip" "$(remote_sha main)" "$(parents "$branch")"
  assert_equals "its author is github-actions[bot]" \
    'github-actions[bot] <41898282+github-actions[bot]@users.noreply.github.com>' \
    "$(remote log -1 --format='%an <%ae>' "$branch")"
  assert_equals "its Cargo.toml says 1.1.0" 1.1.0 "$(remote_version "$branch")"
  assert_succeeds "its changelog has the dated heading" \
    grep -qxF "## [1.1.0] - $RELEASE_DATE" <(remote show "$branch:CHANGELOG.md")
  assert_equals "the cut moves the entry into [1.1.0]" "$FIRST_ENTRY" "$(remote_section "$branch" 1.1.0)"
  assert_equals "the cut leaves [Unreleased] empty" "" "$(remote_section "$branch" Unreleased)"
  assert_equals "the log has POST .../pulls with base main and the choice on the body's first line" \
    'POST '"$API_URL/$PULLS"' {"title":"Release v1.1.0","head":"release/v1.1.0","base":"main","body":"minor: v1.0.1 to 1.1.0\n\n- Add the example entry."}' \
    "$(requests POST)"
  assert_equals "the version output is 1.1.0" 1.1.0 "$(output_value version)"
  assert_equals "the pr-url output is the new PR" "$PR_URL/9" "$(output_value pr-url)"
}

test_patch_and_major() {
  section "patch gives 1.0.2 and major gives 2.0.0"
  local bump expected version versions=""
  for bump in patch major; do
    expected=1.0.2
    [[ "$bump" == patch ]] || expected=2.0.0
    new_fixture
    serve_new_pr "$expected"
    release clone "$bump"
    assert_run_succeeds "$bump runs"
    version=$(output_value version)
    versions+="$bump $version "
    assert_equals "$bump opens Release v$expected from release/v$expected" \
      "Release v$expected|release/v$expected|$bump: v1.0.1 to $expected" \
      "$(request_json POST "$PULLS" | jq -r '"\(.title)|\(.head)|\(.body | split("\n")[0])"')"
    assert_equals "release/v$expected says $expected" "$expected" "$(remote_version "refs/heads/release/v$expected")"
  done
  assert_equals "patch gives 1.0.2 and major gives 2.0.0" "patch 1.0.2 major 2.0.0 " "$versions"
}

test_prerelease_minor() {
  section "prerelease minor opens Release v1.1.0-rc.1 without cutting the changelog"
  new_fixture
  serve_new_pr 1.1.0-rc.1
  PRERELEASE=true release clone minor
  assert_run_succeeds "prerelease minor opens Release v1.1.0-rc.1 without cutting the changelog"
  local branch=refs/heads/release/v1.1.0-rc.1
  assert_equals "the version output is 1.1.0-rc.1" 1.1.0-rc.1 "$(output_value version)"
  assert_equals "its Cargo.toml says 1.1.0-rc.1" 1.1.0-rc.1 "$(remote_version "$branch")"
  assert_equals "its changelog is main's" "$(remote show main:CHANGELOG.md)" "$(remote show "$branch:CHANGELOG.md")"
  assert_equals "the PR body has the [Unreleased] entry" \
    'POST '"$API_URL/$PULLS"' {"title":"Release v1.1.0-rc.1","head":"release/v1.1.0-rc.1","base":"main","body":"minor: v1.0.1 to 1.1.0-rc.1\n\n- Add the example entry."}' \
    "$(requests POST)"
}

test_second_candidate() {
  section "a second candidate gets rc.2"
  new_fixture
  after_first_candidate
  serve_new_pr 1.1.0-rc.2
  PRERELEASE=true release clone minor
  assert_run_succeeds "the run succeeds"
  assert_equals "a second candidate gets rc.2" 1.1.0-rc.2 "$(output_value version)"
  assert_equals "release/v1.1.0-rc.2 says 1.1.0-rc.2" 1.1.0-rc.2 \
    "$(remote_version refs/heads/release/v1.1.0-rc.2)"
  assert_equals "the body's first line names the candidate it follows" \
    'minor: v1.1.0-rc.1 to 1.1.0-rc.2' "$(request_bodies POST "$PULLS" | head -1)"
}

test_release_after_candidate() {
  section "the release after a candidate is 1.1.0"
  local bump versions=""
  for bump in patch minor; do
    new_fixture
    after_first_candidate
    serve_new_pr 1.1.0
    release clone "$bump"
    assert_run_succeeds "$bump runs"
    versions+="$bump $(output_value version) "
    assert_equals "$bump cuts [1.1.0] from main at 1.1.1-dev" "$FIRST_ENTRY" \
      "$(remote_section refs/heads/release/v1.1.0 1.1.0)"
  done
  assert_equals "the release after a candidate is 1.1.0" "patch 1.1.0 minor 1.1.0 " "$versions"
}

test_irregular_tags() {
  section "irregular tags are ignored"
  new_fixture
  local tag
  for tag in v0.0.12-rc-axum.202611.1 ts-axum-rc-20261111 v1.08.0; do
    git -C "$WORK" tag "$tag"
  done
  git -C "$WORK" push -q origin --tags
  serve_new_pr 1.1.0
  release clone minor
  assert_run_succeeds "the run succeeds"
  assert_equals "irregular tags are ignored" 1.1.0 "$(output_value version)"
}

# ---------------------------------------------------------------------------
# Checks before anything is written
# ---------------------------------------------------------------------------

# Nothing was pushed, posted or patched.
assert_nothing_written() {
  assert_equals "$1: nothing is pushed" "" "$(pushes)"
  assert_equals "$1: nothing is posted or patched" "" "$(requests POST)$(requests PATCH)"
  assert_equals "$1: no release branch exists" "" "$(remote for-each-ref refs/heads/release)"
}

test_rejects_bump() {
  section "rejects a bump outside patch, minor and major"
  new_fixture
  serve_new_pr 1.1.0
  release clone 1.1.0
  assert_run_fails "rejects a bump outside patch, minor and major" "input 'bump' must match"
  assert_nothing_written "a bump of 1.1.0"
  assert_equals "no remote command runs" "" "$(grep -E '^(ls-remote|fetch|push) ' "$TEST_DIR/git.log" || true)"
  assert_equals "no GitHub request is made" "" "$(cat "$TEST_DIR/gh.log")"
}

test_rejects_base() {
  section "rejects a base that is not a development version"
  new_fixture
  serve_new_pr 1.1.0
  local version previous=1.0.2-dev
  for version in 1.1.0 1.1.0-rc.1; do
    replace_line "$WORK/Cargo.toml" "version = \"$previous\"" "version = \"$version\""
    commit_all "$WORK" "Set version $version"
    git -C "$WORK" push -q origin main
    previous=$version
    release "at-$version" minor
    assert_run_fails "rejects a base that is not a development version ($version)" "main says $version,"
    assert_nothing_written "main at $version"
  done
}

test_other_release_pr_open() {
  section "fails while another release PR is open"
  new_fixture
  serve GET "$PULLS?state=open&base=main&per_page=100&page=1" 200 "[$(pull_json 3 release/v1.0.2)]"
  serve_new_pr 1.1.0
  release clone minor
  assert_run_fails "fails while another release PR is open" "$PR_URL/3" release/v1.0.2
  assert_nothing_written "another release PR"
}

test_rejects_base_branch_pattern() {
  section "rejects a base-branch outside the branch-name pattern"
  new_fixture
  serve_new_pr 1.1.0
  BASE_BRANCH='main&per_page=1' release clone minor
  assert_run_fails "rejects a base-branch outside the branch-name pattern" "input 'base-branch' must match"
  assert_nothing_written "a base-branch of main&per_page=1"
}

test_outside_repository_root() {
  section "fails outside the repository root"
  new_fixture
  serve_new_pr 1.1.0
  new_clone clone
  run_action "$FIXTURE/clone/crates" minor
  assert_run_fails "fails outside the repository root" "run from the repository root of the checkout"
  assert_nothing_written "a run from crates"
}

test_changed_tracked_files() {
  section "fails on changes to tracked files"
  new_fixture
  serve_new_pr 1.1.0
  new_clone clone
  printf '%s\n' '- Add an uncommitted entry.' >>"$FIXTURE/clone/CHANGELOG.md"
  run_action "$FIXTURE/clone" minor
  assert_run_fails "fails on changes to tracked files" "the checkout has changes to tracked files"
  assert_nothing_written "a changed CHANGELOG.md"
}

test_unreadable_index() {
  section "reports a failed comparison with HEAD as git's error"
  if (($(id -u) == 0)); then
    skip "reports a failed comparison with HEAD as git's error (root can read a mode 000 index)"
    return 0
  fi
  new_fixture
  serve_new_pr 1.1.0
  new_clone clone
  chmod 000 "$FIXTURE/clone/.git/index"
  run_action "$FIXTURE/clone" minor
  chmod 644 "$FIXTURE/clone/.git/index"
  assert_run_fails "reports a failed comparison with HEAD as git's error" \
    "could not compare the checkout with HEAD (git exited 128)"
  assert_equals "the run exits with git's status" 128 "$RUN_STATUS"
  assert_nothing_written "an unreadable index"
}

test_no_tags() {
  section "fails without a release or candidate tag"
  new_fixture
  serve_new_pr 1.1.0
  remote tag -d v1.0.1 >/dev/null
  assert_equals "the remote has no tags" "" "$(remote tag --list)"
  release clone minor
  assert_run_fails "fails without a release or candidate tag" \
    "origin has no release or candidate tag to count from"
  assert_nothing_written "a remote without tags"
}

# ---------------------------------------------------------------------------
# An existing branch or PR
# ---------------------------------------------------------------------------

test_current_pr_reused() {
  section "returns a current PR without pushing"
  new_fixture
  open_first_release || return 0
  release second minor
  assert_run_succeeds "returns a current PR without pushing"
  assert_succeeds "the log has the head=example:release/v1.1.0 lookup" \
    test -n "$(requests GET "$(head_lookup 1.1.0)")"
  assert_equals "one PATCH .../pulls/9 sends the earlier run's body" "$FIRST_BODY" \
    "$(request_bodies PATCH "$PULLS/9")"
  assert_equals "no PR is opened" "" "$(requests POST)"
  assert_equals "nothing is pushed" "" "$(pushes)"
  assert_equals "the branch is unchanged" "$FIRST_SHA" "$(remote_sha refs/heads/release/v1.1.0)"
  assert_equals "the pr-url output is PR 9" "$PR_URL/9" "$(output_value pr-url)"
  assert_equals "the job summary is empty" "" "$(cat "$TEST_DIR/summary")"
}

test_refresh_main_moved() {
  section "refreshes a PR that main moved past"
  new_fixture
  open_first_release || return 0
  add_second_entry
  release second minor
  assert_run_succeeds "refreshes a PR that main moved past"
  assert_rebuilt "$FIRST_SHA"
}

test_failed_body_update() {
  section "a failed body update is repaired by the next run"
  new_fixture
  open_first_release || return 0
  add_second_entry
  serve PATCH "$PULLS/9" 500 '{"message":"Server Error"}'
  release second minor
  assert_run_fails "the run pushes and then fails on the body update" "PATCH pulls/9 failed with HTTP 500"
  assert_equals "the rebuilt branch is pushed" "$(remote_sha main)" \
    "$(parents refs/heads/release/v1.1.0)"
  serve PATCH "$PULLS/9" 200 "$(pull_json 9 release/v1.1.0)"
  reset_logs
  release third minor
  assert_run_succeeds "a failed body update is repaired by the next run"
  assert_equals "the second run pushes nothing" "" "$(pushes)"
  assert_equals "the second run opens no PR" "" "$(requests POST)"
  assert_equals "its PATCH body has both entries" "$BODY_WITH_BOTH" "$(request_bodies PATCH "$PULLS/9")"
  assert_equals "the pr-url output is the same PR's URL" "$PR_URL/9" "$(output_value pr-url)"
}

test_update_branch() {
  section "refreshes a PR updated with Update branch"
  new_fixture
  open_first_release || return 0
  add_second_entry
  local merged
  git -C "$WORK" fetch -q origin release/v1.1.0
  git -C "$WORK" checkout -q -b update FETCH_HEAD
  GIT_AUTHOR_DATE=2000-01-01T00:00:02Z GIT_COMMITTER_DATE=2000-01-01T00:00:02Z \
    git -C "$WORK" -c core.hooksPath=/dev/null -c user.name=Test -c user.email=test@example.com \
    -c commit.gpgsign=false merge -q --no-ff --no-edit main >/dev/null
  git -C "$WORK" push -q origin HEAD:refs/heads/release/v1.1.0
  merged=$(git -C "$WORK" rev-parse HEAD)
  git -C "$WORK" checkout -q main
  assert_equals "the branch tip merges main into the earlier release commit" \
    "$FIRST_SHA $(remote_sha main)" "$(parents refs/heads/release/v1.1.0)"
  release second minor
  assert_run_succeeds "refreshes a PR updated with Update branch"
  assert_rebuilt "$merged"
}

test_rerun_after_failed_pr() {
  section "re-run after a failed PR request replaces the branch and opens the PR"
  new_fixture
  serve GET "$(head_lookup 1.1.0)" 200 '[]'
  serve POST "$PULLS" 500 '{"message":"Server Error"}'
  release first minor
  assert_run_fails "the first run pushes and then fails to open the PR" "POST pulls failed with HTTP 500"
  local existing
  existing=$(remote_sha refs/heads/release/v1.1.0)
  serve_new_pr 1.1.0
  reset_logs
  release second minor
  assert_run_succeeds "re-run after a failed PR request replaces the branch and opens the PR"
  assert_succeeds "it pushes with the lease on the existing SHA" \
    grep -qF -- "--force-with-lease=refs/heads/release/v1.1.0:$existing " "$TEST_DIR/git.log"
  assert_equals "it opens one PR" 1 "$(requests POST | wc -l | tr -d ' ')"
  assert_equals "the pr-url output is the new PR" "$PR_URL/9" "$(output_value pr-url)"
}

test_competing_current_branch() {
  section "a competing current branch is accepted"
  new_fixture
  open_first_release || return 0
  add_second_entry
  # A second clone rebuilds the branch the way the action does, and pushes it
  # just before the action's own push.
  local other="$FIXTURE/other" competing
  git clone -q "file://$FIXTURE/remote.git" "$other"
  if ! (cd -- "$other" && EDGEZERO__VERSION__RELEASE_DATE="$RELEASE_DATE" "$SET_VERSION" 1.1.0) \
    >"$TEST_DIR/other.log" 2>&1; then
    cat "$TEST_DIR/other.log" >&2
    fail "the second clone sets 1.1.0"
  fi
  commit_all "$other" "Release v1.1.0"
  competing=$(git -C "$other" rev-parse HEAD)
  assert_equals "the competing commit's only parent is main's new tip" \
    "$(remote_sha main)" "$(git -C "$other" rev-list --parents -n 1 HEAD | cut -s -d' ' -f2-)"
  serve_later GET "$(head_lookup 1.1.0)" 200 "[$(pull_json 8 release/v1.1.0)]"
  serve_later PATCH "$PULLS/8" 200 "$(pull_json 8 release/v1.1.0)"
  BEFORE_PUSH="git -C '$other' push -q --force origin HEAD:refs/heads/release/v1.1.0 && $(swap_answers)" \
    release second minor
  assert_run_succeeds "a competing current branch is accepted"
  assert_equals "the remote keeps the other commit" "$competing" "$(remote_sha refs/heads/release/v1.1.0)"
  assert_equals "the PATCH body has both entries" "$BODY_WITH_BOTH" "$(request_bodies PATCH "$PULLS/8")"
  assert_equals "the earlier PR is not patched" "" "$(requests PATCH "$PULLS/9")"
  assert_equals "no PR is opened" "" "$(requests POST)"
  assert_equals "the pr-url output is the PR of the second lookup" "$PR_URL/8" "$(output_value pr-url)"
}

test_moved_without_rebuild() {
  section "a branch moved without a rebuild fails and keeps the commit"
  new_fixture
  open_first_release || return 0
  add_second_entry
  local other="$FIXTURE/other" moved
  git clone -q --branch release/v1.1.0 "file://$FIXTURE/remote.git" "$other"
  commit_all "$other" "Edit the release by hand"
  moved=$(git -C "$other" rev-parse HEAD)
  BEFORE_PUSH="git -C '$other' push -q origin HEAD:refs/heads/release/v1.1.0" release second minor
  assert_run_fails "a branch moved without a rebuild fails and keeps the commit" \
    release/v1.1.0 "$moved" "run the workflow again"
  assert_equals "the remote keeps that commit" "$moved" "$(remote_sha refs/heads/release/v1.1.0)"
  assert_equals "nothing is posted or patched" "" "$(requests POST)$(requests PATCH)"
}

test_422_second_lookup() {
  section "a 422 on the PR request returns the PR found on the second lookup"
  new_fixture
  serve GET "$(head_lookup 1.1.0)" 200 '[]'
  serve POST "$PULLS" 422 '{"message":"Validation Failed"}'
  serve_later GET "$(head_lookup 1.1.0)" 200 "[$(pull_json 8 release/v1.1.0)]"
  serve_later PATCH "$PULLS/8" 200 "$(pull_json 8 release/v1.1.0)"
  BEFORE_PUSH="$(swap_answers)" release clone minor
  assert_run_succeeds "a 422 on the PR request returns the PR found on the second lookup"
  assert_equals "the pr-url output is the PR of the second lookup" "$PR_URL/8" "$(output_value pr-url)"
  assert_equals "it asks to open the PR once" 1 "$(requests POST | wc -l | tr -d ' ')"
  assert_equals "it writes that PR's body" $'minor: v1.0.1 to 1.1.0\n\n'"$FIRST_ENTRY" \
    "$(request_bodies PATCH "$PULLS/8")"
}

test_empty_changelog() {
  section "an empty changelog input gives a body of only the first line"
  new_fixture
  serve_new_pr 1.1.0
  CHANGELOG="" release first minor
  assert_run_succeeds "an empty changelog input opens Release v1.1.0"
  assert_equals "the branch's changelog is main's" "$(remote show main:CHANGELOG.md)" \
    "$(remote show refs/heads/release/v1.1.0:CHANGELOG.md)"
  assert_equals "an empty changelog input gives a body of only the first line" \
    'minor: v1.0.1 to 1.1.0' "$(request_bodies POST "$PULLS")"
  serve_open_pr 1.1.0 9
  reset_logs
  CHANGELOG="" release second minor
  assert_run_succeeds "a second run returns the current PR"
  assert_equals "the body written again is only the first line" \
    'minor: v1.0.1 to 1.1.0' "$(request_bodies PATCH "$PULLS/9")"
  assert_equals "the second run pushes nothing" "" "$(pushes)"
}

# ---------------------------------------------------------------------------
# Credentials and outputs
# ---------------------------------------------------------------------------

test_token() {
  section "the token stays out of arguments and .git/config"
  new_fixture
  serve_new_pr 1.1.0
  release clone minor
  assert_run_succeeds "the run succeeds"
  assert_equals "the token stays out of arguments and .git/config: no ARGV-LEAK in the git log" "" \
    "$(grep -x ARGV-LEAK "$TEST_DIR/git.log" || true)"
  assert_equals "the fake curl log has no ARGV-LEAK or NO-AUTH" "" \
    "$(grep -xE 'ARGV-LEAK|NO-AUTH' "$TEST_DIR/gh.log" || true)"
  assert_equals "git config --get-regexp extraheader prints nothing" "" \
    "$(git -C "$FIXTURE/clone" config --get-regexp extraheader || true)"
  assert_fails "the token is not in .git/config" \
    grep -qF -e "$TOKEN" -e "$ENCODED_TOKEN" "$FIXTURE/clone/.git/config"
  local command
  for command in ls-remote fetch push; do
    assert_succeeds "$command carries http.$SERVER_URL/.extraheader as GIT_CONFIG_KEY_0" \
      logged_with_scoped_key "$command"
  done
}

test_nested_outputs() {
  section "the nested call leaves the step outputs alone"
  new_fixture
  serve_new_pr 1.1.0
  release clone minor
  assert_run_succeeds "minor opens Release v1.1.0"
  assert_equals "the nested call leaves the step outputs alone" \
    "version=1.1.0"$'\n'"pr-url=$PR_URL/9" "$(cat "$TEST_DIR/output")"
}

test_action_wiring() {
  section "action environment wiring"
  local file="$ACTION_DIR/action.yml" wiring name
  wiring=$(sed -n 's/^ *\(EDGEZERO__VERSION__[A-Z_]*\): *\(.*\)$/\1 \2/p' "$file")
  # shellcheck disable=SC2016  # GitHub expressions, never expanded
  assert_equals "each input maps to its variable" \
    'EDGEZERO__VERSION__BUMP ${{ inputs.bump }}
EDGEZERO__VERSION__PRERELEASE ${{ inputs.prerelease }}
EDGEZERO__VERSION__BASE_BRANCH ${{ inputs.base-branch }}
EDGEZERO__VERSION__CHANGELOG ${{ inputs.changelog }}
EDGEZERO__VERSION__GIT_USER_NAME ${{ inputs.git-user-name }}
EDGEZERO__VERSION__GIT_USER_EMAIL ${{ inputs.git-user-email }}' \
    "$wiring"
  while read -r name _; do
    assert_succeeds "the script reads $name" grep -qE "[$][{]${name}[^A-Z0-9_]" "$SCRIPT"
  done <<<"$wiring"
  # shellcheck disable=SC2016  # GitHub expressions, never expanded
  assert_equals "the GitHub settings come from the run and the token input" \
    'EDGEZERO__GITHUB__API_URL ${{ github.api_url }}
EDGEZERO__GITHUB__REPOSITORY ${{ github.repository }}
EDGEZERO__GITHUB__TOKEN ${{ inputs.github-token }}' \
    "$(sed -n 's/^ *\(EDGEZERO__GITHUB__[A-Z_]*\): *\(.*\)$/\1 \2/p' "$file")"
}

test_minor
test_patch_and_major
test_prerelease_minor
test_second_candidate
test_release_after_candidate
test_irregular_tags
test_rejects_bump
test_rejects_base
test_other_release_pr_open
test_rejects_base_branch_pattern
test_outside_repository_root
test_changed_tracked_files
test_unreadable_index
test_no_tags
test_current_pr_reused
test_refresh_main_moved
test_failed_body_update
test_update_branch
test_rerun_after_failed_pr
test_competing_current_branch
test_moved_without_rebuild
test_422_second_lookup
test_empty_changelog
test_token
test_nested_outputs
test_action_wiring

finish_tests
