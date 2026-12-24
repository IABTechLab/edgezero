#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=../../deploy-core/scripts/common.sh
source "$SCRIPT_DIR/../../deploy-core/scripts/common.sh"

environment_name="${EDGEZERO__GITHUB__ENVIRONMENT:-}"
repository="${EDGEZERO__GITHUB__REPOSITORY:-}"

[[ -n "$environment_name" && "$environment_name" != *[$'\r\n\0']* ]] ||
  fail "environment-name must be non-empty and contain no control characters"

require_cmd jq

encoded_name=$(jq -rn --arg name "$environment_name" '$name | @uri') ||
  fail "could not encode environment-name"

status=0
response=$(github_api GET "environments/$encoded_name") || status=$?
case "$status" in
  0)
    jq -e --arg expected "$environment_name" \
      'type == "object" and .name == $expected' <<<"$response" >/dev/null 2>&1 ||
      fail "GitHub Environment lookup returned a malformed or mismatched response"
    ;;
  4) fail "GitHub Environment '$environment_name' does not exist in '$repository'" ;;
  5)
    detail=$(github_error_text <<<"$response")
    fail "GitHub Environment lookup failed with HTTP 422${detail:+: $detail}"
    ;;
  # github_api has already reported the failure.
  *) exit "$status" ;;
esac

[[ -n "${GITHUB_OUTPUT:-}" ]] || fail "GITHUB_OUTPUT is required"
append_output environment-name "$environment_name"
