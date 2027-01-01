#!/usr/bin/env bash
set -euo pipefail

# Validates the config-push-fastly wrapper's inputs. In a script (not inline
# action.yml `run:`) so it is shellcheck'd and contract-tested.
#
# Reads (env):
#   EDGEZERO__APP__RELEASE__ARCHIVE_PRESENT required  release archive presence flag
#   EDGEZERO__APP__RELEASE__SHA256_PRESENT  required  release digest presence flag
#   EDGEZERO__FASTLY__API_TOKEN_PRESENT   required  "true" when fastly-api-token is non-empty
#   EDGEZERO__FASTLY__SERVICE_ID          optional  explicit service for event verification
#   EDGEZERO__DEPLOY__TO                  optional  production | staging (default: production)
#   EDGEZERO__CONFIG_PUSH__KEY            deprecated key input; nonempty is rejected

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=../../fastly-common/scripts/common.sh
source "$SCRIPT_DIR/../../fastly-common/scripts/common.sh"

main() {
  require_present app-release-archive "${EDGEZERO__APP__RELEASE__ARCHIVE_PRESENT:-}"
  require_present app-release-sha256 "${EDGEZERO__APP__RELEASE__SHA256_PRESENT:-}"
  require_present fastly-api-token "${EDGEZERO__FASTLY__API_TOKEN_PRESENT:-}"
  if [[ -n "${EDGEZERO__FASTLY__SERVICE_ID:-}" ]]; then
    require_fastly_service_id "$EDGEZERO__FASTLY__SERVICE_ID"
  fi
  if [[ -n "${EDGEZERO__CONFIG_PUSH__KEY:-}" ]]; then
    fail "input 'key' is deprecated and unsupported; select the environment's physical store with EDGEZERO__STORES__CONFIG__<ID>__NAME"
  fi
  local has_file="${EDGEZERO__CONFIG_PUSH__APP_CONFIG_PRESENT:-false}"
  local has_inline="${EDGEZERO__CONFIG_PUSH__APP_CONFIG_INLINE_PRESENT:-false}"
  if [[ "$has_file" == "$has_inline" ]]; then
    fail "exactly one of 'app-config' or 'app-config-inline' is required"
  fi
  local deploy_to="${EDGEZERO__DEPLOY__TO:-production}"
  # A typo in deploy-to must never silently push to production.
  case "$deploy_to" in
    production | staging) ;;
    *) fail "input 'deploy-to' must be 'production' or 'staging' (got '${EDGEZERO__DEPLOY__TO:-}')" ;;
  esac
}

main "$@"
