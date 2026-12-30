#!/usr/bin/env bash
set -euo pipefail

# Contract tests for the EdgeZero deploy actions.
#
# Bash test harness with no network or live provider credentials. Every test
# runs against temp dirs and fake binaries, so it is safe in CI and locally.

REPO_ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../../.." && pwd)
WORK_DIR=$(mktemp -d)
readonly REPO_ROOT WORK_DIR
readonly ACTIONS_DIR="$REPO_ROOT/.github/actions"
readonly CORE_SCRIPTS="$ACTIONS_DIR/deploy-core/scripts"
trap 'rm -rf "$WORK_DIR"' EXIT

# shellcheck source=harness.sh
source "$ACTIONS_DIR/deploy-core/tests/harness.sh"

# ---------------------------------------------------------------------------
# validate-inputs.sh — provider-neutral input validation
# ---------------------------------------------------------------------------
# Runs validate-inputs in a clean environment. Inputs are supplied by the
# caller through the VALIDATE_* variables (all optional; sane defaults below).
run_validate_inputs() {
  local state_dir
  state_dir=$(mktemp -d "$WORK_DIR/validate.XXXXXX")
  env -i PATH="$PATH" \
    EDGEZERO__ADAPTER="${VALIDATE_ADAPTER:-fastly}" \
    EDGEZERO__BUILD__CACHE="${VALIDATE_CACHE:-false}" \
    EDGEZERO__BUILD__MODE="${VALIDATE_BUILD_MODE:-auto}" \
    EDGEZERO__BUILD__ARGS="${VALIDATE_BUILD_ARGS:-[]}" \
    EDGEZERO__DEPLOY__ARGS="${VALIDATE_DEPLOY_ARGS:-[]}" \
    EDGEZERO__DEPLOY__FLAGS="${VALIDATE_DEPLOY_FLAGS:-[]}" \
    EDGEZERO__PROVIDER__ENV_CLEAR="${VALIDATE_PROVIDER_ENV_CLEAR:-[]}" \
    EDGEZERO__DEPLOY__ARG_ALLOW="${VALIDATE_ALLOW:-}" \
    EDGEZERO__DEPLOY__TO="${VALIDATE_DEPLOY_TO:-production}" \
    EDGEZERO__ACTION__STATE_DIR="$state_dir" \
    GITHUB_OUTPUT="$state_dir/output.txt" \
    bash "$CORE_SCRIPTS/validate-inputs.sh"
}

test_validate_inputs() {
  section "validate-inputs"
  VALIDATE_ADAPTER=fastly assert_succeeds "accepts a well-formed adapter" run_validate_inputs
  VALIDATE_ADAPTER=FASTLY assert_fails "rejects a malformed adapter" run_validate_inputs
  VALIDATE_CACHE=maybe assert_fails "rejects a non-boolean cache" run_validate_inputs
  VALIDATE_DEPLOY_TO=staging assert_succeeds "accepts deploy-to=staging" run_validate_inputs
  VALIDATE_DEPLOY_TO=production assert_succeeds "accepts deploy-to=production" run_validate_inputs
  VALIDATE_DEPLOY_TO=Staging assert_fails "rejects a misspelled deploy-to (typo -> no silent prod)" run_validate_inputs
  VALIDATE_DEPLOY_ARGS='["--comment","hi"]' VALIDATE_ALLOW='--comment=' \
    assert_succeeds "allows a value-taking allowlisted deploy-arg (--comment value)" run_validate_inputs
  VALIDATE_DEPLOY_ARGS='["--comment=hi"]' VALIDATE_ALLOW='--comment=' \
    assert_succeeds "allows the --comment=value form too" run_validate_inputs
  VALIDATE_DEPLOY_ARGS='["--service-id","x"]' VALIDATE_ALLOW='--comment=' \
    assert_fails "rejects a non-allowlisted deploy-arg (--service-id)" run_validate_inputs
  # A BOOLEAN allowlisted flag must NOT consume a following token — otherwise the
  # token rides into the provider argv unchecked. The trailing token is validated on
  # its own pass and rejected because it is not allowlisted.
  VALIDATE_DEPLOY_ARGS='["--dry-run","--service-id"]' VALIDATE_ALLOW='--dry-run' \
    assert_fails "a boolean allowlisted flag does not smuggle the next token" run_validate_inputs
  VALIDATE_DEPLOY_ARGS='["--dry-run"]' VALIDATE_ALLOW='--dry-run' \
    assert_succeeds "a bare boolean allowlisted flag is accepted" run_validate_inputs
  VALIDATE_DEPLOY_ARGS='["--dry-run=x"]' VALIDATE_ALLOW='--dry-run' \
    assert_fails "a boolean allowlisted flag given a value is rejected" run_validate_inputs
  VALIDATE_DEPLOY_ARGS='"not-an-array"' assert_fails "rejects non-array deploy-args" run_validate_inputs
  VALIDATE_BUILD_ARGS='[1,2]' assert_fails "rejects non-string build-args" run_validate_inputs
}

# ---------------------------------------------------------------------------
# build-app-cli artifact-name — never usable as a path traversal
# ---------------------------------------------------------------------------
check_artifact_name() {
  # Run validate_artifact_name from build-app-cli's common.sh in a subshell.
  bash -c 'source "$1"; validate_artifact_name "$2"' _ \
    "$ACTIONS_DIR/build-app-cli/scripts/common.sh" "$1"
}

test_artifact_name() {
  section "build-app-cli artifact-name"
  assert_succeeds "accepts a conservative artifact name" check_artifact_name "edgezero-cli.v1"
  assert_fails "rejects path traversal ('../x')" check_artifact_name "../x"
  assert_fails "rejects path separators ('a/b')" check_artifact_name "a/b"
  assert_fails "rejects a leading dot" check_artifact_name ".hidden"
  assert_fails "rejects an empty name" check_artifact_name ""
}

# ---------------------------------------------------------------------------
# build-app-cli reset_owned_dir — never rm -rf outside the action-owned temp root
# ---------------------------------------------------------------------------
check_owned_dir() {
  bash -c 'source "$1"; reset_owned_dir "$2" "$3"' _ \
    "$ACTIONS_DIR/build-app-cli/scripts/common.sh" "$1" "$2"
}

test_owned_dir_confinement() {
  section "build-app-cli owned-dir confinement"
  local temp_root="$WORK_DIR/temproot"
  mkdir -p "$temp_root"
  assert_succeeds "recreates a dir beneath the temp root" \
    check_owned_dir "$temp_root/build" "$temp_root"
  # An inherited value pointing at the checkout must be refused, not deleted.
  assert_fails "refuses a dir outside the temp root (would delete the checkout)" \
    check_owned_dir "$WORK_DIR/not-temp" "$temp_root"
  assert_fails "refuses a traversal path" \
    check_owned_dir "$temp_root/../escape" "$temp_root"
  # Prove the refusal did not delete anything.
  mkdir -p "$WORK_DIR/not-temp"
  check_owned_dir "$WORK_DIR/not-temp" "$temp_root" >/dev/null 2>&1 || true
  if [[ -d "$WORK_DIR/not-temp" ]]; then
    pass "the refused directory still exists (nothing was removed)"
  else
    fail "the refused directory was deleted"
  fi
}

# ---------------------------------------------------------------------------
# download-app-cli — app-cli-bin confinement + unsafe archive rejection
# ---------------------------------------------------------------------------
check_cli_bin() {
  bash -c 'source "$1"; validate_cli_bin "$2"' _ "$CORE_SCRIPTS/common.sh" "$1"
}

check_tarball() {
  bash -c 'source "$1"; assert_safe_tarball "$2"' _ "$CORE_SCRIPTS/common.sh" "$1"
}

test_cli_bin_confinement() {
  section "download-app-cli app-cli-bin + archive safety"
  assert_succeeds "accepts a bare app-cli-bin" check_cli_bin "myapp-cli"
  assert_fails "rejects a traversal app-cli-bin ('../../outside/tool')" check_cli_bin "../../outside/tool"
  assert_fails "rejects an app-cli-bin with a separator" check_cli_bin "sub/tool"
  assert_fails "rejects an empty app-cli-bin" check_cli_bin ""

  # A tar carrying a symlink member must be refused before extraction.
  local evil="$WORK_DIR/evil"
  mkdir -p "$evil/stage"
  ln -sf /etc/passwd "$evil/stage/pwned"
  tar -C "$evil/stage" -cf "$evil/evil.tar" pwned 2>/dev/null
  assert_fails "refuses an archive containing a symlink member" check_tarball "$evil/evil.tar"

  # A well-formed archive is accepted.
  local good="$WORK_DIR/good"
  mkdir -p "$good/stage"
  echo x >"$good/stage/myapp-cli"
  printf '{}' >"$good/stage/app-cli-meta.json"
  tar -C "$good/stage" -cf "$good/good.tar" myapp-cli app-cli-meta.json
  assert_succeeds "accepts a well-formed archive" check_tarball "$good/good.tar"
}

# ---------------------------------------------------------------------------
# run-app-cli.sh — provider-neutral invocation and trust boundary
# ---------------------------------------------------------------------------
test_invoke_app_cli() {
  section "provider-neutral application CLI invocation"
  local dir="$WORK_DIR/invoke-core" cli="$WORK_DIR/invoke-core/app-cli"
  local args="$dir/args.nul" clear="$dir/clear.nul" allow="$dir/allow.nul"
  local actual="$dir/actual.nul" seen="$dir/seen.txt" output="$dir/output"
  mkdir -p "$dir/work"
  cat >"$cli" <<'CLI'
#!/usr/bin/env bash
printf '%s\0' "$@" >"$ACTUAL_ARGV"
{
  printf 'token=%s\n' "${SYNTHETIC_TOKEN:-ABSENT}"
  printf 'endpoint=%s\n' "${SYNTHETIC_ENDPOINT:-ABSENT}"
  printf 'manifest=%s\n' "${EDGEZERO_MANIFEST:-ABSENT}"
  printf 'selector=%s\n' "${EDGEZERO__STORES__KV__CACHE__NAME:-ABSENT}"
  printf 'adapter-extra=%s\n' "${EDGEZERO__LOGGING__SYNTHETIC_MODE:-ABSENT}"
  printf 'private=%s\n' "${EDGEZERO__PRIVATE:-ABSENT}"
  printf 'pwd=%s\n' "$PWD"
  if grep -qx 'mutation-attempted=true' "$GITHUB_OUTPUT"; then
    printf 'mutation-before-cli=yes\n'
  else
    printf 'mutation-before-cli=no\n'
  fi
} >"$SEEN_ENV"
exit "${SYNTHETIC_EXIT:-0}"
CLI
  chmod +x "$cli"
  printf '%s\0' deploy --adapter synthetic '' $'line one\nline two' '*' >"$args"
  printf '%s\0' SYNTHETIC_TOKEN SYNTHETIC_ENDPOINT >"$clear"
  printf '%s\0' EDGEZERO__LOGGING__SYNTHETIC_MODE >"$allow"
  : >"$output"

  run_invoke() {
    local provider_json="${1:-}"
    local selector_name="${3:-EDGEZERO__STORES__KV__CACHE__NAME}"
    [[ -n "$provider_json" ]] || provider_json='{"SYNTHETIC_TOKEN":"typed token"}'
    env ACTUAL_ARGV="$actual" SEEN_ENV="$seen" GITHUB_OUTPUT="$output" \
      EDGEZERO__ACTION__WORKSPACE="$dir" \
      EDGEZERO__APP__CLI__PATH="$cli" EDGEZERO__APP__CLI__ARGS_FILE="$args" \
      EDGEZERO__APP__CLI__MUTATES=true EDGEZERO__PROJECT__WORKING_DIRECTORY="$dir/work" \
      EDGEZERO__PROJECT__MANIFEST_PATH="$dir/work/edgezero.toml" \
      EDGEZERO__PROVIDER__ENV_CLEAR_FILE="$clear" \
      EDGEZERO__PUBLIC_RUNTIME_ENV_ALLOW_FILE="$allow" \
      EDGEZERO__PROVIDER__ENV="$provider_json" \
      SYNTHETIC_TOKEN=inherited SYNTHETIC_ENDPOINT=https://inherited.invalid \
      "$selector_name=physical-cache" \
      EDGEZERO__LOGGING__SYNTHETIC_MODE=enabled EDGEZERO__PRIVATE=hidden \
      SYNTHETIC_EXIT="${2:-0}" "$CORE_SCRIPTS/run-app-cli.sh" >/dev/null 2>&1
  }

  assert_succeeds "invokes a synthetic adapter CLI" run_invoke
  assert_succeeds "preserves the exact NUL-delimited argv" cmp -s "$args" "$actual"
  assert_succeeds "imports only the typed provider credential" grep -qx 'token=typed token' "$seen"
  assert_succeeds "clears inherited provider aliases" grep -qx 'endpoint=ABSENT' "$seen"
  assert_succeeds "exports the selected manifest" grep -qx "manifest=$dir/work/edgezero.toml" "$seen"
  assert_succeeds "preserves canonical store selectors" grep -qx 'selector=physical-cache' "$seen"
  assert_fails "rejects non-canonical store selector names before scrubbing" \
    run_invoke '{"SYNTHETIC_TOKEN":"typed token"}' 0 EDGEZERO__Stores__KV__CACHE__NAME
  assert_succeeds "preserves provider-declared public runtime names" grep -qx 'adapter-extra=enabled' "$seen"
  assert_succeeds "scrubs action-private EDGEZERO variables" grep -qx 'private=ABSENT' "$seen"
  assert_succeeds "runs from the requested working directory" grep -qx "pwd=$dir/work" "$seen"
  assert_succeeds "publishes mutation-attempted before invoking the CLI" grep -qx 'mutation-before-cli=yes' "$seen"

  assert_fails "rejects a provider name outside the provider clear-list" \
    run_invoke '{"UNDECLARED_TOKEN":"x"}'
  assert_fails "rejects a provider value containing LF" \
    run_invoke "$(jq -nc '{SYNTHETIC_TOKEN:"a\nb"}')"
  printf '%s' unterminated >"$args"
  assert_fails "rejects an unterminated argv file" run_invoke
  printf '%s\0' deploy >"$args"
  local rc=0
  run_invoke '{"SYNTHETIC_TOKEN":"ok"}' 42 || rc=$?
  assert_equals "propagates the application CLI exit status" 42 "$rc"

  local outside="$WORK_DIR/outside-cli"
  cp "$cli" "$outside"
  chmod +x "$outside"
  assert_fails "rejects a CLI outside the action workspace" \
    env EDGEZERO__ACTION__WORKSPACE="$dir" EDGEZERO__APP__CLI__PATH="$outside" \
    EDGEZERO__APP__CLI__ARGS_FILE="$args" EDGEZERO__APP__CLI__MUTATES=false \
    "$CORE_SCRIPTS/run-app-cli.sh"
}

# ---------------------------------------------------------------------------
# download-app-cli.sh — self-describing artifact
# ---------------------------------------------------------------------------
# Builds a fake artifact tar (binary + app-cli-meta.json) and asserts download-cli
# extracts it and surfaces the metadata.
test_download_cli_metadata() {
  section "download-app-cli metadata"
  # download-app-cli.sh checks require_linux_x86_64 (it runs the Linux artifact's
  # --help), so main() only completes on a Linux x86-64 runner. CI's static-checks
  # job is Linux and exercises it for real.
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64 | Linux-amd64) ;;
    *)
      skip "download-app-cli metadata (non-Linux runner)"
      return
      ;;
  esac

  local artifact_dir="$WORK_DIR/artifact"
  local stage_dir="$artifact_dir/stage"
  mkdir -p "$stage_dir"

  cat >"$stage_dir/myapp-cli" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF
  chmod +x "$stage_dir/myapp-cli"
  printf '{"app-cli-bin":"myapp-cli","app-cli-version":"1.2.3","app-cli-package":"myapp-cli"}\n' \
    >"$stage_dir/app-cli-meta.json"
  tar -C "$stage_dir" -cf "$artifact_dir/app-cli.tar" myapp-cli app-cli-meta.json

  local output_file="$WORK_DIR/download-output.txt"
  if env -i PATH="$PATH" \
    EDGEZERO__APP__CLI__ARTIFACT_DIR="$artifact_dir" \
    EDGEZERO__ACTION__TOOL_ROOT="$WORK_DIR/tools" \
    GITHUB_OUTPUT="$output_file" \
    GITHUB_PATH="$WORK_DIR/download-path.txt" \
    bash "$CORE_SCRIPTS/download-app-cli.sh" >/dev/null 2>&1; then
    if grep -qx 'app-cli-bin=myapp-cli' "$output_file" && grep -qx 'app-cli-version=1.2.3' "$output_file"; then
      pass "extracts the tar and reads app-cli-meta.json"
    else
      fail "download-app-cli did not surface the expected metadata"
    fi
    # The ABSOLUTE path output is what lets callers dodge PATH shadowing.
    if grep -qx "app-cli-path=$WORK_DIR/tools/bin/myapp-cli" "$output_file"; then
      pass "emits the absolute app-cli-path"
    else
      fail "download-app-cli did not emit app-cli-path"
    fi
    # It must NOT prepend the app-bin dir to PATH: an app CLI legitimately named
    # after a tool the action shells out to (e.g. `jq`) would otherwise shadow it.
    if [[ ! -s "$WORK_DIR/download-path.txt" ]] || ! grep -q '/tools/bin' "$WORK_DIR/download-path.txt"; then
      pass "does not prepend the app-bin dir to PATH"
    else
      fail "download-app-cli prepended the app-bin dir to GITHUB_PATH (can shadow jq etc.)"
    fi
  else
    fail "download-app-cli failed to execute"
  fi
}

hash_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

make_fastly_release_fixture() {
  local dir="$1"
  rm -rf "$dir"
  mkdir -p "$dir/release/cli" "$dir/release/package" "$dir/release/adapter" "$dir/cli"
  cat >"$dir/cli/app-cli" <<'CLI'
#!/usr/bin/env bash
exit 0
CLI
  chmod +x "$dir/cli/app-cli"
  printf '{"app-cli-bin":"app-cli","app-cli-version":"1.2.3","app-cli-package":"app-cli"}\n' \
    >"$dir/cli/app-cli-meta.json"
  tar -C "$dir/cli" -czf "$dir/release/cli/app-cli.tar.gz" app-cli app-cli-meta.json
  printf 'immutable-fastly-package\n' >"$dir/release/package/app.tar.gz"
  printf '[app]\nname = "demo"\n[adapters.fastly.adapter]\nmanifest = "adapter/fastly.toml"\n[adapters.spin.adapter]\nmanifest = "adapter/spin.toml"\n' \
    >"$dir/release/edgezero.toml"
  printf 'manifest_version = 3\nname = "demo"\n' >"$dir/release/adapter/fastly.toml"
  jq -n \
    --arg revision "$(printf 'a%.0s' {1..40})" \
    --arg cli "$(hash_file "$dir/release/cli/app-cli.tar.gz")" \
    --arg package "$(hash_file "$dir/release/package/app.tar.gz")" \
    --arg edgezero "$(hash_file "$dir/release/edgezero.toml")" \
    --arg adapter "$(hash_file "$dir/release/adapter/fastly.toml")" \
    '{format:1,lifecycle_protocol:1,source_revision:$revision,adapter:"fastly",app_cli:{path:"cli/app-cli.tar.gz",sha256:$cli},package:{path:"package/app.tar.gz",sha256:$package},manifests:{edgezero:{path:"edgezero.toml",sha256:$edgezero},adapter:{path:"adapter/fastly.toml",sha256:$adapter}}}' \
    >"$dir/release/release.json"
  tar -C "$dir/release" -czf "$dir/app-release.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  hash_file "$dir/app-release.tar.gz" >"$dir/app-release.sha256"
}

test_fastly_application_release() {
  section "Fastly immutable application release"
  local dir="$WORK_DIR/fastly-release"
  local prepare="$ACTIONS_DIR/release-core/scripts/prepare-release.sh"
  make_fastly_release_fixture "$dir"
  local out="$dir/out.txt" root="$dir/extracted"
  local expected_revision
  expected_revision=$(printf 'a%.0s' {1..40})
  local EDGEZERO__APP__RELEASE__EXPECTED_SOURCE_REVISION="$expected_revision"
  local EDGEZERO__APP__RELEASE__EXPECTED_ADAPTER=fastly
  local EDGEZERO__APP__RELEASE__EXPECTED_LIFECYCLE_PROTOCOL=1
  export EDGEZERO__APP__RELEASE__EXPECTED_SOURCE_REVISION
  export EDGEZERO__APP__RELEASE__EXPECTED_ADAPTER
  export EDGEZERO__APP__RELEASE__EXPECTED_LIFECYCLE_PROTOCOL

  assert_succeeds "a strict release archive verifies and extracts" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/app-release.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(cat "$dir/app-release.sha256")" \
    EDGEZERO__APP__RELEASE__EXPECTED_SOURCE_REVISION="$expected_revision" \
    EDGEZERO__APP__RELEASE__ROOT="$root" GITHUB_OUTPUT="$out" bash "$prepare"
  local root_real
  root_real=$(realpath "$root")
  assert_succeeds "release preparation emits its confined root" \
    grep -qx "release-root=$root_real" "$out"
  assert_succeeds "release preparation emits the verified package digest" \
    grep -qx "package-digest=$(hash_file "$dir/release/package/app.tar.gz")" "$out"
  assert_succeeds "release preparation emits the bundled application manifest" \
    grep -qx "application-manifest=$root_real/edgezero.toml" "$out"
  assert_succeeds "release preparation emits the bundled adapter manifest" \
    grep -qx "adapter-manifest=$root_real/adapter/fastly.toml" "$out"
  assert_succeeds "release preparation emits the exact CLI archive" \
    grep -qx "app-cli-archive=$root_real/cli/app-cli.tar.gz" "$out"
  assert_succeeds "release preparation emits the pinned source revision" \
    grep -qx "source-revision=$expected_revision" "$out"

  assert_fails_with "release preparation rejects a mismatched selected source revision" \
    "does not match expected-source-revision" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/app-release.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(cat "$dir/app-release.sha256")" \
    EDGEZERO__APP__RELEASE__EXPECTED_SOURCE_REVISION="$(printf 'b%.0s' {1..40})" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/wrong-revision" bash "$prepare"

  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64 | Linux-amd64)
      assert_succeeds "the exact app CLI archive recorded by the release extracts" \
        env EDGEZERO__APP__CLI__ARCHIVE="$root/cli/app-cli.tar.gz" \
        EDGEZERO__ACTION__TOOL_ROOT="$dir/tools" GITHUB_OUTPUT="$dir/cli-out" \
        bash "$CORE_SCRIPTS/download-app-cli.sh"
      ;;
    *) skip "release-recorded application CLI extraction (non-Linux runner)" ;;
  esac

  assert_fails "a missing release archive is rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE= \
    EDGEZERO__APP__RELEASE__SHA256="$(cat "$dir/app-release.sha256")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/missing-archive" bash "$prepare"
  assert_fails "a missing release digest is rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/app-release.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256= \
    EDGEZERO__APP__RELEASE__ROOT="$dir/missing-digest" bash "$prepare"

  assert_fails "outer release digest mismatch is rejected before extraction" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/app-release.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(printf '0%.0s' {1..64})" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/bad-digest" bash "$prepare"

  cp -R "$dir/release" "$dir/extra-release-root"
  printf 'extra\n' >"$dir/extra-release-root/extra"
  tar -C "$dir/extra-release-root" -czf "$dir/extra-release.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml extra
  assert_fails "an extra release member is rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/extra-release.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/extra-release.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/extra-root" bash "$prepare"

  mkdir -p "$dir/unsafe-dir"
  printf 'escape\n' >"$dir/unsafe-member"
  tar -C "$dir/unsafe-dir" -czf "$dir/unsafe-release.tar.gz" ../unsafe-member
  assert_fails "an unsafe traversing release member is rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/unsafe-release.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/unsafe-release.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/unsafe-root" bash "$prepare"

  make_fastly_release_fixture "$dir/link"
  rm "$dir/link/release/adapter/fastly.toml"
  ln -s ../edgezero.toml "$dir/link/release/adapter/fastly.toml"
  tar -C "$dir/link/release" -czf "$dir/link/link.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  assert_fails "a symlink release member is rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/link/link.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/link/link.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/link/root" bash "$prepare"

  make_fastly_release_fixture "$dir/missing"
  tar -C "$dir/missing/release" -czf "$dir/missing/missing.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml
  assert_fails "a recorded release member missing from the archive is rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/missing/missing.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/missing/missing.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/missing/root" bash "$prepare"

  make_fastly_release_fixture "$dir/invalid"
  jq '.unexpected = true' "$dir/invalid/release/release.json" \
    >"$dir/invalid/release/release.invalid.json"
  mv "$dir/invalid/release/release.invalid.json" "$dir/invalid/release/release.json"
  tar -C "$dir/invalid/release" -czf "$dir/invalid/invalid.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  assert_fails "invalid release metadata is rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/invalid/invalid.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/invalid/invalid.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/invalid/root" bash "$prepare"

  make_fastly_release_fixture "$dir/duplicate"
  awk '{ print; if ($0 ~ /"format": 1,/) print "  \"format\": 1," }' \
    "$dir/duplicate/release/release.json" >"$dir/duplicate/release/release.duplicate.json"
  mv "$dir/duplicate/release/release.duplicate.json" "$dir/duplicate/release/release.json"
  tar -C "$dir/duplicate/release" -czf "$dir/duplicate/duplicate.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  assert_fails "duplicate release metadata fields are rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/duplicate/duplicate.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/duplicate/duplicate.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/duplicate/root" bash "$prepare"

  make_fastly_release_fixture "$dir/duplicate-empty-first"
  jq -c . "$dir/duplicate-empty-first/release/release.json" |
    sed 's/"app_cli":/"app_cli":{},"app_cli":/' \
      >"$dir/duplicate-empty-first/release/release.duplicate.json"
  mv "$dir/duplicate-empty-first/release/release.duplicate.json" \
    "$dir/duplicate-empty-first/release/release.json"
  tar -C "$dir/duplicate-empty-first/release" \
    -czf "$dir/duplicate-empty-first/duplicate.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  assert_fails_with "an empty object cannot hide a duplicate release metadata field" \
    "duplicate field" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/duplicate-empty-first/duplicate.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/duplicate-empty-first/duplicate.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/duplicate-empty-first/root" bash "$prepare"
  assert_fails "duplicate metadata is rejected before creating the release root" \
    test -e "$dir/duplicate-empty-first/root"

  make_fastly_release_fixture "$dir/duplicate-array-first"
  jq -c . "$dir/duplicate-array-first/release/release.json" |
    sed 's/"app_cli":/"app_cli":[],"app_cli":/' \
      >"$dir/duplicate-array-first/release/release.duplicate.json"
  mv "$dir/duplicate-array-first/release/release.duplicate.json" \
    "$dir/duplicate-array-first/release/release.json"
  tar -C "$dir/duplicate-array-first/release" \
    -czf "$dir/duplicate-array-first/duplicate.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  assert_fails_with "an empty array cannot hide a duplicate release metadata field" \
    "duplicate field" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/duplicate-array-first/duplicate.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/duplicate-array-first/duplicate.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/duplicate-array-first/root" bash "$prepare"

  make_fastly_release_fixture "$dir/duplicate-empty-last"
  jq -c . "$dir/duplicate-empty-last/release/release.json" |
    sed 's/}$/,"app_cli":{}}/' \
      >"$dir/duplicate-empty-last/release/release.duplicate.json"
  mv "$dir/duplicate-empty-last/release/release.duplicate.json" \
    "$dir/duplicate-empty-last/release/release.json"
  tar -C "$dir/duplicate-empty-last/release" \
    -czf "$dir/duplicate-empty-last/duplicate.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  assert_fails_with "a trailing empty object is also rejected as a duplicate field" \
    "duplicate field" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/duplicate-empty-last/duplicate.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/duplicate-empty-last/duplicate.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/duplicate-empty-last/root" bash "$prepare"

  make_fastly_release_fixture "$dir/float-format"
  jq -c . "$dir/float-format/release/release.json" |
    sed 's/"format":1/"format":1.0/' \
      >"$dir/float-format/release/release.float.json"
  mv "$dir/float-format/release/release.float.json" \
    "$dir/float-format/release/release.json"
  tar -C "$dir/float-format/release" -czf "$dir/float-format/float.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  assert_fails_with "release format must use the exact integer JSON representation" \
    "unsupported format" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/float-format/float.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/float-format/float.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/float-format/root" bash "$prepare"

  make_fastly_release_fixture "$dir/missing-lifecycle-protocol"
  jq 'del(.lifecycle_protocol)' "$dir/missing-lifecycle-protocol/release/release.json" \
    >"$dir/missing-lifecycle-protocol/release/release.invalid.json"
  mv "$dir/missing-lifecycle-protocol/release/release.invalid.json" \
    "$dir/missing-lifecycle-protocol/release/release.json"
  tar -C "$dir/missing-lifecycle-protocol/release" \
    -czf "$dir/missing-lifecycle-protocol/invalid.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  assert_fails_with "release metadata requires a lifecycle protocol" \
    "lifecycle_protocol" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/missing-lifecycle-protocol/invalid.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/missing-lifecycle-protocol/invalid.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/missing-lifecycle-protocol/root" bash "$prepare"

  make_fastly_release_fixture "$dir/string-lifecycle-protocol"
  jq '.lifecycle_protocol = "1"' "$dir/string-lifecycle-protocol/release/release.json" \
    >"$dir/string-lifecycle-protocol/release/release.invalid.json"
  mv "$dir/string-lifecycle-protocol/release/release.invalid.json" \
    "$dir/string-lifecycle-protocol/release/release.json"
  tar -C "$dir/string-lifecycle-protocol/release" \
    -czf "$dir/string-lifecycle-protocol/invalid.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  assert_fails_with "release lifecycle protocol must be an integer" \
    "lifecycle_protocol" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/string-lifecycle-protocol/invalid.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/string-lifecycle-protocol/invalid.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/string-lifecycle-protocol/root" bash "$prepare"

  make_fastly_release_fixture "$dir/unsupported-lifecycle-protocol"
  jq '.lifecycle_protocol = 2' "$dir/unsupported-lifecycle-protocol/release/release.json" \
    >"$dir/unsupported-lifecycle-protocol/release/release.invalid.json"
  mv "$dir/unsupported-lifecycle-protocol/release/release.invalid.json" \
    "$dir/unsupported-lifecycle-protocol/release/release.json"
  tar -C "$dir/unsupported-lifecycle-protocol/release" \
    -czf "$dir/unsupported-lifecycle-protocol/invalid.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  assert_fails_with "unsupported release lifecycle protocols are rejected" \
    "lifecycle protocol" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/unsupported-lifecycle-protocol/invalid.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/unsupported-lifecycle-protocol/invalid.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/unsupported-lifecycle-protocol/root" bash "$prepare"
  assert_fails "invalid lifecycle protocols are rejected before creating the release root" \
    test -e "$dir/unsupported-lifecycle-protocol/root"

  make_fastly_release_fixture "$dir/inner"
  printf 'tampered\n' >>"$dir/inner/release/package/app.tar.gz"
  tar -C "$dir/inner/release" -czf "$dir/inner/tampered.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  assert_fails "an inner release digest mismatch is rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/inner/tampered.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/inner/tampered.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/inner/root" bash "$prepare"

  make_fastly_release_fixture "$dir/cli-digest"
  printf 'tampered\n' >>"$dir/cli-digest/release/cli/app-cli.tar.gz"
  tar -C "$dir/cli-digest/release" -czf "$dir/cli-digest/tampered.tar.gz" \
    release.json cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml
  assert_fails "an app CLI digest mismatch is rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE="$dir/cli-digest/tampered.tar.gz" \
    EDGEZERO__APP__RELEASE__SHA256="$(hash_file "$dir/cli-digest/tampered.tar.gz")" \
    EDGEZERO__APP__RELEASE__ROOT="$dir/cli-digest/root" bash "$prepare"
}

# ---------------------------------------------------------------------------
# wrapper validate.sh — the per-wrapper input validation (now scripts, not inline
# YAML, so it is shellcheck'd AND testable). GitHub does not enforce
# `required: true`, so these guards are the real gate.
# ---------------------------------------------------------------------------
test_wrapper_validate() {
  section "wrapper validate.sh"

  # deploy-fastly: immutable release + token presence, service-id format, then it delegates
  # to the real engine validate-inputs.sh — so the success case runs end to end
  # (the engine needs a supported runner + adapter).
  local dfl="$ACTIONS_DIR/deploy-fastly/scripts/validate.sh"
  run_dfl() {
    env EDGEZERO__APP__RELEASE__ARCHIVE_PRESENT="${A:-true}" \
      EDGEZERO__APP__RELEASE__SHA256_PRESENT="${H:-true}" \
      EDGEZERO__FASTLY__API_TOKEN_PRESENT="${T:-true}" \
      EDGEZERO__FASTLY__SERVICE_ID="${S-svc1}" \
      EDGEZERO__ADAPTER=fastly EDGEZERO__RUNNER__OS=Linux EDGEZERO__RUNNER__ARCH=X64 \
      EDGEZERO__ACTION__STATE_DIR="$WORK_DIR/dfl-state" \
      GITHUB_OUTPUT="$WORK_DIR/dfl-out.txt" \
      bash "$dfl"
  }
  assert_succeeds "deploy-fastly: well-formed inputs pass" run_dfl
  S='Svc123ABC' assert_succeeds "deploy-fastly: mixed alphanumeric service-id is accepted" run_dfl
  A=false assert_fails "deploy-fastly: missing release archive is rejected" run_dfl
  H=false assert_fails "deploy-fastly: missing release digest is rejected" run_dfl
  T=false assert_fails "deploy-fastly: missing token (by presence) is rejected" run_dfl
  S='bad id!' assert_fails "deploy-fastly: malformed service-id is rejected" run_dfl
  S='svc_1' assert_fails "deploy-fastly: service-id with underscore is rejected" run_dfl
  S='svc-1' assert_fails "deploy-fastly: service-id with hyphen is rejected" run_dfl
  S='' assert_fails "deploy-fastly: empty service-id is rejected" run_dfl

  # config-push-fastly: artifact + token presence, deploy-to fail-closed.
  local cpf="$ACTIONS_DIR/config-push-fastly/scripts/validate.sh"
  run_cpf() {
    env EDGEZERO__APP__RELEASE__ARCHIVE_PRESENT="${A:-true}" \
      EDGEZERO__APP__RELEASE__SHA256_PRESENT="${H:-true}" \
      EDGEZERO__FASTLY__API_TOKEN_PRESENT="${T:-true}" \
      EDGEZERO__DEPLOY__TO="${D:-production}" \
      EDGEZERO__CONFIG_PUSH__APP_CONFIG_PRESENT="${C:-true}" \
      EDGEZERO__CONFIG_PUSH__APP_CONFIG_INLINE_PRESENT="${I:-false}" \
      EDGEZERO__CONFIG_PUSH__KEY="${K:-}" bash "$cpf"
  }
  assert_succeeds "config-push: production passes" run_cpf
  D=staging assert_succeeds "config-push: staging passes" run_cpf
  D=Staging assert_fails "config-push: a deploy-to typo is rejected (no silent prod)" run_cpf
  A=false assert_fails "config-push: missing release archive is rejected" run_cpf
  H=false assert_fails "config-push: missing release digest is rejected" run_cpf
  C=false I=false assert_fails "config-push: neither typed config input is rejected" run_cpf
  C=true I=true assert_fails "config-push: both typed config inputs are rejected" run_cpf
  K=custom-key assert_fails "config-push: deprecated key input is rejected" run_cpf
  # Healthcheck + rollback require the same immutable release and alphanumeric ID.
  local hc="$ACTIONS_DIR/healthcheck-fastly/scripts/validate.sh"
  assert_succeeds "healthcheck: release and mixed alphanumeric ID pass" \
    env EDGEZERO__APP__RELEASE__ARCHIVE_PRESENT=true EDGEZERO__APP__RELEASE__SHA256_PRESENT=true \
    EDGEZERO__FASTLY__SERVICE_ID=Svc123ABC bash "$hc"
  assert_fails "healthcheck: underscore service-id is rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE_PRESENT=true EDGEZERO__APP__RELEASE__SHA256_PRESENT=true \
    EDGEZERO__FASTLY__SERVICE_ID=svc_1 bash "$hc"
  local rb="$ACTIONS_DIR/rollback-fastly/scripts/validate.sh"
  assert_fails "rollback: missing release is rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE_PRESENT=false EDGEZERO__APP__RELEASE__SHA256_PRESENT=true \
    EDGEZERO__FASTLY__SERVICE_ID=Svc123 bash "$rb"
  assert_fails "rollback: hyphen service-id is rejected" \
    env EDGEZERO__APP__RELEASE__ARCHIVE_PRESENT=true EDGEZERO__APP__RELEASE__SHA256_PRESENT=true \
    EDGEZERO__FASTLY__SERVICE_ID=svc-1 bash "$rb"
}

# ---------------------------------------------------------------------------
# resolve_app_cli — invoke the absolute path, so a `fastly`-named app CLI is not
# shadowed by the provider CLI the install step prepends to PATH.
# ---------------------------------------------------------------------------
test_resolve_app_cli() {
  section "app-cli resolution (PATH shadowing)"
  local resolved
  resolved=$(EDGEZERO__APP__CLI__PATH=/opt/tools/bin/fastly EDGEZERO__APP__CLI__BIN=fastly \
    bash -c "source '$CORE_SCRIPTS/common.sh'; resolve_app_cli")
  assert_equals "prefers the absolute path when set" "/opt/tools/bin/fastly" "$resolved"

  resolved=$(EDGEZERO__APP__CLI__BIN=myapp-cli \
    bash -c "source '$CORE_SCRIPTS/common.sh'; resolve_app_cli")
  assert_equals "falls back to the bare name when no path is given" "myapp-cli" "$resolved"

  assert_fails "fails when neither is set" \
    bash -c "source '$CORE_SCRIPTS/common.sh'; resolve_app_cli"
}

# ---------------------------------------------------------------------------
# versions.json — pinned Fastly CLI metadata
# ---------------------------------------------------------------------------
# The pinned Fastly version must agree with .tool-versions and the checksum
# must be a well-formed SHA-256 (replaces the old Python metadata check).
check_fastly_versions() {
  command -v jq >/dev/null 2>&1 || return 0
  local versions_json="$ACTIONS_DIR/deploy-fastly/versions.json"
  local pinned tool_versions_entry checksum
  pinned=$(jq -er '.fastly.version' "$versions_json")
  tool_versions_entry=$(awk '$1 == "fastly" { print $2 }' "$REPO_ROOT/.tool-versions")
  [[ "$pinned" == "$tool_versions_entry" ]] || return 1
  checksum=$(jq -er '.fastly.linux_amd64.sha256' "$versions_json")
  [[ ${#checksum} -eq 64 && "$checksum" =~ ^[0-9a-f]+$ ]]
}

test_fastly_versions() {
  section "Fastly versions.json"
  assert_succeeds "pinned version matches .tool-versions and sha256 is well-formed" check_fastly_versions
}

# ---------------------------------------------------------------------------
# cleanup.sh — it runs `rm -rf`, so confinement is the whole contract
# ---------------------------------------------------------------------------
# Print the lines of the step whose `- ` header contains "$2", from that header
# up to (but not including) the next top-level step.
step_block() {
  awk -v want="$2" '
    /^    - / { inb = (index($0, want) > 0) }
    inb { print }
  ' "$1"
}

# Print the label of every `run:` step in <file> that fails to blank BOTH BASH_ENV
# and ENV. Enumerated from the YAML (step boundary `^    - `, same as step_block), so
# a newly-added run step is covered automatically — no whitelist to fall behind.
run_steps_missing_env_scrub() {
  awk '
    function flush() {
      if (has_run && !(has_bash && has_env)) print label
      has_run = 0; has_bash = 0; has_env = 0
    }
    /^    - / { flush(); label = $0 }
    /^[[:space:]]*run:/ { has_run = 1 }
    /^[[:space:]]*BASH_ENV: ""[[:space:]]*$/ { has_bash = 1 }
    /^[[:space:]]*ENV: ""[[:space:]]*$/ { has_env = 1 }
    END { flush() }
  ' "$1"
}

# Print the label of every `run:` step that does not explicitly replace every
# shipped Fastly environment alias. FASTLY_API_TOKEN may be blank or populated
# from the action's typed input; every other alias must be blank. This prevents
# a caller's job-level Fastly configuration from changing provider behavior.
run_steps_missing_fastly_env_boundary() {
  local file=$1 label block alias missing
  while IFS= read -r label; do
    block=$(step_block "$file" "$label")
    grep -qE '^[[:space:]]*run:' <<<"$block" || continue

    missing=false
    grep -qE '^[[:space:]]*FASTLY_API_TOKEN:' <<<"$block" || missing=true
    for alias in \
      FASTLY_SERVICE_ID FASTLY_TOKEN FASTLY_KEY FASTLY_API_KEY \
      FASTLY_AUTH_TOKEN FASTLY_API_ENDPOINT FASTLY_ENDPOINT FASTLY_API_URL \
      FASTLY_PROFILE FASTLY_SERVICE_NAME FASTLY_DEBUG FASTLY_DEBUG_MODE \
      FASTLY_CONFIG_FILE FASTLY_CARGO_PROFILE FASTLY_HOME; do
      grep -qE "^[[:space:]]*${alias}: \"\"[[:space:]]*$" <<<"$block" || missing=true
    done
    [[ "$missing" == false ]] || printf '%s\n' "$label"
  done < <(sed -n 's/^    - name: //p' "$file")
}

test_workspace_step_scrub() {
  section "workspace steps scrub credentials"
  # The prepare/cleanup steps run before validation, so — like every other step —
  # they MUST blank the shipped aliases and BASH_ENV. Otherwise an inherited token
  # plus a checkout-controlled BASH_ENV runs code with the token before the body.
  # ENUMERATE every run: step from each action's YAML — not a hardcoded whitelist —
  # and require each to blank BOTH BASH_ENV and ENV. A whitelist hides the gap when a
  # NEW run step forgets the blanking; enumerating fails CI for it. bash/sh source
  # those channels at startup, before a step's script can scrub, so a caller's job env
  # could otherwise run code with a provider token in scope.
  local a p missing
  for a in build-app-cli deploy-fastly healthcheck-fastly rollback-fastly config-push-fastly \
    package-application-release-fastly require-github-environment set-workspace-version \
    finish-release verify-release-tag; do
    p="$ACTIONS_DIR/$a/action.yml"
    missing=$(run_steps_missing_env_scrub "$p")
    assert_equals "$a: every run: step blanks BASH_ENV and ENV" "" "$missing"
  done


  # Fastly lifecycle actions must replace the whole Fastly environment surface
  # in every shell step. Typed credentials are installed only in the step that
  # needs them; ambient service IDs, endpoints, profiles, and tokens stay inert.
  for a in deploy-fastly healthcheck-fastly rollback-fastly config-push-fastly \
    package-application-release-fastly require-github-environment set-workspace-version \
    finish-release verify-release-tag; do
    p="$ACTIONS_DIR/$a/action.yml"
    missing=$(run_steps_missing_fastly_env_boundary "$p")
    assert_equals "$a: every run: step replaces all Fastly environment aliases" "" "$missing"
  done

  # The credential-scrubbing steps ADDITIONALLY blank the shipped FASTLY_API_TOKEN
  # alias: prepare/cleanup, and the build-app-cli compile/publish/cleanup steps, run
  # before (or without) the deploy's typed-credential import, so an inherited raw
  # token must not survive into them.
  local block
  for a in build-app-cli deploy-fastly healthcheck-fastly rollback-fastly config-push-fastly; do
    p="$ACTIONS_DIR/$a/action.yml"
    block=$(step_block "$p" "Prepare action workspace")
    assert_succeeds "$a: prepare step blanks FASTLY_API_TOKEN" grep -qF 'FASTLY_API_TOKEN: ""' <<<"$block"
  done
  local step
  for step in "Compile application CLI package" "Publish CLI outputs" "Cleanup workspace"; do
    block=$(step_block "$ACTIONS_DIR/build-app-cli/action.yml" "$step")
    assert_succeeds "build-app-cli: '$step' blanks FASTLY_API_TOKEN" grep -qF 'FASTLY_API_TOKEN: ""' <<<"$block"
  done
}

test_workspace_isolation() {
  section "per-invocation workspace isolation"
  # Each action must mint a UNIQUE per-invocation root (mktemp -d) so two
  # concurrent invocations in one job never share fixed temp paths — otherwise one
  # could overwrite the other's CLI/state/flags and run them with the wrong token.
  local a p
  for a in build-app-cli deploy-fastly healthcheck-fastly rollback-fastly config-push-fastly; do
    p="$ACTIONS_DIR/$a/action.yml"
    assert_succeeds "$a: mints its workspace via the shared prepare-workspace.sh" \
      grep -qF 'deploy-core/scripts/prepare-workspace.sh' "$p"
    assert_fails "$a: leaves no fixed runner.temp/edgezero path" \
      grep -qE 'runner\.temp \}\}/edgezero-' "$p"
    assert_succeeds "$a: cleanup removes the workspace root" \
      grep -qF 'EDGEZERO__ACTION__WORKSPACE:' "$p"
  done

  # prepare-workspace.sh mints a validated mktemp -d root under RUNNER_TEMP. The
  # root is validated SEPARATELY (a masked mktemp failure would publish an empty
  # root, escaping RUNNER_TEMP).
  local prep="$CORE_SCRIPTS/prepare-workspace.sh"
  assert_succeeds "prepare-workspace mints a mktemp -d root" grep -qF 'mktemp -d' "$prep"
  assert_succeeds "prepare-workspace validates the root before publishing" \
    grep -qF 'could not create the action workspace' "$prep"
  local prt="$WORK_DIR/prep-rt" pout="$WORK_DIR/prep-out" minted
  rm -rf "$prt"
  mkdir -p "$prt"
  : >"$pout"
  RUNNER_TEMP="$prt" GITHUB_OUTPUT="$pout" bash "$prep"
  minted=$(sed -n 's/^root=//p' "$pout")
  assert_succeeds "prepare-workspace publishes a real dir under RUNNER_TEMP" \
    bash -c "[ -d '$minted' ] && case '$minted' in '$prt'/*) exit 0;; *) exit 1;; esac"

  # cleanup.sh actually removes EDGEZERO__ACTION__WORKSPACE (confined to RUNNER_TEMP).
  local rt="$WORK_DIR/ws-clean" ws
  rm -rf "$rt"
  mkdir -p "$rt"
  ws=$(mktemp -d "$rt/edgezero.XXXXXX")
  touch "$ws/file"
  RUNNER_TEMP="$rt" EDGEZERO__ACTION__WORKSPACE="$ws" bash "$CORE_SCRIPTS/cleanup.sh" >/dev/null 2>&1
  assert_fails "cleanup removes the per-invocation workspace" test -d "$ws"
  # ...but refuses a workspace OUTSIDE RUNNER_TEMP (same confinement as the rest).
  local outside="$WORK_DIR/ws-outside"
  rm -rf "$outside"
  mkdir -p "$outside"
  RUNNER_TEMP="$rt" EDGEZERO__ACTION__WORKSPACE="$outside" bash "$CORE_SCRIPTS/cleanup.sh" >/dev/null 2>&1
  assert_succeeds "cleanup refuses a workspace outside RUNNER_TEMP" test -d "$outside"
}

# The standalone Spin operator's lifecycle suite uses Python, outside deployment
# action tooling. Admit only its exact file-backed unittest command in test.yml;
# inline programs, other workflows, installers and appended commands stay banned.
filter_loader_unit_tests() {
  local allowed_workflow="$1" embedded_language=py"thon"
  local approved_command="${embedded_language}3 -m unittest discover -s examples/geo-spin-loader -p test_load.py"
  local entry remainder candidate_command
  while IFS= read -r entry; do
    if [[ "$entry" == "$allowed_workflow":* ]]; then
      remainder=${entry#"$allowed_workflow":}
      candidate_command=${remainder#*:}
      candidate_command=${candidate_command#"${candidate_command%%[![:space:]]*}"}
      if [[ "$candidate_command" == "$approved_command" ]]; then
        continue
      fi
    fi
    printf '%s\n' "$entry"
  done
}

unapproved_ci_commands() {
  local allowed_workflow="$1" embedded_language=py"thon"
  shift
  local command_pattern="(^|[[:space:]|;&])(${embedded_language}3?|pip3?|pipx)([[:space:]]|$)"
  grep -REn --include='*.sh' --include='*.yml' -E "$command_pattern" "$@" |
    grep -vE ':[0-9]+:[[:space:]]*#' |
    filter_loader_unit_tests "$allowed_workflow" || true
}

test_standalone_loader_ci_tool_exception() {
  section "standalone loader unittest command exception"
  local fixture="$WORK_DIR/ci-tool-policy" embedded_language=py"thon" installer=pi"p3" heredoc_marker=P"Y"
  local approved_command="${embedded_language}3 -m unittest discover -s examples/geo-spin-loader -p test_load.py"
  local variant actual
  mkdir -p "$fixture"
  printf '    %s\n' "$approved_command" > "$fixture/test.yml"
  actual=$(unapproved_ci_commands "$fixture/test.yml" "$fixture")
  assert_equals "exact standalone lifecycle command is admitted" "" "$actual"
  for variant in \
    "$approved_command --failfast" \
    "$approved_command; true" \
    "$approved_command && true" \
    "$approved_command # appended comment" \
    "${embedded_language}3 -c pass" \
    "${embedded_language}3 - <<'${heredoc_marker}'" \
    "$installer install package"; do
    printf '    %s\n' "$variant" > "$fixture/test.yml"
    actual=$(unapproved_ci_commands "$fixture/test.yml" "$fixture")
    assert_equals "non-approved command remains rejected: $variant" "$fixture/test.yml:1:    $variant" "$actual"
  done
  printf '    %s\n' "$approved_command" > "$fixture/test.yml"
  printf '    %s\n' "$approved_command" > "$fixture/other.yml"
  actual=$(unapproved_ci_commands "$fixture/test.yml" "$fixture")
  assert_equals "another workflow cannot use the exception" "$fixture/other.yml:1:    $approved_command" "$actual"
  rm "$fixture/other.yml"
  printf '    %s\n' "$approved_command" > "$fixture/action.sh"
  actual=$(unapproved_ci_commands "$fixture/test.yml" "$fixture")
  assert_equals "action scripts cannot use the exception" "$fixture/action.sh:1:    $approved_command" "$actual"
}

# ---------------------------------------------------------------------------
# common.sh github_api and warning
# ---------------------------------------------------------------------------
# Calls a common.sh function in a child shell, with the fake curl first on PATH.
# GH_* variables override the API settings for a single call. The API URL does
# not resolve, so a call that somehow reached the real curl would go nowhere.
github_api_env() {
  # shellcheck disable=SC2016  # "$1" and "$@" expand in the child shell
  env PATH="$GH_DIR/bin:$PATH" \
    RUNNER_TEMP="$GH_DIR" \
    FAKE_GH_DIR="$GH_DIR/canned" \
    FAKE_GH_LOG="$GH_DIR/log" \
    EDGEZERO__GITHUB__API_URL="${GH_API_URL-https://api.github.test}" \
    EDGEZERO__GITHUB__REPOSITORY="${GH_REPOSITORY-o/r}" \
    EDGEZERO__GITHUB__TOKEN="${GH_TOKEN_VALUE-test-token}" \
    bash -c 'source "$1"; shift; "$@"' _ "$CORE_SCRIPTS/common.sh" "$@"
}

# Prints the exit status of a github_api call, then what it wrote to stdout.
github_api_result() {
  local status=0 body
  body=$(github_api_env github_api "$@" 2>/dev/null) || status=$?
  printf '%s %s' "$status" "$body"
}

test_github_api() {
  section "github_api"
  local GH_DIR
  GH_DIR=$(mktemp -d "$WORK_DIR/github-api.XXXXXX")
  link_fake_github_curl "$GH_DIR/bin" || return 0
  : >"$GH_DIR/log"

  local canned="$GH_DIR/canned"
  fake_github_response "$canned" GET repos/o/r/found 200 '{"name":"found"}'
  fake_github_response "$canned" GET repos/o/r/gone 404 '{"message":"Not Found"}'
  fake_github_response "$canned" GET repos/o/r/rejected 422 '{"message":"Unprocessable"}'
  fake_github_response "$canned" GET repos/o/r/denied 403 '{"message":"Forbidden"}'
  fake_github_response "$canned" GET repos/o/r/bad-gateway 502 '<html><body>502 Bad Gateway</body></html>'
  fake_github_response "$canned" POST repos/o/r/pulls 201 '{"number":1}'
  printf '7' >"$canned/$(fake_github_key GET repos/o/r/down).exit"

  assert_equals "200 prints the body and returns 0" \
    '0 {"name":"found"}' "$(github_api_result GET found)"
  assert_equals "404 returns 4" \
    '4 {"message":"Not Found"}' "$(github_api_result GET gone)"
  assert_equals "422 returns 5" \
    '5 {"message":"Unprocessable"}' "$(github_api_result GET rejected)"
  assert_fails_with "403 fails naming the status" \
    "::error::GitHub API GET denied failed with HTTP 403" \
    github_api_env github_api GET denied
  assert_fails_with "a curl exit of 7 fails" \
    "::error::GitHub API GET down failed: curl exited 7" \
    github_api_env github_api GET down
  assert_equals "a failure names GitHub's message after the status" \
    "::error::GitHub API GET denied failed with HTTP 403: Forbidden" \
    "$(github_api_env github_api GET denied 2>&1 >/dev/null)"
  assert_equals "a failure with an HTML body names only the status" \
    "::error::GitHub API GET bad-gateway failed with HTTP 502" \
    "$(github_api_env github_api GET bad-gateway 2>&1 >/dev/null)"
  assert_equals "github_error_text joins the message and the errors' messages on one line" \
    'Validation Failed: body is too long; second line' \
    "$(github_api_env github_error_text \
      <<<'{"message":"Validation Failed","errors":[{"message":"body is too long"},"second\nline",{"code":"missing"}]}')"
  assert_equals "github_error_text prints nothing for a body that is not a JSON object" "" \
    "$(github_api_env github_error_text <<<'[{"message":"in an array"}]')$(github_api_env github_error_text <<<'Bad Gateway')"

  : >"$GH_DIR/log"
  printf '{"title":"Release"}' >"$GH_DIR/body.json"
  local posted
  posted=$(github_api_result POST pulls "$GH_DIR/body.json")
  assert_equals "POST sends the body file" \
    $'0 {"number":1}\nPOST https://api.github.test/repos/o/r/pulls {"title":"Release"}' \
    "$posted"$'\n'"$(grep '^POST ' "$GH_DIR/log")"
  assert_equals "the token goes only to standard input" \
    "" "$(grep -E '^(ARGV-LEAK|NO-AUTH)$' "$GH_DIR/log" || true)"

  : >"$GH_DIR/log"
  GH_TOKEN_VALUE=$'bad\nInjected: header' assert_fails_with \
    "a line-breaking token fails" "github-token must be non-empty and contain no line breaks" \
    github_api_env github_api GET found
  GH_REPOSITORY='o/r/extra' assert_fails_with \
    "a bad repository fails" "repository must use owner/name form" \
    github_api_env github_api GET found
  GH_API_URL='http://api.github.test' assert_fails_with \
    "a non-https API URL fails" "api-url must be an https URL" \
    github_api_env github_api GET found
  assert_equals "a line-breaking token, a bad repository or a non-https API URL fails before curl runs" \
    "" "$(cat "$GH_DIR/log")"

  : >"$GH_DIR/log"
  GH_API_URL='' github_api_result GET found >/dev/null
  assert_equals "default API URL is https://api.github.com" \
    'GET https://api.github.com/repos/o/r/found' "$(cat "$GH_DIR/log")"

  : >"$GH_DIR/log"
  fake_github_response "$canned" GET meta 200 '{"ssh_keys":[]}'
  assert_equals "a path that starts with / is requested under the API root, not the repository" \
    $'0 {"ssh_keys":[]}\nGET https://api.github.test/meta' \
    "$(github_api_result GET /meta)"$'\n'"$(cat "$GH_DIR/log")"

  assert_equals "warning escapes like notice" \
    '::warning::a%0Ab' "$(github_api_env warning $'a\nb' 2>&1 >/dev/null)"
}

# A step's command may open its list item (`- run:`) or follow another key.
readonly RUN_LINE_PATTERN='^[[:space:]]*(-[[:space:]]+)?run:'

run_lines_without_script() {
  grep -nE "$RUN_LINE_PATTERN" "$@" | grep -vF '.sh' || true
}

run_lines_with_expression() {
  grep -nE "$RUN_LINE_PATTERN"'.*\$\{\{' "$@" || true
}

test_no_inline_action_scripts() {
  section "actions use script files, never inline run:"
  # Every composite `run:` must invoke a `.sh` file — no inline shell in YAML, which
  # would be neither shellcheck'd nor testable. A `run: |` block header (or any
  # `run:` line without a `.sh`) fails this.
  local p bad
  for p in "$ACTIONS_DIR"/*/action.yml; do
    bad=$(run_lines_without_script "$p")
    assert_equals "$(basename "$(dirname "$p")"): every run: invokes a .sh script" "" "$bad"
  done

  bad=$(run_lines_with_expression "$ACTIONS_DIR"/*/action.yml)
  # shellcheck disable=SC2016  # a literal expression opener, never expanded
  assert_equals 'no action run: line contains ${{' "" "$bad"

  local sample="$WORK_DIR/dash-run-action.yml"
  # shellcheck disable=SC2016
  printf '%s\n' 'runs:' '  steps:' '    - run: echo ${{ inputs.name }}' >"$sample"
  # shellcheck disable=SC2016
  assert_equals 'a dash-prefixed run: line with ${{ is caught' \
    '3:    - run: echo ${{ inputs.name }}' "$(run_lines_with_expression "$sample")"

  local embedded_language=py"thon" heredoc_marker=P"Y"
  local embedded_python_pattern="${embedded_language}3 .*<<|${embedded_language} .*<<|<<'?${heredoc_marker}'?"
  bad=$(grep -REn --include='*.sh' -E "$embedded_python_pattern" "$ACTIONS_DIR" || true)
  assert_equals "action shell scripts contain no embedded Python programs" "" "$bad"

  bad=$(unapproved_ci_commands "$REPO_ROOT/.github/workflows/test.yml" \
    "$ACTIONS_DIR" "$REPO_ROOT/.github/workflows" "$REPO_ROOT/scripts/run_coverage.sh")
  assert_equals "action and CI tooling use only approved shell tools" "" "$bad"
}

test_cleanup_confinement() {
  section "cleanup confinement"
  local temp_root="$WORK_DIR/cleanup-temp" outside="$WORK_DIR/cleanup-outside"
  mkdir -p "$temp_root/owned" "$outside/checkout"

  RUNNER_TEMP="$temp_root" EDGEZERO__ACTION__TOOL_ROOT="$temp_root/owned" \
    EDGEZERO__ACTION__STATE_DIR="" "$CORE_SCRIPTS/cleanup.sh" >/dev/null 2>&1 || true
  assert_fails "removes an action-owned dir beneath RUNNER_TEMP" test -d "$temp_root/owned"

  # The original defect: cleanup removed $EDGEZERO_FASTLY_HOME, a variable the
  # action never set — so its value could only ever be inherited. Any dir handed
  # to cleanup from outside the temp root must be refused, not deleted.
  RUNNER_TEMP="$temp_root" EDGEZERO__ACTION__TOOL_ROOT="$outside/checkout" \
    EDGEZERO__ACTION__STATE_DIR="" "$CORE_SCRIPTS/cleanup.sh" >/dev/null 2>&1 || true
  assert_succeeds "refuses a dir outside RUNNER_TEMP (the checkout survives)" test -d "$outside/checkout"

  # A symlink must not smuggle the removal out of the temp root either.
  ln -s "$outside/checkout" "$temp_root/link-out"
  RUNNER_TEMP="$temp_root" EDGEZERO__ACTION__TOOL_ROOT="$temp_root/link-out" \
    EDGEZERO__ACTION__STATE_DIR="" "$CORE_SCRIPTS/cleanup.sh" >/dev/null 2>&1 || true
  assert_succeeds "refuses a symlink pointing outside RUNNER_TEMP" test -d "$outside/checkout"

  RUNNER_TEMP="" EDGEZERO__ACTION__TOOL_ROOT="$outside/checkout" \
    assert_succeeds "no RUNNER_TEMP: removes nothing" "$CORE_SCRIPTS/cleanup.sh"
}

# ---------------------------------------------------------------------------
# validate-inputs.sh — action-owned passthrough bypasses the caller allowlist
# ---------------------------------------------------------------------------
test_deploy_args_prepend() {
  section "action-owned deploy-args prepend"
  local state="$WORK_DIR/prepend"
  local out args
  out=$(
    EDGEZERO__ACTION__STATE_DIR="$state" EDGEZERO__ADAPTER=fastly \
      EDGEZERO__DEPLOY__ARG_ALLOW="--comment=" \
      EDGEZERO__DEPLOY__ARGS='["--comment","hi"]' \
      EDGEZERO__DEPLOY__ARGS_PREPEND='["--non-interactive"]' \
      "$CORE_SCRIPTS/validate-inputs.sh"
  )
  args=$(tr '\0' '\n' <"$state/deploy-args.nul")
  # `--non-interactive` is action-owned: it is NOT caller input, so it is not
  # allowlist-checked, and it must come first.
  assert_equals "action-owned args are prepended, caller args preserved" \
    $'--non-interactive\n--comment\nhi' "$args"
  [[ -n "$out" ]] || true

  # A caller still cannot smuggle it in themselves.
  assert_fails "the caller allowlist still rejects --non-interactive from deploy-args" \
    env EDGEZERO__ACTION__STATE_DIR="$state" EDGEZERO__ADAPTER=fastly \
    EDGEZERO__DEPLOY__ARG_ALLOW="--comment=" \
    EDGEZERO__DEPLOY__ARGS='["--non-interactive"]' \
    "$CORE_SCRIPTS/validate-inputs.sh"
}

# ---------------------------------------------------------------------------
# common.sh — anchored version parsing, required inputs, private logs
# ---------------------------------------------------------------------------
test_lifecycle_helpers() {
  section "lifecycle helpers"
  # NB: sourced in subshells only — common.sh defines its own `fail`, which would
  # otherwise clobber this harness's.
  local helpers="source '$CORE_SCRIPTS/common.sh'"

  local log="$WORK_DIR/version.log"
  # An UNanchored parser reads `version=15.2.0` as 15 and `version=12abc` as 12,
  # threading a version that was never deployed into healthcheck and rollback.
  printf 'version=15.2.0\nversion=12abc\n' >"$log"
  assert_equals "a malformed version line yields nothing (never a prefix guess)" \
    "" "$(bash -c "$helpers; read_numeric_line version '$log'")"
  printf 'noise\nversion=41\nversion=42\n' >"$log"
  assert_equals "the last well-formed version line wins" \
    "42" "$(bash -c "$helpers; read_numeric_line version '$log'")"
  printf 'healthy=maybe\n' >"$log"
  assert_equals "a non-boolean verdict yields nothing" \
    "" "$(bash -c "$helpers; read_bool_line healthy '$log'")"

  # GitHub Actions does not enforce `required: true`, so these are the real guard.
  assert_fails "an empty required input is rejected" \
    bash -c "source '$CORE_SCRIPTS/common.sh'; require_input fastly-service-id ''"
  assert_fails "a required input that fails its pattern is rejected" \
    bash -c "source '$CORE_SCRIPTS/common.sh'; require_input_matching fastly-version '15.2.0' '^[0-9]+\$'"
  assert_succeeds "a well-formed required input is accepted" \
    bash -c "source '$CORE_SCRIPTS/common.sh'; require_input_matching fastly-version '42' '^[0-9]+\$'"

  # `fail` always exits 1, which erases a provider CLI's real status. Wrappers
  # use fail_with so an operator's retry/branch logic sees the true code.
  local rc=0
  bash -c "$helpers; fail_with 3 'boom'" >/dev/null 2>&1 || rc=$?
  assert_equals "fail_with preserves the tool's exit status" "3" "$rc"
  rc=0
  bash -c "$helpers; fail_with 0 'boom'" >/dev/null 2>&1 || rc=$?
  assert_equals "fail_with never turns a failure into success (0 -> 1)" "1" "$rc"
  rc=0
  bash -c "$helpers; fail_with '' 'boom'" >/dev/null 2>&1 || rc=$?
  assert_equals "fail_with rejects a blank status (-> 1)" "1" "$rc"

  # Provider CLIs print request URLs and service metadata; the log must not be
  # left behind in RUNNER_TEMP for later steps in the job to read.
  local leaked
  leaked=$(
    RUNNER_TEMP="$WORK_DIR" bash -c "
      source '$CORE_SCRIPTS/common.sh'
      new_private_log
      printf '%s\n' \"\$LIFECYCLE_LOG\"
    "
  )
  assert_fails "the private log is removed when its owner exits" test -e "$leaked"
}

# ---------------------------------------------------------------------------
# build-app-cli.sh — the toolchain search must not cross the app's Git boundary
# ---------------------------------------------------------------------------
# ---------------------------------------------------------------------------
# clear_provider_env_aliases — build-app-cli runs APP-CONTROLLED code (cargo
# build, the built CLI's --help), so every caller-named provider credential must
# be unset first. The names come from the input, so the helper is provider-neutral.
# ---------------------------------------------------------------------------
# ---------------------------------------------------------------------------
# versions.json must pin an OFFICIAL release. make-fake-fastly-env.sh repoints
# this file at a local fake archive (that is how the smoke exercises the real
# download+verify path), so running it locally dirties a tracked file. If such an
# override were ever committed, the real installer would try to fetch from a
# machine-local path — this guard fails fast instead.
# ---------------------------------------------------------------------------
test_versions_json_pins_official_release() {
  section "versions.json pins an official release"
  local vj="$ACTIONS_DIR/deploy-fastly/versions.json"
  local url verdict
  url=$(jq -r '.fastly.linux_amd64.url' "$vj")
  case "$url" in
    https://github.com/fastly/cli/releases/download/*) verdict=official ;;
    *) verdict="$url" ;;
  esac
  assert_equals "versions.json pins an official https release URL (never a local file:// override)" \
    "official" "$verdict"

  # The URL must point at the pinned VERSION: a version bump that forgets to
  # update the URL — or an URL swapped to a different build — is a real regression
  # the checksum alone would not localize.
  local version expected_tail
  version=$(jq -r '.fastly.version' "$vj")
  expected_tail="/releases/download/v${version}/fastly_v${version}_linux-amd64.tar.gz"
  case "$url" in
    *"$expected_tail") verdict=matches ;;
    *) verdict="$url" ;;
  esac
  assert_equals "versions.json URL filename embeds the pinned version" "matches" "$verdict"

  local sha
  sha=$(jq -r '.fastly.linux_amd64.sha256' "$vj")
  case "$sha" in
    [0-9a-f]*) verdict=$([ ${#sha} -eq 64 ] && echo sha256 || echo "$sha") ;;
    *) verdict="$sha" ;;
  esac
  assert_equals "versions.json pins a 64-hex SHA-256" "sha256" "$verdict"
}

# ---------------------------------------------------------------------------
# install-fastly.sh — the checksum comparison must REJECT a mismatched archive.
# The fastly-installer-check workflow exercises the POSITIVE path end-to-end
# against the real release; this pins the NEGATIVE path so inverting or deleting
# the comparison can no longer leave every job green.
# ---------------------------------------------------------------------------
test_install_fastly_checksum() {
  section "install-fastly checksum verification"
  # install-fastly.sh guards `require_linux_x86_64`, so it only runs on the Linux
  # x86-64 runner (CI's fastly-installer-check job is one).
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64 | Linux-amd64) ;;
    *)
      skip "install-fastly checksum negative (non-Linux runner)"
      return
      ;;
  esac
  local dir="$WORK_DIR/install-fastly"
  mkdir -p "$dir"
  printf '#!/bin/sh\necho fake\n' >"$dir/fastly"
  tar -C "$dir" -czf "$dir/fastly.tar.gz" fastly
  printf 'fastly 15.1.0\n' >"$dir/.tool-versions"
  # A versions.json whose pinned sha256 does NOT match the (file://-served) archive
  # must fail with a checksum-mismatch error and never extract/install.
  cat >"$dir/versions-bad.json" <<JSON
{"fastly":{"version":"15.1.0","linux_amd64":{"url":"file://$dir/fastly.tar.gz","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}}}
JSON
  assert_fails_with "a Fastly CLI checksum mismatch is rejected (never installed)" \
    "checksum mismatch" \
    env EDGEZERO__ACTION__ROOT="$dir" EDGEZERO__FASTLY__VERSIONS_JSON="$dir/versions-bad.json" \
    EDGEZERO__ACTION__TOOL_ROOT="$dir/tools" RUNNER_TEMP="$dir" \
    bash "$ACTIONS_DIR/deploy-fastly/scripts/install-fastly.sh"
}

test_clear_provider_env_aliases() {
  section "provider-env-clear scrubbing"
  local lib="$ACTIONS_DIR/build-app-cli/scripts/common.sh"

  # --- input validation must FAIL CLOSED -------------------------------------
  # A permissive parse (`jq '.[]?'`) accepts these and yields NO names, silently
  # leaving every inherited credential in scope. Each must be an error instead.
  local bad
  for bad in '"FASTLY_API_TOKEN"' '{}' 'null' '123' 'true' '"[]"'; do
    assert_fails "valid-but-not-an-array input is rejected: $bad" \
      bash -c "source '$lib'; provider_env_clear_names '$bad'"
  done
  assert_fails "invalid JSON is rejected" \
    bash -c "source '$lib'; provider_env_clear_names 'not-json'"
  assert_fails "a non-string member is rejected" \
    bash -c "source '$lib'; provider_env_clear_names '[\"OK\",42]'"
  assert_fails "an empty-string member is rejected" \
    bash -c "source '$lib'; provider_env_clear_names '[\"OK\",\"\"]'"
  assert_fails "an invalid environment variable name is rejected" \
    bash -c "source '$lib'; provider_env_clear_names '[\"not a name\"]'"
  assert_succeeds "an empty array is a no-op" \
    bash -c "source '$lib'; provider_env_clear_names '[]'"

  local names
  names=$(bash -c "source '$lib'; provider_env_clear_names '[\"A_TOKEN\",\"B_TOKEN\"]' | tr '\n' ' '")
  assert_equals "a well-formed array yields its names" "A_TOKEN B_TOKEN " "$names"

  # A JSON member with an ESCAPED control character (valid JSON, decoding to a
  # newline/NUL) must be REJECTED. Otherwise it would reach `jq -r`, split into
  # two "names" (newline) or be truncated (NUL), leaving the real variable
  # untouched. Fixtures are printf'd so this source carries no raw control chars.
  local bs=$'\\'
  printf '["A%snB"]' "$bs" >"$WORK_DIR/pec-nl.json"
  printf '["WRONG%su0000SECRET"]' "$bs" >"$WORK_DIR/pec-nul.json"
  assert_fails "an escaped newline in a name is rejected" \
    bash -c "source '$lib'; provider_env_clear_names \"\$(cat '$WORK_DIR/pec-nl.json')\""
  assert_fails "an escaped NUL in a name is rejected" \
    bash -c "source '$lib'; provider_env_clear_names \"\$(cat '$WORK_DIR/pec-nul.json')\""

  # --- the scrub must clear the credential from ANCESTOR /proc, not only $$ ----
  # A child spawned after the scrub must not find the credential in its parent's
  # (`/proc/<ppid>/environ`) environment. The re-exec (`env -u` + exec) gives the
  # script process a clean environ, so the child's parent (the script) is clean.
  # This mirrors build-app-cli.sh's arg-SENTINEL guard (an env sentinel would be
  # forgeable via job env).
  local sentinel="--edgezero-provider-env-cleared"
  local probe="$WORK_DIR/scrub-probe.sh"
  cat >"$probe" <<PROBE
#!/usr/bin/env bash
set -euo pipefail
source '$lib'
if [[ "\${1:-}" == "$sentinel" ]]; then
  shift
else
  exec_with_cleared_provider_env "\${PROBE_CLEAR:-[]}" "\$0" "$sentinel" "\$@"
fi
child() {
  local own="\${SECRET_TOKEN-unset}"
  local anc="n/a" ghenv="n/a" ghout="n/a"
  if [[ -r "/proc/\$PPID/environ" ]]; then
    local env_dump
    env_dump=\$(tr '\0' '\n' <"/proc/\$PPID/environ")
    if grep -q '^SECRET_TOKEN=' <<<"\$env_dump"; then anc="leaked"; else anc="clean"; fi
    # The GitHub file-command channels are NOT provider credentials and are never
    # named in provider-env-clear, yet their real paths must also be gone from the
    # ancestor: otherwise a build script recovers one, derives the sibling
    # GITHUB_ENV, and appends LD_PRELOAD to the real file for a later step.
    if grep -q '^GITHUB_ENV=' <<<"\$env_dump"; then ghenv="leaked"; else ghenv="clean"; fi
    if grep -q '^GITHUB_OUTPUT=' <<<"\$env_dump"; then ghout="leaked"; else ghout="clean"; fi
  fi
  printf 'own=[%s] anc=[%s] ghenv=[%s] ghout=[%s]' "\$own" "\$anc" "\$ghenv" "\$ghout"
}
export -f child
bash -c child
PROBE
  chmod +x "$probe"

  # GITHUB_ENV / GITHUB_OUTPUT are set in the environment but deliberately NOT in
  # PROBE_CLEAR — only the unconditional file-command strip can remove them.
  local scrubbed
  scrubbed=$(SECRET_TOKEN=super-secret GITHUB_ENV="$WORK_DIR/fake-github-env" \
    GITHUB_OUTPUT="$WORK_DIR/fake-github-output" \
    PROBE_CLEAR='["SECRET_TOKEN"]' bash "$probe")
  case "$scrubbed" in
    'own=[unset] anc=[clean] ghenv=[clean] ghout=[clean]' | 'own=[unset] anc=[n/a] ghenv=[n/a] ghout=[n/a]')
      assert_equals "no credential or GitHub file-command path leaks from the scrubbed ancestor" "ok" "ok" ;;
    *)
      assert_equals "no credential or GitHub file-command path leaks from the scrubbed ancestor" \
        "own=[unset] anc=[clean|n/a] ghenv=[clean|n/a] ghout=[clean|n/a]" "$scrubbed" ;;
  esac

  # An unrelated variable must survive the re-exec.
  local kept
  kept=$(SECRET_TOKEN=s KEEP_ME=kept bash -c "
    source '$lib'
    exec_with_cleared_provider_env '[\"SECRET_TOKEN\"]' /bin/bash -c 'printf \"%s\" \"\${KEEP_ME-unset}\"'")
  assert_equals "an unrelated variable survives the scrub" "kept" "$kept"

  # --- fail-closed propagation -----------------------------------------------
  # A malformed input must abort the CALLER, not just the validation subshell:
  # otherwise the caller would exec with an EMPTY strip list, running app code
  # with the credentials intact.
  local leaked
  leaked=$(SECRET_TOKEN=super-secret bash -c "source '$lib'
      exec_with_cleared_provider_env '{}' /bin/bash -c 'printf \"%s\" \"\${SECRET_TOKEN-unset}\"'" 2>/dev/null || true)
  assert_equals "a malformed input never reaches the command with credentials intact" "" "$leaked"

  # An inherited env sentinel must NOT bypass the scrub: the guard keys off an
  # ARGUMENT, so the legacy env var is inert and a malformed input still fails.
  # Assert the SCRUB VALIDATION diagnostic, not merely a non-zero exit: the script
  # would also exit later on the unset EDGEZERO__ACTION__ROOT, so a bare exit-code
  # check would pass even if the sentinel HAD bypassed validation.
  assert_fails_with "an inherited env sentinel does not bypass validation" \
    "input 'provider-env-clear' must be a JSON array" \
    env EDGEZERO__PROVIDER__ENV_CLEARED=1 EDGEZERO__PROVIDER__ENV_CLEAR='{}' \
    GITHUB_WORKSPACE="$WORK_DIR" \
    bash "$ACTIONS_DIR/build-app-cli/scripts/build-app-cli.sh"

  # The real build script must also refuse to proceed on a malformed input, and
  # do so AT THE SCRUB — before it reaches any app-controlled command.
  assert_fails_with "build-app-cli.sh fails closed on a malformed provider-env-clear" \
    "input 'provider-env-clear' must be a JSON array" \
    env EDGEZERO__PROVIDER__ENV_CLEAR='{}' GITHUB_WORKSPACE="$WORK_DIR" \
    bash "$ACTIONS_DIR/build-app-cli/scripts/build-app-cli.sh"

  # The action must `exec` the script from its run body, so no dirty wrapper-shell
  # ancestor survives for app code to walk up to. Guard against silently dropping it.
  grep -qE 'run: exec .*build-app-cli\.sh' "$ACTIONS_DIR/build-app-cli/action.yml" ||
    fail "build-app-cli action must 'exec' the build script (eliminates the dirty wrapper-shell ancestor)"

  # BASH_ENV / ENV are sourced at shell STARTUP, before the script's re-exec scrub
  # runs, so the scrub cannot clear them — they must be blanked statically in the
  # build step's `env:`. Guard against a regression that drops the static clear.
  local action_yml="$ACTIONS_DIR/build-app-cli/action.yml"
  grep -qE '^[[:space:]]+BASH_ENV: ""' "$action_yml" ||
    fail "build-app-cli build step must statically blank BASH_ENV (sourced before the scrub can run)"
  grep -qE '^[[:space:]]+ENV: ""' "$action_yml" ||
    fail "build-app-cli build step must statically blank ENV (sourced before the scrub can run)"

  # `run_untrusted` must point the GitHub Actions file-command channels away from
  # the real per-step files: an app-controlled build script could otherwise append
  # (e.g.) LD_PRELOAD to $GITHUB_ENV and have a LATER step run it with a credential
  # in scope, or forge this action's outputs via $GITHUB_OUTPUT.
  local ru_env ru_out
  ru_env="$WORK_DIR/ru-github-env"
  ru_out="$WORK_DIR/ru-github-out"
  : >"$ru_env"
  : >"$ru_out"
  GITHUB_ENV="$ru_env" GITHUB_OUTPUT="$ru_out" bash -c "
    source '$lib'
    run_untrusted /bin/bash -c 'printf \"LD_PRELOAD=/evil.so\n\" >>\"\$GITHUB_ENV\"; printf \"forged=1\n\" >>\"\$GITHUB_OUTPUT\"'
    append_output real value
  " >/dev/null 2>&1
  assert_equals "run_untrusted discards a child's GITHUB_ENV writes" "" "$(cat "$ru_env")"
  # The parent's own append_output still reaches the real file; the child's forged
  # output does not.
  assert_equals "the parent still writes real outputs while the child's are discarded" \
    "real=value" "$(cat "$ru_out")"
}

test_toolchain_boundary() {
  section "toolchain search boundary"
  # The adoption guide's layout: a deployer repo at github.workspace, with the
  # application checked out into a subdirectory. The DEPLOYER's .tool-versions
  # must never decide which Rust compiles the APPLICATION.
  local ws="$WORK_DIR/tc-workspace"
  mkdir -p "$ws/app"
  printf 'rust 1.60.0\n' >"$ws/.tool-versions"
  git -C "$ws/app" init -q 2>/dev/null || {
    skip "toolchain search boundary (git init unavailable)"
    return 0
  }
  printf 'rust 1.95.0\n' >"$ws/app/.tool-versions"

  local resolved
  resolved=$(
    bash -c "
      source '$ACTIONS_DIR/build-app-cli/scripts/build-app-cli.sh'
      resolve_rust_toolchain auto '$ws/app' '$ws' '$REPO_ROOT'
    "
  )
  assert_equals "the app's own .tool-versions wins over the deployer's" "1.95.0" "$resolved"

  # With no toolchain file in the app repo, the search must STOP at the app's
  # Git root rather than picking up the deployer's file one level up.
  rm -f "$ws/app/.tool-versions"
  local fallback
  fallback=$(
    bash -c "
      source '$ACTIONS_DIR/build-app-cli/scripts/build-app-cli.sh'
      resolve_rust_toolchain auto '$ws/app' '$ws' '$REPO_ROOT'
    "
  )
  local edgezero_rust
  edgezero_rust=$(awk '$1 == "rust" { print $2 }' "$REPO_ROOT/.tool-versions")
  assert_equals "the search stops at the app's Git root (deployer's 1.60.0 ignored)" \
    "$edgezero_rust" "$fallback"

  # An extensionless `rust-toolchain` in TOML form must resolve its channel, not
  # the literal `[toolchain]` header line. rustup accepts both forms. The fixture
  # uses the `stable` channel keyword — distinct from the `[toolchain]` header
  # (which a broken parser would return), so a pass proves the file was parsed as
  # TOML. It names a channel, not a pinned version.
  printf '[toolchain]\nchannel = "stable"\n' >"$ws/app/rust-toolchain"
  local toml_form
  toml_form=$(
    bash -c "
      source '$ACTIONS_DIR/build-app-cli/scripts/build-app-cli.sh'
      resolve_rust_toolchain auto '$ws/app' '$ws' '$REPO_ROOT'
    "
  )
  assert_equals "a TOML-form extensionless rust-toolchain resolves its channel" "stable" "$toml_form"
  # The same file must resolve identically through resolve-project.sh's copy.
  local toml_form_deploy
  toml_form_deploy=$(
    bash -c "
      source '$ACTIONS_DIR/deploy-core/scripts/resolve-project.sh'
      parse_toolchain_from_channel_file '$ws/app/rust-toolchain'
    "
  )
  assert_equals "resolve-project.sh parses the TOML-form channel too" "stable" "$toml_form_deploy"
  rm -f "$ws/app/rust-toolchain"

  # A trailing `# comment` after the channel value is valid TOML and must parse.
  printf '[toolchain]\nchannel = "stable" # pinned\n' >"$ws/app/rust-toolchain.toml"
  local commented
  commented=$(
    bash -c "
      source '$ACTIONS_DIR/build-app-cli/scripts/build-app-cli.sh'
      resolve_rust_toolchain auto '$ws/app' '$ws' '$REPO_ROOT'
    "
  )
  assert_equals "a channel with a trailing comment parses" "stable" "$commented"
  rm -f "$ws/app/rust-toolchain.toml"

  # Fail-closed: a `.tool-versions` that DECLARES `rust` but with no version is a
  # MALFORMED pin, not "unpinned". It must fail rather than fall through to the
  # deployer/repo fallback and compile with an unintended toolchain (spec §7).
  printf 'nodejs 24.12.0\nrust\n' >"$ws/app/.tool-versions"
  assert_fails_with "build-app-cli fails closed on a rust entry with no version" \
    "malformed 'rust' entry" \
    bash -c "
      source '$ACTIONS_DIR/build-app-cli/scripts/build-app-cli.sh'
      resolve_rust_toolchain auto '$ws/app' '$ws' '$REPO_ROOT'
    "
  assert_fails_with "resolve-project fails closed on a rust entry with no version" \
    "malformed 'rust' entry" \
    bash -c "
      source '$ACTIONS_DIR/deploy-core/scripts/resolve-project.sh'
      resolve_rust_toolchain auto '$ws/app' '$ws' '$REPO_ROOT'
    "
  # A `.tool-versions` WITHOUT a rust line is legitimately "unpinned here" and must
  # keep searching to the repo fallback — that is NOT a malformed file.
  printf 'nodejs 24.12.0\n' >"$ws/app/.tool-versions"
  assert_succeeds "a .tool-versions with no rust line falls through (not a failure)" \
    bash -c "
      source '$ACTIONS_DIR/build-app-cli/scripts/build-app-cli.sh'
      resolve_rust_toolchain auto '$ws/app' '$ws' '$REPO_ROOT'
    "
  rm -f "$ws/app/.tool-versions"
}

# ---------------------------------------------------------------------------
# config-push.sh — canonical KEY is selected by the deployment environment
# ---------------------------------------------------------------------------
# Runs config-push.sh against a fake app CLI that records its argv and emits the
# canonical pushed-key line. Returns the recorded argv (one arg per line).
run_config_push_argv() {
  local dir="$WORK_DIR/config-push"
  rm -rf "$dir"
  mkdir -p "$dir/bin" "$dir/app" "$dir/release"
  # A fake app CLI: record every argument, then emit the contract line so the
  # wrapper's anchored parse succeeds.
  cat >"$dir/bin/fake-cli" <<'CLI'
#!/usr/bin/env bash
printf '%s\n' "$@" >"$FAKE_ARGV_OUT"
# Capture the --app-config file's content while it still exists (the wrapper
# removes an inline temp file on exit), so a test can verify what was pushed.
prev=""
for a in "$@"; do
  if [[ "$prev" == "--app-config" ]]; then cp -f "$a" "$FAKE_ARGV_OUT.appconfig" 2>/dev/null || true; fi
  prev="$a"
done
runtime_key="${EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY:-}"
printf '%s' "$runtime_key" >"$FAKE_ARGV_OUT.runtime-key"
[[ -z "$runtime_key" || "$runtime_key" == app_config ]] || exit 2
runtime_key=app_config
echo "pushed-key=$runtime_key"
echo "pushed-store=app_config"
CLI
  chmod +x "$dir/bin/fake-cli"
  # An in-app file every call can reference (this helper recreates $dir, so the
  # fixture must live here rather than being made by the caller).
  printf 'x\n' >"$dir/app/real.toml"
  printf '[app]\nname = "demo"\n' >"$dir/release/edgezero.toml"
  # config-push enforces a committed-source guard, so the app dir must be a clean Git
  # checkout. bin/ and the argv output live in $dir, OUTSIDE $dir/app, so the fake
  # CLI's recorded-argv writes never dirty the app repo the guard inspects.
  git -C "$dir/app" init -q
  git -C "$dir/app" config user.email t@t.invalid
  git -C "$dir/app" config user.name t
  git -C "$dir/app" add -A
  git -C "$dir/app" commit -qm fixture

  : >"$dir/ghout"
  local -a key_env=(env -u EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY)
  if [[ ${CP_RUNTIME_KEY+x} == x ]]; then
    key_env=(env "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=$CP_RUNTIME_KEY")
  fi
  local rc=0
  "${key_env[@]}" PATH="$dir/bin:$PATH" FAKE_ARGV_OUT="$dir/argv.txt" GITHUB_OUTPUT="$dir/ghout" \
    EDGEZERO__APP__CLI__BIN=fake-cli \
    EDGEZERO__FASTLY__API_TOKEN=tok \
    GITHUB_WORKSPACE="$dir" \
    EDGEZERO__PROJECT__WORKING_DIRECTORY=app \
    EDGEZERO__DEPLOY__TO="${CP_DEPLOY_TO:-production}" \
    EDGEZERO__CONFIG_PUSH__STORE="${CP_STORE:-}" \
    EDGEZERO__CONFIG_PUSH__KEY="${CP_KEY:-}" \
    EDGEZERO__CONFIG_PUSH__MANIFEST="$dir/release/edgezero.toml" \
    EDGEZERO__CONFIG_PUSH__APP_CONFIG="${CP_APP_CONFIG:-}" \
    EDGEZERO__CONFIG_PUSH__APP_CONFIG_INLINE="${CP_APP_CONFIG_INLINE-greeting = \"default\"}" \
    EDGEZERO__CONFIG_PUSH__NO_ENV="${CP_NO_ENV:-false}" \
    "$ACTIONS_DIR/config-push-fastly/scripts/config-push.sh" >/dev/null 2>&1 || rc=$?
  cat "$dir/argv.txt" 2>/dev/null
  return "$rc"
}

# Run config-push.sh with a caller-supplied path; used for confinement checks.
config_push_rejects_path() {
  local var="$1" value="$2"
  local dir="$WORK_DIR/config-push"
  env "$var=$value" PATH="$dir/bin:$PATH" FAKE_ARGV_OUT="$dir/argv.txt" \
    EDGEZERO__APP__CLI__BIN=fake-cli EDGEZERO__FASTLY__API_TOKEN=tok \
    GITHUB_WORKSPACE="$dir" EDGEZERO__PROJECT__WORKING_DIRECTORY=app \
    EDGEZERO__CONFIG_PUSH__MANIFEST="$dir/release/edgezero.toml" \
    "$ACTIONS_DIR/config-push-fastly/scripts/config-push.sh"
}

test_config_push_argv() {
  section "config-push argv"

  # Production: the base subcommand, non-interactive flags, and NO --staging.
  local prod
  prod=$(run_config_push_argv)
  assert_equals "production drives 'config push --adapter fastly'" \
    $'config\npush\n--adapter\nfastly' "$(printf '%s\n' "$prod" | head -4)"
  # shellcheck disable=SC2016 # awk program, not a shell interpolation
  assert_succeeds "config push always pins the bundled release manifest" \
    awk -v manifest="$WORK_DIR/config-push/release/edgezero.toml" \
    '$0 == "--manifest" { getline; found = ($0 == manifest) } END { exit !found }' <<<"$prod"
  assert_succeeds "config push always passes one explicit typed config file" \
    grep -qx -- '--app-config' <<<"$prod"

  # Staging changes the publication target, not the config entry key.
  local staged
  staged=$(CP_DEPLOY_TO=staging run_config_push_argv)
  assert_succeeds "staging appends --staging" grep -qx -- '--staging' <<<"$staged"
  assert_succeeds "staging reports the same logical key" \
    grep -qx 'pushed-key=app_config' "$WORK_DIR/config-push/ghout"
  assert_fails "production does NOT pass --staging" grep -qx -- '--staging' <<<"$prod"

  CP_RUNTIME_KEY=publisher-selected CP_DEPLOY_TO=staging \
    assert_fails "Fastly rejects a conflicting environment KEY" run_config_push_argv

  # The managed action may select a logical store. Its deprecated key input
  # fails before the application CLI can mutate a provider store.
  local with_store
  with_store=$(CP_STORE=cfg run_config_push_argv)
  assert_succeeds "--store is threaded" grep -qx -- 'cfg' <<<"$with_store"
  CP_KEY=mykey assert_fails "deprecated key input is rejected before mutation" \
    run_config_push_argv

  # Inline config: threaded as --app-config pointing at an action-owned temp file
  # that holds exactly the supplied content (no checkout file required).
  local inline_argv
  inline_argv=$(CP_APP_CONFIG_INLINE='greeting = "hi"' run_config_push_argv)
  assert_succeeds "inline config threads --app-config" grep -qx -- '--app-config' <<<"$inline_argv"
  assert_equals "inline content is written to the file the CLI reads" \
    'greeting = "hi"' "$(cat "$WORK_DIR/config-push/argv.txt.appconfig" 2>/dev/null)"

  # A key the wrapper does not own (contains '/') must be ACCEPTED, not rejected
  # after the CLI already wrote it — Fastly constrains key length, not this charset.
  local cpdir="$WORK_DIR/config-push"
  printf '#!/usr/bin/env bash\necho "pushed-key=release/canary"\necho "pushed-store=app_config"\n' >"$cpdir/bin/fake-cli"
  chmod +x "$cpdir/bin/fake-cli"
  : >"$cpdir/ghout"
  env PATH="$cpdir/bin:$PATH" EDGEZERO__APP__CLI__BIN=fake-cli EDGEZERO__FASTLY__API_TOKEN=tok \
    GITHUB_WORKSPACE="$cpdir" EDGEZERO__PROJECT__WORKING_DIRECTORY=app \
    RUNNER_TEMP="$cpdir" GITHUB_OUTPUT="$cpdir/ghout" \
    EDGEZERO__CONFIG_PUSH__MANIFEST="$cpdir/release/edgezero.toml" \
    EDGEZERO__CONFIG_PUSH__APP_CONFIG_INLINE='x = 1' \
    "$ACTIONS_DIR/config-push-fastly/scripts/config-push.sh" >/dev/null 2>&1
  assert_succeeds "a pushed key containing '/' is accepted, not rejected post-write" \
    grep -qx 'pushed-key=release/canary' "$cpdir/ghout"

  # cd into the app dir must precede the mutation-attempted signal: a directory-
  # entry failure means the CLI was never invoked, so it must not falsely signal.
  local cp="$ACTIONS_DIR/deploy-core/scripts/run-app-cli.sh" cd_line sig_line
  # shellcheck disable=SC2016 # Match the literal variable reference in the launcher.
  cd_line=$(grep -n 'cd "$working_directory"' "$cp" | head -1 | cut -d: -f1)
  sig_line=$(grep -n 'append_output mutation-attempted' "$cp" | head -1 | cut -d: -f1)
  assert_succeeds "config-push cd precedes the mutation-attempted signal" \
    test "$cd_line" -lt "$sig_line"

  # no-env: --no-env is appended only when requested.
  local noenv_argv
  noenv_argv=$(CP_NO_ENV=true run_config_push_argv)
  assert_succeeds "no-env=true appends --no-env" grep -qx -- '--no-env' <<<"$noenv_argv"
  assert_fails "the default does NOT pass --no-env" grep -qx -- '--no-env' <<<"$prod"

  # A file path and inline content are mutually exclusive, and no-env must be a
  # boolean — both fail closed with a named diagnostic (never a silent default).
  assert_fails_with "app-config and app-config-inline are mutually exclusive" \
    "exactly one" \
    env PATH="$WORK_DIR/config-push/bin:$PATH" EDGEZERO__APP__CLI__BIN=fake-cli EDGEZERO__FASTLY__API_TOKEN=tok \
    GITHUB_WORKSPACE="$WORK_DIR/config-push" EDGEZERO__PROJECT__WORKING_DIRECTORY=app \
    EDGEZERO__CONFIG_PUSH__MANIFEST="$WORK_DIR/config-push/release/edgezero.toml" \
    EDGEZERO__CONFIG_PUSH__APP_CONFIG=real.toml EDGEZERO__CONFIG_PUSH__APP_CONFIG_INLINE='x = 1' \
    "$ACTIONS_DIR/config-push-fastly/scripts/config-push.sh"
  assert_fails_with "one typed config input is required" \
    "exactly one" \
    env PATH="$WORK_DIR/config-push/bin:$PATH" EDGEZERO__APP__CLI__BIN=fake-cli EDGEZERO__FASTLY__API_TOKEN=tok \
    GITHUB_WORKSPACE="$WORK_DIR/config-push" EDGEZERO__PROJECT__WORKING_DIRECTORY=app \
    EDGEZERO__CONFIG_PUSH__MANIFEST="$WORK_DIR/config-push/release/edgezero.toml" \
    EDGEZERO__CONFIG_PUSH__APP_CONFIG='' EDGEZERO__CONFIG_PUSH__APP_CONFIG_INLINE='' \
    "$ACTIONS_DIR/config-push-fastly/scripts/config-push.sh"
  assert_fails_with "an invalid no-env value is rejected" \
    "input 'no-env' must be" \
    env PATH="$WORK_DIR/config-push/bin:$PATH" EDGEZERO__APP__CLI__BIN=fake-cli EDGEZERO__FASTLY__API_TOKEN=tok \
    GITHUB_WORKSPACE="$WORK_DIR/config-push" EDGEZERO__PROJECT__WORKING_DIRECTORY=app \
    EDGEZERO__CONFIG_PUSH__MANIFEST="$WORK_DIR/config-push/release/edgezero.toml" \
    EDGEZERO__CONFIG_PUSH__APP_CONFIG_INLINE='x = 1' \
    EDGEZERO__CONFIG_PUSH__NO_ENV=yes \
    "$ACTIONS_DIR/config-push-fastly/scripts/config-push.sh"

  # The inline temp file must NOT survive the step. new_private_log installs its
  # own EXIT trap AFTER the inline-file trap, so the cleanup must be re-installed
  # — verify nothing is left in RUNNER_TEMP on the success path AND when the CLI
  # fails and the script exits via fail_with.
  local rt="$WORK_DIR/config-push/runner-temp" scenario cli expected_status status
  cli="$WORK_DIR/config-push/bin/fake-cli"
  for scenario in success failure; do
    rm -rf "$rt"
    mkdir -p "$rt"
    if [[ "$scenario" == failure ]]; then
      cat >"$cli" <<'CLI'
#!/usr/bin/env bash
printf 'reached\n' >"$FAKE_ARGV_OUT"
exit 7
CLI
      expected_status=7
    else
      cat >"$cli" <<'CLI'
#!/usr/bin/env bash
printf 'reached\n' >"$FAKE_ARGV_OUT"
printf 'pushed-key=app_config\npushed-store=app_config\n'
CLI
      expected_status=0
    fi
    chmod +x "$cli"
    status=0
    env PATH="$WORK_DIR/config-push/bin:$PATH" FAKE_ARGV_OUT="$rt/argv.txt" \
      EDGEZERO__APP__CLI__BIN=fake-cli EDGEZERO__FASTLY__API_TOKEN=tok \
      GITHUB_WORKSPACE="$WORK_DIR/config-push" EDGEZERO__PROJECT__WORKING_DIRECTORY=app \
      RUNNER_TEMP="$rt" EDGEZERO__CONFIG_PUSH__APP_CONFIG_INLINE='a = 1' \
      EDGEZERO__CONFIG_PUSH__MANIFEST="$WORK_DIR/config-push/release/edgezero.toml" \
      "$ACTIONS_DIR/config-push-fastly/scripts/config-push.sh" >/dev/null 2>&1 || status=$?
    assert_equals "config-push reaches the CLI with the expected status ($scenario path)" \
      "$expected_status" "$status"
    assert_succeeds "the fake config-push CLI ran ($scenario path)" \
      grep -qx reached "$rt/argv.txt"
    assert_succeeds "the inline config temp file is removed ($scenario path)" \
      bash -c "! ls '$rt'/edgezero-inline-config.* >/dev/null 2>&1"
  done

  # The release is commonly downloaded under the publisher checkout. It has its
  # own digest contract and must not make a committed config file look dirty.
  local publisher="$WORK_DIR/config-push/publisher" publisher_output="$WORK_DIR/config-push/publisher-argv"
  mkdir -p "$publisher/app-release"
  printf 'greeting = "publisher"\n' >"$publisher/runtime.toml"
  git -C "$publisher" init -q
  git -C "$publisher" config user.email t@t.invalid
  git -C "$publisher" config user.name t
  git -C "$publisher" add runtime.toml
  git -C "$publisher" commit -qm config
  printf 'downloaded release\n' >"$publisher/app-release/app-release.tar.gz"
  cat >"$cli" <<'CLI'
#!/usr/bin/env bash
printf '%s\n' "$@" >"$FAKE_ARGV_OUT"
printf 'pushed-key=app_config\npushed-store=app_config\n'
CLI
  chmod +x "$cli"
  assert_succeeds "file config push ignores unrelated untracked release artifacts" \
    env PATH="$WORK_DIR/config-push/bin:$PATH" FAKE_ARGV_OUT="$publisher_output" \
    EDGEZERO__APP__CLI__BIN=fake-cli EDGEZERO__FASTLY__API_TOKEN=tok \
    GITHUB_WORKSPACE="$WORK_DIR/config-push" EDGEZERO__PROJECT__WORKING_DIRECTORY=publisher \
    EDGEZERO__CONFIG_PUSH__MANIFEST="$WORK_DIR/config-push/release/edgezero.toml" \
    EDGEZERO__CONFIG_PUSH__APP_CONFIG=runtime.toml \
    "$ACTIONS_DIR/config-push-fastly/scripts/config-push.sh"
  assert_succeeds "file config push threads the committed config path" \
    grep -qx runtime.toml "$publisher_output"

  # A bad deploy-to must fail closed, never silently push to production.
  assert_fails "a non-{production,staging} deploy-to is rejected" \
    env EDGEZERO__APP__CLI__BIN=fake-cli EDGEZERO__FASTLY__API_TOKEN=tok \
    GITHUB_WORKSPACE="$WORK_DIR/config-push" EDGEZERO__PROJECT__WORKING_DIRECTORY=app \
    EDGEZERO__DEPLOY__TO=Staging \
    "$ACTIONS_DIR/config-push-fastly/scripts/config-push.sh"

  # The application manifest is fixed by the release. Publisher-owned config
  # files remain confined to the checked-out runtime-config directory.
  local dir="$WORK_DIR/config-push"
  printf 'secret\n' >"$WORK_DIR/outside.toml"
  ln -sf "$WORK_DIR/outside.toml" "$dir/app/escape.toml"

  assert_fails "an absolute app-config path is rejected" \
    config_push_rejects_path EDGEZERO__CONFIG_PUSH__APP_CONFIG "$WORK_DIR/outside.toml"
  assert_fails "a traversal app-config path is rejected" \
    config_push_rejects_path EDGEZERO__CONFIG_PUSH__APP_CONFIG "../outside.toml"
  assert_fails "a symlink escaping app-config path is rejected" \
    config_push_rejects_path EDGEZERO__CONFIG_PUSH__APP_CONFIG "escape.toml"

  # Confinement must not over-reject: an in-app path still works.
  local ok
  ok=$(CP_APP_CONFIG=real.toml CP_APP_CONFIG_INLINE='' run_config_push_argv || true)
  assert_succeeds "an in-app config path is accepted and threaded" \
    grep -qx -- 'real.toml' <<<"$ok"
}

# ---------------------------------------------------------------------------
# resolve-project.sh — deploys require committed source
# ---------------------------------------------------------------------------
# The dirty-source guard is what makes `source-revision` honest: it is the
# revision that was DEPLOYED, so an uncommitted edit must not ship under a clean
# SHA. Modified, staged, and untracked all count as dirty.
test_dirty_source_guard() {
  section "dirty-source guard"
  local repo="$WORK_DIR/dirty-src"
  mkdir -p "$repo"
  git -C "$repo" init -q 2>/dev/null || {
    skip "dirty-source guard (git init unavailable)"
    return 0
  }
  git -C "$repo" config user.email t@t.invalid
  git -C "$repo" config user.name t
  echo one >"$repo/file.txt"
  git -C "$repo" add -A && git -C "$repo" commit -qm init

  # resolve-project.sh guards its own main(), so sourcing it just exposes the
  # guard function (no project resolution, no cargo).
  local guard="source '$CORE_SCRIPTS/resolve-project.sh'"

  assert_succeeds "a clean tree passes" \
    bash -c "$guard; assert_committed_source '$repo' app"

  echo two >>"$repo/file.txt"
  assert_fails "an unstaged modification is dirty" \
    bash -c "$guard; assert_committed_source '$repo' app"

  git -C "$repo" add -A
  assert_fails "a staged-but-uncommitted change is dirty" \
    bash -c "$guard; assert_committed_source '$repo' app"

  git -C "$repo" commit -qm two
  echo x >"$repo/untracked.txt"
  assert_fails "an untracked file is dirty (it would ship unbuilt)" \
    bash -c "$guard; assert_committed_source '$repo' app"
}

# ---------------------------------------------------------------------------
# resolve-project.sh — the cache key is exact
# ---------------------------------------------------------------------------
# The cache key decides whether a build reuses target/. If it omits an input that
# changes the artifacts, CI silently ships a stale build. Cargo.lock is only
# hashed (never parsed), so a minimal fixture proves the composition offline.
cache_key_for() {
  local ws="$WORK_DIR/cache-key"
  # NB: the output file lives OUTSIDE the fixture repo — inside it, it would be
  # an untracked file and the dirty-source guard would (correctly) reject it.
  local out="$WORK_DIR/cache-key-out.txt"
  : >"$out"
  env -i PATH="$PATH" HOME="${HOME:-/tmp}" \
    GITHUB_WORKSPACE="$ws" \
    GITHUB_OUTPUT="$out" \
    RUNNER_OS=Linux RUNNER_ARCH=X64 \
    EDGEZERO__ACTION__ROOT="$REPO_ROOT" \
    EDGEZERO__PROJECT__WORKING_DIRECTORY="${CK_WORKDIR:-app}" \
    EDGEZERO__PROJECT__RUST_TOOLCHAIN="${CK_TOOLCHAIN:-1.98.1}" \
    EDGEZERO__PROJECT__TARGET="${CK_TARGET:-wasm32-wasip1}" \
    EDGEZERO__APP__CLI__VERSION="${CK_CLI_VERSION:-1.0.0}" \
    EDGEZERO__BUILD__CACHE="${CK_CACHE:-false}" \
    EDGEZERO__BUILD__ARGS="${CK_BUILD_ARGS:-}" \
    bash "$CORE_SCRIPTS/resolve-project.sh" >/dev/null 2>&1 || return $?
  grep -oE '^cache-key=.*$' "$out" | tail -n 1 | cut -d= -f2-
}

test_cache_key() {
  section "cache key"
  local ws="$WORK_DIR/cache-key"
  mkdir -p "$ws/app/src"
  cat >"$ws/app/Cargo.toml" <<'TOML'
[package]
name = "ck-fixture"
version = "0.1.0"
edition = "2021"
TOML
  echo 'fn main() {}' >"$ws/app/src/main.rs"
  printf 'version = 3\n' >"$ws/app/Cargo.lock"
  git -C "$ws" init -q 2>/dev/null || {
    skip "cache key (git init unavailable)"
    return 0
  }
  git -C "$ws" config user.email t@t.invalid
  git -C "$ws" config user.name t
  git -C "$ws" add -A && git -C "$ws" commit -qm init

  local base
  base=$(cache_key_for) || { fail "resolve-project could not produce a cache key"; return 0; }
  [[ -n "$base" ]] || { fail "cache key is empty"; return 0; }

  assert_succeeds "the key is namespaced and carries OS+arch" \
    grep -qE '^edgezero-deploy-Linux-X64-' <<<"$base"

  # Each input that changes the artifacts must change the key.
  assert_fails "a different toolchain changes the key" \
    bash -c "[[ '$(CK_TOOLCHAIN=1.60.0 cache_key_for)' == '$base' ]]"
  assert_fails "a different target changes the key" \
    bash -c "[[ '$(CK_TARGET=wasm32-unknown-unknown cache_key_for)' == '$base' ]]"
  assert_fails "a different app-CLI version changes the key" \
    bash -c "[[ '$(CK_CLI_VERSION=2.0.0 cache_key_for)' == '$base' ]]"
  # Different build-args (e.g. --features) build different target/ contents, so they
  # must not share a key.
  assert_fails "different build-args change the key" \
    bash -c "[[ '$(CK_BUILD_ARGS='--features extra' cache_key_for)' == '$base' ]]"

  # Nested workspaces at the SAME revision with identical lockfiles/toolchains must
  # NOT collide: a second workspace at a different path gets a different key.
  mkdir -p "$ws/app-b/src"
  cat >"$ws/app-b/Cargo.toml" <<'TOML'
[package]
name = "ck-fixture-b"
version = "0.1.0"
edition = "2021"
TOML
  echo 'fn main() {}' >"$ws/app-b/src/main.rs"
  cp "$ws/app/Cargo.lock" "$ws/app-b/Cargo.lock"
  git -C "$ws" add -A && git -C "$ws" commit -qm add-second-workspace
  assert_fails "a second workspace at a different path does NOT share the key" \
    bash -c "[[ '$(CK_WORKDIR=app-b cache_key_for)' == '$(cache_key_for)' ]]"

  # Sanitize-collision guard: `apps/api` and `apps-api` both sanitize to `apps-api`,
  # so a sanitized workspace component would give them the SAME key. The hashed
  # identity must keep them distinct.
  mkdir -p "$ws/apps/api/src" "$ws/apps-api/src"
  printf '[package]\nname = "ck-nested"\nversion = "0.1.0"\nedition = "2021"\n' >"$ws/apps/api/Cargo.toml"
  printf '[package]\nname = "ck-flat"\nversion = "0.1.0"\nedition = "2021"\n' >"$ws/apps-api/Cargo.toml"
  echo 'fn main() {}' >"$ws/apps/api/src/main.rs"
  echo 'fn main() {}' >"$ws/apps-api/src/main.rs"
  cp "$ws/app/Cargo.lock" "$ws/apps/api/Cargo.lock"
  cp "$ws/app/Cargo.lock" "$ws/apps-api/Cargo.lock"
  git -C "$ws" add -A && git -C "$ws" commit -qm add-collision-workspaces
  assert_fails "apps/api and apps-api do NOT collide on the cache key" \
    bash -c "[[ '$(CK_WORKDIR=apps/api cache_key_for)' == '$(CK_WORKDIR=apps-api cache_key_for)' ]]"

  # The lockfile hash is the point: new deps must not reuse an old target/.
  printf 'version = 3\n# changed\n' >"$ws/app/Cargo.lock"
  git -C "$ws" add -A && git -C "$ws" commit -qm lockfile-change
  assert_fails "a changed Cargo.lock busts the key (no stale target/ reuse)" \
    bash -c "[[ '$(cache_key_for)' == '$base' ]]"

  # cache: true with no lockfile cannot key exactly — fail rather than guess.
  rm -f "$ws/app/Cargo.lock"
  git -C "$ws" add -A && git -C "$ws" commit -qm drop-lockfile
  if CK_CACHE=true cache_key_for >/dev/null 2>&1; then
    fail "cache=true without Cargo.lock was accepted (cannot key exactly)"
  else
    pass "cache=true without Cargo.lock is rejected"
  fi
}

# ---------------------------------------------------------------------------
# action.yml metadata — every declared output is produced by the step it names
# ---------------------------------------------------------------------------
# A declared output whose step never emits that name silently resolves to "".
# That is exactly how the app-cli-artifact rename broke the deploy wiring: the
# consumers read an output the producer no longer wrote.
#
# This resolves each `steps.<id>.outputs.<name>` to the SPECIFIC script that step
# runs, so a name emitted by some other action cannot vouch for this one. Both
# `outputs['name']` and `outputs.name` spellings are recognised — GitHub accepts
# either, so a test that only understood one would silently skip the rest.

# Echo "<step-id> <script-path>" for every step in an action.yml that runs a
# script, resolving $GITHUB_ACTION_PATH to the action's own directory.
action_step_scripts() {
  local action="$1" action_dir
  action_dir=$(dirname "$action")
  awk -v dir="$action_dir" '
    /^[[:space:]]*-[[:space:]]*name:/ { id = "" }
    /^[[:space:]]*id:[[:space:]]*/    { id = $2 }
    /^[[:space:]]*run:.*\.sh/ {
      if (id == "") next
      line = $0
      sub(/^[[:space:]]*run:[[:space:]]*/, "", line)
      sub(/^exec[[:space:]]+/, "", line)   # a run body may exec the script
      gsub(/"/, "", line)                  # strip quoting around the path
      gsub(/\$GITHUB_ACTION_PATH/, dir, line)
      gsub(/\$\{\{[^}]*\}\}/, "", line)
      print id, line
      id = ""
    }
  ' "$action"
}

# ---------------------------------------------------------------------------
# action.yml metadata — public surface is well-formed
# ---------------------------------------------------------------------------
# Pure Bash/awk (no Python, per the project's tooling rule). actionlint only
# parses composite metadata it reaches through a `uses:`, and these wrappers are
# also consumed directly by callers — so check every action.yml on its own.
#
# The duplicate-env-key case is not hypothetical: a bad edit on this branch
# defined the same key twice in one step, which YAML resolves silently to the
# last value.
# ---------------------------------------------------------------------------
# resolve-project.sh — the app REPOSITORY is the boundary, not github.workspace
# ---------------------------------------------------------------------------
# In the separate-repository layout the deployer repo IS github.workspace, so
# "inside the workspace" is not a boundary at all: a `../deployer/edgezero.toml`
# manifest, or a Cargo workspace root that `cargo locate-project` climbs into,
# would build code that `source-revision` never describes.

# Build a deployer-repo-at-the-workspace-root layout with the app checked out
# beneath it as its OWN repository. $1 is the workspace dir; when $2 is
# "capture", the deployer's Cargo workspace lists the app as a member — which is
# how `cargo locate-project --workspace` climbs out of the app repository.
make_boundary_fixture() {
  local ws="$1" mode="${2:-independent}"
  mkdir -p "$ws/app/src" "$ws/deployer"
  printf 'name = "deployer-manifest"\n' >"$ws/deployer/edgezero.toml"

  if [[ "$mode" == "capture" ]]; then
    printf '[workspace]\nmembers = ["app"]\nresolver = "2"\n' >"$ws/Cargo.toml"
    # A member of the parent workspace: no [workspace] of its own.
    printf '[package]\nname = "bnd-fixture"\nversion = "0.1.0"\nedition = "2021"\n' >"$ws/app/Cargo.toml"
  else
    # Its own workspace root, so cargo stops inside the app repository.
    printf '[package]\nname = "bnd-fixture"\nversion = "0.1.0"\nedition = "2021"\n\n[workspace]\n' >"$ws/app/Cargo.toml"
  fi

  echo 'fn main() {}' >"$ws/app/src/main.rs"
  printf 'version = 3\n' >"$ws/app/Cargo.lock"
  printf 'name = "app-manifest"\n' >"$ws/app/edgezero.toml"

  git -C "$ws" init -q
  git -C "$ws" config user.email t@t.invalid
  git -C "$ws" config user.name t
  git -C "$ws" add -A && git -C "$ws" commit -qm deployer
  git -C "$ws/app" init -q
  git -C "$ws/app" config user.email t@t.invalid
  git -C "$ws/app" config user.name t
  git -C "$ws/app" add -A && git -C "$ws/app" commit -qm app
}

run_resolve_in() {
  local ws="$1"
  env -i PATH="$PATH" HOME="${HOME:-/tmp}" \
    GITHUB_WORKSPACE="$ws" GITHUB_OUTPUT="$WORK_DIR/boundary-out.txt" \
    RUNNER_OS=Linux RUNNER_ARCH=X64 \
    EDGEZERO__ACTION__ROOT="$REPO_ROOT" \
    EDGEZERO__PROJECT__WORKING_DIRECTORY=app \
    EDGEZERO__PROJECT__RUST_TOOLCHAIN=1.98.1 \
    EDGEZERO__PROJECT__TARGET=wasm32-wasip1 \
    EDGEZERO__PROJECT__MANIFEST="${BND_MANIFEST:-}" \
    bash "$CORE_SCRIPTS/resolve-project.sh"
}

test_app_repo_boundary() {
  section "app repository boundary"
  local ok="$WORK_DIR/bnd-ok"
  mkdir -p "$ok"
  git -C "$ok" init -q 2>/dev/null || {
    skip "app repository boundary (git init unavailable)"
    return 0
  }
  rm -rf "$ok"
  mkdir -p "$ok"
  make_boundary_fixture "$ok" independent

  # The boundary must not over-reject a legitimate app.
  assert_succeeds "an app that owns its workspace resolves" run_resolve_in "$ok"
  BND_MANIFEST=edgezero.toml \
    assert_succeeds "the app's own manifest is accepted" run_resolve_in "$ok"

  # Inside github.workspace, but a different repository than source-revision names.
  BND_MANIFEST=../deployer/edgezero.toml \
    assert_fails "a manifest in the deployer repo is rejected" run_resolve_in "$ok"

  # The deployer's workspace claims the app, so cargo resolves the workspace root
  # OUT of the app repository — we would build and cache the deployer's tree.
  local cap="$WORK_DIR/bnd-capture"
  mkdir -p "$cap"
  make_boundary_fixture "$cap" capture
  assert_fails "a Cargo workspace root outside the app repository is rejected" \
    run_resolve_in "$cap"
}

test_action_metadata() {
  section "action metadata"
  local action bad=0

  for action in "$ACTIONS_DIR"/*/action.yml; do
    local who; who=$(basename "$(dirname "$action")")

    # Required top-level keys.
    local key
    for key in name description runs; do
      grep -qE "^${key}:" "$action" ||
        { fail "$who action.yml has no top-level '$key:'"; bad=$((bad + 1)); }
    done

    # Every declared input needs a description — it is the public contract.
    local undescribed
    undescribed=$(awk '
      /^inputs:/ { in_inputs = 1; next }
      /^[a-z]+:/ && !/^inputs:/ { in_inputs = 0 }
      in_inputs && /^  [a-z][a-z0-9-]*:/ {
        if (name != "" && !described) print name
        name = $1; sub(/:$/, "", name); described = 0
      }
      in_inputs && /^    description:/ { described = 1 }
      END { if (name != "" && !described) print name }
    ' "$action")
    if [[ -n "$undescribed" ]]; then
      fail "$who has inputs without a description: $(tr '\n' ' ' <<<"$undescribed")"
      bad=$((bad + 1))
    fi

    # A key defined twice in ONE step's env: YAML keeps the last silently.
    local dupes
    dupes=$(awk '
      /^    - name:/ { delete seen; next }
      /^      env:/ { in_env = 1; next }
      /^      [a-z]+:/ { in_env = 0 }
      in_env && /^        [A-Za-z_][A-Za-z0-9_]*:/ {
        k = $1; sub(/:$/, "", k)
        if (k in seen) print k
        seen[k] = 1
      }
    ' "$action" | sort -u)
    if [[ -n "$dupes" ]]; then
      fail "$who defines the same env key twice in one step: $(tr '\n' ' ' <<<"$dupes")"
      bad=$((bad + 1))
    fi
  done

  [[ "$bad" -eq 0 ]] && pass "every action.yml declares a well-formed public surface"
}

test_action_output_contracts() {
  section "action output contracts"
  local action missing=0 checked=0

  for action in "$ACTIONS_DIR"/*/action.yml; do
    local name_of; name_of=$(basename "$(dirname "$action")")
    local scripts; scripts=$(action_step_scripts "$action")

    local ref step_id out_name script emitted
    # Both spellings: steps.<id>.outputs['<name>'] and steps.<id>.outputs.<name>
    while IFS= read -r ref; do
      [[ -n "$ref" ]] || continue
      step_id=${ref%% *}
      out_name=${ref##* }
      checked=$((checked + 1))

      script=$(awk -v want="$step_id" '$1 == want { $1 = ""; sub(/^ /, ""); print; exit }' <<<"$scripts")
      if [[ -z "$script" ]]; then
        # actions/cache declares cache-hit itself, not through a local script.
        # Ref pinning is enforced separately; accept only this documented output.
        if [[ "$out_name" == cache-hit ]]; then
          if ! command -v yq >/dev/null 2>&1; then
            fail "yq v4 is required to check $name_of output '$out_name'"
            missing=$((missing + 1))
            continue
          fi
          local output_action
          output_action=$(STEP_ID="$step_id" yq -r '.runs.steps[] | select(.id == strenv(STEP_ID)) | .uses' "$action")
          case "${output_action%@*}" in actions/cache | actions/cache/restore) continue ;; esac
        fi
        fail "$name_of output '$out_name' names step '$step_id', which runs no script"
        missing=$((missing + 1))
        continue
      fi
      if [[ ! -f "$script" ]]; then
        fail "$name_of step '$step_id' points at a missing script: $script"
        missing=$((missing + 1))
        continue
      fi
      # The named step's own script must emit it, or delegate to a shared core
      # script that emits it as part of the same invocation.
      emitted=$(grep -oE "append_output ${out_name}( |\$)" "$script" || true)
      if [[ -z "$emitted" ]] && grep -q 'run-app-cli\.sh' "$script"; then
        emitted=$(grep -oE "append_output ${out_name}( |\$)" "$CORE_SCRIPTS/run-app-cli.sh" || true)
      fi
      if [[ -z "$emitted" ]] && grep -q 'release-core/scripts/package-release\.sh' "$script"; then
        emitted=$(grep -oE "append_output ${out_name}( |\$)" "$ACTIONS_DIR/release-core/scripts/package-release.sh" || true)
      fi
      if [[ -z "$emitted" ]]; then
        fail "$name_of output '$out_name' claims step '$step_id' ($(basename "$script")) emits it, but that script does not"
        missing=$((missing + 1))
      fi
    done < <(sed -n '/^outputs:/,/^runs:/p' "$action" |
      grep -oE "steps\.[a-z-]+\.outputs(\['[a-z0-9-]+'\]|\.[a-z0-9-]+)" |
      sed -E "s/steps\.([a-z-]+)\.outputs\['([a-z0-9-]+)'\]/\1 \2/; s/steps\.([a-z-]+)\.outputs\.([a-z0-9-]+)/\1 \2/" |
      sort -u)
  done

  if [[ "$checked" -eq 0 ]]; then
    fail "the output-contract test matched no outputs at all (it is not testing anything)"
  elif [[ "$missing" -eq 0 ]]; then
    pass "all $checked declared outputs are emitted by the step they name"
  fi
}

# Print an action's public surface deterministically: `in <name> <required>
# <default>` for every input (default = `none` when absent, else the normalized
# default VALUE — the scalar as written, or the joined content of a folded/literal
# block), then `out <name>` for every output — all sorted. Pins names, required
# flags, AND default values, so a flip like `deploy-to: production` -> `staging` is caught.
parse_action_surface() {
  awk '
    function trim(s){ sub(/^[ \t]+/, "", s); sub(/[ \t]+$/, "", s); return s }
    function flush(){ if (sec == "in" && n != "") printf "in %s %s %s\n", n, req, def; n = "" }
    /^inputs:/ { sec = "in"; next }
    /^outputs:/ { flush(); sec = "out"; collecting = 0; next }
    /^runs:/ { flush(); sec = ""; collecting = 0 }
    sec == "in" && collecting {
      # Continuation lines of a folded/literal default are indented deeper than the
      # `default:` key (>4 spaces); join them. A dedent ends the block.
      if ($0 ~ /^      /) { def = (def == "" ? trim($0) : def " " trim($0)); next }
      else { collecting = 0 }
    }
    sec == "in" && /^  [a-z][a-z0-9-]*:/ { flush(); n = $1; sub(/:$/, "", n); req = "false"; def = "none"; collecting = 0 }
    sec == "in" && /^    required:/ { req = $2 }
    sec == "in" && /^    default:/ {
      rest = $0; sub(/^    default:[ \t]*/, "", rest); rest = trim(rest)
      if (rest == "" || rest == ">-" || rest == "|" || rest == ">" || rest == "|-" || rest == ">+" || rest == "|+") { def = ""; collecting = 1 }
      else { def = rest }
    }
    sec == "out" && /^  [a-z][a-z0-9-]*:/ { m = $1; sub(/:$/, "", m); print "out " m }
    END { flush() }
  ' "$1" | LC_ALL=C sort
}

test_action_public_surface() {
  section "action public surface (names, required, defaults)"
  # The GOLDEN public contract per action. test_action_metadata only checks that
  # inputs HAVE descriptions and env keys are unique; test_action_output_contracts
  # only checks output->script wiring. Neither pins the SET of input/output names,
  # their required flags, or their DEFAULT VALUES — so a renamed input, a removed
  # output, an added input, or a flipped default (e.g.
  # `deploy-to: production` -> `staging`) would pass silently. This asserts the
  # exact documented surface, default values included. Every required input carries
  # no default; every optional input carries one.
  assert_equals "build-app-cli public surface" "$(
    cat <<'EOF'
in app-cli-artifact false edgezero-cli
in app-cli-bin false ""
in app-cli-package true none
in provider-env-clear false ["FASTLY_API_TOKEN","FASTLY_SERVICE_ID","FASTLY_TOKEN","FASTLY_KEY","FASTLY_API_KEY","FASTLY_AUTH_TOKEN","FASTLY_API_ENDPOINT","FASTLY_ENDPOINT","FASTLY_API_URL","FASTLY_PROFILE","FASTLY_SERVICE_NAME","FASTLY_DEBUG","FASTLY_DEBUG_MODE","FASTLY_CONFIG_FILE","FASTLY_CARGO_PROFILE","FASTLY_HOME","CLOUDFLARE_API_TOKEN","CLOUDFLARE_API_KEY","CLOUDFLARE_ACCOUNT_ID","CLOUDFLARE_EMAIL","CF_API_TOKEN","CF_API_KEY","CF_ACCOUNT_ID","SPIN_AUTH_TOKEN","FERMYON_TOKEN"]
in rust-toolchain false auto
in working-directory false .
out app-cli-artifact
out app-cli-bin
out app-cli-package
out app-cli-version
EOF
  )" "$(parse_action_surface "$ACTIONS_DIR/build-app-cli/action.yml")"

  assert_equals "deploy-fastly public surface" "$(
    cat <<'EOF'
in app-release-archive true none
in app-release-sha256 true none
in deploy-args false "[]"
in deploy-to false production
in expected-source-revision true none
in fastly-api-token true none
in fastly-service-id true none
out app-cli-version
out fastly-version
out mutation-attempted
out package-digest
out previous-version
out provider-cli-version
out source-revision
EOF
  )" "$(parse_action_surface "$ACTIONS_DIR/deploy-fastly/action.yml")"

  assert_equals "config-push-fastly public surface" "$(
    cat <<'EOF'
in app-config false ""
in app-config-inline false ""
in app-release-archive true none
in app-release-sha256 true none
in deploy-to false production
in expected-source-revision true none
in fastly-api-token true none
in key false ""
in no-env false "false"
in store false ""
in working-directory false .
out mutation-attempted
out provider-cli-version
out pushed-key
out store
EOF
  )" "$(parse_action_surface "$ACTIONS_DIR/config-push-fastly/action.yml")"

  assert_equals "rollback-fastly public surface" "$(
    cat <<'EOF'
in app-release-archive true none
in app-release-sha256 true none
in deploy-to false production
in expected-source-revision true none
in fastly-api-token true none
in fastly-service-id true none
in fastly-version true none
in rollback-to false ""
out mutation-attempted
out rolled-back-to
EOF
  )" "$(parse_action_surface "$ACTIONS_DIR/rollback-fastly/action.yml")"

  assert_equals "healthcheck-fastly public surface" "$(
    cat <<'EOF'
in app-release-archive true none
in app-release-sha256 true none
in deploy-to false production
in domain true none
in expected-source-revision true none
in fastly-api-token false ""
in fastly-service-id true none
in fastly-version true none
in path false "/"
in retry false "3"
in retry-delay false "5"
in timeout false "10"
out healthy
out status-code
EOF
  )" "$(parse_action_surface "$ACTIONS_DIR/healthcheck-fastly/action.yml")"

  assert_equals "package-application-release-fastly public surface" "$(
    cat <<'EOF'
in adapter-manifest true none
in app-cli-archive true none
in application-manifest true none
in artifact-name false application-release
in fastly-package true none
in source-revision true none
out archive-sha256
out artifact-name
out package-sha256
out source-revision
EOF
  )" "$(parse_action_surface "$ACTIONS_DIR/package-application-release-fastly/action.yml")"

  assert_equals "require-github-environment public surface" "$(
    cat <<'EOF'
in environment-name true none
in github-token true none
in repository true none
out environment-name
EOF
  )" "$(parse_action_surface "$ACTIONS_DIR/require-github-environment/action.yml")"

  assert_equals "set-workspace-version public surface" "$(
    cat <<'EOF'
in version true none
out version
EOF
  )" "$(parse_action_surface "$ACTIONS_DIR/set-workspace-version/action.yml")"

  assert_equals "finish-release public surface" "$(
    cat <<'EOF'
in base-branch false main
in changelog false CHANGELOG.md
in deploy-key true none
in git-user-email false 41898282+github-actions[bot]@users.noreply.github.com
in git-user-name false github-actions[bot]
in github-token false ${{ github.token }}
in release-date false ""
in tag true none
out commit
out next-version
out tag
out version
EOF
  )" "$(parse_action_surface "$ACTIONS_DIR/finish-release/action.yml")"

  assert_equals "verify-release-tag public surface" "$(
    cat <<'EOF'
in base-branch false main
in github-token false ${{ github.token }}
in tag false ${{ github.ref_name }}
out version
EOF
  )" "$(parse_action_surface "$ACTIONS_DIR/verify-release-tag/action.yml")"
}

test_fastly_release_action_wiring() {
  section "Fastly release action wiring"
  local caller_script_dir
  caller_script_dir=$(bash -c 'SCRIPT_DIR=caller-owned; source "$1"; printf "%s" "$SCRIPT_DIR"' \
    _ "$ACTIONS_DIR/fastly-common/scripts/common.sh")
  assert_equals "Fastly common helpers preserve the caller's SCRIPT_DIR" \
    "caller-owned" "$caller_script_dir"

  local action
  for action in deploy-fastly config-push-fastly healthcheck-fastly rollback-fastly; do
    local file="$ACTIONS_DIR/$action/action.yml"
    assert_succeeds "$action prepares the pinned application release" \
      grep -q 'release-core/scripts/prepare-release.sh' "$file"
    assert_fails "$action never downloads a separately rebuilt CLI artifact" \
      grep -q 'actions/download-artifact' "$file"
    assert_succeeds "$action extracts the CLI archive recorded by the release" \
      grep -q 'EDGEZERO__APP__CLI__ARCHIVE:' "$file"
    local release_line cli_line release_step
    release_line=$(grep -n 'release-core/scripts/prepare-release.sh' "$file" | cut -d: -f1)
    cli_line=$(grep -n 'EDGEZERO__APP__CLI__ARCHIVE:' "$file" | cut -d: -f1)
    assert_succeeds "$action verifies release metadata before extracting or invoking the app CLI" \
      test "$release_line" -lt "$cli_line"
    release_step=$(step_block "$file" "Verify application release")
    assert_succeeds "$action supplies the Fastly release adapter policy" \
      grep -qF 'EDGEZERO__APP__RELEASE__EXPECTED_ADAPTER: fastly' <<<"$release_step"
    assert_succeeds "$action supplies lifecycle protocol 1" \
      grep -qF 'EDGEZERO__APP__RELEASE__EXPECTED_LIFECYCLE_PROTOCOL: "1"' <<<"$release_step"
    assert_fails "$action cannot continue after release verification failure" \
      grep -qE '^[[:space:]]*continue-on-error:' <<<"$release_step"
  done
  local script
  for script in \
    deploy-fastly/scripts/validate.sh deploy-fastly/scripts/deploy.sh \
    deploy-fastly/scripts/capture-previous.sh healthcheck-fastly/scripts/validate.sh \
    healthcheck-fastly/scripts/healthcheck.sh rollback-fastly/scripts/validate.sh \
    rollback-fastly/scripts/rollback.sh; do
    assert_succeeds "$script uses the shared Fastly service-ID contract" \
      grep -q 'fastly-common/scripts/common.sh' "$ACTIONS_DIR/$script"
    assert_succeeds "$script calls the shared Fastly service-ID helper" \
      grep -q 'require_fastly_service_id' "$ACTIONS_DIR/$script"
  done
  for script in \
    deploy-fastly/scripts/deploy.sh deploy-fastly/scripts/capture-previous.sh \
    config-push-fastly/scripts/config-push.sh healthcheck-fastly/scripts/healthcheck.sh \
    rollback-fastly/scripts/rollback.sh; do
    assert_succeeds "$script delegates application CLI execution to the provider-neutral core" \
      grep -q 'deploy-core/scripts/run-app-cli.sh' "$ACTIONS_DIR/$script"
  done
  assert_fails "provider-neutral action cores contain no provider policy" \
    grep -REiq 'fastly|cloudflare|spin|axum' \
    "$ACTIONS_DIR/deploy-core/scripts" "$ACTIONS_DIR/release-core/scripts"
  assert_succeeds "deploy passes the action-owned release root through the typed flag" \
    grep -q -- '--application-release' "$ACTIONS_DIR/deploy-fastly/action.yml"
  assert_succeeds "config push pins the bundled application manifest" \
    grep -q 'EDGEZERO__CONFIG_PUSH__MANIFEST:.*steps.release.outputs' \
    "$ACTIONS_DIR/config-push-fastly/action.yml"
  assert_fails "deploy exposes no build controls" \
    grep -Eq '^  (working-directory|manifest|rust-toolchain|build-mode|build-args|cache):' \
    "$ACTIONS_DIR/deploy-fastly/action.yml"
}

test_release_producer_and_environment_preflight() {
  section "release producer and GitHub Environment preflight"
  assert_succeeds "GitHub Environment preflight rejects missing and invalid environments" \
    bash "$ACTIONS_DIR/require-github-environment/tests/run.sh"
  assert_succeeds "provider-neutral release verification enforces adapter and protocol identity" \
    bash "$ACTIONS_DIR/release-core/tests/run.sh"
  assert_succeeds "Fastly application release packager verifies its lifecycle protocol" \
    bash "$ACTIONS_DIR/package-application-release-fastly/tests/run.sh"
}

# run_version_runners <actions dir>: the release version runners under <actions
# dir> pass. A runner that is missing fails like one that fails.
run_version_runners() {
  local dir="$1" action
  assert_succeeds "the version-core library tests pass" bash "$dir/version-core/tests/run.sh"
  for action in set-workspace-version finish-release verify-release-tag; do
    assert_succeeds "the $action action tests pass" bash "$dir/$action/tests/run.sh"
  done
}

test_version_release_actions() {
  section "release version actions"
  run_version_runners "$ACTIONS_DIR"
  local stub action failed
  stub=$(mktemp -d "$WORK_DIR/version-runners.XXXXXX")
  for action in version-core set-workspace-version finish-release; do
    mkdir -p "$stub/$action/tests"
    printf 'exit 0\n' >"$stub/$action/tests/run.sh"
  done
  failed=$(
    tests_failed=0
    run_version_runners "$stub" >/dev/null 2>&1
    printf '%s' "$tests_failed"
  )
  assert_equals "a missing release version runner counts as a failure" 1 "$failed"
}

test_fastly_smoke_release_contract() {
  section "Fastly immutable-release composite smoke"
  if ! command -v yq >/dev/null 2>&1; then
    skip "Fastly immutable-release composite smoke (yq not installed)"
    return 0
  fi

  local workflow="$REPO_ROOT/.github/workflows/deploy-action.yml"
  local fixture="$ACTIONS_DIR/deploy-fastly/tests/make-smoke-fixture.sh"
  local fake="$ACTIONS_DIR/deploy-fastly/tests/make-fake-fastly-env.sh"
  local staged="$ACTIONS_DIR/deploy-fastly/tests/assert-staged-calls.sh"
  local production="$ACTIONS_DIR/deploy-fastly/tests/assert-production-deploy.sh"
  local lost="$ACTIONS_DIR/deploy-fastly/tests/assert-lost-version.sh"
  local lifecycle_filter
  lifecycle_filter='select(tag == "!!map" and (.uses == "./.github/actions/deploy-fastly" or .uses == "./.github/actions/config-push-fastly" or .uses == "./.github/actions/healthcheck-fastly" or .uses == "./.github/actions/rollback-fastly"))'

  local pr_only
  pr_only="'pull_request'"
  assert_equals "deploy-action CI groups pull request runs by ref and every other run by itself" \
    "\${{ github.workflow }}-\${{ github.event_name == $pr_only && github.ref || github.run_id }}" \
    "$(yq eval -r '.concurrency.group' "$workflow")"
  assert_equals "deploy-action CI cancels superseded pull request runs only" \
    "\${{ github.event_name == $pr_only }}" \
    "$(yq eval -r '.concurrency."cancel-in-progress"' "$workflow")"

  local zizmor_scan
  zizmor_scan=$(yq eval -r \
    '.jobs."static-checks".steps[] | select(.name == "Zizmor security scan") | .run' \
    "$workflow")
  assert_succeeds "Zizmor discovers every workflow and action under .github" \
    grep -Eq 'zizmor" --offline[[:space:]]+\.github([[:space:]]|$)' <<<"$zizmor_scan"
  assert_fails "Zizmor does not depend on an incomplete explicit target list" \
    grep -Fq '.github/workflows/deploy-action.yml' <<<"$zizmor_scan"

  local cache_seed cache_restore
  cache_seed=$(yq eval -r '.jobs."cache-restore-seed"' "$workflow")
  cache_restore=$(yq eval -r '.jobs."cache-restore-smoke"' "$workflow")
  assert_succeeds "cache smoke seeds the provider-neutral target cache" \
    grep -Fq './.github/actions/setup-rust-build-cache' <<<"$cache_seed"
  assert_equals "cache restore waits for the save post-step" \
    cache-restore-seed "$(yq eval -r '.jobs."cache-restore-smoke".needs' "$workflow")"
  assert_succeeds "cache smoke performs a real second-job restore" \
    grep -Fq './.github/actions/setup-rust-build-cache' <<<"$cache_restore"
  assert_succeeds "cache restore verifies a marker created by the seed job" \
    grep -Fq 'restore-marker' <<<"$cache_restore"
  local cache_call missing_revisions revision_smoke
  cache_call='.jobs[] | .steps[]? | select(.uses == "./.github/actions/setup-rust-build-cache")'
  missing_revisions=$(yq eval -r "$cache_call | select(.with.\"cache-target\" == true and .with.\"target-cache-revision\" == null) | .name" "$workflow")
  assert_equals "all target cache callers supply their source revision" "" "$missing_revisions"
  revision_smoke=$(yq eval -r '.jobs."cache-new-revision-smoke"' "$workflow")
  assert_succeeds "new-revision smoke checks target artifact isolation" \
    grep -Fq 'target-cache-hit' <<<"$revision_smoke"
  assert_succeeds "new-revision smoke checks source cache reuse" \
    grep -Fq 'source-cache-hit' <<<"$revision_smoke"
  assert_succeeds "new-revision smoke checks compiler reuse for both targets" \
    grep -Fq 'assert-compiler-reuse.sh' <<<"$revision_smoke"
  for obsolete in cache-smoke-capture.sh cache-smoke-assert.sh cache-smoke-assert-no-restore.sh; do
    assert_fails "obsolete deploy-time cache helper is removed ($obsolete)" \
      test -e "$ACTIONS_DIR/deploy-core/tests/$obsolete"
  done

  local missing_release stale_inputs archives store_aware_digests store_aware_revisions
  missing_release=$(yq eval -r \
    ".. | $lifecycle_filter | select(.with.\"app-release-archive\" == null or .with.\"app-release-sha256\" == null or .with.\"expected-source-revision\" == null) | .name" \
    "$workflow")
  assert_equals "every Fastly lifecycle action receives the immutable release identity" \
    "" "$missing_release"

  stale_inputs=$(yq eval -r \
    ".. | $lifecycle_filter | .with | keys | .[] | select(. == \"app-cli-artifact\" or . == \"manifest\" or . == \"working-directory\" or . == \"rust-toolchain\" or . == \"build-mode\" or . == \"build-args\" or . == \"cache\")" \
    "$workflow" | sort -u)
  assert_equals "Fastly lifecycle jobs expose no CLI, manifest, or deployer build selector" \
    "" "$stale_inputs"

  archives=$(yq eval -r ".. | $lifecycle_filter | .with.\"app-release-archive\"" \
    "$workflow" | sort -u)
  store_aware_digests=$(yq eval -r \
    ".jobs | to_entries[] | select(.key != \"store-free-deploy-smoke\") | .value.steps[]? | $lifecycle_filter | .with.\"app-release-sha256\"" \
    "$workflow" | sort -u)
  store_aware_revisions=$(yq eval -r \
    ".jobs | to_entries[] | select(.key != \"store-free-deploy-smoke\") | .value.steps[]? | $lifecycle_filter | .with.\"expected-source-revision\"" \
    "$workflow" | sort -u)
  # shellcheck disable=SC2016 # GitHub expression is the literal contract under test.
  assert_equals "every lifecycle action consumes an action-owned release archive path" \
    '${{ github.workspace }}/fixture-release/app-release.tar.gz' "$archives"
  # shellcheck disable=SC2016 # GitHub expression is the literal contract under test.
  assert_equals "all store-aware lifecycle cases consume the same pinned release digest" \
    '${{ needs.fixture-release.outputs.app-release-sha256 }}' "$store_aware_digests"
  # shellcheck disable=SC2016 # GitHub expression is the literal contract under test.
  assert_equals "all store-aware lifecycle cases consume the same source revision" \
    '${{ needs.fixture-release.outputs.source-revision }}' "$store_aware_revisions"
  assert_succeeds "one fixture release is built before the deployment matrix" \
    grep -q '^  fixture-release:' "$workflow"

  local store_free_deploys store_free_digest store_free_revision store_free_source
  store_free_deploys=$(yq eval -r \
    '[.jobs."store-free-deploy-smoke".steps[]? | select(.uses == "./.github/actions/deploy-fastly")] | length' \
    "$workflow")
  assert_equals "the workflow executes one release-backed store-free deployment" \
    1 "$store_free_deploys"
  store_free_digest=$(yq eval -r \
    '.jobs."store-free-deploy-smoke".steps[]? | select(.uses == "./.github/actions/deploy-fastly") | .with."app-release-sha256"' \
    "$workflow")
  # shellcheck disable=SC2016 # GitHub expression is the literal contract under test.
  assert_equals "the store-free deployment consumes its distinct immutable release" \
    '${{ needs.store-free-release.outputs.app-release-sha256 }}' "$store_free_digest"
  store_free_revision=$(yq eval -r \
    '.jobs."store-free-deploy-smoke".steps[]? | select(.uses == "./.github/actions/deploy-fastly") | .with."expected-source-revision"' \
    "$workflow")
  # shellcheck disable=SC2016 # GitHub expression is the literal contract under test.
  assert_equals "the store-free deployment consumes its source revision" \
    '${{ needs.store-free-release.outputs.source-revision }}' "$store_free_revision"
  store_free_source=$(yq eval -r \
    '.jobs."store-free-release".steps[]? | select(.run != null) | .run' "$workflow")
  assert_succeeds "the distinct store-free application release is actually assembled" \
    grep -q 'make-smoke-fixture.sh source store-free' <<<"$store_free_source"

  local install_step
  install_step=$(yq eval -r \
    '.jobs.static-checks.steps[] | select(.name == "Install pinned validation binaries") | .run' \
    "$workflow")
  # shellcheck disable=SC2016 # GitHub's path file is the literal workflow contract.
  assert_succeeds "the pinned yq directory is handed to every later workflow step" \
    grep -Fq '>>"$GITHUB_PATH"' <<<"$install_step"

  assert_succeeds "the fixture supports an explicit store-free application mode" \
    grep -q 'store-free' "$fixture"
  assert_succeeds "the fixture supports an explicit store-aware application mode" \
    grep -q 'store-aware' "$fixture"
  assert_succeeds "the executable config-push smoke registers the Spin validator" \
    grep -Fq '"edgezero-adapter-spin"' "$fixture"
  assert_succeeds "the smoke application references its Spin manifest" \
    grep -Fq 'manifest = "adapter/spin.toml"' "$fixture"
  local store_aware_packager store_free_packager
  store_aware_packager=$(yq eval -r \
    '.jobs."fixture-release".steps[] | select(.id == "release")' "$workflow")
  store_free_packager=$(yq eval -r \
    '.jobs."store-free-release".steps[] | select(.id == "release")' "$workflow")
  assert_succeeds "the store-aware release exercises the public packaging action" \
    grep -Fq 'uses: ./.github/actions/package-application-release-fastly' <<<"$store_aware_packager"
  assert_succeeds "the store-free release exercises the public packaging action" \
    grep -Fq 'uses: ./.github/actions/package-application-release-fastly' <<<"$store_free_packager"
  assert_succeeds "the public packaging smoke maps the Fastly package input" \
    grep -Fq 'fastly-package: fixture-app/package.tar.gz' <<<"$store_aware_packager"
  assert_succeeds "the public packaging smoke maps the referenced Fastly manifest" \
    grep -Fq 'adapter-manifest: fixture-app/adapter/fastly.toml' <<<"$store_aware_packager"
  assert_fails "the smoke fixture does not hand-write release metadata" \
    grep -Fq 'release.json' "$fixture"
  local smoke_job expected_package_digest actual_package_digest
  for smoke_job in production-smoke staging-smoke recovery-smoke; do
    actual_package_digest=$(yq eval -r \
      ".jobs.\"$smoke_job\".steps[] | select(.name == \"Install the stateful fake Fastly provider\") | .env.FAKE_EXPECTED_PACKAGE_DIGEST" \
      "$workflow")
    # shellcheck disable=SC2016 # GitHub expression is the literal workflow contract.
    expected_package_digest='${{ needs.fixture-release.outputs.package-digest }}'
    assert_equals "$smoke_job seeds the fake with the packaged Fastly digest" \
      "$expected_package_digest" "$actual_package_digest"
  done
  actual_package_digest=$(yq eval -r \
    '.jobs."store-free-deploy-smoke".steps[] | select(.name == "Install the stateful fake Fastly provider") | .env.FAKE_EXPECTED_PACKAGE_DIGEST' \
    "$workflow")
  # shellcheck disable=SC2016 # GitHub expression is the literal workflow contract.
  expected_package_digest='${{ needs.store-free-release.outputs.package-digest }}'
  assert_equals "store-free deploy seeds the fake with its packaged Fastly digest" \
    "$expected_package_digest" "$actual_package_digest"
  assert_succeeds "the fake seeds active v40 with logical Config, KV, and Secret aliases" \
    grep -Fq 'LINK_CONFIG_PROD\tapp_config\tCONFIGPROD\tconfig\nLINK_KV_PROD\tcache\tKVPROD\tkv-store\nLINK_SECRET_PROD\tcredentials\tSECRETPROD\tsecret-store' "$fake"
  assert_succeeds "the staged assertion checks staging resources under logical aliases" \
    grep -Fq 'alias:"app_config", resource:"CONFIGSTAGE"' "$staged"
  assert_succeeds "production checks selected resources under logical aliases" \
    grep -Fq 'alias:"app_config", resource:"CONFIGPROD"' "$production"
  assert_fails "the fake has no runtime descriptor key" \
    grep -Fq 'EDGEZERO__SERVICES__' "$fake"
  assert_succeeds "production asserts the verified release package digest" \
    grep -q 'EDGEZERO__TEST__PACKAGE_DIGEST' "$production"
  assert_succeeds "staging link-order failures show expected mutations" \
    grep -Fq 'expected resource mutations:' "$staged"
  assert_succeeds "staging link-order failures show actual mutations" \
    grep -Fq 'actual resource mutations:' "$staged"
  assert_succeeds "production preserves already-correct resource links" \
    grep -Fq 'must retain already-correct resource links' "$production"
  assert_succeeds "failed deployment asserts its recoverable version and package digest" \
    grep -q 'EDGEZERO__TEST__FASTLY_VERSION' "$lost"
  assert_succeeds "failed deployment checks its verified package digest" \
    grep -q 'EDGEZERO__TEST__PACKAGE_DIGEST' "$lost"
  assert_succeeds "recovery smoke models activation committed before an error response" \
    grep -Fq 'FAKE_FAIL_AFTER_ACTIVATION' "$workflow"
  assert_succeeds "recovery smoke discovers the live version through the application CLI" \
    grep -Fq 'recovery-active-version.sh' "$workflow"
  assert_succeeds "recovery smoke invokes the immutable-release rollback action" \
    grep -Fq './.github/actions/rollback-fastly' "$workflow"
  # shellcheck disable=SC2016 # GitHub expression is the literal workflow contract.
  assert_succeeds "recovery rollback starts from the live version recovered after ambiguity" \
    grep -Fq 'fastly-version: ${{ steps.recover.outputs.version }}' "$workflow"
  # shellcheck disable=SC2016 # GitHub expression is the literal workflow contract.
  assert_succeeds "recovery rollback restores the captured previous production version" \
    grep -Fq 'rollback-to: ${{ steps.deploy.outputs.previous-version }}' "$workflow"
  assert_succeeds "recovery smoke verifies the final provider state" \
    grep -Fq 'assert-recovery-rollback.sh' "$workflow"
  assert_succeeds "the executable staging smoke uses the real Fastly domain" \
    grep -Fq 'domain: app.example.com' "$workflow"
  assert_succeeds "the executable staging smoke keeps a distinct GitHub Environment identifier" \
    grep -Fq 'EDGEZERO__TEST__GITHUB_ENVIRONMENT: staging.app.example.com' "$workflow"

  local legacy
  for legacy in STAGESEL1 \
    EDGEZERO__SERVICES__dummyservice__STORES EDGEZERO__SERVICES__dummyservice__VERSIONS; do
    assert_fails "smoke fixtures issue no legacy selector or staging-twin command ($legacy)" \
      grep -Fq -- "$legacy" "$fake" "$staged" "$production" "$lost" "$workflow"
  done
}

test_fastly_logical_link_documentation() {
  section "Fastly logical resource-link deployment documentation"
  local deploy="$REPO_ROOT/docs/guide/deploy-github-actions.md"
  local fastly="$REPO_ROOT/docs/guide/adapters/fastly.md"
  local cli="$REPO_ROOT/docs/guide/cli-reference.md"
  local manifest="$REPO_ROOT/docs/guide/manifest-store-migration.md"
  local blob="$REPO_ROOT/docs/guide/blob-app-config-migration.md"
  local adoption="$REPO_ROOT/docs/guide/deploy-action-adoption.md"
  local fastly_cli="$REPO_ROOT/crates/edgezero-adapter-fastly/src/cli/staging.rs"
  local corpus="$WORK_DIR/fastly-logical-link-docs.md"
  local example_workflow="$WORK_DIR/application-deploy-workflow.yml"
  local example_deploy="$WORK_DIR/application-deploy-job.yml"
  local fastly_deployment="$WORK_DIR/fastly-deployment.md"
  local fastly_deployment_flat="$WORK_DIR/fastly-deployment-flat.md"
  local managed_args="$WORK_DIR/managed-fastly-arguments.md"
  local deploy_flat="$WORK_DIR/deploy-github-actions-flat.md"
  local adoption_flat="$WORK_DIR/deploy-action-adoption-flat.md"
  local adoption_consumer="$WORK_DIR/deploy-action-adoption-consumer.md"
  local managed_lifecycle_comment="$WORK_DIR/managed-lifecycle-comment.txt"
  local migration="$WORK_DIR/deploy-action-migration.md"
  local migration_flat="$WORK_DIR/deploy-action-migration-flat.md"
  cat "$deploy" "$fastly" "$cli" "$manifest" "$blob" "$adoption" >"$corpus"

  awk '
    /^```yaml$/ { fence = 1; next }
    fence && /^name: Deploy Application$/ { capture = 1 }
    capture && /^```$/ { exit }
    capture { print }
  ' "$adoption" >"$example_workflow"
  awk '
    /^  deploy:$/ { capture = 1 }
    capture { print }
  ' "$example_workflow" >"$example_deploy"
  awk '
    /^## Deployment$/ { capture = 1 }
    capture && /^## Backends$/ { exit }
    capture { print }
  ' "$fastly" >"$fastly_deployment"
  tr '\n' ' ' <"$fastly_deployment" >"$fastly_deployment_flat"
  tr '\n' ' ' <"$deploy" >"$deploy_flat"
  tr '\n' ' ' <"$adoption" >"$adoption_flat"
  awk '
    /^## Deployment consumer$/ { capture = 1 }
    capture { print }
  ' "$adoption" >"$adoption_consumer"
  awk '
    /^### Managed Fastly argument contract$/ { capture = 1 }
    capture && /^::: warning$/ { exit }
    capture { print }
  ' "$cli" >"$managed_args"
  awk '
    /^## Migration from the previous deploy action$/ { capture = 1 }
    capture && seen && /^## / { exit }
    capture { print; seen = 1 }
  ' "$adoption" >"$migration"
  tr '\n' ' ' <"$migration" | tr -s '[:space:]' ' ' >"$migration_flat"
  awk '
    /^\/\/ Fastly lifecycle$/ { capture = 1 }
    capture && /^\/\/\/ Value that follows/ { exit }
    capture { print }
  ' "$fastly_cli" | sed 's|^//[ ]*||' | tr '\n' ' ' >"$managed_lifecycle_comment"

  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_succeeds "docs describe logical aliases on Fastly version resource links" \
    grep -Fq 'Fastly version resource links bind each' "$corpus"
  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_succeeds "docs state the production Config Store key" \
    grep -Fq 'production, staging, and local Viceroy' "$corpus"
  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_succeeds "docs state the staging Config Store key" \
    grep -Fq 'all read `<ID>`' "$corpus"
  assert_succeeds "docs mark runtime selectors unsupported" \
    grep -Fq 'Runtime descriptors and service-scoped selector keys are unsupported' "$corpus"
  assert_fails "docs contain no service-scoped runtime selector key" \
    grep -Fq 'EDGEZERO__SERVICES__<SERVICE_ID>__VERSIONS__<VERSION>__ENV_V1' "$corpus"
  assert_succeeds "docs state canonical environment precedence" \
    grep -Fq 'parent value > manifest variable default > logical default' "$manifest"
  assert_succeeds "docs retain an optional Secret Store name-only example" \
    grep -Fq 'EDGEZERO__STORES__SECRETS__CREDENTIALS__NAME' "$manifest"
  assert_fails "docs never place secret values in runtime selectors" \
    grep -Eq 'EDGEZERO__STORES__SECRETS__[^[:space:]`]*__(KEY|VALUE)' "$corpus"

  # shellcheck disable=SC2016 # GitHub expression is the literal documentation contract.
  assert_succeeds "example deploy uses the validated GitHub Environment output" \
    grep -Fq 'environment: ${{ needs.preflight.outputs.environment }}' "$example_deploy"
  # shellcheck disable=SC2016 # GitHub expression is the literal documentation contract.
  assert_succeeds "example uses the requested domain as the real hostname" \
    grep -Fq 'domain: ${{ inputs.domain }}' "$example_deploy"
  # shellcheck disable=SC2016 # GitHub expression is the literal documentation contract.
  assert_fails "example never treats a hostname as a GitHub Environment name" \
    grep -Fq 'environment: ${{ inputs.domain }}' "$example_workflow"
  assert_succeeds "example preflight derives the production Environment from the real hostname" \
    grep -Fq "production) environment=\"\$DOMAIN\"" "$adoption"
  assert_succeeds "example preflight prefixes only the staging Environment identifier" \
    grep -Fq "staging) environment=\"staging.\$DOMAIN\"" "$adoption"
  assert_succeeds "example keeps one real application domain across both targets" \
    grep -Fq 'hostname passed to healthcheck for both targets' "$adoption"
  assert_succeeds "release identity is selected before the publisher environment" \
    grep -Fq 'Select the source revision and release digest' "$adoption"
  assert_succeeds "deployer never checks out or rebuilds application source" \
    grep -Fq 'never checks out or rebuilds application source' "$adoption"
  assert_succeeds "publisher environments cannot choose release identity" \
    grep -Fq 'cannot come from a publisher GitHub Environment' "$adoption"
  assert_succeeds "one release fixes CLI, package, and manifests for every publisher and target" \
    grep -Fq 'byte-identical application CLI, Fastly package' "$adoption"
  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_succeeds "one release fixes the selected Fastly manifest" \
    grep -Fq '`edgezero.toml`, and Fastly manifest to every publisher' "$adoption"
  assert_succeeds "Fastly releases exclude other adapter manifests" \
    grep -Fq 'adapter manifests are not part of a Fastly application release' "$adoption"
  assert_succeeds "release producer builds the application CLI explicitly" \
    grep -Fq '/build-app-cli@<ref>' "$adoption"
  assert_succeeds "release producer downloads the configurable CLI artifact" \
    grep -Fq 'uses: actions/download-artifact@v4' "$adoption"
  assert_succeeds "release packager consumes app-cli.tar" \
    grep -Fq 'app-cli-archive: release-inputs/app-cli.tar' "$adoption"
  assert_succeeds "lifecycle actions authenticate the archive before extraction" \
    grep -Fq 'externally supplied SHA-256 before extraction' "$adoption_flat"
  assert_succeeds "release.json hashes are described as internal consistency checks" \
    grep -Fq 'internal member consistency and path confinement' "$adoption_flat"

  local removed_input
  for removed_input in app-cli-artifact app-cli-bin working-directory manifest rust-toolchain build-mode build-args cache; do
    assert_succeeds "migration maps removed deploy input $removed_input" \
      grep -Fq "\`$removed_input\`" "$migration"
  done
  # shellcheck disable=SC2016 # Markdown backticks are the literal documentation contract.
  assert_succeeds "migration requires staging config under the fixed logical key" \
    grep -Fq '`<ID>` instead of the obsolete `<ID>_staging`' "$migration_flat"
  # shellcheck disable=SC2016 # Markdown backticks are the literal documentation contract.
  assert_succeeds "migration separates obsolete roots from chunk garbage collection" \
    grep -Fq '`config gc` does not delete the obsolete root key' "$migration"
  assert_succeeds "migration verifies the selected physical store before garbage collection" \
    grep -Fq 'verify the selected physical store' "$migration"
  # shellcheck disable=SC2016 # Markdown backticks are the literal documentation contract.
  assert_succeeds "migration retains the old runtime store through rollback" \
    grep -Fq '`edgezero_runtime_env` only after no active, staged, or rollback version depends on it' "$migration_flat"

  assert_succeeds "application example is extracted as a workflow" \
    grep -Fxq 'name: Deploy Application' "$example_workflow"
  # shellcheck disable=SC2016 # GitHub expression is the literal contract under test.
  assert_succeeds "example preflight validates the pinned producer run" \
    grep -Fq 'RELEASE_RUN_ID: ${{ inputs.release-run-id }}' "$example_workflow"
  # shellcheck disable=SC2016 # GitHub expression is the literal contract under test.
  assert_succeeds "example preflight validates the pinned release digest" \
    grep -Fq 'RELEASE_SHA256: ${{ inputs.release-sha256 }}' "$example_workflow"
  # shellcheck disable=SC2016 # GitHub expression is the literal contract under test.
  assert_succeeds "example preflight validates the producer repository" \
    grep -Fq 'PRODUCER_REPOSITORY: ${{ inputs.producer-repository }}' "$example_workflow"
  assert_succeeds "example preflight verifies the derived GitHub Environment" \
    grep -Fq '/require-github-environment@<ref>' "$example_workflow"
  assert_succeeds "example deploy depends literally on preflight" \
    grep -Fxq '    needs: preflight' "$example_deploy"
  assert_succeeds "deployer checkout remains allowed" \
    grep -Fq 'uses: actions/checkout@v4' "$example_deploy"
  assert_succeeds "example downloads the selected immutable release" \
    grep -Fq 'Download the selected application release' "$example_deploy"
  assert_succeeds "example uses GitHub's release artifact downloader" \
    grep -Fq 'uses: actions/download-artifact@v4' "$example_deploy"
  # shellcheck disable=SC2016 # GitHub expression is the literal contract under test.
  assert_succeeds "example pins the producer run used for artifact download" \
    grep -Fq 'run-id: ${{ needs.preflight.outputs.release-run-id }}' "$example_deploy"
  # shellcheck disable=SC2016 # GitHub expressions are literal documentation contracts.
  assert_succeeds "example downloads from the explicit producer repository" \
    grep -Fq 'repository: ${{ needs.preflight.outputs.producer-repository }}' "$example_deploy"
  # shellcheck disable=SC2016 # GitHub expressions are literal documentation contracts.
  assert_succeeds "example uses a producer-readable token for artifact download" \
    grep -Fq 'github-token: ${{ secrets.APPLICATION_RELEASE_TOKEN }}' "$example_deploy"
  assert_succeeds "each lifecycle action verifies the same downloaded release" \
    grep -Fq 'each lifecycle action independently verifies the same archive, digest, and source revision' "$adoption_flat"
  assert_fails "example checkout never selects application source repository or ref" \
    awk '/uses: actions\/checkout@/{checkout=1; next} checkout && /^[[:space:]]+-/{exit} checkout && /^[[:space:]]+(repository|ref):/{found=1} END{exit !found}' "$example_deploy"
  assert_fails "example deploy never runs an application build" \
    grep -Eiq 'cargo build|fastly compute build|build-app-cli|app-cli-artifact' "$example_deploy"
  assert_fails "example deploy never clones or checks out application source with git" \
    grep -Eiq 'git[[:space:]]+(clone|checkout)' "$example_deploy"
  assert_fails "example deploy has no alternate manifest CLI or build selectors" \
    grep -Eq '^[[:space:]]+(manifest|app-cli-bin|build-mode|build-args):' "$example_deploy"

  local action
  for action in deploy-fastly config-push-fastly healthcheck-fastly rollback-fastly; do
    assert_equals "example invokes $action exactly once" \
      1 "$(grep -Fc "/$action@<ref>" "$example_deploy")"
  done
  # shellcheck disable=SC2016 # GitHub expressions are literal documentation contracts.
  assert_equals "all four example lifecycle actions use one local release archive" \
    4 "$(grep -Fc 'app-release-archive: ${{ github.workspace }}/app-release/app-release.tar.gz' "$example_deploy")"
  # shellcheck disable=SC2016 # GitHub expressions are literal documentation contracts.
  assert_equals "all four example lifecycle actions use one release digest" \
    4 "$(grep -Fc 'app-release-sha256: ${{ needs.preflight.outputs.sha256 }}' "$example_deploy")"
  # shellcheck disable=SC2016 # GitHub expressions are literal documentation contracts.
  assert_equals "all four example lifecycle actions verify one source revision" \
    4 "$(grep -Fc 'expected-source-revision: ${{ needs.preflight.outputs.source-revision }}' "$example_deploy")"
  assert_succeeds "example requires config reconciliation after a later failure" \
    grep -Fq 'Require config reconciliation after a later failure' "$example_deploy"
  assert_succeeds "example documents config compatibility through healthcheck" \
    grep -Fq 'must remain backward-compatible with the current' "$adoption"
  local runtime_name
  for runtime_name in \
    EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME \
    EDGEZERO__STORES__KV__CACHE__NAME \
    EDGEZERO__STORES__SECRETS__CREDENTIALS__NAME; do
    # shellcheck disable=SC2016 # GitHub expressions are literal documentation contracts.
    assert_succeeds "example reads canonical runtime variable $runtime_name from vars" \
      grep -Fq "vars.$runtime_name" "$example_deploy"
    assert_succeeds "example exports $runtime_name only when configured" \
      grep -Fq "export_selector $runtime_name" "$example_deploy"
    assert_fails "example does not export an unset $runtime_name as an empty job variable" \
      grep -Fq "$runtime_name: \${{ vars.$runtime_name }}" "$example_deploy"
  done
  assert_fails "example never maps a Secret Store value or key" \
    grep -Eq 'EDGEZERO__STORES__SECRETS__[^[:space:]]+__(KEY|VALUE)' "$example_workflow"

  if command -v yq >/dev/null 2>&1; then
    assert_succeeds "extracted application example parses as YAML" \
      yq eval '.' "$example_workflow"
    local uses action_input
    for action in deploy-fastly config-push-fastly healthcheck-fastly rollback-fastly; do
      uses="IABTechLab/edgezero/.github/actions/$action@<ref>"
      assert_equals "example has exactly one structural $action step" \
        1 "$(yq eval "[.jobs.deploy.steps[] | select(.uses == \"$uses\")] | length" "$example_workflow")"
      action_input=$(yq eval -r \
        ".jobs.deploy.steps[] | select(.uses == \"$uses\") | .with.\"app-release-archive\"" \
        "$example_workflow")
      # shellcheck disable=SC2016 # GitHub expression is the literal documentation contract.
      assert_equals "$action structurally uses the one local release archive" \
        '${{ github.workspace }}/app-release/app-release.tar.gz' "$action_input"
      action_input=$(yq eval -r \
        ".jobs.deploy.steps[] | select(.uses == \"$uses\") | .with.\"app-release-sha256\"" \
        "$example_workflow")
      # shellcheck disable=SC2016 # GitHub expression is the literal documentation contract.
      assert_equals "$action structurally uses the selected release digest" \
        '${{ needs.preflight.outputs.sha256 }}' "$action_input"
      action_input=$(yq eval -r \
        ".jobs.deploy.steps[] | select(.uses == \"$uses\") | .with.\"expected-source-revision\"" \
        "$example_workflow")
      # shellcheck disable=SC2016 # GitHub expression is the literal documentation contract.
      assert_equals "$action structurally verifies the selected source revision" \
        '${{ needs.preflight.outputs.source-revision }}' "$action_input"
    done
    for runtime_name in \
      EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME \
      EDGEZERO__STORES__KV__CACHE__NAME \
      EDGEZERO__STORES__SECRETS__CREDENTIALS__NAME; do
      local selector_input
      case "$runtime_name" in
        EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME) selector_input=CONFIG_NAME ;;
        EDGEZERO__STORES__KV__CACHE__NAME) selector_input=KV_NAME ;;
        EDGEZERO__STORES__SECRETS__CREDENTIALS__NAME) selector_input=SECRET_NAME ;;
      esac
      action_input=$(yq eval -r \
        ".jobs.deploy.steps[] | select(.name == \"Export configured store selectors\") | .env.\"$selector_input\"" \
        "$example_workflow")
      assert_equals "example structurally reads $runtime_name from its selected Environment" \
        "\${{ vars.$runtime_name }}" "$action_input"
    done
  else
    skip "application documentation workflow structure (yq not installed)"
  fi

  if command -v actionlint >/dev/null 2>&1; then
    local actionlint_workflow="$WORK_DIR/application-deploy-actionlint.yml"
    sed 's/@<ref>/@0123456789abcdef0123456789abcdef01234567/g' \
      "$example_workflow" >"$actionlint_workflow"
    assert_succeeds "sanitized application example passes actionlint" \
      actionlint "$actionlint_workflow"
  else
    skip "application documentation workflow actionlint (actionlint not installed)"
  fi

  assert_succeeds "CLI docs explain provider-neutral managed deployment ownership" \
    grep -Fq 'provider-neutral deployment ownership' "$cli"
  assert_succeeds "CLI docs preserve unregistered manifest-command adapters" \
    grep -Fq 'adapters keep their manifest command' "$cli"
  assert_succeeds "CLI docs name the immutable application release flag" \
    grep -Fq -- '--application-release' "$cli"
  local flag
  for flag in --service-id -s --service-name --version --autoclone --token -t --package/-p; do
    assert_succeeds "CLI docs list reserved managed Fastly flag $flag" \
      grep -Fq -- "$flag" "$managed_args"
  done
  for flag in --comment --accept-defaults -d --auto-yes -y --debug-mode --non-interactive -i --quiet -q --verbose -v; do
    assert_succeeds "CLI docs list allowed managed Fastly argument $flag" \
      grep -Fq -- "$flag" "$managed_args"
  done
  assert_succeeds "CLI docs use the adapter package digest output name" \
    grep -Fq 'package-sha256=<SHA256>' "$managed_args"
  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_succeeds "CLI docs explain the deploy action package output mapping" \
    grep -Fq 'maps `package-sha256` to its public `package-digest` output' "$managed_args"
  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_fails "CLI docs do not claim the adapter emits the action output name" \
    grep -Fq 'emits `package-digest=<SHA256>`' "$managed_args"
  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_succeeds "action wrapper deploy args are restricted to comment" \
    grep -Fq 'action wrapper accepts only `--comment`' "$deploy"
  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_succeeds "deploy action input table limits deploy args to at most one comment" \
    grep -Eq '^\| `deploy-args`.*At most one `--comment`' "$deploy"
  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_fails "deploy action input table does not claim the direct CLI allowlist" \
    grep -Eq '^\| `deploy-args`.*managed Fastly allowlist' "$deploy"
  assert_succeeds "docs state the shared alphanumeric Fastly service-ID rule" \
    grep -Fq 'ASCII letters and digits only' "$corpus"
  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_succeeds "deploy docs expose the verified package digest" \
    grep -Fq '`package-digest`' "$deploy"
  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_succeeds "deploy docs retain failed-version recovery output" \
    grep -Fq 'emits `fastly-version` before later preparation failures' "$deploy_flat"
  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_succeeds "deploy docs scope package digest to adapter output timing" \
    grep -Fq 'only after the deploy step emits adapter `package-sha256`' "$deploy_flat"
  assert_succeeds "deploy docs allow package digest to be absent on preflight failure" \
    grep -Fq 'may be absent when preflight fails' "$deploy_flat"

  # shellcheck disable=SC2016 # Shell variables are literal documentation contracts.
  assert_succeeds "Fastly primary deployment uses a verified application release" \
    grep -Fq -- '--application-release "$RELEASE_ROOT"' "$fastly_deployment"
  # shellcheck disable=SC2016 # Shell variables are literal documentation contracts.
  assert_succeeds "Fastly primary deployment names the destination service" \
    grep -Fq -- '--service-id "$FASTLY_SERVICE_ID"' "$fastly_deployment"
  assert_fails "Fastly managed deployment does not recommend direct provider deployment" \
    grep -Fq 'fastly compute deploy' "$fastly_deployment"
  assert_succeeds "bare Fastly deploy is explicitly limited to store-free production" \
    grep -Fq 'supports store-free production deployments using a manifest command' "$fastly_deployment_flat"

  # shellcheck disable=SC2016 # GitHub expression is the literal documentation contract.
  assert_fails "lifecycle examples do not reference a cross-job archive path output" \
    grep -Fq '${{ needs.release.outputs.archive }}' "$deploy"
  # shellcheck disable=SC2016 # GitHub expression is the literal documentation contract.
  assert_succeeds "lifecycle examples use the downloaded runner-local archive" \
    test "$(grep -Fc 'app-release-archive: ${{ github.workspace }}/app-release/app-release.tar.gz' "$deploy")" -ge 5
  # shellcheck disable=SC2016 # Awk program must remain single quoted.
  assert_fails "config-push table has no duplicate Markdown separator" \
    awk 'previous && /^\|[ :|-]+\|$/ { found = 1 } { previous = ($0 ~ /^\|[ :|-]+\|$/) } END { exit !found }' "$deploy"
  assert_fails "recovery never recommends removing an exact inactive version" \
    grep -Eiq '(remove|delete).{0,32}(exact|inactive).{0,32}version|(exact|inactive).{0,32}version.{0,32}(remove|delete)' "$deploy" "$adoption"
  local recovery_guide recovery_flat
  for recovery_guide in "$deploy" "$adoption"; do
    recovery_flat="$WORK_DIR/recovery-$(basename "$recovery_guide")"
    tr '\n' ' ' <"$recovery_guide" >"$recovery_flat"
    assert_succeeds "$(basename "$recovery_guide") says version output does not prove current state" \
      grep -Fq 'does not prove its current Fastly state' "$recovery_flat"
    assert_succeeds "$(basename "$recovery_guide") documents exact staging-state inspection" \
      grep -Eq '(reads|inspects) (that|the) exact version' "$recovery_flat"
    assert_succeeds "$(basename "$recovery_guide") deactivates only a staged version" \
      grep -Eq 'deactivates (it only when staged|a staged version)' "$recovery_flat"
    assert_succeeds "$(basename "$recovery_guide") treats an unpublished draft as a no-op" \
      grep -Eq 'succeeds without mutation (for|when).{0,100}unpublished (editable )?draft' "$recovery_flat"
    assert_succeeds "$(basename "$recovery_guide") requires a previous production version" \
      grep -Eq '[Pp]roduction.{0,48}(requires|previous-version|previous version)' "$recovery_flat"
    assert_succeeds "$(basename "$recovery_guide") refuses incompatible staging state" \
      grep -Eiq 'refuses.{0,48}incompatible state|incompatible.{0,48}refuses' "$recovery_flat"
  done
  assert_fails "recovery never assumes an emitted version is an inactive draft" \
    grep -Fq 'inspect and reuse that exact inactive draft' "$deploy" "$adoption"
  assert_fails "recovery never labels an emitted version a recoverable draft" \
    grep -Fq 'recoverable draft' "$deploy" "$adoption"

  assert_succeeds "managed lifecycle comment verifies the immutable release" \
    grep -Fq 'verifies the immutable application release' "$managed_lifecycle_comment"
  # shellcheck disable=SC2016 # Source contract contains literal Rust-doc backticks.
  assert_succeeds "managed lifecycle comment uploads only the recorded package" \
    grep -Fq 'uploads its recorded package with `compute update` to an exact unreachable draft' "$managed_lifecycle_comment"
  assert_succeeds "managed lifecycle comment describes exact logical-link reconciliation" \
    grep -Fq 'reconciles and reads back exact logical resource links' "$managed_lifecycle_comment"
  assert_succeeds "managed lifecycle comment orders publication after verification" \
    grep -Fq 'stages or activates only after verification' "$managed_lifecycle_comment"
  # shellcheck disable=SC2016 # Source contract contains literal Rust-doc backticks.
  assert_succeeds "managed lifecycle comment names both adapter outputs" \
    grep -Fq 'version=<N>` and `package-sha256=<SHA256>' "$managed_lifecycle_comment"
  assert_succeeds "managed lifecycle comment scopes bare manifest compatibility" \
    grep -Fq 'bare store-free production manifest command is a compatibility path outside this managed lifecycle' "$managed_lifecycle_comment"
  # shellcheck disable=SC2016 # Source contract contains literal Rust-doc backticks.
  assert_fails "managed lifecycle comment has no obsolete build-first staging path" \
    grep -Fq 'build + `compute update --autoclone`' "$managed_lifecycle_comment"
  # shellcheck disable=SC2016 # Source contract contains literal Rust-doc backticks.
  assert_fails "managed lifecycle comment has no obsolete production manifest semantics" \
    grep -Fq '`fastly compute deploy` runs via the manifest' "$managed_lifecycle_comment"

  assert_fails "docs contain no staging runtime-store physical name" \
    grep -Fq 'edgezero_runtime_env_staging_' "$corpus"
  # shellcheck disable=SC2016 # Documentation contract contains literal Markdown backticks.
  assert_fails "docs do not prescribe the removed runtime descriptor architecture" \
    grep -Fq 'one physical `edgezero_runtime_env`' "$corpus"
  assert_fails "docs contain no one-service owner guidance" \
    grep -Fq 'owned by one Fastly' "$corpus"
  assert_fails "docs contain no operational staging-twin instruction" \
    grep -Eq '(creates|writes|links|applies).{0,80}(staging twin|staging-twin)' "$corpus"
  assert_fails "docs contain no manual unscoped selector write" \
    grep -Fq -- '--key=EDGEZERO__STORES__' "$corpus"
  assert_fails "lifecycle consumer examples contain no obsolete separate CLI artifact input" \
    grep -Fq 'app-cli-artifact' "$deploy" "$example_deploy"
  assert_fails "lifecycle docs contain no deployer build controls" \
    grep -Eq 'build-mode|build-args' "$deploy" "$adoption_consumer"
}

workflow_duplicate_env_keys() {
  local workflow="$1"
  awk '
    function indentation(line) {
      match(line, /^ */)
      return RLENGTH
    }

    /^[[:space:]]*($|#)/ { next }

    {
      indent = indentation($0)
      if (in_env && indent <= env_indent) {
        in_env = 0
        delete seen
      }

      if (!in_env && $0 ~ /^[ ]*env:[ ]*(#.*)?$/) {
        in_env = 1
        env_indent = indent
        delete seen
        next
      }

      if (in_env && indent == env_indent + 2 &&
          $0 ~ /^[ ]*[A-Za-z_][A-Za-z0-9_]*:/) {
        key = $0
        sub(/^[ ]*/, "", key)
        sub(/:.*/, "", key)
        if (key in seen) print key
        seen[key] = 1
      }
    }
  ' "$workflow" | sort -u
}

workflow_has_no_duplicate_env_keys() {
  local workflow="$1" duplicates
  duplicates=$(workflow_duplicate_env_keys "$workflow")
  if [[ -n "$duplicates" ]]; then
    echo "duplicate workflow env keys: $(tr '\n' ' ' <<<"$duplicates")" >&2
    return 1
  fi
}

test_workflow_duplicate_env_keys() {
  section "workflow duplicate environment keys"
  local duplicate="$WORK_DIR/duplicate-workflow-env.yml"
  cat >"$duplicate" <<'YAML'
jobs:
  smoke:
    runs-on: ubuntu-latest
    env:
      STORE_NAME: first
      STORE_NAME: second
    steps: []
YAML

  assert_equals "duplicate workflow env key is identified" \
    STORE_NAME "$(workflow_duplicate_env_keys "$duplicate")"
  assert_fails "duplicate keys in one workflow env mapping are rejected" \
    workflow_has_no_duplicate_env_keys "$duplicate"
  assert_succeeds "deploy-action workflow has no duplicate env mapping keys" \
    workflow_has_no_duplicate_env_keys "$REPO_ROOT/.github/workflows/deploy-action.yml"
}

test_action_pin_gate() {
  section "action pin gate (structural; branch/floating refs, every YAML form)"
  # The gate parses YAML structurally with yq, so it needs yq to run. Skip locally
  # when yq is absent (CI's static-checks job has it and enforces there).
  if ! command -v yq >/dev/null 2>&1; then
    skip "action pin gate (yq not installed)"
    return 0
  fi
  local checker="$ACTIONS_DIR/deploy-core/tests/check-action-pins.sh"
  local dir="$WORK_DIR/pins"
  mkdir -p "$dir"

  # Each fixture is a real WORKFLOW (proper jobs.<job>.steps nesting) — the checker
  # extracts only genuine action `uses`, not arbitrary map keys. `wrap` writes the
  # jobs/steps scaffolding so the tests exercise the same paths the gate selects.
  wrap() { printf 'jobs:\n  a:\n    steps:\n%s\n' "$1" >"$2"; }

  # Valid pins in block, quoted, and flow forms — a version tag and a full SHA —
  # plus a commented-out branch ref that must be IGNORED (not a real `uses`). A bare
  # major tag (`@v4`) is a deliberately-accepted VERSION TAG under the repo's policy:
  # the gate enforces a concrete, reviewable ref, NOT immutability (a publisher can
  # repoint `@v4`). See check-action-pins.sh's header.
  wrap '      - uses: actions/checkout@v4.3.0
      - "uses": actions/cache@0057852bfaa89a56745cba8c7296529d2fc39830
      - { uses: actions/setup-node@v4 }
      # uses: actions/checkout@main' "$dir/ok.yml"
  assert_succeeds "valid pins (block/quoted/flow, tag+SHA, major tag) pass; a commented branch is ignored" \
    bash "$checker" "$dir/ok.yml"

  # A full semver tag with BOTH a prerelease and build-metadata suffix is valid.
  wrap '      - uses: some/action@v1.2.3-rc.1+build.5' "$dir/semver.yml"
  assert_succeeds "a prerelease+build semver tag (@v1.2.3-rc.1+build.5) is accepted" \
    bash "$checker" "$dir/semver.yml"

  # Every mutable-ref form must be REJECTED — including the ones NO text regex can
  # catch: a unicode-ESCAPED key, a `!!str`-TAGGED value, and a MULTILINE folded
  # scalar. A structural parse sees the `uses` and the `@main` in all of them.
  wrap '      - uses: actions/checkout@main' "$dir/block.yml"
  assert_fails "block @main is rejected" bash "$checker" "$dir/block.yml"

  wrap '      - "uses": actions/checkout@develop' "$dir/quoted.yml"
  assert_fails "quoted-key @develop is rejected" bash "$checker" "$dir/quoted.yml"

  wrap '      - { uses: actions/checkout@latest }' "$dir/flow.yml"
  assert_fails "flow-mapping @latest is rejected" bash "$checker" "$dir/flow.yml"

  wrap '      - uses : actions/checkout@release-2' "$dir/space.yml"
  assert_fails "space-before-colon @release-2 is rejected" bash "$checker" "$dir/space.yml"

  wrap '      - "\u0075ses": actions/checkout@main' "$dir/escaped.yml"
  assert_fails "unicode-escaped key cannot hide @main" bash "$checker" "$dir/escaped.yml"

  wrap '      - uses: !!str actions/checkout@main' "$dir/tagged.yml"
  assert_fails "a !!str-tagged @main is rejected" bash "$checker" "$dir/tagged.yml"

  wrap '      - uses: >-
          actions/checkout@main' "$dir/multiline.yml"
  assert_fails "a multiline folded @main is rejected" bash "$checker" "$dir/multiline.yml"

  # An entirely unpinned ref (no @) is rejected too.
  wrap '      - uses: actions/checkout' "$dir/unpinned.yml"
  assert_fails "an unpinned ref (no @) is rejected" bash "$checker" "$dir/unpinned.yml"

  # A docker ref must itself be pinned: a floating `:latest` or a bare image is
  # rejected, while an @<algo>:<digest> or a version tag passes.
  wrap '      - uses: docker://ghcr.io/x/y:latest' "$dir/docker-latest.yml"
  assert_fails "a floating docker ':latest' is rejected" bash "$checker" "$dir/docker-latest.yml"

  wrap '      - uses: docker://alpine' "$dir/docker-bare.yml"
  assert_fails "a bare docker image (no tag/digest) is rejected" bash "$checker" "$dir/docker-bare.yml"

  wrap '      - uses: docker://ghcr.io/x/y@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef' "$dir/docker-digest.yml"
  assert_succeeds "a docker @sha256 digest is accepted" bash "$checker" "$dir/docker-digest.yml"

  wrap '      - uses: docker://alpine:3.18.4' "$dir/docker-tag.yml"
  assert_succeeds "a docker version tag is accepted" bash "$checker" "$dir/docker-tag.yml"

  # A non-action `uses` field (here an env var literally named `uses`) is NOT an
  # action reference and must NOT be flagged — only job/step/composite `uses` count.
  cat >"$dir/env-uses.yml" <<'YML'
jobs:
  a:
    runs-on: ubuntu-latest
    env:
      uses: some-internal-value@main
    steps:
      - uses: actions/checkout@v4.3.0
YML
  assert_succeeds "a non-action 'uses' field (jobs.<job>.env.uses) is not treated as a ref" \
    bash "$checker" "$dir/env-uses.yml"

  # FAIL CLOSED: a file yq cannot parse must be REJECTED, never silently passed.
  printf 'jobs:\n  a:\n    steps:\n      - uses: actions/checkout@main\n  bad: [unclosed\n' \
    >"$dir/malformed.yml"
  assert_fails "malformed YAML is rejected (fail-closed, not passed unchecked)" \
    bash "$checker" "$dir/malformed.yml"
}

# ---------------------------------------------------------------------------
# capture-previous.sh — the production rollback-target capture. A first deploy
# (no active version) must yield an EMPTY previous-version and still succeed; an
# active version threads out; and an operational failure must fail CLOSED.
# ---------------------------------------------------------------------------
test_capture_previous() {
  section "capture-previous (rollback target)"
  local dir="$WORK_DIR/capture"
  rm -rf "$dir"
  mkdir -p "$dir/bin"
  cat >"$dir/bin/fake-cli" <<'CLI'
#!/usr/bin/env bash
# `active-version --help` is the credential-free preflight: it must run WITHOUT
# the token. Assert that so removing the token scrub would fail the tests.
if [ "$1" = active-version ] && [ "$2" = --help ]; then
  [ -z "${FASTLY_API_TOKEN:-}" ] || { echo "preflight must run without FASTLY_API_TOKEN" >&2; exit 91; }
  exit 0
fi
if [ "$1" = active-version ]; then
  # FAKE_SILENT models a broken CLI that exits 0 but prints no contract line.
  [ -n "${FAKE_SILENT:-}" ] || printf '%s\n' "${FAKE_VERSION_LINE-version=}"
  # FAKE_EXTRA_LINE models a CLI emitting a SECOND contract line.
  [ -z "${FAKE_EXTRA_LINE:-}" ] || printf '%s\n' "$FAKE_EXTRA_LINE"
  exit "${FAKE_EXIT:-0}"
fi
exit 3
CLI
  chmod +x "$dir/bin/fake-cli"

  run_capture() {
    : >"$dir/out.txt"
    PATH="$dir/bin:$PATH" \
      EDGEZERO__APP__CLI__BIN=fake-cli \
      EDGEZERO__FASTLY__SERVICE_ID=svc \
      EDGEZERO__FASTLY__API_TOKEN=tok \
      GITHUB_OUTPUT="$dir/out.txt" \
      FAKE_VERSION_LINE="${FVL-version=}" FAKE_EXIT="${FE:-0}" FAKE_SILENT="${FS:-}" \
      FAKE_EXTRA_LINE="${FXL:-}" \
      "$ACTIONS_DIR/deploy-fastly/scripts/capture-previous.sh"
  }
  capture_prev() { sed -nE 's/^previous-version=(.*)$/\1/p' "$dir/out.txt"; }

  # First deploy: no active version (empty `version=`) → empty target, success.
  FVL='version=' FE=0 assert_succeeds "first deploy: capture succeeds with no active version" run_capture
  assert_equals "first deploy: previous-version is empty" "" "$(capture_prev)"

  # Normal deploy: an active version threads out as previous-version.
  FVL='version=40' FE=0 assert_succeeds "capture succeeds with an active version" run_capture
  assert_equals "previous-version threads the active version" "40" "$(capture_prev)"

  # Operational failure: a non-zero active-version exit must fail CLOSED, so a
  # production deploy never proceeds with no captured rollback target.
  FVL='' FE=2 assert_fails "capture fails closed when active-version errors" run_capture

  # A silent exit-ZERO CLI (no `version=` line at all) must ALSO fail closed —
  # not be mistaken for a first deploy.
  FS=1 FE=0 assert_fails "capture fails closed on a silent exit-zero CLI" run_capture

  # A MALFORMED value (a `version=` line that isn't empty and isn't all digits)
  # must fail closed, not be silently dropped to an empty first-deploy target.
  FVL='version=12abc' FE=0 assert_fails "capture fails closed on a malformed version value" run_capture

  # ORDER must not matter: a malformed line followed by a well-formed one must
  # STILL fail closed (taking only the last line would read this as a first
  # deploy). Exactly one contract line is required.
  FVL='version=12abc' FXL='version=' FE=0 \
    assert_fails "capture fails closed when a malformed line precedes a valid one" run_capture
  FVL='version=40' FXL='version=41' FE=0 \
    assert_fails "capture fails closed on conflicting version lines" run_capture

  # A CLI without `active-version` fails the credential-free preflight early.
  printf '#!/usr/bin/env bash\nexit 2\n' >"$dir/bin/fake-cli"
  chmod +x "$dir/bin/fake-cli"
  assert_fails "capture fails when the CLI lacks active-version" run_capture
}

# ---------------------------------------------------------------------------
# healthcheck.sh — the probe path is threaded to the CLI and validated
# ---------------------------------------------------------------------------
# Runs healthcheck.sh against a fake app CLI that records its argv and emits the
# healthy verdict. Returns the recorded argv (one arg per line).
run_healthcheck_argv() {
  local dir="$WORK_DIR/healthcheck-argv"
  rm -rf "$dir"
  mkdir -p "$dir/bin"
  cat >"$dir/bin/fake-cli" <<'CLI'
#!/usr/bin/env bash
printf '%s\n' "$@" >"$FAKE_ARGV_OUT"
echo "status-code=200"
echo "healthy=true"
CLI
  chmod +x "$dir/bin/fake-cli"
  PATH="$dir/bin:$PATH" FAKE_ARGV_OUT="$dir/argv.txt" \
    EDGEZERO__APP__CLI__BIN=fake-cli \
    EDGEZERO__LIFECYCLE__SERVICE_ID=svc123 \
    EDGEZERO__LIFECYCLE__VERSION=7 \
    EDGEZERO__LIFECYCLE__DOMAIN=www.example.com \
    EDGEZERO__LIFECYCLE__PATH="${HC_PATH:-/}" \
    EDGEZERO__DEPLOY__TO=production \
    EDGEZERO__LIFECYCLE__RETRY=1 \
    EDGEZERO__LIFECYCLE__RETRY_DELAY=0 \
    EDGEZERO__LIFECYCLE__TIMEOUT=1 \
    "$ACTIONS_DIR/healthcheck-fastly/scripts/healthcheck.sh" >/dev/null 2>&1
  cat "$dir/argv.txt" 2>/dev/null
}

test_healthcheck_path() {
  section "healthcheck probe path"
  # healthcheck.sh gates on a Linux x86-64 runner, so only there does main()
  # reach the CLI invocation whose argv we inspect. Skip elsewhere (local macOS);
  # CI's static-checks job runs on Linux and exercises it for real.
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64 | Linux-amd64) ;;
    *)
      skip "healthcheck path threading (non-Linux runner)"
      return
      ;;
  esac

  # Default '/' is threaded as --path.
  local default_argv after
  default_argv=$(run_healthcheck_argv)
  assert_succeeds "default path is threaded as --path" grep -qx -- '--path' <<<"$default_argv"
  after=$(grep -A1 -x -- '--path' <<<"$default_argv" | tail -n1)
  assert_equals "default --path value is '/'" "/" "$after"

  # A custom path is threaded verbatim.
  local custom_argv
  custom_argv=$(HC_PATH=/health run_healthcheck_argv)
  after=$(grep -A1 -x -- '--path' <<<"$custom_argv" | tail -n1)
  assert_equals "a custom --path value is threaded to the CLI" "/health" "$after"

  # A path without a leading slash fails closed, before the CLI is invoked.
  assert_fails "a path without a leading slash is rejected" \
    env PATH="$WORK_DIR/healthcheck-argv/bin:$PATH" EDGEZERO__APP__CLI__BIN=fake-cli \
    EDGEZERO__LIFECYCLE__SERVICE_ID=svc123 EDGEZERO__LIFECYCLE__VERSION=7 \
    EDGEZERO__LIFECYCLE__DOMAIN=www.example.com EDGEZERO__LIFECYCLE__PATH=health \
    EDGEZERO__DEPLOY__TO=production EDGEZERO__LIFECYCLE__RETRY=1 \
    EDGEZERO__LIFECYCLE__RETRY_DELAY=0 EDGEZERO__LIFECYCLE__TIMEOUT=1 \
    "$ACTIONS_DIR/healthcheck-fastly/scripts/healthcheck.sh"

  # timeout=0 becomes curl --max-time 0 (no limit): must be rejected. retry-delay=0
  # is legitimate (no wait), so only timeout is constrained to a positive integer.
  assert_fails "a zero timeout is rejected (would disable curl's timeout)" \
    env PATH="$WORK_DIR/healthcheck-argv/bin:$PATH" EDGEZERO__APP__CLI__BIN=fake-cli \
    EDGEZERO__LIFECYCLE__SERVICE_ID=svc123 EDGEZERO__LIFECYCLE__VERSION=7 \
    EDGEZERO__LIFECYCLE__DOMAIN=www.example.com EDGEZERO__LIFECYCLE__PATH=/ \
    EDGEZERO__DEPLOY__TO=production EDGEZERO__LIFECYCLE__RETRY=1 \
    EDGEZERO__LIFECYCLE__RETRY_DELAY=0 EDGEZERO__LIFECYCLE__TIMEOUT=0 \
    "$ACTIONS_DIR/healthcheck-fastly/scripts/healthcheck.sh"
}

# ---------------------------------------------------------------------------
# The mutation-attempted reconcile signal: a provider mutation whose canonical
# output line is missing STILL fails the step (loud), but the signal is already
# published (best-effort) so an `if: always()` caller can reconcile provider state.
# ---------------------------------------------------------------------------
test_mutation_attempted_signal() {
  section "mutation-attempted reconcile signal"
  local dir="$WORK_DIR/mutation-signal"
  rm -rf "$dir"
  mkdir -p "$dir/bin" "$dir/app" "$dir/release"
  printf '[app]\nname = "demo"\n' >"$dir/release/edgezero.toml"
  # A CLI that SUCCEEDS (exit 0) but emits no canonical line.
  printf '#!/usr/bin/env bash\nexit 0\n' >"$dir/bin/fake-cli"
  chmod +x "$dir/bin/fake-cli"
  # config-push's committed-source guard needs the app dir to be a clean Git
  # checkout; an empty freshly-inited repo is clean and lets the CLI be reached.
  git -C "$dir/app" init -q

  # config-push (cross-platform): missing pushed-key fails the step, yet
  # mutation-attempted=true is already written to GITHUB_OUTPUT.
  local out="$dir/cp-out.txt" rc=0
  : >"$out"
  env PATH="$dir/bin:$PATH" EDGEZERO__APP__CLI__BIN=fake-cli EDGEZERO__FASTLY__API_TOKEN=tok \
    GITHUB_WORKSPACE="$dir" EDGEZERO__PROJECT__WORKING_DIRECTORY=app GITHUB_OUTPUT="$out" \
    EDGEZERO__CONFIG_PUSH__MANIFEST="$dir/release/edgezero.toml" \
    EDGEZERO__CONFIG_PUSH__APP_CONFIG_INLINE='x = 1' \
    "$ACTIONS_DIR/config-push-fastly/scripts/config-push.sh" >/dev/null 2>&1 || rc=$?
  assert_succeeds "config-push fails on a missing canonical line" test "$rc" -ne 0
  assert_succeeds "config-push still signals mutation-attempted on that failure" \
    grep -qx 'mutation-attempted=true' "$out"

  # rollback gates on a Linux runner; only there does main() reach the CLI.
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64 | Linux-amd64) ;;
    *)
      skip "rollback mutation-attempted signal (non-Linux runner)"
      return
      ;;
  esac
  local rout="$dir/rb-out.txt"
  rc=0
  : >"$rout"
  env PATH="$dir/bin:$PATH" EDGEZERO__APP__CLI__BIN=fake-cli EDGEZERO__FASTLY__API_TOKEN=tok \
    EDGEZERO__LIFECYCLE__SERVICE_ID=svc123 EDGEZERO__LIFECYCLE__VERSION=9 \
    EDGEZERO__LIFECYCLE__ROLLBACK_TO=8 EDGEZERO__DEPLOY__TO=production GITHUB_OUTPUT="$rout" \
    "$ACTIONS_DIR/rollback-fastly/scripts/rollback.sh" >/dev/null 2>&1 || rc=$?
  assert_succeeds "rollback fails on a missing rolled-back-to line" test "$rc" -ne 0
  assert_succeeds "rollback still signals mutation-attempted on that failure" \
    grep -qx 'mutation-attempted=true' "$rout"

  # A missing CLI must NOT signal a mutation — require_cmd fails before the emit.
  : >"$rout"
  rc=0
  env PATH="$dir/bin:$PATH" EDGEZERO__APP__CLI__BIN=nonexistent-cli EDGEZERO__FASTLY__API_TOKEN=tok \
    EDGEZERO__LIFECYCLE__SERVICE_ID=svc123 EDGEZERO__LIFECYCLE__VERSION=9 \
    EDGEZERO__LIFECYCLE__ROLLBACK_TO=8 EDGEZERO__DEPLOY__TO=production GITHUB_OUTPUT="$rout" \
    "$ACTIONS_DIR/rollback-fastly/scripts/rollback.sh" >/dev/null 2>&1 || rc=$?
  assert_succeeds "a rollback whose CLI is missing fails" test "$rc" -ne 0
  assert_fails "a rollback whose CLI is missing does NOT signal mutation-attempted" \
    grep -qx 'mutation-attempted=true' "$rout"

  # On a CLI failure the exit status is surfaced BEFORE any output write, so
  # rolled-back-to is not emitted (an output-write failure cannot mask the status).
  printf '#!/usr/bin/env bash\necho "rolled-back-to=8"\nexit 3\n' >"$dir/bin/fake-cli"
  chmod +x "$dir/bin/fake-cli"
  : >"$rout"
  rc=0
  env PATH="$dir/bin:$PATH" EDGEZERO__APP__CLI__BIN=fake-cli EDGEZERO__FASTLY__API_TOKEN=tok \
    EDGEZERO__LIFECYCLE__SERVICE_ID=svc123 EDGEZERO__LIFECYCLE__VERSION=9 \
    EDGEZERO__LIFECYCLE__ROLLBACK_TO=8 EDGEZERO__DEPLOY__TO=production GITHUB_OUTPUT="$rout" \
    "$ACTIONS_DIR/rollback-fastly/scripts/rollback.sh" >/dev/null 2>&1 || rc=$?
  assert_succeeds "a failing rollback CLI exits non-zero" test "$rc" -ne 0
  assert_succeeds "a failing rollback still signals mutation-attempted" \
    grep -qx 'mutation-attempted=true' "$rout"
  assert_fails "a failing rollback does NOT write rolled-back-to (status not masked)" \
    grep -qx 'rolled-back-to=8' "$rout"
}

test_build_app_cli_archive() {
  section "build-app-cli archive contract"
  local dir="$WORK_DIR/build-app-cli-archive"
  local app_dir="$dir/workspace/app"
  local action_ws="$dir/runner/invocation"
  local cached_target="$dir/runner/edgezero-rust-cache/example-app/target"
  mkdir -p "$app_dir" "$dir/bin" "$action_ws" "$cached_target/release"
  touch "$cached_target/restored-cache-entry"
  printf '#!/usr/bin/env bash\n# stale cached CLI\nexit 0\n' >"$cached_target/release/fixture-cli"
  chmod +x "$cached_target/release/fixture-cli"
  printf '[package]\nname = "fixture-cli"\nversion = "1.2.3"\nedition = "2021"\n' \
    >"$app_dir/Cargo.toml"
  printf 'version = 3\n' >"$app_dir/Cargo.lock"

  cat >"$dir/bin/uname" <<'EOF'
#!/usr/bin/env bash
case "${1:-}" in
  -s) printf 'Linux\n' ;;
  -m) printf 'x86_64\n' ;;
  *) exit 2 ;;
esac
EOF
  cat >"$dir/bin/rustup" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF
  cat >"$dir/bin/rustc" <<'EOF'
#!/usr/bin/env bash
printf 'rustc 1.95.0\nhost: x86_64-unknown-linux-gnu\n'
EOF
  # Models Cargo's output layout: `--target` beats CARGO_BUILD_TARGET, and any
  # selected target nests the profile directory under the triple.
  cat >"$dir/bin/cargo" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
case " $* " in
  *" metadata "*)
    jq -n --arg root "$FAKE_APP_DIR" \
      '{workspace_root:$root,packages:[{name:"fixture-cli",version:"1.2.3",manifest_path:($root + "/Cargo.toml"),targets:[{kind:["bin"],name:"fixture-cli"}]}]}'
    ;;
  *" build "*)
    target="${CARGO_BUILD_TARGET:-}"
    while (($#)); do
      [[ "$1" != --target ]] || target="$2"
      shift
    done
    out="$CARGO_TARGET_DIR/${target:+$target/}release"
    mkdir -p "$out"
    cat >"$out/fixture-cli" <<'CLI'
#!/usr/bin/env bash
# fresh build
test "${1:-}" = --help
CLI
    chmod +x "$out/fixture-cli"
    ;;
  *) exit 2 ;;
esac
EOF
  chmod +x "$dir/bin/uname" "$dir/bin/rustup" "$dir/bin/rustc" "$dir/bin/cargo"

  local handoff="$dir/build-outputs" published="$dir/published-outputs"
  assert_succeeds "build-app-cli produces its archive with a fake toolchain" \
    env PATH="$dir/bin:$PATH" FAKE_APP_DIR="$app_dir" CARGO_BUILD_TARGET=wasm32-wasip1 \
    GITHUB_WORKSPACE="$dir/workspace" RUNNER_TEMP="$dir/runner" \
    EDGEZERO__ACTION__ROOT="$REPO_ROOT" \
    EDGEZERO__ACTION__WORKSPACE="$action_ws" \
    EDGEZERO__RUST_CACHE__TARGET_DIR="$cached_target" \
    EDGEZERO__ACTION__OUTPUT_FILE="$handoff" \
    EDGEZERO__APP__CLI__PACKAGE=fixture-cli \
    EDGEZERO__APP__CLI__ARTIFACT=fixture-upload-name \
    EDGEZERO__PROJECT__WORKING_DIRECTORY=app \
    EDGEZERO__PROVIDER__ENV_CLEAR='[]' \
    bash "$ACTIONS_DIR/build-app-cli/scripts/build-app-cli.sh"

  EDGEZERO__BUILD__OUTPUTS_FILE="$handoff" \
    EDGEZERO__ACTION__WORKSPACE="$action_ws" GITHUB_OUTPUT="$published" \
    bash "$ACTIONS_DIR/build-app-cli/scripts/publish-outputs.sh" >/dev/null

  local tarball
  tarball=$(sed -n 's/^tarball-path=//p' "$published")
  assert_equals "published tarball-path resolves to app-cli.tar" \
    "$(realpath "$action_ws/app-cli.tar")" "$tarball"
  assert_succeeds "the published app-cli.tar exists" test -f "$tarball"
  assert_equals "the uploaded archive keeps the application CLI and metadata" \
    $'app-cli-meta.json\nfixture-cli' "$(tar -tf "$tarball" | sort)"
  assert_succeeds "the configurable GitHub artifact name is preserved" \
    grep -qx 'app-cli-artifact=fixture-upload-name' "$published"
  assert_succeeds "build-app-cli builds the native target in the restored Cargo target directory" \
    test -x "$cached_target/x86_64-unknown-linux-gnu/release/fixture-cli"
  assert_succeeds "build-app-cli preserves restored Cargo target artifacts" \
    test -f "$cached_target/restored-cache-entry"
  assert_equals "build-app-cli packages this build's executable, not a stale cached one" \
    "# fresh build" "$(tar -xOf "$tarball" fixture-cli | sed -n 2p)"
  assert_succeeds "the upload step consumes the published tarball-path" \
    grep -Fq "path: \${{ steps.build.outputs['tarball-path'] }}" \
    "$ACTIONS_DIR/build-app-cli/action.yml"
}

# ---------------------------------------------------------------------------
# publish-outputs.sh — the trusted output boundary of the two-step build.
# ---------------------------------------------------------------------------
test_publish_outputs() {
  section "publish-outputs (trusted output boundary)"
  assert_succeeds "build-app-cli stages the uploaded archive as app-cli.tar" \
    grep -Fq "local tarball=\"\$stage_root/../app-cli.tar\"" \
    "$ACTIONS_DIR/build-app-cli/scripts/build-app-cli.sh"

  local dir="$WORK_DIR/publish"
  rm -rf "$dir"
  mkdir -p "$dir/rt/ws" "$dir/rt/sibling"
  local pub="$ACTIONS_DIR/build-app-cli/scripts/publish-outputs.sh"
  local ws="$dir/rt/ws"
  touch "$ws/app-cli.tar"
  touch "$dir/rt/sibling/cli.tar" # a SIBLING invocation's file: under RUNNER_TEMP, not our workspace
  # The canonical path publish-outputs must emit (computed with its own helper).
  local expected
  expected=$(bash -c "source '$ACTIONS_DIR/build-app-cli/scripts/common.sh'; canonical_path '$ws/app-cli.tar'")

  # A valid handoff, with a TAMPERED trailing duplicate tarball-path: first wins.
  {
    printf 'app-cli-version=1.2.3\n'
    printf 'app-cli-package=my-cli\n'
    printf 'app-cli-bin=my-cli\n'
    printf 'app-cli-artifact=edgezero-cli\n'
    printf 'tarball-path=%s\n' "$ws/app-cli.tar"
    printf 'tarball-path=/evil/hijack.tar\n'
  } >"$dir/outputs.env"
  local out="$dir/gh-output"
  : >"$out"
  RUNNER_TEMP="$dir/rt" EDGEZERO__ACTION__WORKSPACE="$ws" \
    EDGEZERO__BUILD__OUTPUTS_FILE="$dir/outputs.env" GITHUB_OUTPUT="$out" \
    bash "$pub" >/dev/null 2>&1
  # Publishes the CANONICAL path (first occurrence) — a symlink cannot redirect the
  # upload after the check.
  assert_succeeds "publishes the canonical tarball-path (first occurrence)" \
    grep -qx "tarball-path=$expected" "$out"
  assert_fails "ignores a tampered trailing duplicate tarball-path" \
    grep -qx 'tarball-path=/evil/hijack.tar' "$out"
  assert_succeeds "publishes the version" grep -qx 'app-cli-version=1.2.3' "$out"

  # A tarball-path under RUNNER_TEMP but in a SIBLING invocation's dir is refused —
  # confinement is to THIS workspace, not the whole temp root.
  printf 'app-cli-version=1\napp-cli-package=p\napp-cli-bin=b\napp-cli-artifact=a\ntarball-path=%s\n' \
    "$dir/rt/sibling/cli.tar" >"$dir/sibling.env"
  assert_fails_with "a tarball-path outside this invocation's workspace is refused" \
    "not beneath this invocation's workspace" \
    env RUNNER_TEMP="$dir/rt" EDGEZERO__ACTION__WORKSPACE="$ws" \
    EDGEZERO__BUILD__OUTPUTS_FILE="$dir/sibling.env" GITHUB_OUTPUT="$dir/o2" \
    bash "$pub"

  # A missing required output fails closed.
  printf 'app-cli-version=1\n' >"$dir/partial.env"
  assert_fails "a missing required output fails closed" \
    env RUNNER_TEMP="$dir/rt" EDGEZERO__ACTION__WORKSPACE="$ws" \
    EDGEZERO__BUILD__OUTPUTS_FILE="$dir/partial.env" GITHUB_OUTPUT="$dir/o3" \
    bash "$pub"

  # The isolation of the GitHub file-command channels is proved at RUNTIME by the
  # scrubbed-ancestor test (the re-exec strips them from the process image);
  # blanking them in the step `env:` would be an ineffective no-op (the runner
  # reinjects reserved GITHUB_* values), so this action must NOT rely on that. The
  # re-exec must strip all five — guard against dropping one.
  local common="$ACTIONS_DIR/build-app-cli/scripts/common.sh" ch
  for ch in GITHUB_ENV GITHUB_OUTPUT GITHUB_PATH GITHUB_STATE GITHUB_STEP_SUMMARY; do
    assert_succeeds "the re-exec strips $ch from the process image" \
      grep -qE "for ghvar in .*\b$ch\b" "$common"
  done
}

# ---------------------------------------------------------------------------
# cleanup_sensitive_temps — a removal FAILURE must fail the action (§13), while
# a real error code is preserved.
# ---------------------------------------------------------------------------
test_cleanup_sensitive_temps() {
  section "sensitive temp cleanup surfaces failures"
  local lib="$ACTIONS_DIR/deploy-core/scripts/common.sh"
  local dir="$WORK_DIR/cleanup-sensitive"
  rm -rf "$dir"
  mkdir -p "$dir/undeletable"

  local f="$dir/f" rc=0
  : >"$f"
  bash -c "source '$lib'; trap \"cleanup_sensitive_temps '$f'\" EXIT; exit 0" || rc=$?
  assert_succeeds "a successful cleanup preserves exit 0" test "$rc" -eq 0
  assert_fails "the sensitive file is removed" test -e "$f"

  # `rm -f` cannot remove a directory, so this deterministically fails regardless
  # of uid (root included).
  rc=0
  bash -c "source '$lib'; trap \"cleanup_sensitive_temps '$dir/undeletable'\" EXIT; exit 0" >/dev/null 2>&1 || rc=$?
  assert_succeeds "a cleanup failure on a clean exit fails the action" test "$rc" -ne 0

  rc=0
  bash -c "source '$lib'; trap \"cleanup_sensitive_temps '$dir/undeletable'\" EXIT; exit 5" >/dev/null 2>&1 || rc=$?
  assert_succeeds "a cleanup failure preserves the original non-zero exit" test "$rc" -eq 5
}

# ---------------------------------------------------------------------------
# deploy.sh — mutation-attempted must reflect ACTUAL invocation, not setup.
# ---------------------------------------------------------------------------
test_deploy_signal_timing() {
  section "deploy mutation-attempted timing"
  local dir="$WORK_DIR/deploy-signal"
  rm -rf "$dir"
  mkdir -p "$dir/bin" "$dir/app" "$dir/rt"
  make_fastly_release_fixture "$dir/application"
  local release_root="$dir/application/release" package_digest
  package_digest=$(hash_file "$release_root/package/app.tar.gz")
  # The fake CLI records whether the signal was ALREADY in GITHUB_OUTPUT when it
  # ran — proving the launcher publishes it BEFORE the mutation (so a cancel
  # mid-mutation CAN preserve it; a hard runner loss can still drop it), not after
  # the CLI returns.
  cat >"$dir/bin/fakecli" <<'CLI'
#!/usr/bin/env bash
if grep -qx 'mutation-attempted=true' "${GITHUB_OUTPUT:-/dev/null}" 2>/dev/null; then
  echo "signal-before-cli=yes" >"$PROBE"
else
  echo "signal-before-cli=no" >"$PROBE"
fi
printf '%s\n' "$@" >"$PROBE.argv"
printf '%s\n' "${EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME:-}" >"$PROBE.selector"
release_root=""
previous=""
for arg in "$@"; do
  if [[ "$previous" == "--application-release" ]]; then release_root="$arg"; fi
  previous="$arg"
done
for member in cli/app-cli.tar.gz package/app.tar.gz edgezero.toml adapter/fastly.toml; do
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$release_root/$member" | awk '{ print $1 }'
  else
    shasum -a 256 "$release_root/$member" | awk '{ print $1 }'
  fi
done >"$PROBE.bytes"
if command -v sha256sum >/dev/null 2>&1; then
  digest=$(sha256sum "$release_root/package/app.tar.gz" | awk '{ print $1 }')
else
  digest=$(shasum -a 256 "$release_root/package/app.tar.gz" | awk '{ print $1 }')
fi
echo "package-sha256=$digest"
echo "version=42"
CLI
  chmod +x "$dir/bin/fakecli"
  printf 'FASTLY_API_TOKEN\0FASTLY_SERVICE_ID\0' >"$dir/clear.nul"
  printf '%s\0' --service-id svc123 --application-release "$release_root" >"$dir/flags.nul"

  run_deploy() {
    env -i PATH="$dir/bin:$PATH" RUNNER_TEMP="$dir/rt" GITHUB_OUTPUT="$dir/out" \
      PROBE="$dir/probe" EXPECTED_PACKAGE_DIGEST="$package_digest" \
      EDGEZERO__FASTLY__API_TOKEN=tok EDGEZERO__FASTLY__SERVICE_ID=svc123 \
      EDGEZERO__APP__RELEASE__PACKAGE_DIGEST="${3-$package_digest}" \
      EDGEZERO__APP__CLI__BIN="$1" EDGEZERO__ADAPTER=fastly \
      EDGEZERO__PROJECT__WORKING_DIRECTORY="$dir/app" \
      EDGEZERO__DEPLOY__FLAGS_FILE="$dir/flags.nul" \
      EDGEZERO__PROVIDER__ENV_CLEAR_FILE="$dir/clear.nul" \
      EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME="${2:-publisher_a}" \
      bash "$ACTIONS_DIR/deploy-fastly/scripts/deploy.sh"
  }

  # An invalid verified-release digest fails before the mutating CLI is reached.
  : >"$dir/out"
  assert_fails "deploy requires a verified release package digest" \
    run_deploy fakecli publisher_a invalid
  assert_fails "an invalid release package digest causes no provider mutation" \
    grep -qx 'mutation-attempted=true' "$dir/out"

  # The CLI is invoked and succeeds: both signal and version are emitted.
  : >"$dir/out"
  : >"$dir/probe"
  assert_succeeds "a successful deploy exits 0" run_deploy fakecli
  assert_succeeds "an invoked deploy signals mutation-attempted" \
    grep -qx 'mutation-attempted=true' "$dir/out"
  assert_succeeds "an invoked deploy emits fastly-version" grep -qx 'fastly-version=42' "$dir/out"
  assert_succeeds "an invoked deploy emits its verified package digest" \
    grep -qx "package-digest=$package_digest" "$dir/out"
  assert_equals "deploy receives the typed release root before passthrough" \
    $'deploy\n--adapter\nfastly\n--service-id\nsvc123\n--application-release\n'"$release_root" \
    "$(cat "$dir/probe.argv")"
  assert_fails "deploy receives no raw package flag" grep -Eq '^(--package|-p)$' "$dir/probe.argv"
  # Durability (best-effort): the signal was present BEFORE the CLI finished, so a
  # cancel/timeout mid-mutation CAN preserve it — though a hard runner loss can
  # still drop it, so its absence is not proof of no mutation.
  assert_equals "the signal is published before the CLI runs" \
    "signal-before-cli=yes" "$(cat "$dir/probe")"

  local first_selector first_digest second_selector second_digest first_release_hashes second_release_hashes first_argv
  first_selector=$(cat "$dir/probe.selector")
  first_digest=$(sed -n 's/^package-digest=//p' "$dir/out")
  first_release_hashes=$(cat "$dir/probe.bytes")
  first_argv=$(cat "$dir/probe.argv")
  printf '%s\0' --service-id svc123 --staging --application-release "$release_root" >"$dir/flags.nul"
  : >"$dir/out"
  assert_succeeds "the same release deploys with a second publisher selector" \
    run_deploy fakecli publisher_b
  second_selector=$(cat "$dir/probe.selector")
  second_digest=$(sed -n 's/^package-digest=//p' "$dir/out")
  second_release_hashes=$(cat "$dir/probe.bytes")
  assert_equals "runtime selector A reaches the app CLI" publisher_a "$first_selector"
  assert_equals "runtime selector B reaches the app CLI" publisher_b "$second_selector"
  assert_fails "the first immutable-release deploy targets production" \
    grep -qx -- '--staging' <<<"$first_argv"
  assert_succeeds "the second immutable-release deploy targets staging" \
    grep -qx -- '--staging' "$dir/probe.argv"
  assert_equals "runtime selector changes do not change the package digest" \
    "$first_digest" "$second_digest"
  assert_equals "runtime selector changes do not change CLI, package, or manifest bytes" \
    "$first_release_hashes" "$second_release_hashes"
  assert_equals "all four immutable release members were compared" 4 \
    "$(printf '%s\n' "$second_release_hashes" | grep -cE '^[0-9a-f]{64}$')"

  # Setup fails BEFORE invocation (the CLI binary is missing): NO false signal.
  : >"$dir/out"
  assert_fails "a deploy that never reaches the CLI fails" run_deploy nonexistent-bin
  assert_fails "a deploy that never reaches the CLI does NOT signal mutation-attempted" \
    grep -qx 'mutation-attempted=true' "$dir/out"

  # Version parse: the app CLI tees the provider output BEFORE its canonical line, so
  # a conforming deploy routinely prints the SAME `version=` twice. Benign duplicates
  # must resolve to that one value; two DIFFERENT versions must fail closed.
  printf '#!/usr/bin/env bash\necho "package-sha256=%s"\necho "version=42"\necho "Deployed package (service x, version 42)"\necho "version=42"\n' "$package_digest" >"$dir/bin/dup-cli"
  chmod +x "$dir/bin/dup-cli"
  : >"$dir/out"
  assert_succeeds "a deploy that prints the same version twice succeeds" run_deploy dup-cli
  assert_succeeds "duplicate identical version lines resolve to the one value" \
    grep -qx 'fastly-version=42' "$dir/out"

  printf '#!/usr/bin/env bash\necho "package-sha256=%s"\necho "version=42"\necho "version=43"\n' "$package_digest" >"$dir/bin/conflict-cli"
  chmod +x "$dir/bin/conflict-cli"
  : >"$dir/out"
  assert_fails "conflicting version values fail closed" run_deploy conflict-cli
  assert_fails "no fastly-version is threaded on a conflicting deploy" \
    grep -q '^fastly-version=' "$dir/out"
  assert_succeeds "a valid package digest survives a conflicting version contract" \
    grep -qx "package-digest=$package_digest" "$dir/out"

  # A malformed `version=` line must fail closed even BESIDE a valid one — the
  # malformed line must be rejected before the valid values are deduplicated.
  printf '#!/usr/bin/env bash\necho "package-sha256=%s"\necho "version=42"\necho "version=43x"\n' "$package_digest" >"$dir/bin/malformed-cli"
  chmod +x "$dir/bin/malformed-cli"
  : >"$dir/out"
  assert_fails "a malformed version line fails closed even beside a valid one" run_deploy malformed-cli
  assert_fails "no fastly-version is threaded when any version line is malformed" \
    grep -q '^fastly-version=' "$dir/out"
  assert_succeeds "a valid package digest survives a malformed version contract" \
    grep -qx "package-digest=$package_digest" "$dir/out"

  cat >"$dir/bin/missing-package-cli" <<'CLI'
#!/usr/bin/env bash
echo "version=42"
CLI
  cat >"$dir/bin/mismatched-package-cli" <<'CLI'
#!/usr/bin/env bash
echo "package-sha256=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
echo "version=42"
CLI
  chmod +x "$dir/bin/missing-package-cli" "$dir/bin/mismatched-package-cli"
  for cli in missing-package-cli mismatched-package-cli; do
    : >"$dir/out"
    assert_fails "$cli fails its successful-deploy package contract" run_deploy "$cli"
    assert_succeeds "$cli retains the independently valid recovery version" \
      grep -qx 'fastly-version=42' "$dir/out"
    assert_fails "$cli emits no unverified package digest" \
      grep -q '^package-digest=' "$dir/out"
  done

  # A managed deploy can create a recoverable draft and emit its version before a
  # later operation fails. The wrapper must retain that exact version while
  # preserving the provider/CLI status. Invalid output on failure stays silent.
  cat >"$dir/bin/failed-valid-cli" <<'CLI'
#!/usr/bin/env bash
echo "package-sha256=$EXPECTED_PACKAGE_DIGEST"
echo "version=42"
exit 37
CLI
  cat >"$dir/bin/failed-conflict-cli" <<'CLI'
#!/usr/bin/env bash
echo "version=42"
echo "version=43"
exit 38
CLI
  cat >"$dir/bin/failed-malformed-cli" <<'CLI'
#!/usr/bin/env bash
echo "version=42x"
exit 39
CLI
  cat >"$dir/bin/failed-absent-cli" <<'CLI'
#!/usr/bin/env bash
echo "provider failed before returning a version"
exit 40
CLI
  cat >"$dir/bin/failed-output-cli" <<'CLI'
#!/usr/bin/env bash
rm -f "$GITHUB_OUTPUT"
mkdir "$GITHUB_OUTPUT"
echo "package-sha256=$EXPECTED_PACKAGE_DIGEST"
echo "version=42"
exit 41
CLI
  chmod +x "$dir/bin"/failed-*-cli

  local rc=0
  : >"$dir/out"
  run_deploy failed-valid-cli >/dev/null 2>&1 || rc=$?
  assert_equals "failed deploy preserves its original status after valid version parse" "37" "$rc"
  assert_succeeds "failed deploy retains its recoverable version" \
    grep -qx 'fastly-version=42' "$dir/out"
  assert_succeeds "failed deploy retains its verified package digest" \
    grep -qx "package-digest=$package_digest" "$dir/out"

  local cli expected
  for cli in failed-conflict-cli failed-malformed-cli failed-absent-cli; do
    case "$cli" in
      failed-conflict-cli) expected=38 ;;
      failed-malformed-cli) expected=39 ;;
      failed-absent-cli) expected=40 ;;
    esac
    : >"$dir/out"
    rc=0
    run_deploy "$cli" >/dev/null 2>&1 || rc=$?
    assert_equals "$cli preserves the original failure status" "$expected" "$rc"
    assert_fails "$cli emits no untrusted fastly-version" grep -q '^fastly-version=' "$dir/out"
  done

  rc=0
  rm -rf "$dir/out"
  : >"$dir/out"
  run_deploy failed-output-cli >/dev/null 2>&1 || rc=$?
  assert_equals "failed deploy preserves provider status when recovery output cannot be written" \
    41 "$rc"
  rm -rf "$dir/out"
}

test_recovery_version_parse() {
  section "recovery active-version parse (SIGPIPE-safe)"
  # Mirrors the deploy guide's lost-version recovery snippet. It must extract the
  # version with HERE-STRINGS, never `printf … | grep -q`: grep -q exits on the
  # first match and SIGPIPEs the writer, which under `set -eo pipefail` returns 141
  # and FAILS the step (skipping rollback) whenever active-version prints extra
  # lines. This test runs the exact parse and pins each accept/reject case.
  # Mirrors the guide's parse LOGIC verbatim, including its FAIL-CLOSED exits: a
  # malformed or duplicated `version=` line must exit NON-ZERO (`exit 1`), so a
  # future regression that recognises bad output but exits 0 — silently skipping
  # rollback — is caught here, not just its sentinel text. `recover_version` prints
  # the extracted digits and propagates that exit status.
  local parse
  # This is a script fed verbatim to `bash -c`; the `$(…)`/`$out` are meant to stay
  # literal for the inner shell, so single quotes are correct here.
  # shellcheck disable=SC2016
  parse='set -eo pipefail
out=$(cat)
n=$(grep -cE "^version=" <<<"$out" || true)
[ "$n" = "1" ] || { echo "::error::expected exactly one version= line, got $n" >&2; exit 1; }
grep -qE "^version=[0-9]*$" <<<"$out" || { echo "::error::active-version emitted a malformed version line" >&2; exit 1; }
sed -n "s/^version=//p" <<<"$out"'
  recover_version() { printf '%s\n' "$1" | bash -c "$parse"; }

  # A valid version FOLLOWED BY ~1 MB of output (far over the 64 KB pipe buffer) —
  # the exact early-exit shape that SIGPIPEs a pipeline.
  local big
  big=$(printf 'version=42\n'; seq 1 40000 | sed 's/^/noise-line-of-some-length /')
  assert_equals "a valid version before verbose output is recovered (no SIGPIPE)" \
    "42" "$(recover_version "$big")"
  assert_succeeds "valid input exits 0 so the rollback proceeds" recover_version "$big"
  assert_equals "an empty version is accepted (a first-ever deploy)" \
    "" "$(recover_version 'version=')"
  assert_succeeds "empty version exits 0 (nothing to roll back, not an error)" \
    recover_version 'version='
  # Fail-closed: a bad line must exit NON-ZERO for the RIGHT reason, so rollback is
  # never silently skipped on output the parser cannot trust.
  assert_fails_with "a malformed version fails closed" \
    "malformed version line" recover_version 'version=4x'
  assert_fails_with "two version lines fail closed" \
    "expected exactly one" recover_version $'version=1\nversion=2'

  # Lock in WHY the recovery uses here-strings: the naive `printf | grep -q` aborts
  # under pipefail on this same large output (SIGPIPE -> 141), which is exactly the
  # spurious failure the here-string form avoids.
  local rc=0
  printf '%s\n' "$big" |
    bash -c 'set -eo pipefail; out=$(cat); printf "%s\n" "$out" | grep -qE "^version="; echo reached-end' \
    >/dev/null 2>&1 || rc=$?
  assert_succeeds "the naive printf|grep -q pipeline aborts under pipefail (SIGPIPE)" \
    test "$rc" -ne 0
}

test_package_action_name() {
  section "Fastly package action name"
  local obsolete="$ACTIONS_DIR/package-fastly"'-application-release'
  assert_succeeds "the package action uses operation/object/provider order" \
    test -f "$ACTIONS_DIR/package-application-release-fastly/action.yml"
  assert_fails "the obsolete provider-first package action path is absent" \
    test -e "$obsolete"
}

yaml_step_has_retention() {
  awk -v want="$2" '
    /^[[:space:]]*- name:/ {
      label = $0
      sub(/^[[:space:]]*- name:[[:space:]]*/, "", label)
      if (in_step) exit
      in_step = (label == want)
    }
    in_step && /^[[:space:]]+retention-days:[[:space:]]*14[[:space:]]*$/ {
      found = 1
    }
    END {
      if (!in_step || !found) exit 1
    }
  ' "$1"
}

test_artifact_retention_policy() {
  section "artifact retention policy"
  local action step
  while IFS='|' read -r action step; do
    assert_succeeds "$step retains its artifact for 14 days" \
      yaml_step_has_retention "$action" "$step"
  done <<EOF
$ACTIONS_DIR/build-app-cli/action.yml|Upload CLI artifact
$ACTIONS_DIR/package-application-release-fastly/action.yml|Upload immutable application release
EOF
}

# ---------------------------------------------------------------------------
main() {
  test_validate_inputs
  test_artifact_name
  test_owned_dir_confinement
  test_cli_bin_confinement
  test_invoke_app_cli
  test_download_cli_metadata
  test_fastly_application_release
  test_wrapper_validate
  test_resolve_app_cli
  test_fastly_versions
  test_cleanup_confinement
  test_workspace_isolation
  test_workspace_step_scrub
  test_no_inline_action_scripts
  test_standalone_loader_ci_tool_exception
  test_deploy_args_prepend
  test_lifecycle_helpers
  test_github_api
  test_capture_previous
  test_versions_json_pins_official_release
  test_install_fastly_checksum
  test_clear_provider_env_aliases
  test_toolchain_boundary
  test_config_push_argv
  test_healthcheck_path
  test_mutation_attempted_signal
  test_build_app_cli_archive
  test_publish_outputs
  test_cleanup_sensitive_temps
  test_deploy_signal_timing
  test_recovery_version_parse
  test_package_action_name
  test_artifact_retention_policy
  test_dirty_source_guard
  test_cache_key
  test_app_repo_boundary
  test_action_metadata
  test_action_output_contracts
  test_action_public_surface
  test_fastly_release_action_wiring
  test_release_producer_and_environment_preflight
  test_version_release_actions
  test_fastly_smoke_release_contract
  test_fastly_logical_link_documentation
  test_workflow_duplicate_env_keys
  test_action_pin_gate

  finish_tests
}

main "$@"
