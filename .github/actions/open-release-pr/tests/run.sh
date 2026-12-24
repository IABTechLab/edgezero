#!/usr/bin/env bash
set -euo pipefail

# Tests for the open-release-pr action. They need git, cargo and jq, and use no
# network or credentials: each test copies the version-core fixture, whose
# remote is a local bare repository, and runs the action in a shallow clone of
# it with the fake GitHub curl and a logging git first on PATH.

TESTS_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ACTION_DIR=$(cd -- "$TESTS_DIR/.." && pwd)
CORE_DIR=$(cd -- "$ACTION_DIR/../version-core" && pwd)
readonly TESTS_DIR ACTION_DIR CORE_DIR
readonly SCRIPT="$ACTION_DIR/scripts/open-release-pr.sh"

# shellcheck source=../../deploy-core/tests/harness.sh
source "$ACTION_DIR/../deploy-core/tests/harness.sh"
# shellcheck source=../../version-core/tests/fixture-helpers.sh
source "$CORE_DIR/tests/fixture-helpers.sh"

readonly SECOND_ENTRY='- Add the second entry.'

setup_runner open-release-pr
link_git_shim "$BIN"
build_dev_template

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

# new_fixture: copy_fixture with empty logs and no open release PR.
new_fixture() {
  copy_fixture
  reset_logs
  serve GET "$PULLS?state=open&base=main&per_page=100&page=1" 200 '[]'
}

head_lookup() {
  pr_lookup "release/v$1"
}

# serve_new_pr <version>: no PR is open from release/v<version>, and opening one gives PR 9.
serve_new_pr() {
  serve_new_pr_from "release/v$1"
}

# serve_open_pr <version> <number>: PR <number> is open from release/v<version>.
serve_open_pr() {
  serve_open_pr_from "release/v$1" "$2"
}

# release <clone> <bump> [NAME=value...]: makes $FIXTURE/<clone> a shallow
# clone of the fixture's remote, checks that it is shallow, and runs the action
# there with run_open_release_pr.
release() {
  local clone="$1"
  shift
  new_clone "$clone"
  run_open_release_pr "$FIXTURE/$clone" "$@"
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
  # shellcheck disable=SC2153  # copy_fixture sets TEST_DIR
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
  assert_succeeds "a notice names the release and its PR" \
    grep -qxF "::notice::Release v1.1.0 is open at $PR_URL/9" "$TEST_DIR/run.log"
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

test_rejects_bump() {
  section "rejects a bump outside patch, minor and major"
  new_fixture
  serve_new_pr 1.1.0
  release clone 1.1.0
  assert_run_fails "rejects a bump outside patch, minor and major" "input 'bump' must match"
  assert_nothing_written "a bump of 1.1.0"
  assert_no_remote_access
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
  run_open_release_pr "$FIXTURE/clone/crates" minor
  assert_run_fails "fails outside the repository root" "run from the repository root of the checkout"
  assert_nothing_written "a run from crates"
}

test_changed_tracked_files() {
  section "fails on changes to tracked files"
  new_fixture
  serve_new_pr 1.1.0
  new_clone clone
  printf '%s\n' '- Add an uncommitted entry.' >>"$FIXTURE/clone/CHANGELOG.md"
  run_open_release_pr "$FIXTURE/clone" minor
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
  run_open_release_pr "$FIXTURE/clone" minor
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
  merge_all "$WORK" main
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
  assert_equals "it opens one PR" 1 "$(requests POST | count_lines)"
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
  assert_equals "it asks to open the PR once" 1 "$(requests POST | count_lines)"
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

# fill_main <bytes>: pushes a commit to main whose [Unreleased] entries come to
# <bytes> bytes.
fill_main() {
  fill_unreleased "$WORK" "$1"
  commit_all "$WORK" "Add many entries"
  git -C "$WORK" push -q origin main
}

test_body_at_cap() {
  section "a body of exactly 60000 bytes is sent unchanged"
  new_fixture
  # The first line and the blank line after it take 24 bytes.
  fill_main $((60000 - 24))
  serve_new_pr 1.1.0
  release clone minor
  assert_run_succeeds "a body of exactly 60000 bytes opens Release v1.1.0"
  assert_equals "the body sent is 60000 bytes" 60000 "$(request_body_bytes POST "$PULLS")"
  assert_equals "a body of exactly 60000 bytes is sent unchanged" \
    $'minor: v1.0.1 to 1.1.0\n\n'"$(remote_section refs/heads/release/v1.1.0 1.1.0)" \
    "$(request_bodies POST "$PULLS")"
}

test_body_over_cap() {
  section "a body over 60000 bytes ends with a link to the changelog on the branch"
  new_fixture
  fill_main 170000
  serve_new_pr 1.1.0
  release first minor
  assert_run_succeeds "a body over 60000 bytes opens Release v1.1.0"
  local size sent kept full
  local pointer="The section continues in the changelog: $SERVER_URL/$REPOSITORY/blob/release/v1.1.0/CHANGELOG.md"
  size=$(request_body_bytes POST "$PULLS")
  assert_succeeds "the body sent is at most 60000 bytes ($size)" test "$size" -le 60000
  assert_succeeds "the body sent is more than 59000 bytes ($size)" test "$size" -gt 59000
  sent=$(request_bodies POST "$PULLS")
  kept=${sent%$'\n\n'"$pointer"}
  assert_equals "it ends with a blank line and the link" "$sent" "$kept"$'\n\n'"$pointer"
  full=$'minor: v1.0.1 to 1.1.0\n\n'"$(remote_section refs/heads/release/v1.1.0 1.1.0)"
  assert_succeeds "the rest is the start of the full body, cut at the end of a line" \
    test "${full:0:$((${#kept} + 1))}" == "$kept"$'\n'
  serve_open_pr 1.1.0 9
  reset_logs
  release second minor
  assert_run_succeeds "a re-run returns the current PR"
  assert_equals "the re-run writes the same body" "$sent" "$(request_bodies PATCH "$PULLS/9")"
}

test_422_errors() {
  section "a 422 with no PR open names GitHub's messages and the branch"
  new_fixture
  serve GET "$(head_lookup 1.1.0)" 200 '[]'
  serve POST "$PULLS" 422 \
    '{"message":"Validation Failed","errors":[{"resource":"PullRequest","code":"custom","field":"body","message":"body is too long (maximum is 65536 characters)"}]}'
  release clone minor
  local branch
  branch=$(remote_sha refs/heads/release/v1.1.0)
  assert_run_fails "a 422 with no PR open names GitHub's messages and the branch" \
    "GitHub answered 422 to opening the PR from release/v1.1.0 (Validation Failed: body is too long (maximum is 65536 characters))" \
    "no PR from release/v1.1.0 is open. release/v1.1.0 is $branch" "run the workflow again"
  assert_equals "the branch is current: its only parent is main's tip" "$(remote_sha main)" \
    "$(parents refs/heads/release/v1.1.0)"
  assert_fails "the failure does not call the current branch off the tip of main" \
    grep -qF 'not one commit on the tip' "$TEST_DIR/run.log"
}

# ---------------------------------------------------------------------------
# From open-release-pr to finish-release
# ---------------------------------------------------------------------------

# finish_merge <clone>: runs finish-release in a new shallow clone <clone> as
# the run of the push the last squash_merge made.
finish_merge() {
  new_clone "$1"
  run_finish_release "$FIXTURE/$1" "$MERGED_FROM"
}

# serve_release <tag>: no GitHub release exists for <tag>, and creating one
# succeeds.
serve_release() {
  serve GET "$RELEASES/tags/$1" 404 '{"message":"Not Found"}'
  serve POST "$RELEASES" 201 '{"id":1}'
}

# The tag, prerelease flag and notes of the last release request.
release_sent() {
  request_json POST "$RELEASES" | jq -r '"\(.tag_name) \(.prerelease) \(.body)"'
}

test_candidate_then_release() {
  section "a candidate and then its release go from open-release-pr to finish-release"
  new_fixture
  serve_new_pr 1.1.0-rc.1
  PRERELEASE=true release candidate minor
  assert_run_succeeds "open-release-pr opens Release v1.1.0-rc.1"
  squash_merge release/v1.1.0-rc.1 "Release v1.1.0-rc.1 (#9)"
  serve_release v1.1.0-rc.1
  serve_new_pr_from release/start-1.1.1-dev
  reset_logs
  finish_merge tag-candidate
  assert_run_succeeds "finish-release tags the merged candidate"
  assert_equals "v1.1.0-rc.1 is the squash commit on main" "$(remote_sha main)" \
    "$(remote_sha refs/tags/v1.1.0-rc.1)"
  assert_equals "its GitHub release is a prerelease with the [Unreleased] entry as notes" \
    "v1.1.0-rc.1 true $FIRST_ENTRY" "$(release_sent)"
  assert_equals "release/start-1.1.1-dev says 1.1.1-dev" 1.1.1-dev \
    "$(remote_version refs/heads/release/start-1.1.1-dev)"
  local bump
  bump=$(remote_sha refs/heads/release/start-1.1.1-dev)
  squash_merge release/start-1.1.1-dev "Start 1.1.1-dev development (#10)"
  reset_logs
  finish_merge bump-merged
  assert_run_succeeds "finish-release passes on the merged bump"
  assert_equals "main says 1.1.1-dev" 1.1.1-dev "$(remote_version main)"
  assert_equals "the bump's run pushes nothing" "" "$(pushes)"
  serve_new_pr 1.1.0
  reset_logs
  release final patch
  assert_run_succeeds "patch after the candidate opens Release v1.1.0"
  assert_equals "its [1.1.0] section has the entry the candidate shipped" "$FIRST_ENTRY" \
    "$(remote_section refs/heads/release/v1.1.0 1.1.0)"
  squash_merge release/v1.1.0 "Release v1.1.0 (#11)"
  serve_release v1.1.0
  serve_new_pr_from release/start-1.1.1-dev
  reset_logs
  finish_merge tag-release
  assert_run_succeeds "finish-release tags the merged release"
  assert_equals "v1.1.0 is the squash commit on main" "$(remote_sha main)" "$(remote_sha refs/tags/v1.1.0)"
  assert_equals "its GitHub release has the [1.1.0] section as notes" "v1.1.0 false $FIRST_ENTRY" \
    "$(release_sent)"
  assert_succeeds "the new bump branch replaces the merged one under the lease" \
    grep -qF -- "--force-with-lease=refs/heads/release/start-1.1.1-dev:$bump " "$TEST_DIR/git.log"
  assert_equals "the new bump branch sits on main's tip" "$(remote_sha main)" \
    "$(parents refs/heads/release/start-1.1.1-dev)"
  assert_equals "the outputs name the release, its tag and the bump PR" \
    $'version=1.1.0\ntag=v1.1.0\ntag-created=true\nnext-version-pr-url='"$PR_URL/9" "$(cat "$TEST_DIR/output")"
}

test_revert_recovers_release() {
  section "a revert recovers a release whose tagging run cannot pass"
  new_fixture
  serve_new_pr 1.1.0
  release first minor
  assert_run_succeeds "open-release-pr opens Release v1.1.0"
  local merged_branch release_commit reverted_from
  merged_branch=$(remote_sha refs/heads/release/v1.1.0)
  squash_merge release/v1.1.0 "Release v1.1.0 (#9)"
  release_commit=$(remote_sha main)
  # The run of that merge never tags it, and a later push can't.
  replace_line "$WORK/Cargo.toml" 'version = "0.1.0"' 'version = "0.2.0"'
  commit_all "$WORK" "Edit the example metadata"
  git -C "$WORK" push -q origin main
  reset_logs
  new_clone later
  run_finish_release "$FIXTURE/later" "$release_commit"
  assert_run_fails "a later push that changed Cargo.toml can't tag 1.1.0" "this push did not set 1.1.0"
  assert_equals "v1.1.0 does not exist" "" "$(remote_sha refs/tags/v1.1.0)"
  reverted_from=$(remote_sha main)
  git -C "$WORK" revert --no-commit "$release_commit" >/dev/null
  commit_all "$WORK" "Revert Release v1.1.0 (#10)"
  git -C "$WORK" push -q origin main
  reset_logs
  new_clone reverted
  run_finish_release "$FIXTURE/reverted" "$reverted_from"
  assert_run_succeeds "the revert's run passes on the development version"
  assert_equals "main says 1.0.2-dev again" 1.0.2-dev "$(remote_version main)"
  assert_equals "the revert's run pushes nothing" "" "$(pushes)"
  serve_new_pr 1.1.0
  reset_logs
  release second minor
  assert_run_succeeds "Prepare release opens Release v1.1.0 again"
  assert_succeeds "the rebuilt branch replaces the merged one under the lease" \
    grep -qF -- "--force-with-lease=refs/heads/release/v1.1.0:$merged_branch " "$TEST_DIR/git.log"
  assert_equals "its [1.1.0] section has the entry again" "$FIRST_ENTRY" \
    "$(remote_section refs/heads/release/v1.1.0 1.1.0)"
  squash_merge release/v1.1.0 "Release v1.1.0 (#11)"
  serve_release v1.1.0
  serve_new_pr_from release/start-1.1.1-dev
  reset_logs
  finish_merge tag-release
  assert_run_succeeds "the new merge's run tags it"
  assert_equals "v1.1.0 is the new squash commit on main" "$(remote_sha main)" "$(remote_sha refs/tags/v1.1.0)"
  assert_equals "the tag's Cargo.toml says 1.1.0" 1.1.0 "$(remote_version refs/tags/v1.1.0)"
  assert_equals "the bump PR opens" "$PR_URL/9" "$(output_value next-version-pr-url)"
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
  assert_token_hygiene "$FIXTURE/clone"
}

test_git_user() {
  section "git-user-name and git-user-email set the release commit's author"
  new_fixture
  serve_new_pr 1.1.0
  release clone minor EDGEZERO__VERSION__GIT_USER_NAME='Release Bot' \
    EDGEZERO__VERSION__GIT_USER_EMAIL='release-bot@example.com'
  assert_run_succeeds "the run succeeds"
  assert_equals "git-user-name and git-user-email set the release commit's author and committer" \
    'Release Bot <release-bot@example.com>|Release Bot <release-bot@example.com>' \
    "$(remote log -1 --format='%an <%ae>|%cn <%ce>' refs/heads/release/v1.1.0)"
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
  local file="$ACTION_DIR/action.yml"
  # shellcheck disable=SC2016  # GitHub expressions, never expanded
  assert_version_wiring "$file" "$SCRIPT" \
    'EDGEZERO__VERSION__BUMP ${{ inputs.bump }}
EDGEZERO__VERSION__PRERELEASE ${{ inputs.prerelease }}
EDGEZERO__VERSION__BASE_BRANCH ${{ inputs.base-branch }}
EDGEZERO__VERSION__CHANGELOG ${{ inputs.changelog }}
EDGEZERO__VERSION__GIT_USER_NAME ${{ inputs.git-user-name }}
EDGEZERO__VERSION__GIT_USER_EMAIL ${{ inputs.git-user-email }}'
  assert_github_wiring "$file"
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
test_body_at_cap
test_body_over_cap
test_422_errors
test_candidate_then_release
test_revert_recovers_release
test_token
test_git_user
test_nested_outputs
test_action_wiring

finish_tests
