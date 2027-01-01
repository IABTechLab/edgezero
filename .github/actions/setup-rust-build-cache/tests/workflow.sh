#!/usr/bin/env bash
set -euo pipefail

# Contracts for the cache probe jobs in deploy-action.yml. publication.sh
# passes mutated copies of the workflow as the first argument.
ACTION_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/edgezero-cache-workflow-test.XXXXXX")
trap 'rm -rf -- "$WORK_DIR"' EXIT
# shellcheck source=common.sh
source "$ACTION_DIR/tests/common.sh"
workflow="${1:-$ACTION_DIR/../../workflows/deploy-action.yml}"
seed=$(yq -r '.jobs."cache-restore-seed".steps[] | select(.name == "Seed native and WASM compiler outputs") | .run' "$workflow")
[[ "$seed" == 'bash .github/actions/setup-rust-build-cache/tests/seed-compiler-cache.sh' ]] || fail 'seed does not verify compiler publication'
for job in cache-restore-seed cache-restore-smoke cache-new-revision-smoke; do
  JOB_ID="$job" yq -e '.jobs[strenv(JOB_ID)].steps[] | select(.name == "Install native and WASM compiler targets") | .run == "bash .github/actions/setup-rust-build-cache/tests/setup-toolchain.sh"' "$workflow" >/dev/null || fail "$job does not share its Rust toolchain"
done
# shellcheck disable=SC2016 # GitHub expressions are literal metadata contracts.
expected_identity='${{ needs.cache-restore-seed.outputs.fixture-id }}'
for job in cache-restore-smoke cache-new-revision-smoke; do
  actual=$(JOB_ID="$job" yq -r '.jobs[strenv(JOB_ID)].steps[] | select(.id == "fixture") | .env.CACHE_FIXTURE_ID' "$workflow")
  [[ "$actual" == "$expected_identity" ]] || fail "$job does not reuse the seed fixture identity"
done
[[ "$(yq -r '.jobs."cache-restore-seed".steps[] | select(.id == "cache") | .with."save-target"' "$workflow")" == true ]] || fail 'seed no longer exercises the action save path'
for job in fixture-release store-free-release; do
  actual=$(JOB_ID="$job" yq -r '.jobs[strenv(JOB_ID)].needs // [] | length' "$workflow")
  [[ "$actual" == 0 ]] || fail "$job depends on cache probe availability"
done
# Exercise both publication surfaces against their actual workflow wiring.
for kind in source target; do
  if [[ "$kind" == source ]]; then
    expected_path=$(yq -r '.runs.steps[] | select(.id == "cargo-sources") | .with.path' "$ACTION_DIR/action.yml")
  else
    # shellcheck disable=SC2016 # Literal GitHub output reference.
    expected_path='${{ steps.cache.outputs.cargo-target-dir }}'
  fi
  expected_key="\${{ steps.cache.outputs.$kind-cache-key }}"
  retry_condition="steps.$kind-verify-1.outputs.cache-hit != 'true'"
  for step in "$kind-save-1" "$kind-verify-1" "$kind-save-2" "$kind-verify-2"; do
    actual=$(STEP_ID="$step" yq -r '.jobs."cache-restore-seed".steps[] | select(.id == strenv(STEP_ID)) | .with.path' "$workflow")
    [[ "$actual" == "$expected_path" ]] || fail "$step uses a different cache path"
    actual=$(STEP_ID="$step" yq -r '.jobs."cache-restore-seed".steps[] | select(.id == strenv(STEP_ID)) | .with.key' "$workflow")
    [[ "$actual" == "$expected_key" ]] || fail "$step uses a different cache key"
    actual=$(STEP_ID="$step" yq -r '.jobs."cache-restore-seed".steps[] | select(.id == strenv(STEP_ID)) | .if // ""' "$workflow")
    if [[ "$step" == *-2 ]]; then
      [[ "$actual" == "$retry_condition" ]] || fail "$step retries without a first-attempt miss"
    else
      [[ -z "$actual" ]] || fail "$step skips the initial publication attempt"
    fi
  done
  for attempt in 1 2; do
    STEP_ID="$kind-save-$attempt" yq -e '.jobs."cache-restore-seed".steps[] | select(.id == strenv(STEP_ID)) | .uses == "actions/cache/save@v5"' "$workflow" >/dev/null || fail 'missing explicit cache save'
    STEP_ID="$kind-verify-$attempt" yq -e '.jobs."cache-restore-seed".steps[] | select(.id == strenv(STEP_ID)) | .with."lookup-only" == true' "$workflow" >/dev/null || fail 'cache publication is not verified'
  done
  STEP_ID="$kind-verify-2" yq -e '.jobs."cache-restore-seed".steps[] | select(.id == strenv(STEP_ID)) | .with."fail-on-cache-miss" == true' "$workflow" >/dev/null || fail 'exhausted publication retries stay green'
  # The action can return successfully before honoring fail-on-cache-miss.
  # Require actual exact-hit output, including when availability checks fail.
  publication_step=".jobs.\"cache-restore-seed\".steps[] | select(.name == \"Require exact $kind seed publication\")"
  publication_assertion=$(yq -r "$publication_step | .run" "$workflow")
  [[ -n "$publication_assertion" && "$publication_assertion" != null ]] || fail 'missing exact publication assertion'
  first_hit="\${{ steps.$kind-verify-1.outputs.cache-hit }}"
  second_hit="\${{ steps.$kind-verify-2.outputs.cache-hit }}"
  [[ "$(yq -r "$publication_step | .env.CACHE_SEED_FIRST_HIT" "$workflow")" == "$first_hit" ]] || fail 'publication assertion ignores first lookup output'
  [[ "$(yq -r "$publication_step | .env.CACHE_SEED_SECOND_HIT" "$workflow")" == "$second_hit" ]] || fail 'publication assertion ignores second lookup output'
  [[ "$(yq -r "$publication_step | .if // \"\"" "$workflow")" == '' ]] || fail 'publication assertion can be skipped after successful lookup steps'
  [[ "$(yq -r "$publication_step | .\"continue-on-error\" // false" "$workflow")" == false ]] || fail 'publication assertion failure is ignored'
  for first in '' false true partial; do
    for second in '' false true partial; do
      status=0
      CACHE_SEED_FIRST_HIT="$first" CACHE_SEED_SECOND_HIT="$second" \
        bash -e -o pipefail -c "$publication_assertion" >"$WORK_DIR/publication.log" 2>&1 || status=$?
      if [[ "$first" == true || "$second" == true ]]; then
        [[ "$status" == 0 ]] || fail 'publication assertion rejects a verified exact hit'
      else
        [[ "$status" != 0 ]] || fail "publication assertion accepts unverified outputs '$first'/'$second'"
      fi
    done
  done
done
for job in fixture-release store-free-release; do
  actual=$(JOB_ID="$job" yq -r '.jobs[strenv(JOB_ID)].steps[] | select(.uses == "./.github/actions/setup-rust-build-cache") | .with."cache-target"' "$workflow")
  [[ "$actual" == false ]] || fail "$job enables full target caching for a disposable fixture"
  actual=$(JOB_ID="$job" yq -r '.jobs[strenv(JOB_ID)].steps[] | select(.uses == "./.github/actions/setup-rust-build-cache") | (.with."save-target" // false)' "$workflow")
  [[ "$actual" == false ]] || fail "$job opts into saving full target caches"
done
# A skipped ancestor skips the restore jobs even when the seed runs, so the
# scope job must run on every event and only its output may gate the seed.
[[ "$(yq -r '.jobs."cache-smoke-scope".if // ""' "$workflow")" == '' ]] || fail 'cache scope job can be skipped'
[[ "$(yq -r '.jobs."cache-restore-seed".needs' "$workflow")" == cache-smoke-scope &&
  "$(yq -r '.jobs."cache-restore-seed".if' "$workflow")" == "needs.cache-smoke-scope.outputs.cache-changed == 'true'" ]] ||
  fail 'cache seed is not gated on the scope output'
# The seed reads the job output, so it must forward the step's result.
# shellcheck disable=SC2016 # Literal GitHub output reference.
[[ "$(yq -r '.jobs."cache-smoke-scope".outputs."cache-changed"' "$workflow")" == '${{ steps.paths.outputs.cache-changed }}' ]] ||
  fail 'cache scope job does not forward the scope result'
# Run the scope check for a push (no checkout) and for PR merge commits.
# A run under scripts/ci_gates.sh names its own base, which these repos lack.
unset EDGEZERO__CI_GATES__BASE
scope_script=$(yq -r '.jobs."cache-smoke-scope".steps[] | select(.id == "paths") | .run' "$workflow")
# A scope path outside the workflow triggers never starts a run to check it.
scope_paths=$(printf '%s\n' "$scope_script" | sed -n '/--no-renames .* -- /,/)/p' | sed 's/.*--no-renames .* -- //; s/[\\)]//g' | tr -s ' ' '\n' | sed '/^$/d')
[[ -n "$scope_paths" ]] || fail 'cache scope paths not found'
for event in pull_request push; do
  triggers=$(EVENT="$event" yq -r '.on[strenv(EVENT)].paths[]' "$workflow")
  while read -r path; do
    covered=false
    while read -r trigger; do
      # shellcheck disable=SC2053 # Trigger paths are globs.
      [[ "$path" == $trigger ]] && covered=true && break
    done <<<"$triggers"
    [[ "$covered" == true ]] || fail "cache scope path $path is missing from the $event trigger"
  done <<<"$scope_paths"
done
repo="$WORK_DIR/scope-repo"
git_repo() {
  git -C "$repo" -c core.hooksPath=/dev/null -c user.name=Test -c user.email=test@example.com \
    -c commit.gpgsign=false "$@"
}
mkdir -p "$repo/docs" "$repo/.cargo" "$WORK_DIR/no-checkout"
printf 'version = 3\n' >"$repo/Cargo.lock"
printf '# root config\n' >"$repo/.cargo/config.toml"
printf 'guide\n' >"$repo/docs/guide.md"
git_repo init -q
git_repo add Cargo.lock .cargo/config.toml docs/guide.md
git_repo commit -qm base
base=$(git_repo rev-parse HEAD)
scope_result() {
  local event="$1" dir="$2" status=0
  : >"$WORK_DIR/scope-output"
  (cd "$dir" && EVENT_NAME="$event" GITHUB_OUTPUT="$WORK_DIR/scope-output" bash -e -c "$scope_script") \
    >"$WORK_DIR/scope.log" 2>&1 || status=$?
  [[ "$status" == 0 ]] || {
    cat "$WORK_DIR/scope.log" >&2
    fail "cache scope check failed for $event"
  }
  scope_changed=$(sed -n 's/^cache-changed=//p' "$WORK_DIR/scope-output")
}
pr_merge() {
  git_repo checkout -q --detach "$base"
  printf 'change\n' >>"$repo/$1"
  git_repo commit -qam "change $1"
  local head
  head=$(git_repo rev-parse HEAD)
  git_repo checkout -q --detach "$base"
  git_repo merge -q --no-ff --no-edit "$head"
}
scope_result push "$WORK_DIR/no-checkout"
[[ "$scope_changed" == true ]] || fail 'push does not run the cache smoke'
pr_merge Cargo.lock
scope_result pull_request "$repo"
[[ "$scope_changed" == true ]] || fail 'cache-related PR change does not run the cache smoke'
pr_merge .cargo/config.toml
scope_result pull_request "$repo"
[[ "$scope_changed" == true ]] || fail 'root Cargo config PR change does not run the cache smoke'
pr_merge docs/guide.md
scope_result pull_request "$repo"
[[ "$scope_changed" == false ]] || fail 'unrelated PR change runs the cache smoke'
printf 'cache probe workflow contracts passed\n'
