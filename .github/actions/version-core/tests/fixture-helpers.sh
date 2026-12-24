#!/usr/bin/env bash
set -euo pipefail

# Sourced helpers for runners that test against the release version fixture.
# The runner sources deploy-core's harness.sh first and sets WORK_DIR, its
# scratch directory, before calling them. The pull request and git log helpers
# also read the runner's REPOSITORY, PR_URL and SERVER_URL.
#
#   build_fixture_template      builds the fixture once, at $WORK_DIR/template
#   copy_fixture [name]         copies the template to $TEST_DIR/<name> (default
#                               "fixture") and sets TEST_DIR, a new directory
#                               under WORK_DIR for the test's logs, FIXTURE, the
#                               copy, and WORK, its clone with origin pointing at
#                               the copy's remote
#   commit_all <repo> <message> commits every change, even none, with the
#                               fixture's identity and a fixed date
#   replace_line <file> <old> <new>
#                               replaces the first line equal to <old>; a \n in
#                               <new> starts another line; fails on no match
#   tree_status <repo>          the porcelain status, untracked files included
#   shallow_clone <name>        clones the copy's remote into $FIXTURE/<name>
#                               with --depth 1 and no tags
#   assert_shallow <dir> [description]
#                               asserts that <dir> is a shallow clone
#   pull_json <number> <head ref> [head repository]
#                               a pull request in the shape GitHub returns, at
#                               $PR_URL/<number>, from REPOSITORY by default
#   logged_with_scoped_key <command>
#                               succeeds when $TEST_DIR/git.log, the git shim's
#                               log, has a <command> call and each one carries
#                               http.$SERVER_URL/.extraheader as GIT_CONFIG_KEY_0

FIXTURE_HELPERS_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
readonly FIXTURE_HELPERS_DIR
TEST_DIR=""
FIXTURE=""
WORK=""

build_fixture_template() {
  "$FIXTURE_HELPERS_DIR/make-fixture.sh" "$WORK_DIR/template"
}

copy_fixture() {
  TEST_DIR=$(mktemp -d "$WORK_DIR/test.XXXXXX")
  FIXTURE="$TEST_DIR/${1:-fixture}"
  WORK="$FIXTURE/work"
  mkdir -p "$FIXTURE"
  cp -R "$WORK_DIR/template/." "$FIXTURE/"
  git -C "$WORK" remote set-url origin "file://$FIXTURE/remote.git"
}

commit_all() {
  git -C "$1" add -A
  GIT_AUTHOR_DATE=2000-01-01T00:00:01Z GIT_COMMITTER_DATE=2000-01-01T00:00:01Z \
    git -C "$1" -c core.hooksPath=/dev/null -c user.name=Test -c user.email=test@example.com \
    -c commit.gpgsign=false commit -q --allow-empty -m "$2"
}

replace_line() {
  awk -v old="$2" -v new="$3" '
    !done && $0 == old { $0 = new; done = 1 }
    { print }
    END { exit (done ? 0 : 1) }' "$1" >"$1.edited"
  mv -- "$1.edited" "$1"
}

tree_status() {
  git -C "$1" status --porcelain --untracked-files=all
}

shallow_clone() {
  git clone -q --depth 1 --no-tags "file://$FIXTURE/remote.git" "$FIXTURE/$1"
}

assert_shallow() {
  assert_equals "${2:-the clone is shallow}" true "$(git -C "$1" rev-parse --is-shallow-repository)"
}

pull_json() {
  jq -nc --argjson number "$1" --arg ref "$2" --arg repository "${3:-$REPOSITORY}" --arg url "$PR_URL/$1" \
    '{number: $number, html_url: $url, head: {ref: $ref, repo: {full_name: $repository}}}'
}

logged_with_scoped_key() {
  local lines
  lines=$(grep "^$1 " "$TEST_DIR/git.log") || return 1
  ! grep -qvF -- " GIT_CONFIG_KEY_0=http.$SERVER_URL/.extraheader" <<<"$lines"
}
