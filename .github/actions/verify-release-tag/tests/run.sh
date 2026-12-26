#!/usr/bin/env bash
set -euo pipefail

# Tests for the verify-release-tag action. They need git, cargo and jq, and use
# no network or credentials: each test copies the version-core fixture, whose
# remote is a local bare repository with main at 1.0.2-dev and the tag v1.0.1,
# and runs the action in a shallow clone of it without tags, with the fake
# GitHub curl and a logging git first on PATH.

TESTS_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ACTION_DIR=$(cd -- "$TESTS_DIR/.." && pwd)
CORE_DIR=$(cd -- "$ACTION_DIR/../version-core" && pwd)
readonly TESTS_DIR ACTION_DIR CORE_DIR
readonly SCRIPT="$ACTION_DIR/scripts/verify-release-tag.sh"

# shellcheck source=../../deploy-core/tests/harness.sh
source "$ACTION_DIR/../deploy-core/tests/harness.sh"
# shellcheck source=../../version-core/tests/fixture-helpers.sh
source "$CORE_DIR/tests/fixture-helpers.sh"

setup_runner verify-release-tag
link_git_shim "$BIN"
build_dev_template

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

# verify <tag> [NAME=value...]: empties the logs and runs the action for <tag>
# in $FIXTURE/clone, which new_clone made.
verify() {
  local tag="$1"
  shift
  reset_logs
  run_action_script "$FIXTURE/clone" EDGEZERO__VERSION__TAG="$tag" \
    EDGEZERO__VERSION__BASE_BRANCH=main "$@"
}

# ---------------------------------------------------------------------------
# Tests
# ---------------------------------------------------------------------------

test_accepted() {
  section "a tag that passes the tag check"
  copy_fixture
  publish v1.1.0
  new_clone clone
  verify v1.1.0
  assert_run_succeeds "passes v1.1.0"
  # shellcheck disable=SC2153  # copy_fixture sets TEST_DIR
  assert_equals "writes the version output" "version=1.1.0" "$(cat "$TEST_DIR/output")"
  assert_equals "it fetches and pushes nothing" "" "$(grep -E '^(fetch|push) ' "$TEST_DIR/git.log" || true)"
}

test_skipped() {
  section "a tag that skips a version"
  copy_fixture
  publish v1.2.0
  new_clone clone
  verify v1.2.0
  assert_run_fails "fails v1.2.0 after v1.0.1, naming the admin fix" "v1.2.0 does not follow v1.0.1" \
    "A repository admin can delete the tag and its release"
  assert_equals "writes no output" "" "$(cat "$TEST_DIR/output")"
}

test_malformed() {
  section "a tag or base-branch in the wrong form"
  copy_fixture
  new_clone clone
  verify 1.1.0
  assert_run_fails "fails 1.1.0" "'1.1.0' is not a release or candidate tag"
  assert_no_remote_access "a tag without its v"
  verify ""
  assert_run_fails "fails an empty tag" "missing required input 'tag'"
  assert_no_remote_access "an empty tag"
  verify v1.1.0 EDGEZERO__VERSION__BASE_BRANCH='main&per_page=1'
  assert_run_fails "fails a base-branch outside the branch-name pattern" "input 'base-branch' must match"
  assert_no_remote_access "a base-branch of main&per_page=1"
}

test_off_branch() {
  section "a tag that is not on the base branch"
  copy_fixture
  publish v1.1.0
  serve_compare v1.1.0 diverged
  new_clone clone
  verify v1.1.0
  assert_run_fails "fails a diverged tag" "v1.1.0 is not on main"
  assert_equals "writes no output" "" "$(cat "$TEST_DIR/output")"
}

test_manifest_ignored() {
  section "a manifest that says the earlier development version"
  copy_fixture
  publish v1.1.0
  new_clone clone
  assert_succeeds "the clone's Cargo.toml says 1.0.2-dev" \
    grep -qxF 'version = "1.0.2-dev"' "$FIXTURE/clone/Cargo.toml"
  verify v1.1.0
  assert_run_succeeds "passes v1.1.0 on a 1.0.2-dev checkout"
}

test_token() {
  section "the token stays out of arguments and .git/config"
  copy_fixture
  publish v1.1.0
  new_clone clone
  verify v1.1.0
  assert_run_succeeds "the run succeeds"
  assert_token_hygiene "$FIXTURE/clone" ls-remote
}

test_action_wiring() {
  section "action environment wiring"
  local file="$ACTION_DIR/action.yml"
  # shellcheck disable=SC2016  # GitHub expressions, never expanded
  assert_version_wiring "$file" "$SCRIPT" \
    'EDGEZERO__VERSION__TAG ${{ inputs.tag }}
EDGEZERO__VERSION__BASE_BRANCH ${{ inputs.base-branch }}'
  assert_github_wiring "$file"
}

test_accepted
test_skipped
test_malformed
test_off_branch
test_manifest_ignored
test_token
test_action_wiring

finish_tests
