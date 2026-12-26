#!/usr/bin/env bash
set -euo pipefail

# Tests for the set-workspace-version action. They need git, cargo and jq, and
# use no network or credentials: each test copies the version-core fixture.

TESTS_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ACTION_DIR=$(cd -- "$TESTS_DIR/.." && pwd)
CORE_DIR=$(cd -- "$ACTION_DIR/../version-core" && pwd)
readonly TESTS_DIR ACTION_DIR CORE_DIR
readonly SCRIPT="$ACTION_DIR/scripts/set-workspace-version.sh"

# shellcheck source=../../deploy-core/tests/harness.sh
source "$ACTION_DIR/../deploy-core/tests/harness.sh"
# shellcheck source=../../version-core/tests/fixture-helpers.sh
source "$CORE_DIR/tests/fixture-helpers.sh"

setup_runner set-version
build_fixture_template

new_fixture() {
  copy_fixture
  # shellcheck disable=SC2153  # copy_fixture sets TEST_DIR
  : >"$TEST_DIR/output"
}

# set_version [args...]: runs the script from the fixture's root.
set_version() {
  (cd -- "$WORK" && env PATH="$BIN:$PATH" \
    GITHUB_OUTPUT="$TEST_DIR/output" \
    "$SCRIPT" "$@")
}

assert_tree_unchanged() {
  assert_equals "$1 leaves the tree unchanged" "" "$(tree_status "$WORK")"
}

workspace_version() {
  # shellcheck disable=SC2016  # "$1" expands in the child shell
  bash -c 'source "$1"; vc_read_workspace_version' _ "$LIB" <"$WORK/Cargo.toml"
}

# Every path the run changed or left behind.
changed_files() {
  tree_status "$WORK" | cut -c4-
}

readonly VERSION_FILES=$'Cargo.lock\nCargo.toml\nexamples/nested/Cargo.lock'

test_dev_version() {
  section "development version"
  new_fixture
  assert_succeeds "sets 1.0.2-dev without touching the changelog" set_version 1.0.2-dev
  assert_equals "the workspace version is 1.0.2-dev" 1.0.2-dev "$(workspace_version)"
  assert_equals "only the manifest and the workspace lockfiles change" \
    "$VERSION_FILES" "$(changed_files)"
  assert_equals "the version is the output" version=1.0.2-dev "$(cat "$TEST_DIR/output")"
}

test_release_version() {
  section "release version"
  new_fixture
  cp "$WORK/CHANGELOG.md" "$TEST_DIR/CHANGELOG.md.before"
  assert_succeeds "sets 1.1.0 without touching the changelog" set_version 1.1.0
  assert_equals "the workspace version is 1.1.0" 1.1.0 "$(workspace_version)"
  assert_equals "only the manifest and the workspace lockfiles change for a release" \
    "$VERSION_FILES" "$(changed_files)"
  assert_succeeds "a release version leaves the changelog byte for byte unchanged" \
    cmp -s "$TEST_DIR/CHANGELOG.md.before" "$WORK/CHANGELOG.md"

  commit_all "$WORK" edit
  assert_succeeds "a second run with the same release version succeeds" set_version 1.1.0
  assert_equals "second run with the same release version changes nothing" "" "$(tree_status "$WORK")"
}

# Cargo accepts a version line without spaces, so the setter must too.
test_compact_version_line() {
  section "a version line without spaces"
  new_fixture
  replace_line "$WORK/Cargo.toml" 'version = "0.1.0"' 'version="0.1.0"'
  commit_all "$WORK" compact
  assert_succeeds "sets 1.0.2-dev on version=\"0.1.0\"" set_version 1.0.2-dev
  assert_equals "the workspace version is 1.0.2-dev" 1.0.2-dev "$(workspace_version)"
  assert_equals "the line keeps its spelling" 'version="1.0.2-dev"' \
    "$(grep -F '1.0.2-dev' "$WORK/Cargo.toml")"
  assert_equals "only the manifest and the workspace lockfiles change" \
    "$VERSION_FILES" "$(changed_files)"
}

test_candidate_version() {
  section "candidate version"
  new_fixture
  assert_succeeds "sets 1.1.0-rc.1 without touching the changelog" set_version 1.1.0-rc.1
  assert_equals "the workspace version is 1.1.0-rc.1" 1.1.0-rc.1 "$(workspace_version)"
  assert_equals "a candidate leaves the changelog alone" "$VERSION_FILES" "$(changed_files)"
}

rejects_unsupported_forms() {
  ! set_version 1.1 && ! set_version 1.1.0-rc-axum.1 && [[ -z "$(tree_status "$WORK")" ]]
}

test_rejected_versions() {
  section "rejected versions"
  new_fixture
  assert_succeeds "rejects 1.1 and 1.1.0-rc-axum.1" rejects_unsupported_forms
  local version
  for version in 1.1 1.1.0-rc-axum.1; do
    assert_fails_with "rejects $version" "is not a release, development or candidate version" \
      set_version "$version"
    assert_tree_unchanged "rejecting $version"
  done
  assert_fails_with "rejects a missing version" "is not a release, development or candidate version" \
    set_version
  assert_fails_with "rejects a second argument" "usage:" set_version 1.1.0 1.2.0
  assert_tree_unchanged "bad arguments"
  rm -- "$WORK/Cargo.toml"
  assert_fails_with "fails outside a repository root" "no Cargo.toml" set_version 1.1.0
}

test_non_inheriting_member() {
  section "members that do not inherit the version"
  local literal description
  for literal in 0.3.0 0.1.0; do
    description="a non-inheriting member fails before anything is written"
    if [[ "$literal" == 0.1.0 ]]; then
      description="a member with a literal version equal to the current one fails before anything is written"
    fi
    new_fixture
    replace_line "$WORK/crates/alpha/Cargo.toml" 'version.workspace = true' "version = \"$literal\""
    commit_all "$WORK" edit
    assert_fails_with "$description" "do not inherit the workspace version" set_version 1.0.2-dev
    assert_tree_unchanged "a member at $literal"
  done
}

test_outside_a_work_tree() {
  section "outside a git work tree"
  new_fixture
  rm -rf -- "$WORK/.git"
  cp "$WORK/Cargo.toml" "$TEST_DIR/Cargo.toml.before"
  assert_fails_with "a run outside a git work tree fails" "not inside a git work tree" \
    set_version 1.0.2-dev
  assert_succeeds "a run outside a git work tree leaves Cargo.toml unchanged" \
    cmp -s "$TEST_DIR/Cargo.toml.before" "$WORK/Cargo.toml"
}

test_action_wiring() {
  section "action environment wiring"
  # shellcheck disable=SC2016  # GitHub expressions, never expanded
  assert_version_wiring "$ACTION_DIR/action.yml" "$SCRIPT" \
    'EDGEZERO__VERSION__VERSION ${{ inputs.version }}'
}

test_action_environment() {
  section "as the action runs it"
  assert_equals "the action passes no changelog settings" "" \
    "$(grep -E 'EDGEZERO__VERSION__(CHANGELOG|RELEASE_DATE)' "$ACTION_DIR/action.yml" || true)"
  new_fixture
  EDGEZERO__VERSION__VERSION=1.0.2-dev assert_succeeds \
    "runs from a checkout with GITHUB_ACTION_PATH unset" set_version
  assert_equals "the version comes from the action's environment" 1.0.2-dev "$(workspace_version)"
  EDGEZERO__VERSION__VERSION=2.0.0 assert_succeeds \
    "an argument wins over the environment" set_version 1.0.3-dev
  assert_equals "the argument's version is written" 1.0.3-dev "$(workspace_version)"
}

test_nested_call() {
  section "nested call"
  new_fixture
  local stdout status=0
  # shellcheck disable=SC2016  # "$1" expands in the child shell
  stdout=$(cd -- "$WORK" && env PATH="$BIN:$PATH" GITHUB_OUTPUT="$TEST_DIR/output" \
    bash -c 'source "$1"; vc_run_set_workspace_version 1.0.2-dev' _ "$LIB" 2>"$TEST_DIR/stderr") || status=$?
  assert_equals "the nested call succeeds" 0 "$status"
  assert_equals "the nested call writes the version" 1.0.2-dev "$(workspace_version)"
  assert_equals "the nested call leaves the caller's outputs alone" "" "$(cat "$TEST_DIR/output")"
  assert_equals "the nested call prints nothing on standard output" "" "$stdout"
  assert_fails_with "the nested call reports a failure" "is not a release, development or candidate version" \
    vc_nested_in_fixture 1.1
}

vc_nested_in_fixture() {
  # shellcheck disable=SC2016  # "$1" and "$2" expand in the child shell
  (cd -- "$WORK" && bash -c 'source "$1"; vc_run_set_workspace_version "$2" || exit; echo unreachable' \
    _ "$LIB" "$1")
}

test_dev_version
test_release_version
test_compact_version_line
test_candidate_version
test_rejected_versions
test_non_inheriting_member
test_action_environment
test_outside_a_work_tree
test_action_wiring
test_nested_call

finish_tests
