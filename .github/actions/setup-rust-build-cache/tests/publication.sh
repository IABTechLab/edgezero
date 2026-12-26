#!/usr/bin/env bash
# Mutate the workflow itself so contract checks cannot merely test a detached if.
set -euo pipefail
ACTION_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/edgezero-cache-publication-test.XXXXXX")
trap 'rm -rf -- "$WORK_DIR"' EXIT
# shellcheck source=common.sh
source "$ACTION_DIR/tests/common.sh"
workflow="$ACTION_DIR/../../workflows/deploy-action.yml"

reject_mutation() {
  local name="$1" expression="$2" diagnostic="$3" status=0
  yq "$expression" "$workflow" >"$WORK_DIR/workflow.yml"
  bash "$ACTION_DIR/tests/workflow.sh" "$WORK_DIR/workflow.yml" >"$WORK_DIR/log" 2>&1 || status=$?
  [[ "$status" == 1 ]] || fail "workflow guard accepted mutation: $name (exit $status)"
  grep -Fq "$diagnostic" "$WORK_DIR/log" || {
    cat "$WORK_DIR/log" >&2
    fail "mutation failed for an unrelated reason: $name"
  }
}

for kind in source target; do
  publication=".jobs.\"cache-restore-seed\".steps[] | select(.name == \"Require exact $kind seed publication\")"
  reject_mutation 'missing final gate' \
    ".jobs.\"cache-restore-seed\".steps |= map(select(.name != \"Require exact $kind seed publication\"))" \
    'missing exact publication assertion'
  reject_mutation 'hardcoded first hit' \
    "($publication | .env.CACHE_SEED_FIRST_HIT) = \"true\"" \
    'publication assertion ignores first lookup output'
  reject_mutation 'hardcoded second hit' \
    "($publication | .env.CACHE_SEED_SECOND_HIT) = \"true\"" \
    'publication assertion ignores second lookup output'
  reject_mutation 'skipped final gate' \
    "($publication | .if) = \"false\"" \
    'publication assertion can be skipped'
  reject_mutation 'ignored final failure' \
    "($publication | .\"continue-on-error\") = true" \
    'publication assertion failure is ignored'
  reject_mutation 'gate always succeeds' \
    "($publication | .run) = \"true\"" \
    'publication assertion accepts unverified outputs'
  reject_mutation 'gate always fails' \
    "($publication | .run) = \"false\"" \
    'publication assertion rejects a verified exact hit'
  for step in "$kind-save-1" "$kind-verify-1" "$kind-save-2" "$kind-verify-2"; do
    for input in path key; do
      reject_mutation "$step wrong $input" \
        "(.jobs.\"cache-restore-seed\".steps[] | select(.id == \"$step\") | .with.$input) = \"wrong\"" \
        "$step uses a different cache $input"
    done
    if [[ "$step" == *-2 ]]; then
      reject_mutation "$step wrong retry condition" \
        "(.jobs.\"cache-restore-seed\".steps[] | select(.id == \"$step\") | .if) = \"false\"" \
        "$step retries without a first-attempt miss"
    else
      reject_mutation "$step skipped initial attempt" \
        "(.jobs.\"cache-restore-seed\".steps[] | select(.id == \"$step\") | .if) = \"false\"" \
        "$step skips the initial publication attempt"
    fi
  done
done
reject_mutation 'seed skips action save path' \
  '(.jobs."cache-restore-seed".steps[] | select(.id == "cache") | .with."save-target") = false' \
  'seed no longer exercises the action save path'
scope_run='.jobs."cache-smoke-scope".steps[] | select(.id == "paths") | .run'
reject_mutation 'PR-only cache scope job' \
  ".jobs.\"cache-smoke-scope\".if = \"github.event_name == 'pull_request'\"" \
  'cache scope job can be skipped'
reject_mutation 'push skips cache smoke' \
  "($scope_run)"' |= sub("cache_changed=true"; "cache_changed=false")' \
  'push does not run the cache smoke'
reject_mutation 'lockfile outside cache scope' \
  "($scope_run)"' |= sub(" Cargo.lock"; "")' \
  'cache-related PR change does not run the cache smoke'
reject_mutation 'root Cargo config outside cache scope' \
  "($scope_run)"' |= sub(" .cargo/config.toml"; "")' \
  'root Cargo config PR change does not run the cache smoke'
reject_mutation 'root Cargo config outside PR trigger' \
  '.on.pull_request.paths |= map(select(. != ".cargo/config.toml"))' \
  'cache scope path .cargo/config.toml is missing from the pull_request trigger'
reject_mutation 'root Cargo config outside push trigger' \
  '.on.push.paths |= map(select(. != ".cargo/config.toml"))' \
  'cache scope path .cargo/config.toml is missing from the push trigger'
reject_mutation 'hardcoded scope output' \
  '.jobs."cache-smoke-scope".outputs."cache-changed" = "false"' \
  'cache scope job does not forward the scope result'
printf 'source and target publication workflow mutation contracts passed\n'
