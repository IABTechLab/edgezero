#!/usr/bin/env bash
set -euo pipefail

# Tests for the verify-release-tag action. Each runs the action in a directory
# that holds only a minimal Cargo.toml, with the fake GitHub curl first on PATH.
# The action reads no git repository and uses no network or credentials.

TESTS_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ACTION_DIR=$(cd -- "$TESTS_DIR/.." && pwd)
CORE_DIR=$(cd -- "$ACTION_DIR/../version-core" && pwd)
WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/edgezero-verify-release-tag-test.XXXXXX")
readonly TESTS_DIR ACTION_DIR CORE_DIR WORK_DIR
readonly SCRIPT="$ACTION_DIR/scripts/verify-release-tag.sh"
readonly BIN="$WORK_DIR/bin"
trap 'rm -rf -- "$WORK_DIR"' EXIT

export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
# A runner's own settings and step files must not reach the code under test.
unset GITHUB_ACTION_PATH GITHUB_ENV GITHUB_OUTPUT GITHUB_PATH GITHUB_STATE GITHUB_STEP_SUMMARY \
  EDGEZERO__VERSION__TAG

# shellcheck source=../../deploy-core/tests/harness.sh
source "$ACTION_DIR/../deploy-core/tests/harness.sh"
# shellcheck source=../../version-core/tests/fixture-helpers.sh
source "$CORE_DIR/tests/fixture-helpers.sh"

link_fake_github_curl "$BIN"

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

# new_tree [version]: sets TEST_DIR to a new directory whose Cargo.toml has
# <version> under [workspace.package], or has no version there.
new_tree() {
  TEST_DIR=$(mktemp -d "$WORK_DIR/test.XXXXXX")
  {
    printf '[workspace]\nmembers = []\n\n[workspace.package]\n'
    if [[ -n "${1-}" ]]; then printf 'version = "%s"\n' "$1"; fi
  } >"$TEST_DIR/Cargo.toml"
}

# verify <tag> [NAME=value...]: runs the action in TEST_DIR.
verify() {
  local tag="$1"
  shift
  run_action_script "$TEST_DIR" EDGEZERO__VERSION__TAG="$tag" "$@"
}

# rejects_tag <tag>: the tree's version is the tag without its v, so only the
# tag's form can fail the run.
rejects_tag() {
  new_tree "${1#v}"
  verify "$1"
  assert_run_fails "fails $1" "'$1' is not a release or candidate tag"
}

# ---------------------------------------------------------------------------
# Tests
# ---------------------------------------------------------------------------

test_matching_tags() {
  section "a tag that matches the workspace version"
  new_tree 1.1.0
  verify v1.1.0
  assert_run_succeeds "passes v1.1.0 on a 1.1.0 tree"
  new_tree 1.1.0-rc.1
  verify v1.1.0-rc.1
  assert_run_succeeds "passes v1.1.0-rc.1 on a 1.1.0-rc.1 tree"
}

test_mismatched_version() {
  section "a tag that differs from the workspace version"
  new_tree 1.1.0
  verify v1.1.1
  assert_run_fails "fails v1.1.1 on a 1.1.0 tree" \
    "the tag v1.1.1 does not match the workspace version 1.1.0"
}

test_rejected_tags() {
  section "tags that are neither a release nor a candidate tag"
  rejects_tag v1.1.0-beta.1
  rejects_tag v1.08.0
  rejects_tag v1.1.0-dev
  rejects_tag v1.1.0-rc-axum.1
  rejects_tag ts-axum-rc-20261111
  rejects_tag 1.1.0
  new_tree 1.1.0
  verify ""
  assert_run_fails "fails an empty tag" "missing required input 'tag'"
}

test_unreadable_manifest() {
  section "a checkout without a workspace version"
  new_tree
  verify v1.1.0
  assert_run_fails "fails without a [workspace.package] version" \
    "Cargo.toml has no version under [workspace.package]"
  rm -- "$TEST_DIR/Cargo.toml"
  verify v1.1.0
  assert_run_fails "fails without a Cargo.toml" "there is no Cargo.toml in"
}

test_without_cargo() {
  section "the commands the action needs"
  local bin="$WORK_DIR/no-cargo" command
  mkdir -p "$bin"
  for command in bash dirname awk; do
    ln -s "$(command -v "$command")" "$bin/$command"
  done
  # shellcheck disable=SC2016  # "$1" expands in the child shell
  assert_fails "cargo is not on the restricted PATH" bash -c 'PATH=$1; command -v cargo' _ "$bin"
  new_tree 1.1.0
  verify v1.1.0 PATH="$bin"
  assert_run_succeeds "runs with no cargo on PATH"
}

test_action_wiring() {
  section "action environment wiring"
  # shellcheck disable=SC2016  # a GitHub expression, never expanded
  assert_version_wiring "$ACTION_DIR/action.yml" "$SCRIPT" \
    'EDGEZERO__VERSION__TAG ${{ inputs.tag }}'
}

test_matching_tags
test_mismatched_version
test_rejected_tags
test_unreadable_manifest
test_without_cargo
test_action_wiring

finish_tests
