#!/usr/bin/env bash
set -euo pipefail

# Tests for the finish-release action. They need git, cargo and jq, and use no
# network or credentials: each test copies the version-core fixture, whose
# remote is a local bare repository, and runs the action in a shallow clone of
# it without tags, with the fake GitHub curl and a logging git first on PATH.

TESTS_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ACTION_DIR=$(cd -- "$TESTS_DIR/.." && pwd)
CORE_DIR=$(cd -- "$ACTION_DIR/../version-core" && pwd)
readonly TESTS_DIR ACTION_DIR CORE_DIR
readonly SCRIPT="$ACTION_DIR/scripts/finish-release.sh"

# shellcheck source=../../deploy-core/tests/harness.sh
source "$ACTION_DIR/../deploy-core/tests/harness.sh"
# shellcheck source=../../version-core/tests/fixture-helpers.sh
source "$CORE_DIR/tests/fixture-helpers.sh"

readonly RELEASES='repos/example/application/releases'
readonly NEXT_BRANCH='release/start-1.1.1-dev'
readonly ZEROS='0000000000000000000000000000000000000000'
readonly EDITED_ENTRY='- Add the example entry, edited after the tag.'

setup_runner finish-release
link_git_shim "$BIN"
build_dev_template
# The release commit follows the 1.0.2-dev commit: main says 1.1.0, and the
# changelog's entry has moved into [1.1.0].
# shellcheck disable=SC2153  # setup_runner sets WORK_DIR
if ! { commit_version "$WORK_DIR/template/work" 1.1.0 "Release v1.1.0" &&
  git -C "$WORK_DIR/template/work" push -q origin main; } >"$WORK_DIR/template.log" 2>&1; then
  cat "$WORK_DIR/template.log" >&2
  fail "the fixture's main moves to 1.1.0"
  exit 1
fi
DEV_SHA=$(git -C "$WORK_DIR/template/work" rev-parse HEAD~1)
RELEASE_SHA=$(git -C "$WORK_DIR/template/work" rev-parse HEAD)
readonly DEV_SHA RELEASE_SHA

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

# new_fixture: copy_fixture with empty logs. The fake GitHub has no release for
# v1.1.0 and creates one, and has no PR from release/start-1.1.1-dev and opens
# one as PR 9.
new_fixture() {
  copy_fixture
  reset_logs
  serve GET "$RELEASES/tags/v1.1.0" 404 '{"message":"Not Found"}'
  serve POST "$RELEASES" 201 '{"id":1}'
  serve_new_pr_from "$NEXT_BRANCH"
}

# finish <clone>: makes $FIXTURE/<clone> a shallow clone of the fixture's
# remote, checks that it is shallow, and runs the action there.
finish() {
  new_clone "$1"
  run_action "$FIXTURE/$1"
}

# run_action <dir>: runs the action from <dir> as the run of a push to main.
# The event's before commit is BEFORE, by default the 1.0.2-dev commit.
# GITHUB_SHA is SHA, by default <dir>'s HEAD. EVENT_NAME, REF, CREATE_RELEASE,
# BASE_BRANCH, CHANGELOG and BEFORE_PUSH pass through.
run_action() {
  # shellcheck disable=SC2153  # copy_fixture sets TEST_DIR
  jq -n --arg before "${BEFORE-$DEV_SHA}" '{before: $before}' >"$TEST_DIR/event.json"
  run_action_script "$1" \
    GITHUB_EVENT_NAME="${EVENT_NAME-push}" \
    GITHUB_REF="${REF-refs/heads/main}" \
    GITHUB_SHA="${SHA-$(git -C "$1" rev-parse HEAD)}" \
    GITHUB_EVENT_PATH="$TEST_DIR/event.json" \
    EDGEZERO__VERSION__CREATE_RELEASE="${CREATE_RELEASE-true}" \
    EDGEZERO__VERSION__BASE_BRANCH="${BASE_BRANCH-main}" \
    EDGEZERO__VERSION__CHANGELOG="${CHANGELOG-CHANGELOG.md}"
}

# reset_main <commit>: WORK's main and the remote's main move to <commit>.
reset_main() {
  git -C "$WORK" reset -q --hard "$1"
  git -C "$WORK" push -q --force origin main
}

# push_tag <tag> <commit>: the remote gets the lightweight tag <tag> at <commit>.
push_tag() {
  git -C "$WORK" push -q origin "$2:refs/tags/$1"
}

# Pushes a commit to main that changes Cargo.toml but keeps the version.
edit_manifest() {
  replace_line "$WORK/Cargo.toml" 'version = "0.1.0"' 'version = "0.2.0"'
  commit_all "$WORK" "Edit the example metadata"
  git -C "$WORK" push -q origin main
}

# Pushes a commit to main that rewords the entry in [1.1.0].
edit_entry() {
  replace_line "$WORK/CHANGELOG.md" "$FIRST_ENTRY" "$EDITED_ENTRY"
  commit_all "$WORK" "Reword the entry"
  git -C "$WORK" push -q origin main
}

# assert_untagged <description> <tag>: assert_nothing_written, and the remote
# has no tag <tag>.
assert_untagged() {
  assert_nothing_written "$1"
  assert_equals "$1: the remote has no $2" "" "$(remote_sha "refs/tags/$2")"
}

release_request() {
  printf 'POST %s/%s %s' "$API_URL" "$RELEASES" "$(jq -nc --arg tag "$1" --arg body "$2" --argjson prerelease "$3" \
    '{tag_name: $tag, name: $tag, body: $body, prerelease: $prerelease}')"
}

# ---------------------------------------------------------------------------
# Versions and the trigger
# ---------------------------------------------------------------------------

test_dev_version() {
  section "does nothing on a -dev version when the base is -dev"
  new_fixture
  reset_main "$DEV_SHA"
  finish clone
  assert_run_succeeds "does nothing on a -dev version when the base is -dev"
  assert_equals "the curl log is empty" "" "$(cat "$TEST_DIR/gh.log")"
  assert_equals "no tag is pushed" "" "$(pushes)"
  assert_equals "the outputs name the version and no tag" \
    $'version=1.0.2-dev\ntag=\ntag-created=false\nnext-version-pr-url=' "$(cat "$TEST_DIR/output")"
}

# dev_run_with_base <version>: a run whose tree says 1.0.2-dev while the
# remote's main has moved on to <version>, which has no tag.
dev_run_with_base() {
  new_fixture
  reset_main "$DEV_SHA"
  new_clone clone
  if [[ "$1" == 1.1.0 ]]; then
    reset_main "$RELEASE_SHA"
  else
    set_main_version "$1"
  fi
  run_action "$FIXTURE/clone"
}

test_dev_untagged_release() {
  section "fails on a -dev version when the base says an untagged release"
  dev_run_with_base 1.1.0
  assert_run_fails "fails on a -dev version when the base says an untagged release" "main says 1.1.0,"
  assert_untagged "an untagged 1.1.0 on main" v1.1.0
}

test_dev_untagged_candidate() {
  section "fails on a -dev version when the base says an untagged candidate"
  dev_run_with_base 1.1.0-rc.1
  assert_run_fails "fails on a -dev version when the base says an untagged candidate" "main says 1.1.0-rc.1,"
  assert_untagged "an untagged 1.1.0-rc.1 on main" v1.1.0-rc.1
}

test_older_retry() {
  section "an older stable run's retry fails while a newer release is untagged"
  new_fixture
  push_tag v1.1.0 "$RELEASE_SHA"
  serve GET "$RELEASES/tags/v1.1.0" 200 '{"id":1}'
  new_clone clone
  set_main_version 1.2.0
  run_action "$FIXTURE/clone"
  assert_run_fails "an older stable run's retry fails while a newer release is untagged" "main says 1.2.0,"
  assert_untagged "a retry of the 1.1.0 run" v1.2.0
}

test_base_tagged() {
  section "passes once the newer release on main has its tag on the remote"
  new_fixture
  push_tag v1.1.0 "$RELEASE_SHA"
  serve GET "$RELEASES/tags/v1.1.0" 200 '{"id":1}'
  new_clone clone
  set_main_version 1.2.0
  push_tag v1.2.0 "$(git -C "$WORK" rev-parse HEAD)"
  assert_equals "the clone has no tags" "" "$(git -C "$FIXTURE/clone" tag --list)"
  run_action "$FIXTURE/clone"
  assert_run_succeeds "passes once the newer release on main has its tag on the remote"
  assert_succeeds "it goes on to check the tag v1.1.0" \
    grep -q '^ls-remote origin refs/tags/v1.1.0 ' "$TEST_DIR/git.log"
  assert_equals "it goes on to look up the release" 1 "$(requests GET "$RELEASES/tags/v1.1.0" | count_lines)"
  assert_equals "nothing is pushed or posted" "" "$(pushes)$(requests POST)"
  assert_equals "the outputs name the existing tag and no bump PR, since main moved on" \
    $'version=1.1.0\ntag=v1.1.0\ntag-created=false\nnext-version-pr-url=' "$(cat "$TEST_DIR/output")"
}

test_not_push() {
  section "fails when the event is not push"
  new_fixture
  EVENT_NAME=workflow_dispatch finish clone
  assert_run_fails "fails when the event is not push" "runs on push events, not workflow_dispatch"
  assert_no_remote_access "a workflow_dispatch event"
  assert_equals "the remote has no v1.1.0" "" "$(remote_sha refs/tags/v1.1.0)"
}

test_not_base_ref() {
  section "fails when GITHUB_REF is not refs/heads/main"
  new_fixture
  REF=refs/heads/feature finish clone
  assert_run_fails "fails when GITHUB_REF is not refs/heads/main" "GITHUB_REF is refs/heads/feature, not refs/heads/main"
  assert_no_remote_access "a push to feature"
  assert_equals "the remote has no v1.1.0" "" "$(remote_sha refs/tags/v1.1.0)"
}

test_sha_not_head() {
  section "fails when GITHUB_SHA is not HEAD"
  new_fixture
  SHA="$DEV_SHA" finish clone
  assert_run_fails "fails when GITHUB_SHA is not HEAD" "is not GITHUB_SHA $DEV_SHA"
  assert_no_remote_access "another GITHUB_SHA"
  assert_equals "the remote has no v1.1.0" "" "$(remote_sha refs/tags/v1.1.0)"
}

test_rejects_base_branch_pattern() {
  section "rejects a base-branch outside the branch-name pattern"
  new_fixture
  BASE_BRANCH='main&per_page=1' finish clone
  assert_run_fails "rejects a base-branch outside the branch-name pattern" "input 'base-branch' must match"
  assert_no_remote_access "a base-branch of main&per_page=1"
}

test_rejects_create_release() {
  section "rejects a create-release other than true or false"
  new_fixture
  CREATE_RELEASE=yes finish clone
  assert_run_fails "rejects a create-release other than true or false" "input 'create-release' must match"
  assert_no_remote_access "a create-release of yes"
}

# ---------------------------------------------------------------------------
# Tagging
# ---------------------------------------------------------------------------

test_candidate_of_released() {
  section "fails on a candidate of a released version"
  new_fixture
  reset_main "$DEV_SHA"
  set_main_version 1.0.1-rc.1
  finish clone
  assert_run_fails "fails on a candidate of a released version" \
    "1.0.1 is not above the newest release tag v1.0.1"
  assert_untagged "a candidate of 1.0.1" v1.0.1-rc.1
}

test_push_did_not_set() {
  section "fails without tagging when GITHUB_SHA did not set the version"
  new_fixture
  new_clone release
  edit_manifest
  local later
  later=$(git -C "$WORK" rev-parse HEAD)
  new_clone later
  BEFORE="$RELEASE_SHA" run_action "$FIXTURE/later"
  assert_run_fails "fails without tagging when GITHUB_SHA did not set the version" \
    "this push did not set 1.1.0" "Re-run the run of the push that set 1.1.0"
  assert_untagged "the later push" v1.1.0
  reset_logs
  run_action "$FIXTURE/release"
  assert_run_succeeds "re-running the run of the push that set 1.1.0 succeeds"
  assert_equals "it tags the release commit, not main's tip $later" "$RELEASE_SHA" "$(remote_sha refs/tags/v1.1.0)"
  assert_equals "the bump branch sits on main's tip" "$later" "$(parents "refs/heads/$NEXT_BRANCH")"
}

test_rebase_merged() {
  section "tags the tip of a rebase-merged release with two commits"
  new_fixture
  edit_entry
  local edit
  edit=$(git -C "$WORK" rev-parse HEAD)
  finish clone
  assert_run_succeeds "tags the tip of a rebase-merged release with two commits"
  assert_equals "the tag points at the changelog edit" "$edit" "$(remote_sha refs/tags/v1.1.0)"
}

test_merge_commit() {
  section "tags the merge commit of a release merged with a merge commit"
  new_fixture
  reset_main "$DEV_SHA"
  printf '%s\n' 'A change merged while the release waited.' >"$WORK/notes.txt"
  commit_all "$WORK" "Add notes"
  local before merge
  before=$(git -C "$WORK" rev-parse HEAD)
  merge_all "$WORK" "$RELEASE_SHA"
  git -C "$WORK" push -q --force origin main
  merge=$(git -C "$WORK" rev-parse HEAD)
  assert_equals "main's tip merges the release commit into the other change" \
    "$before $RELEASE_SHA" "$(parents main)"
  BEFORE="$before" finish clone
  assert_run_succeeds "tags the merge commit of a release merged with a merge commit"
  assert_equals "the tag points at the merge commit" "$merge" "$(remote_sha refs/tags/v1.1.0)"
}

test_zero_before() {
  section "fails when before is all zeros"
  new_fixture
  BEFORE="$ZEROS" finish clone
  assert_run_fails "fails when before is all zeros" "the push's before commit is all zeros"
  assert_untagged "a before of all zeros" v1.1.0
}

test_no_before() {
  section "fails when the push event has no before commit"
  new_fixture
  BEFORE="" finish clone
  assert_run_fails "fails when the push event has no before commit" "the push event has no before commit SHA"
  assert_untagged "an event without before" v1.1.0
}

test_lightweight_tag() {
  section "creates a lightweight tag at GITHUB_SHA"
  new_fixture
  finish clone
  assert_run_succeeds "the run succeeds"
  assert_equals "creates a lightweight tag at GITHUB_SHA: git cat-file -t v1.1.0 prints commit" commit \
    "$(remote cat-file -t v1.1.0)"
  assert_equals "the tag resolves to GITHUB_SHA" "$RELEASE_SHA" "$(remote_sha refs/tags/v1.1.0)"
  assert_equals "the tag output is v1.1.0" v1.1.0 "$(output_value tag)"
  assert_equals "the tag-created output is true" true "$(output_value tag-created)"
}

test_later_commit() {
  section "a later commit's run after tagging does nothing new"
  new_fixture
  finish first
  assert_run_succeeds "the run of the release commit succeeds"
  serve GET "$RELEASES/tags/v1.1.0" 200 '{"id":1}'
  serve_open_pr_from "$NEXT_BRANCH" 9
  edit_manifest
  reset_logs
  BEFORE="$RELEASE_SHA" finish later
  assert_run_succeeds "a later commit's run after tagging does nothing new"
  assert_equals "nothing is pushed" "" "$(pushes)"
  assert_equals "nothing is posted" "" "$(requests POST)"
  assert_equals "the tag still points at the release commit" "$RELEASE_SHA" "$(remote_sha refs/tags/v1.1.0)"
  assert_equals "the tag-created output is false" false "$(output_value tag-created)"
}

test_tag_disagrees() {
  section "fails when an existing tag's manifest disagrees"
  new_fixture
  push_tag v1.1.0 "$DEV_SHA"
  finish clone
  assert_run_fails "fails when an existing tag's manifest disagrees" \
    "the tag v1.1.0 exists, but its Cargo.toml says 1.0.2-dev, not 1.1.0"
  assert_equals "nothing is pushed" "" "$(pushes)"
  assert_equals "nothing is posted" "" "$(requests POST)"
  assert_equals "the tag is unchanged" "$DEV_SHA" "$(remote_sha refs/tags/v1.1.0)"
}

test_rerun() {
  section "re-run after success changes nothing"
  new_fixture
  finish first
  assert_run_succeeds "the first run succeeds"
  serve GET "$RELEASES/tags/v1.1.0" 200 '{"id":1}'
  serve_open_pr_from "$NEXT_BRANCH" 9
  local branch
  branch=$(remote_sha "refs/heads/$NEXT_BRANCH")
  reset_logs
  finish second
  assert_run_succeeds "re-run after success changes nothing"
  assert_equals "there is no new POST" "" "$(requests POST)"
  assert_equals "nothing is pushed" "" "$(pushes)"
  assert_equals "the tag is unchanged" "$RELEASE_SHA" "$(remote_sha refs/tags/v1.1.0)"
  assert_equals "the bump branch is unchanged" "$branch" "$(remote_sha "refs/heads/$NEXT_BRANCH")"
  assert_equals "the outputs are the first run's, without creating the tag" \
    $'version=1.1.0\ntag=v1.1.0\ntag-created=false\nnext-version-pr-url='"$PR_URL/9" "$(cat "$TEST_DIR/output")"
}

# ---------------------------------------------------------------------------
# The GitHub release
# ---------------------------------------------------------------------------

test_release_from_section() {
  section "creates the release from the changelog section"
  new_fixture
  finish clone
  assert_run_succeeds "the run succeeds"
  assert_equals "creates the release from the changelog section" \
    "$(release_request v1.1.0 "$FIRST_ENTRY" false)" "$(requests POST "$RELEASES")"
}

test_notes_from_tag() {
  section "release notes come from the tagged commit"
  new_fixture
  push_tag v1.1.0 "$RELEASE_SHA"
  edit_entry
  BEFORE="$RELEASE_SHA" finish clone
  assert_run_succeeds "the run succeeds"
  assert_equals "release notes come from the tagged commit" \
    "$(release_request v1.1.0 "$FIRST_ENTRY" false)" "$(requests POST "$RELEASES")"
}

test_candidate_release() {
  section "a candidate gets a prerelease with the Unreleased notes"
  new_fixture
  reset_main "$DEV_SHA"
  set_main_version 1.1.0-rc.1
  serve GET "$RELEASES/tags/v1.1.0-rc.1" 404 '{"message":"Not Found"}'
  finish clone
  assert_run_succeeds "the run succeeds"
  assert_equals "the tag v1.1.0-rc.1 is the candidate commit" "$(remote_sha main)" \
    "$(remote_sha refs/tags/v1.1.0-rc.1)"
  assert_equals "a candidate gets a prerelease with the Unreleased notes" \
    "$(release_request v1.1.0-rc.1 "$FIRST_ENTRY" true)" "$(requests POST "$RELEASES")"
  assert_equals "the bump PR is Start 1.1.1-dev development" "Start 1.1.1-dev development" \
    "$(request_json POST "$PULLS" | jq -r '.title')"
}

test_release_422() {
  section "a 422 on the release request succeeds when the release now exists"
  new_fixture
  serve_once GET "$RELEASES/tags/v1.1.0" 404 '{"message":"Not Found"}'
  serve GET "$RELEASES/tags/v1.1.0" 200 '{"id":2}'
  serve POST "$RELEASES" 422 '{"message":"Validation Failed"}'
  finish clone
  assert_run_succeeds "a 422 on the release request succeeds when the release now exists"
  assert_equals "it asks to create the release once" 1 "$(requests POST "$RELEASES" | count_lines)"
  assert_equals "it looks the release up again" 2 "$(requests GET "$RELEASES/tags/v1.1.0" | count_lines)"
}

test_release_422_absent() {
  section "a 422 on the release request fails when no release exists"
  new_fixture
  serve POST "$RELEASES" 422 '{"message":"Validation Failed"}'
  finish clone
  assert_run_fails "a 422 on the release request fails when no release exists" "POST releases returned 422"
  assert_equals "no bump PR is opened" "" "$(requests POST "$PULLS")"
}

test_empty_changelog() {
  section "an empty changelog input creates the release without notes"
  new_fixture
  CHANGELOG="" finish clone
  assert_run_succeeds "the run succeeds"
  assert_equals "an empty changelog input creates the release without notes" \
    "$(release_request v1.1.0 "" false)" "$(requests POST "$RELEASES")"
  assert_equals "it fetches nothing at the tag" "" "$(grep '^fetch .*refs/tags/v1.1.0 ' "$TEST_DIR/git.log" || true)"
}

test_create_release_false() {
  section "create-release false makes no release request"
  new_fixture
  CREATE_RELEASE=false finish clone
  assert_run_succeeds "the run succeeds"
  assert_equals "create-release false makes no release request" "" "$(requests GET "$RELEASES")$(requests POST "$RELEASES")"
  assert_equals "it still tags the release commit" "$RELEASE_SHA" "$(remote_sha refs/tags/v1.1.0)"
}

test_release_exists() {
  section "skips the release when one exists"
  new_fixture
  serve GET "$RELEASES/tags/v1.1.0" 200 '{"id":1}'
  finish clone
  assert_run_succeeds "the run succeeds"
  assert_equals "skips the release when one exists" "" "$(requests POST "$RELEASES")"
}

test_release_422_errors() {
  section "a 422 on the release request names GitHub's messages"
  new_fixture
  serve POST "$RELEASES" 422 \
    '{"message":"Validation Failed","errors":[{"resource":"Release","code":"custom","field":"body","message":"body is too long (maximum is 125000 characters)"}]}'
  finish clone
  assert_run_fails "a 422 on the release request names GitHub's messages" \
    "GitHub API POST releases returned 422 (Validation Failed: body is too long (maximum is 125000 characters)), and no release exists for v1.1.0"
}

# release_with_entries <bytes>: main moves back to the 1.0.2-dev commit, gains
# [Unreleased] entries that come to <bytes> bytes, then a release commit that
# cuts them into [1.1.0]. ENTRIES_SHA is the commit with the entries.
ENTRIES_SHA=""
release_with_entries() {
  reset_main "$DEV_SHA"
  fill_unreleased "$WORK" "$1"
  commit_all "$WORK" "Add many entries"
  git -C "$WORK" push -q origin main
  ENTRIES_SHA=$(git -C "$WORK" rev-parse HEAD)
  set_main_version 1.1.0
}

test_notes_at_cap() {
  section "release notes of exactly 60000 bytes are the whole section"
  new_fixture
  release_with_entries 60000
  BEFORE="$ENTRIES_SHA" finish clone
  assert_run_succeeds "the run succeeds"
  assert_equals "the notes sent are 60000 bytes" 60000 "$(request_body_bytes POST "$RELEASES")"
  assert_equals "release notes of exactly 60000 bytes are the whole section" \
    "$(remote_section refs/tags/v1.1.0 1.1.0)" "$(request_bodies POST "$RELEASES")"
}

test_notes_over_cap() {
  section "release notes over 60000 bytes end with a link to the changelog at the tag"
  new_fixture
  release_with_entries 170000
  BEFORE="$ENTRIES_SHA" finish clone
  assert_run_succeeds "the run succeeds"
  local size sent kept full
  local pointer="The section continues in the changelog: $SERVER_URL/$REPOSITORY/blob/v1.1.0/CHANGELOG.md"
  size=$(request_body_bytes POST "$RELEASES")
  assert_succeeds "the notes sent are at most 60000 bytes ($size)" test "$size" -le 60000
  assert_succeeds "the notes sent are more than 59000 bytes ($size)" test "$size" -gt 59000
  sent=$(request_bodies POST "$RELEASES")
  kept=${sent%$'\n\n'"$pointer"}
  assert_equals "they end with a blank line and the link" "$sent" "$kept"$'\n\n'"$pointer"
  full=$(remote_section refs/tags/v1.1.0 1.1.0)
  assert_succeeds "the rest is the start of the section, cut at the end of a line" \
    test "${full:0:$((${#kept} + 1))}" == "$kept"$'\n'
  assert_equals "the bump PR still opens" "Start 1.1.1-dev development" \
    "$(request_json POST "$PULLS" | jq -r '.title')"
}

# ---------------------------------------------------------------------------
# The next development version
# ---------------------------------------------------------------------------

test_bump_pr() {
  section "opens Start 1.1.1-dev development from release/start-1.1.1-dev"
  new_fixture
  finish clone
  assert_run_succeeds "the run succeeds"
  local branch="refs/heads/$NEXT_BRANCH"
  assert_equals "opens Start 1.1.1-dev development from release/start-1.1.1-dev" \
    'POST '"$API_URL/$PULLS"' {"title":"Start 1.1.1-dev development","head":"release/start-1.1.1-dev","base":"main","body":"Moves main to 1.1.1-dev after v1.1.0."}' \
    "$(requests POST "$PULLS")"
  assert_equals "the branch has one commit titled Start 1.1.1-dev development" "Start 1.1.1-dev development" \
    "$(remote log -1 --format=%s "$branch")"
  assert_equals "its only parent is main's tip" "$(remote_sha main)" "$(parents "$branch")"
  assert_equals "its author is github-actions[bot]" \
    'github-actions[bot] <41898282+github-actions[bot]@users.noreply.github.com>' \
    "$(remote log -1 --format='%an <%ae>' "$branch")"
  assert_equals "the branch's Cargo.toml says 1.1.1-dev" 1.1.1-dev "$(remote_version "$branch")"
  assert_equals "its changelog is unchanged" "$(remote show main:CHANGELOG.md)" "$(remote show "$branch:CHANGELOG.md")"
  assert_equals "the next-version-pr-url output is the new PR" "$PR_URL/9" "$(output_value next-version-pr-url)"
  assert_succeeds "a notice names the version, the tag and the bump PR" \
    grep -qxF "::notice::1.1.0 is tagged v1.1.0, and $PR_URL/9 moves main to the next development version" \
    "$TEST_DIR/run.log"
}

test_after_candidate() {
  section "the release after a candidate replaces the merged bump branch"
  new_fixture
  reset_main "$DEV_SHA"
  set_main_version 1.1.0-rc.1
  push_tag v1.1.0-rc.1 HEAD
  set_main_version 1.1.1-dev
  git -C "$WORK" push -q origin "HEAD:refs/heads/$NEXT_BRANCH"
  local merged bump
  merged=$(git -C "$WORK" rev-parse HEAD)
  set_main_version 1.1.0
  BEFORE="$merged" finish clone
  assert_run_succeeds "the release after a candidate replaces the merged bump branch"
  assert_succeeds "it pushes with the lease on that branch's SHA" \
    grep -qF -- "--force-with-lease=refs/heads/$NEXT_BRANCH:$merged " "$TEST_DIR/git.log"
  assert_equals "it opens one PR" 1 "$(requests POST "$PULLS" | count_lines)"
  bump=$(remote_sha "refs/heads/$NEXT_BRANCH")
  assert_equals "the new branch's only parent is main's tip" "$(remote_sha main)" "$(parents "$bump")"
  assert_equals "the tag v1.1.0 is main's tip" "$(remote_sha main)" "$(remote_sha refs/tags/v1.1.0)"
}

test_main_moved() {
  section "skips the bump PR when main already moved"
  new_fixture
  new_clone clone
  set_main_version 1.1.1-dev
  run_action "$FIXTURE/clone"
  assert_run_succeeds "skips the bump PR when main already moved"
  assert_equals "no PR is opened" "" "$(requests POST "$PULLS")"
  assert_equals "no bump branch is pushed" "" "$(remote_sha "refs/heads/$NEXT_BRANCH")"
  assert_equals "the release commit is still tagged" "$RELEASE_SHA" "$(remote_sha refs/tags/v1.1.0)"
  assert_equals "the next-version-pr-url output is empty" "" "$(output_value next-version-pr-url)"
  assert_succeeds "a notice names the version and the tag alone" \
    grep -qxF "::notice::1.1.0 is tagged v1.1.0" "$TEST_DIR/run.log"
}

test_bump_pr_open() {
  section "skips the bump PR when one is open"
  new_fixture
  serve_open_pr_from "$NEXT_BRANCH" 7
  finish clone
  assert_run_succeeds "skips the bump PR when one is open"
  assert_equals "no PR is opened" "" "$(requests POST "$PULLS")"
  assert_equals "only the tag is pushed" 1 "$(pushes | count_lines)"
  assert_equals "no bump branch is pushed" "" "$(remote_sha "refs/heads/$NEXT_BRANCH")"
  assert_equals "the next-version-pr-url output is the open PR" "$PR_URL/7" "$(output_value next-version-pr-url)"
}

test_rerun_after_failed_pr() {
  section "re-run after a failed bump PR request replaces the branch and opens the PR"
  new_fixture
  serve POST "$PULLS" 500 '{"message":"Server Error"}'
  finish first
  assert_run_fails "the first run pushes and then fails to open the PR" "POST pulls failed with HTTP 500"
  local existing
  existing=$(remote_sha "refs/heads/$NEXT_BRANCH")
  assert_succeeds "the first run left the bump branch" test -n "$existing"
  serve GET "$RELEASES/tags/v1.1.0" 200 '{"id":1}'
  serve_new_pr_from "$NEXT_BRANCH"
  reset_logs
  finish second
  assert_run_succeeds "re-run after a failed bump PR request replaces the branch and opens the PR"
  assert_succeeds "it pushes with the lease on the existing SHA" \
    grep -qF -- "--force-with-lease=refs/heads/$NEXT_BRANCH:$existing " "$TEST_DIR/git.log"
  assert_equals "it opens one PR" 1 "$(requests POST "$PULLS" | count_lines)"
  assert_equals "it creates no second release" "" "$(requests POST "$RELEASES")"
  assert_equals "the next-version-pr-url output is the new PR" "$PR_URL/9" "$(output_value next-version-pr-url)"
}

# tagged_fixture: new_fixture where an earlier run tagged v1.1.0 and created
# its release, so the run's only push is the bump branch's.
tagged_fixture() {
  new_fixture
  push_tag v1.1.0 "$RELEASE_SHA"
  serve GET "$RELEASES/tags/v1.1.0" 200 '{"id":1}'
}

test_bump_422() {
  section "a 422 on the bump PR request accepts the PR found on the second lookup"
  tagged_fixture
  serve POST "$PULLS" 422 '{"message":"Validation Failed"}'
  serve_later GET "$(pr_lookup "$NEXT_BRANCH")" 200 "[$(pull_json 8 "$NEXT_BRANCH")]"
  BEFORE_PUSH="$(swap_answers)" finish clone
  assert_run_succeeds "a 422 on the bump PR request accepts the PR found on the second lookup"
  assert_equals "it asks to open the PR once" 1 "$(requests POST "$PULLS" | count_lines)"
  assert_equals "the next-version-pr-url output is the PR of the second lookup" "$PR_URL/8" \
    "$(output_value next-version-pr-url)"
}

test_bump_push_rejected_open() {
  section "a rejected bump push accepts the PR found on the second lookup"
  tagged_fixture
  local other="$FIXTURE/other"
  git clone -q "file://$FIXTURE/remote.git" "$other"
  commit_all "$other" "Start the branch in another run"
  serve_later GET "$(pr_lookup "$NEXT_BRANCH")" 200 "[$(pull_json 8 "$NEXT_BRANCH")]"
  BEFORE_PUSH="git -C '$other' push -q origin HEAD:refs/heads/$NEXT_BRANCH && $(swap_answers)" finish clone
  assert_run_succeeds "a rejected bump push accepts the PR found on the second lookup"
  assert_equals "no PR is opened" "" "$(requests POST "$PULLS")"
  assert_equals "the next-version-pr-url output is the PR of the second lookup" "$PR_URL/8" \
    "$(output_value next-version-pr-url)"
}

test_bump_push_rejected() {
  section "a rejected bump push fails when no PR is open"
  tagged_fixture
  local other="$FIXTURE/other" moved
  git clone -q "file://$FIXTURE/remote.git" "$other"
  commit_all "$other" "Start the branch by hand"
  moved=$(git -C "$other" rev-parse HEAD)
  BEFORE_PUSH="git -C '$other' push -q origin HEAD:refs/heads/$NEXT_BRANCH" finish clone
  assert_run_fails "a rejected bump push fails when no PR is open" \
    "the push to $NEXT_BRANCH was rejected" "no PR from $NEXT_BRANCH is open"
  assert_equals "the remote keeps that commit" "$moved" "$(remote_sha "refs/heads/$NEXT_BRANCH")"
  assert_equals "no PR is opened" "" "$(requests POST "$PULLS")"
}

# ---------------------------------------------------------------------------
# Credentials and outputs
# ---------------------------------------------------------------------------

test_token() {
  section "the token stays out of arguments and .git/config"
  new_fixture
  finish clone
  assert_run_succeeds "the run succeeds"
  assert_token_hygiene "$FIXTURE/clone"
}

test_nested_outputs() {
  section "the nested bump leaves the step outputs alone"
  new_fixture
  finish clone
  assert_run_succeeds "the run opens Start 1.1.1-dev development"
  assert_equals "the nested bump leaves the step outputs alone" \
    $'version=1.1.0\ntag=v1.1.0\ntag-created=true\nnext-version-pr-url='"$PR_URL/9" "$(cat "$TEST_DIR/output")"
}

test_action_wiring() {
  section "action environment wiring"
  local file="$ACTION_DIR/action.yml"
  # shellcheck disable=SC2016  # GitHub expressions, never expanded
  assert_version_wiring "$file" "$SCRIPT" \
    'EDGEZERO__VERSION__CREATE_RELEASE ${{ inputs.create-release }}
EDGEZERO__VERSION__BASE_BRANCH ${{ inputs.base-branch }}
EDGEZERO__VERSION__CHANGELOG ${{ inputs.changelog }}
EDGEZERO__VERSION__GIT_USER_NAME ${{ inputs.git-user-name }}
EDGEZERO__VERSION__GIT_USER_EMAIL ${{ inputs.git-user-email }}'
  assert_github_wiring "$file"
}

test_dev_version
test_dev_untagged_release
test_dev_untagged_candidate
test_older_retry
test_base_tagged
test_not_push
test_not_base_ref
test_sha_not_head
test_rejects_base_branch_pattern
test_rejects_create_release
test_candidate_of_released
test_push_did_not_set
test_rebase_merged
test_merge_commit
test_zero_before
test_no_before
test_lightweight_tag
test_later_commit
test_tag_disagrees
test_rerun
test_release_from_section
test_notes_from_tag
test_candidate_release
test_release_422
test_release_422_absent
test_empty_changelog
test_create_release_false
test_release_exists
test_release_422_errors
test_notes_at_cap
test_notes_over_cap
test_bump_pr
test_after_candidate
test_main_moved
test_bump_pr_open
test_rerun_after_failed_pr
test_bump_422
test_bump_push_rejected_open
test_bump_push_rejected
test_token
test_nested_outputs
test_action_wiring

finish_tests
