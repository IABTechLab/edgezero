#!/usr/bin/env bash
set -euo pipefail

ACTION_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
CORE_TESTS=$(cd -- "$ACTION_DIR/../deploy-core/tests" && pwd)
WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/edgezero-environment-test.XXXXXX")
trap 'rm -rf -- "$WORK_DIR"' EXIT

# shellcheck source=../../deploy-core/tests/harness.sh
source "$CORE_TESTS/harness.sh"

link_fake_github_curl "$WORK_DIR/bin"

# Each case is its own response directory, because every case requests one URL.
readonly RESOURCE='repos/example/application/environments/staging.app%2Fexample.com'
fake_github_response "$WORK_DIR/success" GET "$RESOURCE" 200 '{"name":"staging.app/example.com"}'
fake_github_response "$WORK_DIR/missing" GET "$RESOURCE" 404 '{"message":"Not Found"}'
fake_github_response "$WORK_DIR/forbidden" GET "$RESOURCE" 403 '{"message":"Forbidden"}'
fake_github_response "$WORK_DIR/rejected" GET "$RESOURCE" 422 \
  '{"message":"Validation Failed","errors":[{"message":"name is invalid"}]}'
fake_github_response "$WORK_DIR/malformed" GET "$RESOURCE" 200 '[]'
fake_github_response "$WORK_DIR/mismatch" GET "$RESOURCE" 200 '{"name":"production"}'
mkdir -p "$WORK_DIR/network"
printf '7' >"$WORK_DIR/network/$(fake_github_key GET "$RESOURCE").exit"

# CASE_TOKEN overrides the token for a single case.
run_case() {
  local name="$1"
  : >"$WORK_DIR/output"
  : >"$WORK_DIR/log"
  PATH="$WORK_DIR/bin:$PATH" \
    FAKE_GH_DIR="$WORK_DIR/$name" \
    FAKE_GH_LOG="$WORK_DIR/log" \
    GITHUB_OUTPUT="$WORK_DIR/output" \
    RUNNER_TEMP="$WORK_DIR" \
    EDGEZERO__GITHUB__ENVIRONMENT='staging.app/example.com' \
    EDGEZERO__GITHUB__REPOSITORY='example/application' \
    EDGEZERO__GITHUB__TOKEN="${CASE_TOKEN-test-token}" \
    EDGEZERO__GITHUB__API_URL='https://api.github.test' \
    "$ACTION_DIR/scripts/require-environment.sh"
}

section "GitHub Environment preflight"

assert_succeeds "an existing environment is accepted" run_case success
assert_equals "the verified name is the output" \
  'environment-name=staging.app/example.com' "$(cat "$WORK_DIR/output")"
assert_equals "the URL encodes the name and the token goes only to standard input" \
  'GET https://api.github.test/repos/example/application/environments/staging.app%2Fexample.com' \
  "$(cat "$WORK_DIR/log")"

assert_fails_with "a missing environment fails" \
  "does not exist in 'example/application'" run_case missing
assert_fails_with "a forbidden lookup fails" "failed with HTTP 403: Forbidden" run_case forbidden
assert_fails_with "a rejected lookup names GitHub's messages" \
  "GitHub Environment lookup failed with HTTP 422: Validation Failed: name is invalid" run_case rejected
assert_fails_with "a malformed response fails" "malformed or mismatched" run_case malformed
assert_fails_with "a mismatched name fails" "malformed or mismatched" run_case mismatch
assert_fails_with "a network failure fails" "curl exited 7" run_case network

CASE_TOKEN=$'bad\nInjected: header' assert_fails_with "a line-breaking token fails" \
  "github-token must be non-empty and contain no line breaks" run_case success
assert_equals "a line-breaking token fails before curl runs" "" "$(cat "$WORK_DIR/log")"

finish_tests || exit 1
printf 'GitHub Environment preflight tests passed\n'
