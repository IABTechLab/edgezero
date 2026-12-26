#!/usr/bin/env bash
set -euo pipefail

# Tests for the version-core library. They need git, cargo and jq, and use no
# network or credentials: each test that touches a repository copies a fixture
# whose remote is a local bare repository, and library calls find the fake
# GitHub curl, a logging git and a logging ssh first on PATH.

TESTS_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ACTION_DIR=$(cd -- "$TESTS_DIR/.." && pwd)
readonly TESTS_DIR ACTION_DIR

# shellcheck source=../../deploy-core/tests/harness.sh
source "$ACTION_DIR/../deploy-core/tests/harness.sh"
# shellcheck source=fixture-helpers.sh
source "$TESTS_DIR/fixture-helpers.sh"

setup_runner version-core
link_git_shim "$BIN"

build_fixture_template

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

# new_fixture [name]: copy_fixture with empty logs for the fakes, and the push's
# files: KEY_FILE, as the action writes it, and KNOWN_HOSTS, for SSH_HOST.
new_fixture() {
  copy_fixture "$@"
  reset_logs
  # shellcheck disable=SC2153  # copy_fixture sets TEST_DIR
  KEY_FILE="$TEST_DIR/deploy-key"
  KNOWN_HOSTS="$TEST_DIR/known_hosts"
  cp "$EXPECTED_KEY" "$KEY_FILE"
  chmod 600 "$KEY_FILE"
  known_hosts_for "$SSH_HOST" >"$KNOWN_HOSTS"
}

# known_hosts_for <host>: the known_hosts lines for HOST_KEYS at <host>.
known_hosts_for() {
  local key
  while IFS= read -r key; do
    printf '%s %s\n' "$1" "$key"
  done <<<"$HOST_KEYS"
}

# vc <function> [args...]: runs a library function in a child shell, so its
# `fail` exits only that shell.
vc() {
  # shellcheck disable=SC2016  # "$1" and "$@" expand in the child shell
  bash -c 'source "$1"; shift; "$@"' _ "$LIB" "$@"
}

# vc_in <dir> <function> [args...]: vc from <dir>, with the fake curl and the
# git and ssh shims first on PATH. The ssh shim reaches SSH_REMOTE, by default
# the copy's remote, and the shims flag DEPLOY_KEY in an argument.
vc_in() {
  local dir="$1"
  shift
  # shellcheck disable=SC2016  # "$1" and "$@" expand in the child shell
  (cd -- "$dir" && env PATH="$BIN:$PATH" \
    FAKE_GIT_REAL="$REAL_GIT" \
    FAKE_GIT_LOG="$TEST_DIR/git.log" \
    FAKE_SSH_LOG="$TEST_DIR/ssh.log" \
    FAKE_SSH_REMOTE="${SSH_REMOTE-$FIXTURE/remote.git}" \
    FAKE_SSH_EXPECTED_KEY="$EXPECTED_KEY" \
    FAKE_DEPLOY_KEY="$DEPLOY_KEY" \
    FAKE_GH_DIR="$TEST_DIR/canned" \
    FAKE_GH_LOG="$TEST_DIR/gh.log" \
    RUNNER_TEMP="$TEST_DIR" \
    GITHUB_SERVER_URL="$SERVER_URL" \
    EDGEZERO__GITHUB__API_URL='https://api.github.test' \
    EDGEZERO__GITHUB__REPOSITORY="$REPOSITORY" \
    EDGEZERO__GITHUB__TOKEN="$TOKEN" \
    bash -c 'source "$1"; shift; "$@"' _ "$LIB" "$@")
}

# The lines of a diff that a change removed or added.
changed_lines() {
  grep -E '^[-+]' | grep -vE '^(---|\+\+\+) ' || true
}

readonly ADMIN_FIX='A repository admin can delete the tag and its release; the next release needs the right tag.'
CHECK_OUTPUT=""
PUSH_STATUS=0
KEY_FILE=""
KNOWN_HOSTS=""

# check_tag_passes <description> <tag>: vc_check_tag <tag> main passes from
# WORK and prints only the version without its v.
check_tag_passes() {
  assert_equals "$1" "${2#v}" "$(vc_in "$WORK" vc_check_tag "$2" main 2>&1)"
}

# check_tag_fails <description> <tag> <needle>...: vc_check_tag <tag> main fails
# from WORK, and its output, kept in CHECK_OUTPUT, contains every needle.
check_tag_fails() {
  local description="$1" tag="$2" needle
  shift 2
  if CHECK_OUTPUT=$(vc_in "$WORK" vc_check_tag "$tag" main 2>&1); then
    fail "$description (expected non-zero exit)"
    return
  fi
  for needle in "$@"; do
    if [[ "$CHECK_OUTPUT" != *"$needle"* ]]; then
      fail "$description (failed, but not with: $needle)"
      printf '%s\n' "$CHECK_OUTPUT" | sed 's/^/      /' >&2
      return
    fi
  done
  pass "$description"
}

# Pushes a second commit to main that sets the workspace version to 0.2.0, so
# the seed commit is no longer a branch tip.
push_second_version() {
  replace_line "$WORK/Cargo.toml" 'version = "0.1.0"' 'version = "0.2.0"'
  commit_all "$WORK" "Set version 0.2.0"
  git -C "$WORK" push -q origin main
}

# ---------------------------------------------------------------------------
# Versions
# ---------------------------------------------------------------------------

test_sourcing() {
  section "sourcing"
  local caller_script_dir
  # shellcheck disable=SC2016  # "$1" expands in the child shell
  caller_script_dir=$(bash -c 'SCRIPT_DIR=caller-owned; source "$1"; printf "%s" "$SCRIPT_DIR"' \
    _ "$LIB" 2>&1) || true
  assert_equals "sourcing version-lib keeps the caller's SCRIPT_DIR" caller-owned "$caller_script_dir"
}

test_version_patterns() {
  section "version patterns"
  local version
  assert_succeeds "release accepts 1.2.3" vc vc_is_release_version 1.2.3
  for version in v1.2.3 1.2 01.2.3; do
    assert_fails "release rejects $version" vc vc_is_release_version "$version"
  done
  assert_succeeds "dev accepts 1.2.3-dev" vc vc_is_dev_version 1.2.3-dev
  for version in 1.2.3-rc.1 1.2.3-rc.12; do
    assert_succeeds "candidate accepts $version" vc vc_is_candidate_version "$version"
  done
  for version in 1.2.3-rc 1.2.3-rc.0 1.2.3-rc.01 1.2.3-rc-axum.1 1.2.3-beta.1 1.2.3-dev; do
    assert_fails "candidate rejects $version" vc vc_is_candidate_version "$version"
  done
  for version in 1.2.3 1.2.3-dev 1.2.3-rc.4; do
    assert_equals "release_core of $version is 1.2.3" 1.2.3 "$(vc vc_release_core "$version" 2>&1)"
  done
  assert_fails_with "release_core rejects another suffix" "is not a release, development or candidate version" \
    vc vc_release_core 1.2.3-beta.1
}

test_version_gt() {
  section "version_gt compares numerically"
  assert_succeeds "1.10.0 is greater than 1.9.0" vc vc_version_gt 1.10.0 1.9.0
  assert_fails "1.0.0 is not greater than 1.0.0" vc vc_version_gt 1.0.0 1.0.0
  local output status=0
  output=$(vc vc_version_gt 1.8.0 1.7.0 2>&1) || status=$?
  assert_equals "1.8.0 is greater than 1.7.0 without an octal error" "0 " "$status $output"
}

test_semver_order() {
  section "semver order"
  local versions=(1.4.0 1.4.1 1.5.0-rc.1 1.5.0-rc.2 1.5.0-rc.10 1.5.0)
  local i j expected="" actual=""
  for ((i = 0; i < ${#versions[@]}; i++)); do
    expected+="${versions[i]} >"
    actual+="${versions[i]} >"
    for ((j = 0; j < ${#versions[@]}; j++)); do
      if ((j < i)); then expected+=" ${versions[j]}"; fi
      if vc vc_semver_gt "${versions[i]}" "${versions[j]}" 2>/dev/null; then
        actual+=" ${versions[j]}"
      fi
    done
    expected+=$'\n'
    actual+=$'\n'
  done
  assert_equals "each version is above every earlier one and no later one" "$expected" "$actual"
}

assert_next_version() {
  assert_equals "from $1, $2 gives $3" "$3" "$(vc vc_next_version "$1" "$2" 2>&1)"
}

test_next_version() {
  section "next version table"
  assert_next_version 1.0.1 patch 1.0.2
  assert_next_version 1.0.1 minor 1.1.0
  assert_next_version 1.0.1 major 2.0.0
  assert_next_version 1.4.0 patch 1.4.1
  assert_next_version 1.4.0 minor 1.5.0
  assert_next_version 1.4.0 major 2.0.0
  assert_next_version 1.5.0-rc.1 patch 1.5.0
  assert_next_version 1.5.0-rc.1 minor 1.5.0
  assert_next_version 1.5.0-rc.1 major 2.0.0
  assert_next_version 1.4.1-rc.1 minor 1.5.0
  assert_next_version 1.0.0-rc.1 major 1.0.0
  assert_fails_with "a choice other than patch, minor or major fails" "patch, minor or major" \
    vc vc_next_version 1.0.1 1.1.0
}

test_next_dev_version() {
  section "next dev version"
  assert_equals "1.0.1 gives 1.0.2-dev" 1.0.2-dev "$(vc vc_next_dev_version 1.0.1 2>&1)"
  assert_equals "1.5.0-rc.1 gives 1.5.1-dev" 1.5.1-dev "$(vc vc_next_dev_version 1.5.0-rc.1 2>&1)"
}

# ---------------------------------------------------------------------------
# Workspace manifest and lockfiles
# ---------------------------------------------------------------------------

test_write_workspace_version() {
  section "write changes only the workspace.package line"
  new_fixture
  local status=0
  vc_in "$WORK" vc_write_workspace_version Cargo.toml 1.0.2-dev || status=$?
  assert_equals "the write succeeds" 0 "$status"
  assert_equals "write changes only the workspace.package line" \
    $'-version = "0.1.0"\n+version = "1.0.2-dev"' \
    "$(git -C "$WORK" diff --unified=0 -- Cargo.toml | changed_lines)"
  assert_equals "[workspace.metadata.example] still says 0.1.0" 'version = "0.1.0"' \
    "$(awk '/^\[/ { section = $0 } section == "[workspace.metadata.example]" && /^version = /' "$WORK/Cargo.toml")"
  assert_equals "read prints the written version" 1.0.2-dev \
    "$(vc vc_read_workspace_version <"$WORK/Cargo.toml" 2>&1)"
}

test_write_without_version() {
  section "write fails when [workspace.package] has no version"
  new_fixture
  replace_line "$WORK/Cargo.toml" 'version = "0.1.0"' ''
  cp "$WORK/Cargo.toml" "$TEST_DIR/Cargo.toml.before"
  assert_fails_with "write fails when [workspace.package] has no version" "[workspace.package]" \
    vc_in "$WORK" vc_write_workspace_version Cargo.toml 1.0.2-dev
  assert_succeeds "the failed write leaves Cargo.toml unchanged" \
    cmp -s "$TEST_DIR/Cargo.toml.before" "$WORK/Cargo.toml"
  assert_equals "the failed write leaves no temporary file" "" \
    "$(git -C "$WORK" status --porcelain --untracked-files=all -- . ':!Cargo.toml')"
  local status=0
  vc vc_read_workspace_version <"$WORK/Cargo.toml" >/dev/null 2>&1 || status=$?
  assert_equals "read returns 1 without a version" 1 "$status"
}

# check_version_spelling <name> <line>: Cargo reads <line> as 0.1.0, and so do
# the reader and the writer, which keeps its spelling.
check_version_spelling() {
  local name="$1" line="$2" status=0
  section "read and write $name"
  new_fixture
  replace_line "$WORK/Cargo.toml" 'version = "0.1.0"' "$line"
  assert_equals "$name: Cargo reads 0.1.0" 0.1.0 \
    "$(vc_in "$WORK" vc_workspace_metadata "$WORK" | jq -r '.packages[].version' | sort -u)"
  assert_equals "$name: read prints 0.1.0" 0.1.0 \
    "$(vc vc_read_workspace_version <"$WORK/Cargo.toml" 2>&1)"
  commit_all "$WORK" "spell the version $name"
  vc_in "$WORK" vc_write_workspace_version Cargo.toml 1.0.2-dev || status=$?
  assert_equals "$name: the write succeeds" 0 "$status"
  assert_equals "$name: the write changes only the version" \
    "-$line"$'\n'"+${line/0.1.0/1.0.2-dev}" \
    "$(git -C "$WORK" diff --unified=0 -- Cargo.toml | changed_lines)"
  assert_succeeds "$name: Cargo reads the written version" \
    vc_in "$WORK" vc_check_members "$WORK" 1.0.2-dev
  assert_equals "$name: read prints the written version" 1.0.2-dev \
    "$(vc vc_read_workspace_version <"$WORK/Cargo.toml" 2>&1)"
}

test_version_spellings() {
  check_version_spelling "without spaces" 'version="0.1.0"'
  check_version_spelling "as a literal string" "version = '0.1.0'"
  check_version_spelling "indented, with a comment" $'  version\t=  "0.1.0"  # the version'
}

# Cargo accepts these too. The reader can't take them apart line by line, so it
# reports no version instead of a wrong one.
test_unsupported_version_strings() {
  local line status
  for line in 'version = """0.1.0"""' 'version = "0.1.\u0030"'; do
    section "refuse $line"
    new_fixture
    # replace_line passes <new> through awk -v, which turns \\ into one backslash.
    replace_line "$WORK/Cargo.toml" 'version = "0.1.0"' "${line//\\/\\\\}"
    assert_equals "Cargo reads 0.1.0 from $line" 0.1.0 \
      "$(vc_in "$WORK" vc_workspace_metadata "$WORK" | jq -r '.packages[].version' | sort -u)"
    cp "$WORK/Cargo.toml" "$TEST_DIR/Cargo.toml.before"
    status=0
    vc vc_read_workspace_version <"$WORK/Cargo.toml" >/dev/null 2>&1 || status=$?
    assert_equals "read returns 1 for $line" 1 "$status"
    assert_fails_with "write refuses $line" "[workspace.package]" \
      vc_in "$WORK" vc_write_workspace_version Cargo.toml 1.0.2-dev
    assert_succeeds "the refused write leaves Cargo.toml unchanged" \
      cmp -s "$TEST_DIR/Cargo.toml.before" "$WORK/Cargo.toml"
  done
}

# TOML allows an indented table header. The version in the table after one must
# not be taken for [workspace.package]'s.
test_indented_headers() {
  local status=0
  section "an indented header ends [workspace.package]"
  new_fixture
  replace_line "$WORK/Cargo.toml" 'version = "0.1.0"' ''
  replace_line "$WORK/Cargo.toml" '[workspace.metadata.example]' '  [workspace.metadata.example]'
  cp "$WORK/Cargo.toml" "$TEST_DIR/Cargo.toml.before"
  vc vc_read_workspace_version <"$WORK/Cargo.toml" >/dev/null 2>&1 || status=$?
  assert_equals "read returns 1 when only the next table has a version" 1 "$status"
  assert_fails_with "write fails when only the next table has a version" "[workspace.package]" \
    vc_in "$WORK" vc_write_workspace_version Cargo.toml 1.0.2-dev
  assert_succeeds "the failed write leaves Cargo.toml unchanged" \
    cmp -s "$TEST_DIR/Cargo.toml.before" "$WORK/Cargo.toml"

  section "an indented [workspace.package] header with a comment"
  new_fixture
  replace_line "$WORK/Cargo.toml" '[workspace.package]' '  [workspace.package]  # shared'
  commit_all "$WORK" "indent the header"
  assert_equals "Cargo reads 0.1.0 under the indented header" 0.1.0 \
    "$(vc_in "$WORK" vc_workspace_metadata "$WORK" | jq -r '.packages[].version' | sort -u)"
  assert_equals "read prints 0.1.0 under the indented header" 0.1.0 \
    "$(vc vc_read_workspace_version <"$WORK/Cargo.toml" 2>&1)"
  status=0
  vc_in "$WORK" vc_write_workspace_version Cargo.toml 1.0.2-dev || status=$?
  assert_equals "the write under the indented header succeeds" 0 "$status"
  assert_equals "the write under the indented header changes only the version" \
    $'-version = "0.1.0"\n+version = "1.0.2-dev"' \
    "$(git -C "$WORK" diff --unified=0 -- Cargo.toml | changed_lines)"
  assert_succeeds "Cargo reads the version written under the indented header" \
    vc_in "$WORK" vc_check_members "$WORK" 1.0.2-dev
}

test_check_members() {
  section "check_members names a member that reports another version"
  new_fixture
  assert_succeeds "check_members accepts the fixture at 0.1.0" vc_in "$WORK" vc_check_members "$WORK" 0.1.0
  replace_line "$WORK/crates/beta/Cargo.toml" 'version = { workspace = true }' 'version = "0.0.1"'
  assert_fails_with "check_members names a member that reports another version" beta \
    vc_in "$WORK" vc_check_members "$WORK" 0.1.0
}

test_check_inheritance_literal() {
  section "check_inheritance names a member with a literal version equal to the workspace's"
  new_fixture
  replace_line "$WORK/crates/beta/Cargo.toml" 'version = { workspace = true }' 'version = "0.1.0"'
  assert_fails_with "check_inheritance names a member with a literal version equal to the workspace's" beta \
    vc_in "$WORK" vc_check_inheritance "$WORK"
  assert_equals "it names no inheriting member" "" \
    "$(vc_in "$WORK" vc_check_inheritance "$WORK" 2>&1 | grep -F alpha || true)"
}

test_check_inheritance_spellings() {
  section "check_inheritance accepts both inheritance spellings"
  new_fixture
  assert_succeeds "crates/alpha uses version.workspace = true" \
    grep -qxF 'version.workspace = true' "$WORK/crates/alpha/Cargo.toml"
  assert_succeeds "crates/beta uses version = { workspace = true }" \
    grep -qxF 'version = { workspace = true }' "$WORK/crates/beta/Cargo.toml"
  assert_succeeds "check_inheritance accepts both inheritance spellings" \
    vc_in "$WORK" vc_check_inheritance "$WORK"
}

test_lockfile_discovery() {
  section "lockfile discovery picks root and nested, skips member-internal"
  new_fixture real
  ln -s real "$TEST_DIR/link"
  local root="$TEST_DIR/link/work" output status=0
  # A registry package that shares a member's name is not a path entry.
  mkdir -p "$root/examples/registry" "$root/examples/untracked"
  printf '%s\n' 'version = 4' '' '[[package]]' 'name = "alpha"' 'version = "0.0.1"' \
    'source = "registry+https://github.com/rust-lang/crates.io-index"' >"$root/examples/registry/Cargo.lock"
  # git quotes a non-ASCII path unless core.quotePath is off.
  mkdir -p "$root/examples/π"
  cp "$root/Cargo.lock" "$root/examples/π/Cargo.lock"
  commit_all "$root" "Add a registry lockfile and a non-ASCII path"
  cp "$root/Cargo.lock" "$root/examples/untracked/Cargo.lock"
  output=$(vc_in "$root" vc_lockfile_workspaces "$root" 2>"$TEST_DIR/stderr") || status=$?
  assert_equals "lockfile discovery picks root and nested, skips member-internal" \
    $'0\n.\nexamples/nested' "$status"$'\n'"$output"
  assert_succeeds "the member-internal lockfile is skipped with a warning" \
    grep -qF '::warning::skipping crates/beta/Cargo.lock: not a workspace root' "$TEST_DIR/stderr"
  assert_succeeds "a non-ASCII path is read and named as it is" \
    grep -qF '::warning::skipping examples/π/Cargo.lock: not a workspace root' "$TEST_DIR/stderr"
  assert_equals "lockfiles without a member path entry, and untracked ones, get no warning" "" \
    "$(grep -E 'examples/(registry|untracked)' "$TEST_DIR/stderr" || true)"
}

test_lockfile_unreadable() {
  section "lockfile discovery fails on a tracked lockfile it cannot read"
  new_fixture
  rm -- "$WORK/examples/nested/Cargo.lock"
  assert_fails_with "lockfile discovery fails on a tracked lockfile it cannot read" \
    "examples/nested/Cargo.lock" vc_in "$WORK" vc_lockfile_workspaces "$WORK"
}

test_refresh_lockfiles() {
  section "refresh rewrites only member version lines"
  new_fixture
  local status=0
  vc_in "$WORK" vc_write_workspace_version Cargo.toml 1.0.2-dev || status=$?
  vc_in "$WORK" vc_refresh_lockfiles "$WORK" 2>/dev/null || status=$?
  assert_equals "the write and refresh succeed" 0 "$status"
  local member_line=$'-version = "0.1.0"\n+version = "1.0.2-dev"'
  assert_equals "refresh rewrites only member version lines" \
    "$member_line"$'\n'"$member_line"$'\n'"$member_line" \
    "$(git -C "$WORK" diff --unified=0 -- Cargo.lock examples/nested/Cargo.lock | changed_lines)"
  assert_succeeds "the member-internal lockfile is untouched" \
    git -C "$WORK" diff --quiet -- crates/beta/Cargo.lock
}

# ---------------------------------------------------------------------------
# Changelog
# ---------------------------------------------------------------------------

test_preflight_without_unreleased() {
  section "preflight fails without an Unreleased heading"
  new_fixture
  replace_line "$WORK/CHANGELOG.md" '## [Unreleased]' ''
  assert_fails_with "preflight fails without an Unreleased heading" "no ## [Unreleased] heading" \
    vc_in "$WORK" vc_preflight_changelog CHANGELOG.md
}

test_preflight_link() {
  section "preflight fails on an [Unreleased] definition that is not a compare link"
  new_fixture
  replace_line "$WORK/CHANGELOG.md" '[Unreleased]: https://example.invalid/compare/v0.0.9...HEAD' \
    '[Unreleased]: https://example.invalid/releases/tag/v0.0.9'
  assert_fails_with "preflight fails on an [Unreleased] definition that is not a compare link" \
    "/compare/<ref>...HEAD" vc_in "$WORK" vc_preflight_changelog CHANGELOG.md
}

test_cut_entries() {
  section "cut moves unreleased entries under the dated heading"
  new_fixture
  local status=0
  vc_in "$WORK" vc_cut_changelog CHANGELOG.md 1.1.0 2026-12-10 || status=$?
  assert_equals "the cut succeeds" 0 "$status"
  assert_equals "cut moves unreleased entries under the dated heading" \
    $'## [Unreleased]\n\n## [1.1.0] - 2026-12-10\n\n- Add the example entry.\n\n## [0.0.9] - 2026-01-01' \
    "$(awk '/^## \[Unreleased\]/ { inside = 1 } inside { print } /^## \[0\.0\.9\]/ { exit }' "$WORK/CHANGELOG.md")"
  cp "$WORK/CHANGELOG.md" "$TEST_DIR/CHANGELOG.md.cut"
  status=0
  vc_in "$WORK" vc_cut_changelog CHANGELOG.md 1.1.0 2026-12-11 || status=$?
  assert_equals "a second cut for the same version succeeds" 0 "$status"
  assert_succeeds "a second cut for the same version changes nothing" \
    cmp -s "$TEST_DIR/CHANGELOG.md.cut" "$WORK/CHANGELOG.md"
}

test_cut_links() {
  section "cut maintains link definitions"
  new_fixture
  vc_in "$WORK" vc_cut_changelog CHANGELOG.md 1.1.0 2026-12-10 || true
  assert_equals "cut maintains link definitions, the new one directly below [Unreleased]" \
    $'[Unreleased]: https://example.invalid/compare/v1.1.0...HEAD\n[1.1.0]: https://example.invalid/compare/v0.0.9...v1.1.0' \
    "$(grep -A1 '^\[Unreleased\]:' "$WORK/CHANGELOG.md" || true)"
  assert_equals "the older definitions stay" \
    $'[Unreleased]: https://example.invalid/compare/v1.1.0...HEAD\n[1.1.0]: https://example.invalid/compare/v0.0.9...v1.1.0\n[0.0.9]: https://example.invalid/releases/tag/v0.0.9' \
    "$(grep -E '^\[[^]]+\]: ' "$WORK/CHANGELOG.md" || true)"
}

test_cut_without_links() {
  section "cut without link definitions adds none"
  new_fixture
  replace_line "$WORK/CHANGELOG.md" '[Unreleased]: https://example.invalid/compare/v0.0.9...HEAD' ''
  replace_line "$WORK/CHANGELOG.md" '[0.0.9]: https://example.invalid/releases/tag/v0.0.9' ''
  local status=0
  vc_in "$WORK" vc_cut_changelog CHANGELOG.md 1.1.0 2026-12-10 || status=$?
  assert_equals "the cut succeeds" 0 "$status"
  assert_succeeds "the cut adds the heading" grep -qxF '## [1.1.0] - 2026-12-10' "$WORK/CHANGELOG.md"
  assert_equals "cut without link definitions adds none" "" \
    "$(grep -E '^\[[^]]+\]: ' "$WORK/CHANGELOG.md" || true)"
}

test_cut_link_backslashes() {
  section "cut keeps backslashes in the link definitions"
  new_fixture
  # replace_line passes <new> through awk -v, which turns \\ into one backslash.
  replace_line "$WORK/CHANGELOG.md" '[Unreleased]: https://example.invalid/compare/v0.0.9...HEAD' \
    '[Unreleased]: https://example.invalid/a\\tb/compare/v0.0.9\\n...HEAD'
  assert_succeeds "the definition has two backslashes" \
    grep -qxF '[Unreleased]: https://example.invalid/a\tb/compare/v0.0.9\n...HEAD' "$WORK/CHANGELOG.md"
  vc_in "$WORK" vc_cut_changelog CHANGELOG.md 1.1.0 2026-12-10 || true
  assert_equals "cut keeps backslashes in the link definitions" \
    '[Unreleased]: https://example.invalid/a\tb/compare/v1.1.0...HEAD
[1.1.0]: https://example.invalid/a\tb/compare/v0.0.9\n...v1.1.0' \
    "$(grep -A1 '^\[Unreleased\]:' "$WORK/CHANGELOG.md" || true)"
}

test_changelog_section() {
  section "changelog_section prints only that section's body"
  new_fixture
  replace_line "$WORK/CHANGELOG.md" '## [0.0.9] - 2026-01-01' \
    '## [0.5.0] - 2026-06-01\n\n- Add the middle entry.\n\n- Add the second middle entry.\n\n## [0.0.9] - 2026-01-01'
  assert_equals "changelog_section prints only that section's body for Unreleased" \
    '- Add the example entry.' "$(vc_in "$WORK" vc_changelog_section CHANGELOG.md Unreleased 2>&1)"
  assert_equals "changelog_section prints only that section's body for a version" \
    $'- Add the middle entry.\n\n- Add the second middle entry.' \
    "$(vc_in "$WORK" vc_changelog_section CHANGELOG.md 0.5.0 2>&1)"
}

test_changelog_section_last() {
  section "changelog_section ends the last section at the link definitions"
  new_fixture
  assert_equals "changelog_section ends the last section at the link definitions" \
    '- Add the first entry.' "$(vc_in "$WORK" vc_changelog_section CHANGELOG.md 0.0.9 2>&1)"
}

test_changelog_section_first_release() {
  section "changelog_section reads a first release's section"
  new_fixture
  replace_line "$WORK/CHANGELOG.md" '## [0.0.9] - 2026-01-01' ''
  replace_line "$WORK/CHANGELOG.md" '- Add the first entry.' ''
  replace_line "$WORK/CHANGELOG.md" '[0.0.9]: https://example.invalid/releases/tag/v0.0.9' ''
  vc_in "$WORK" vc_cut_changelog CHANGELOG.md 0.1.0 2026-12-10 || true
  assert_succeeds "the cut makes the new section the last one, above the definitions" \
    grep -qxF '[0.1.0]: https://example.invalid/compare/v0.0.9...v0.1.0' "$WORK/CHANGELOG.md"
  assert_equals "changelog_section reads a first release's section" \
    '- Add the example entry.' "$(vc_in "$WORK" vc_changelog_section CHANGELOG.md 0.1.0 2>&1)"
  assert_equals "the emptied Unreleased section prints nothing" \
    '' "$(vc_in "$WORK" vc_changelog_section CHANGELOG.md Unreleased 2>&1)"
}

# ---------------------------------------------------------------------------
# Remote access
# ---------------------------------------------------------------------------

test_version_tags() {
  section "remote_version_tags reads only version tags, from a shallow clone"
  new_fixture
  local tag clone="$FIXTURE/shallow"
  for tag in v0.0.9 v0.0.10 v1.08.0 v0.1.0-rc.1 v0.0.12-rc-axum.202611.1 ts-x; do
    git -C "$WORK" tag "$tag"
  done
  git -C "$WORK" -c user.name=Test -c user.email=test@example.com tag -a -m "Release v0.2.0" v0.2.0
  git -C "$WORK" push -q origin --tags
  shallow_clone shallow
  assert_shallow "$clone"
  assert_equals "the clone has no local tags" "" "$(git -C "$clone" tag --list)"
  assert_equals "it prints release and candidate versions, each once" \
    $'0.0.10\n0.0.9\n0.1.0-rc.1\n0.2.0' "$(vc_in "$clone" vc_remote_version_tags 2>&1 | LC_ALL=C sort)"
}

test_no_tags() {
  section "remote_version_tags prints nothing without tags"
  new_fixture
  local status=0 output
  output=$(vc_in "$WORK" vc_remote_version_tags 2>&1) || status=$?
  assert_equals "it prints nothing and succeeds" "0 " "$status $output"
}

test_unreadable_origin() {
  section "remote lookups fail when origin cannot be read"
  new_fixture
  git -C "$WORK" remote set-url origin "file://$FIXTURE/missing.git"
  # In a condition, errexit is off inside the call, as it is for most callers.
  # shellcheck disable=SC2016  # expands in the child shell
  assert_equals "remote_version_tags fails rather than printing nothing" failed \
    "$(vc_in "$WORK" eval 'if tags=$(vc_remote_version_tags); then echo "printed [$tags]"; else echo failed; fi' 2>/dev/null)"
  # shellcheck disable=SC2016  # expands in the child shell
  assert_equals "remote_ref_sha fails rather than reporting the ref absent" failed \
    "$(vc_in "$WORK" eval 'if sha=$(vc_remote_ref_sha refs/heads/main); then echo "printed [$sha]"; else echo failed; fi' 2>/dev/null)"
  assert_fails_with "manifest_at_ref fails" "could not fetch main" vc_in "$WORK" vc_manifest_at_ref main
  SSH_REMOTE="$FIXTURE/missing.git" assert_fails_with "push_fast_forward fails on an error other than a moved branch" \
    "could not push HEAD to refs/heads/main on git@$SSH_HOST:$REPOSITORY.git" \
    vc_in "$WORK" vc_push_fast_forward "$KEY_FILE" "$KNOWN_HOSTS" HEAD refs/heads/main
}

test_manifest_at_tag() {
  section "manifest_at_ref reads a tag's Cargo.toml in a shallow clone"
  new_fixture
  git -C "$WORK" tag v0.1.0
  git -C "$WORK" push -q origin v0.1.0
  push_second_version
  shallow_clone shallow
  assert_shallow "$FIXTURE/shallow"
  local manifest
  manifest=$(vc_in "$FIXTURE/shallow" vc_manifest_at_ref v0.1.0 2>&1) || true
  assert_equals "manifest_at_ref reads a tag's Cargo.toml in a shallow clone" 0.1.0 \
    "$(vc vc_read_workspace_version <<<"$manifest" 2>&1)"
}

test_manifest_at_sha() {
  section "manifest_at_ref reads a commit by SHA in a shallow clone"
  new_fixture
  local seed manifest
  seed=$(git -C "$WORK" rev-parse HEAD)
  push_second_version
  shallow_clone shallow
  assert_shallow "$FIXTURE/shallow"
  assert_fails "the SHA is not in the shallow clone" git -C "$FIXTURE/shallow" cat-file -e "$seed"
  manifest=$(vc_in "$FIXTURE/shallow" vc_manifest_at_ref "$seed" 2>&1) || true
  assert_equals "manifest_at_ref reads a commit by SHA in a shallow clone" 0.1.0 \
    "$(vc vc_read_workspace_version <<<"$manifest" 2>&1)"
  assert_equals "file_at_ref reads any path" '- Add the first entry.' \
    "$(vc_in "$FIXTURE/shallow" vc_file_at_ref "$seed" CHANGELOG.md 2>&1 | grep -F 'first entry' || true)"
}

test_changelog_section_at_ref() {
  section "changelog_section_at_ref reads a section at a ref"
  new_fixture
  local seed
  seed=$(git -C "$WORK" rev-parse HEAD)
  push_second_version
  shallow_clone shallow
  assert_shallow "$FIXTURE/shallow"
  assert_equals "changelog_section_at_ref reads a section at a ref" '- Add the first entry.' \
    "$(vc_in "$FIXTURE/shallow" vc_changelog_section_at_ref "$seed" CHANGELOG.md 0.0.9 2>&1)"
  assert_fails_with "changelog_section_at_ref fails on a ref it cannot fetch" \
    "could not fetch refs/tags/v9.9.9 from origin" \
    vc_in "$FIXTURE/shallow" vc_changelog_section_at_ref refs/tags/v9.9.9 CHANGELOG.md 0.0.9
  # Only the section read uses awk, so an awk that fails reaches that one step.
  mkdir -p "$TEST_DIR/failing-awk"
  printf '#!/bin/sh\nexit 2\n' >"$TEST_DIR/failing-awk/awk"
  chmod +x "$TEST_DIR/failing-awk/awk"
  PATH="$TEST_DIR/failing-awk:$PATH" assert_fails_with "changelog_section_at_ref names a section it cannot read" \
    "could not read ## [0.0.9] from CHANGELOG.md" \
    vc_in "$FIXTURE/shallow" vc_changelog_section_at_ref "$seed" CHANGELOG.md 0.0.9
}

test_branch_tip_version() {
  section "branch_tip_version prints a branch's tip and its version"
  new_fixture
  push_second_version
  local tip
  tip=$(git -C "$WORK" rev-parse HEAD)
  shallow_clone shallow
  assert_shallow "$FIXTURE/shallow"
  assert_equals "branch_tip_version prints a branch's tip and its version" "$tip 0.2.0" \
    "$(vc_in "$FIXTURE/shallow" vc_branch_tip_version main 2>&1)"
  assert_fails_with "branch_tip_version fails on an absent branch" "origin has no branch absent" \
    vc_in "$FIXTURE/shallow" vc_branch_tip_version absent
}

test_scoped_header() {
  section "remote reads carry the scoped header only in the environment, and the push none"
  new_fixture
  local clone="$FIXTURE/shallow" status=0
  git -C "$WORK" tag v0.1.0
  git -C "$WORK" push -q origin v0.1.0
  shallow_clone shallow
  assert_shallow "$clone"
  vc_in "$clone" vc_remote_version_tags >/dev/null 2>&1 || status=$?
  vc_in "$clone" vc_manifest_at_ref main >/dev/null 2>&1 || status=$?
  vc_in "$clone" vc_push_fast_forward "$KEY_FILE" "$KNOWN_HOSTS" HEAD refs/heads/scoped >/dev/null 2>&1 || status=$?
  assert_equals "the three remote commands succeed" 0 "$status"
  local command
  for command in ls-remote fetch; do
    assert_succeeds "$command carries http.$SERVER_URL/.extraheader as GIT_CONFIG_KEY_0" \
      logged_with_scoped_key "$command"
  done
  assert_equals "the push carries no header and goes over ssh" \
    "push --porcelain git@$SSH_HOST:$REPOSITORY.git HEAD:refs/heads/scoped GIT_CONFIG_KEY_0= GIT_SSH_COMMAND=ssh " \
    "$(pushes | sed 's/\(GIT_SSH_COMMAND=ssh \).*/\1/')"
  assert_equals "the git and ssh logs have no ARGV-LEAK" "" \
    "$(grep -hx ARGV-LEAK "$TEST_DIR/git.log" "$TEST_DIR/ssh.log" || true)"
  assert_equals "git config has no extraheader" "" \
    "$(git -C "$clone" config --get-regexp extraheader || true)"
  assert_fails "the token is not in .git/config" \
    grep -qF -e "$TOKEN" -e "$ENCODED_TOKEN" "$clone/.git/config"
  assert_equals "push_fast_forward creates an absent branch" \
    "$(git -C "$clone" rev-parse HEAD)" "$(git -C "$FIXTURE/remote.git" rev-parse refs/heads/scoped 2>&1)"
}

test_init_credentials_masks() {
  section "init_credentials masks the token and its encoding"
  new_fixture
  assert_equals "init_credentials masks the token and its encoding" \
    "::add-mask::$TOKEN"$'\n'"::add-mask::$ENCODED_TOKEN" "$(vc_in "$WORK" vc_init_credentials 2>&1)"
}

test_init_credentials_extraheader() {
  section "init_credentials fails when an extraheader is configured"
  new_fixture
  git -C "$WORK" config "http.$SERVER_URL/.extraheader" 'AUTHORIZATION: basic bGVmdG92ZXI='
  assert_fails_with "init_credentials fails when an extraheader is configured" extraheader \
    vc_in "$WORK" vc_init_credentials
}

test_init_credentials_unreadable_config() {
  section "init_credentials fails when git config cannot be read"
  new_fixture
  printf '[broken\n' >>"$WORK/.git/config"
  assert_fails_with "init_credentials fails when git config cannot be read" \
    "could not read the git configuration" vc_in "$WORK" vc_init_credentials
}

test_ssh_host() {
  section "ssh_host is the host of GITHUB_SERVER_URL"
  assert_equals "without GITHUB_SERVER_URL it is github.com" github.com "$(vc vc_ssh_host 2>&1)"
  assert_equals "a trailing slash is dropped" github.example \
    "$(GITHUB_SERVER_URL=https://github.example/ vc vc_ssh_host 2>&1)"
  local server
  for server in http://github.example https://github.example/path https://github.example:22 \
    'https://-github.example' 'https://github..example' 'https://user@github.example'; do
    GITHUB_SERVER_URL="$server" assert_fails_with "$server fails" \
      "GITHUB_SERVER_URL must be https:// followed by a host name, not '$server'" vc vc_ssh_host
  done
}

# init_key <key>: vc_init_deploy_key with EDGEZERO__GITHUB__DEPLOY_KEY=<key> into
# a new file, with its output in $TEST_DIR/stdout and its status in
# PUSH_STATUS. The file is $TEST_DIR/key, made with mode 644.
init_key() {
  rm -f -- "$TEST_DIR/key"
  : >"$TEST_DIR/key"
  chmod 644 "$TEST_DIR/key"
  PUSH_STATUS=0
  EDGEZERO__GITHUB__DEPLOY_KEY="$1" vc_in "$WORK" vc_init_deploy_key "$TEST_DIR/key" \
    >"$TEST_DIR/stdout" 2>&1 || PUSH_STATUS=$?
}

# key_mode <file>: its permissions as ls -l prints them.
key_mode() {
  # shellcheck disable=SC2012  # ls -l prints the same permissions with BSD and GNU tools
  ls -l "$1" | cut -c1-10
}

test_init_deploy_key() {
  section "init_deploy_key masks each line and writes the key with one final newline and mode 600"
  new_fixture
  local masks="" line crlf
  while IFS= read -r line; do masks+="::add-mask::$line"$'\n'; done <<<"$DEPLOY_KEY"
  crlf="${DEPLOY_KEY//$'\n'/$'\r\n'}"$'\r\n\r\n\n'
  local -a names=("without a final newline" "with one final newline" "with CRLF and no final newline"
    "with CRLF and extra final newlines")
  local -a keys=("$DEPLOY_KEY" "$DEPLOY_KEY"$'\n' "${DEPLOY_KEY//$'\n'/$'\r\n'}" "$crlf")
  local i
  for ((i = 0; i < ${#keys[@]}; i++)); do
    init_key "${keys[i]}"
    assert_equals "a key ${names[i]} is accepted" 0 "$PUSH_STATUS"
    assert_equals "a key ${names[i]}: each line is masked, and nothing else printed" "${masks%$'\n'}" \
      "$(cat "$TEST_DIR/stdout")"
    assert_succeeds "a key ${names[i]} is written without carriage returns and with one final newline" \
      cmp -s "$EXPECTED_KEY" "$TEST_DIR/key"
    assert_equals "a key ${names[i]}: the file has mode 600" -rw------- "$(key_mode "$TEST_DIR/key")"
  done

  local value
  for value in "" not-a-key-5d1e $'-----BEGIN SPLIT\nPRIVATE KEY-----\nc2VjcmV0LXZhbHVlLTkxYjI='; do
    init_key "$value"
    assert_equals "a value that is not a private key fails: [${value%%$'\n'*}]" \
      "1 ::error::deploy-key must be a private key" "$PUSH_STATUS $(cat "$TEST_DIR/stdout")"
    assert_equals "that value is not written" "" "$(cat "$TEST_DIR/key")"
  done
  assert_equals "no git command or request runs" "" "$(cat "$TEST_DIR/git.log" "$TEST_DIR/gh.log")"

  # A git run before init_deploy_key sees the variable, which shows the shim
  # would report it; a git run after it, from the same shell, does not.
  : >"$TEST_DIR/key"
  local left
  # shellcheck disable=SC2016  # expands in the child shell
  left=$(EDGEZERO__GITHUB__DEPLOY_KEY="$DEPLOY_KEY" KEY_PATH="$TEST_DIR/key" vc_in "$WORK" eval \
    'git --version >/dev/null; vc_init_deploy_key "$KEY_PATH" >/dev/null; git --version >/dev/null
    printf "%s" "${EDGEZERO__GITHUB__DEPLOY_KEY-unset}"' 2>&1)
  assert_equals "init_deploy_key takes EDGEZERO__GITHUB__DEPLOY_KEY out of the shell's variables" unset "$left"
  assert_equals "git sees EDGEZERO__GITHUB__DEPLOY_KEY before init_deploy_key and not after it" \
    "--version GIT_CONFIG_KEY_0= GIT_SSH_COMMAND= GIT_SSH_VARIANT=
DEPLOY-KEY-ENV
--version GIT_CONFIG_KEY_0= GIT_SSH_COMMAND= GIT_SSH_VARIANT=" "$(cat "$TEST_DIR/git.log")"
}

test_write_known_hosts() {
  section "write_known_hosts writes GET /meta's SSH host keys for the server's host"
  new_fixture
  local file="$TEST_DIR/known_hosts.written"
  assert_succeeds "it succeeds" vc_in "$WORK" vc_write_known_hosts "$file"
  assert_equals "each key is on its own line after the host" "$(known_hosts_for "$SSH_HOST")" "$(cat "$file")"
  assert_equals "it requests GET /meta from the API root" "GET $API_URL/meta" "$(cat "$TEST_DIR/gh.log")"

  local response
  for response in '{"ssh_key_fingerprints":{}}' '{"ssh_keys":[]}' '{"ssh_keys":"ssh-ed25519 AAAA"}' \
    '{"ssh_keys":["ssh-ed25519 AAAA",7]}' '{"ssh_keys":["ssh-ed25519 AAAA\nhost ssh-rsa BBBB"]}' 'not json'; do
    serve GET meta 200 "$response"
    assert_fails_with "a response of $response fails" "GitHub API GET /meta lists no usable SSH host keys in ssh_keys" \
      vc_in "$WORK" vc_write_known_hosts "$file"
  done
  serve GET meta 500 '{"message":"Server Error"}'
  assert_fails_with "a failed request fails, naming GitHub's message" \
    "GitHub API GET /meta failed with HTTP 500: Server Error" vc_in "$WORK" vc_write_known_hosts "$file"
  serve GET meta 404 '{"message":"Not Found"}'
  assert_fails_with "a 404 fails" "GitHub API GET /meta returned 404" vc_in "$WORK" vc_write_known_hosts "$file"
}

test_set_workspace_version_credentials() {
  section "run_set_workspace_version passes neither the token nor the deploy key"
  new_fixture
  local spy="$TEST_DIR/spy" real_cargo status=0
  real_cargo=$(command -v cargo)
  mkdir -p "$spy"
  printf '#!/bin/sh\nenv | sed -n "s/^\\(EDGEZERO__GITHUB__[A-Z_]*\\)=.*/\\1/p" >>"%s"\nexec "%s" "$@"\n' \
    "$TEST_DIR/cargo-env" "$real_cargo" >"$spy/cargo"
  chmod +x "$spy/cargo"
  PATH="$spy:$PATH" EDGEZERO__GITHUB__DEPLOY_KEY="$DEPLOY_KEY" \
    vc_in "$WORK" vc_run_set_workspace_version 0.2.0-dev >/dev/null 2>&1 || status=$?
  assert_equals "the child sets the version" 0 "$status"
  assert_succeeds "cargo saw the other EDGEZERO__GITHUB__ settings" \
    grep -qx EDGEZERO__GITHUB__REPOSITORY "$TEST_DIR/cargo-env"
  assert_equals "cargo saw neither EDGEZERO__GITHUB__TOKEN nor EDGEZERO__GITHUB__DEPLOY_KEY" "" \
    "$(grep -E '^EDGEZERO__GITHUB__(TOKEN|DEPLOY_KEY)$' "$TEST_DIR/cargo-env" || true)"
}

test_remote_ref_sha_full_name() {
  section "remote_ref_sha requires a full ref name and prints nothing for an absent ref"
  new_fixture
  assert_fails_with "remote_ref_sha requires a full ref name" "full ref name" \
    vc_in "$WORK" vc_remote_ref_sha main
  assert_equals "a full ref name reads main" "$(git -C "$WORK" rev-parse HEAD)" \
    "$(vc_in "$WORK" vc_remote_ref_sha refs/heads/main 2>&1)"
  assert_equals "remote_ref_sha prints nothing for an absent ref" "" \
    "$(vc_in "$WORK" vc_remote_ref_sha refs/heads/absent 2>&1)"
}

# push_main: vc_push_fast_forward with KEY_FILE and KNOWN_HOSTS for HEAD and
# refs/heads/main from WORK, with its output in $TEST_DIR/stdout and its status
# in PUSH_STATUS.
push_main() {
  PUSH_STATUS=0
  vc_in "$WORK" vc_push_fast_forward "$KEY_FILE" "$KNOWN_HOSTS" HEAD refs/heads/main \
    >"$TEST_DIR/stdout" 2>&1 || PUSH_STATUS=$?
}

test_push_fast_forward() {
  section "push_fast_forward never forces and returns 3 only when the branch moved"
  new_fixture
  local other="$FIXTURE/other" moved hook="$FIXTURE/remote.git/hooks/pre-receive"
  commit_all "$WORK" "First change"
  # A git command after the push in the same shell shows whether the push left
  # GIT_SSH_COMMAND or GIT_SSH_VARIANT behind.
  PUSH_STATUS=0
  vc_in "$WORK" eval "vc_push_fast_forward $(printf '%q ' "$KEY_FILE" "$KNOWN_HOSTS")HEAD refs/heads/main &&
    git rev-parse -q --verify HEAD >/dev/null" >"$TEST_DIR/stdout" 2>&1 || PUSH_STATUS=$?
  assert_equals "a push onto an unchanged branch returns 0" 0 "$PUSH_STATUS"
  assert_equals "main is the pushed commit" "$(git -C "$WORK" rev-parse HEAD)" "$(remote_sha refs/heads/main)"
  assert_equals "it pushes to git@<host>:<owner>/<repo>.git with GIT_SSH_VARIANT=ssh" \
    "push --porcelain git@$SSH_HOST:$REPOSITORY.git HEAD:refs/heads/main GIT_CONFIG_KEY_0= GIT_SSH_COMMAND=ssh -F /dev/null -i $KEY_FILE -o IdentitiesOnly=yes -o IdentityAgent=none -o BatchMode=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile=$KNOWN_HOSTS -o GlobalKnownHostsFile=/dev/null -o ConnectTimeout=30 GIT_SSH_VARIANT=ssh" \
    "$(pushes)"
  assert_equals "ssh gets the options, the host and git-receive-pack for the repository" \
    "ssh -F /dev/null -i $KEY_FILE -o IdentitiesOnly=yes -o IdentityAgent=none -o BatchMode=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile=$KNOWN_HOSTS -o GlobalKnownHostsFile=/dev/null -o ConnectTimeout=30 git@$SSH_HOST git-receive-pack '$REPOSITORY.git'" \
    "$(grep '^ssh ' "$TEST_DIR/ssh.log")"
  assert_equals "a git command after the push, in the same shell, has neither GIT_SSH_COMMAND nor GIT_SSH_VARIANT" \
    "rev-parse -q --verify HEAD GIT_CONFIG_KEY_0= GIT_SSH_COMMAND= GIT_SSH_VARIANT=" \
    "$(grep -v '^push ' "$TEST_DIR/git.log")"
  assert_equals "the push sets nothing in .git/config" "" \
    "$(git -C "$WORK" config --get-regexp '^(core\.sshcommand|ssh\.variant|remote\.)' | grep -v '^remote\.origin\.' || true)"

  git clone -q "file://$FIXTURE/remote.git" "$other"
  commit_all "$other" "Competing change"
  git -C "$other" push -q origin main
  moved=$(remote_sha refs/heads/main)
  commit_all "$WORK" "Second change"
  push_main
  assert_equals "a push after main moved to a commit the clone lacks returns 3" 3 "$PUSH_STATUS"
  assert_equals "that refusal prints nothing" "" "$(cat "$TEST_DIR/stdout")"
  assert_equals "main keeps the competing commit" "$moved" "$(remote_sha refs/heads/main)"

  git -C "$WORK" fetch -q origin main
  push_main
  assert_equals "the push after fetching the competing commit returns 3" 3 "$PUSH_STATUS"
  assert_equals "that refusal prints nothing" "" "$(cat "$TEST_DIR/stdout")"
  assert_equals "main still has the competing commit" "$moved" "$(remote_sha refs/heads/main)"

  git -C "$WORK" reset -q --hard FETCH_HEAD
  commit_all "$WORK" "Third change"
  mkdir -p "$(dirname -- "$hook")"
  printf '#!/bin/sh\necho "the ruleset declines this push" >&2\nexit 1\n' >"$hook"
  chmod +x "$hook"
  push_main
  assert_equals "a push a pre-receive hook declines fails rather than returning 3" 1 "$PUSH_STATUS"
  assert_succeeds "it prints the hook's message" grep -qF "the ruleset declines this push" "$TEST_DIR/stdout"
  assert_succeeds "it names the SSH URL it pushed to" \
    grep -qF "could not push HEAD to refs/heads/main on git@$SSH_HOST:$REPOSITORY.git" "$TEST_DIR/stdout"
  assert_equals "main is unchanged" "$moved" "$(remote_sha refs/heads/main)"

  # Without the hook, and with the remote's own refusal to delete its HEAD
  # branch off, as for a deploy key that may bypass the deletion rule, the
  # remote would accept a deletion of main.
  rm -f -- "$hook"
  remote config receive.denyDeleteCurrent ignore
  assert_fails_with "a local ref that starts with + fails" "never forces" \
    vc_in "$WORK" vc_push_fast_forward "$KEY_FILE" "$KNOWN_HOSTS" +HEAD refs/heads/main
  assert_fails_with "an empty local ref fails rather than deleting the branch" "an empty one would delete" \
    vc_in "$WORK" vc_push_fast_forward "$KEY_FILE" "$KNOWN_HOSTS" "" refs/heads/main
  assert_equals "main survives the empty local ref" "$moved" "$(remote_sha refs/heads/main)"
  assert_fails_with "a missing key file fails" "needs a deploy key file and a known_hosts file" \
    vc_in "$WORK" vc_push_fast_forward "$TEST_DIR/absent" "$KNOWN_HOSTS" HEAD refs/heads/main
  assert_fails_with "an empty known_hosts file fails" "needs a deploy key file and a known_hosts file" \
    vc_in "$WORK" vc_push_fast_forward "$KEY_FILE" /dev/null HEAD refs/heads/main
  assert_equals "four pushes ran, none for a refused local ref or a missing file" 4 "$(pushes | count_lines)"
  assert_equals "each push ran ssh once" 4 "$(grep -c '^ssh ' "$TEST_DIR/ssh.log")"
  assert_equals "no push has --force, --force-with-lease or a + refspec" "" \
    "$(pushes | grep -E -- ' (-f|--force|--force-with-lease)( |=|$)| \+' || true)"
}

test_clean_root_unresolved() {
  section "require_clean_root fails when a path does not resolve"
  new_fixture
  local fake="$TEST_DIR/fake-realpath"
  mkdir -p "$fake"
  assert_succeeds "a clean checkout's root passes" vc_in "$WORK" vc_require_clean_root
  printf '#!/bin/sh\nexit 0\n' >"$fake/realpath"
  chmod +x "$fake/realpath"
  PATH="$fake:$PATH" assert_fails_with "two paths that resolve to nothing fail" \
    "and the current directory to compare them" vc_in "$WORK" vc_require_clean_root
  printf '#!/bin/sh\nexit 1\n' >"$fake/realpath"
  PATH="$fake:$PATH" assert_fails_with "a realpath that fails fails the check" \
    "could not resolve path '" vc_in "$WORK" vc_require_clean_root
}

# ---------------------------------------------------------------------------
# The tag check, on the fixture whose main says 1.0.2-dev and whose seed commit
# has the tag v1.0.1
# ---------------------------------------------------------------------------

test_check_tag_form() {
  section "check_tag rejects a malformed tag before any remote access"
  new_fixture
  local tag shown
  for tag in 1.1.0 v1.1 v1.1.0-rc.0 v1.1.0-dev v1.1.0-beta.1 v01.1.0 'v1.1.0 ' $'v1.1.0\n' ''; do
    shown=$(printf '%q' "$tag")
    reset_logs
    assert_fails_with "check_tag rejects $shown" "is not a release or candidate tag" \
      vc_in "$WORK" vc_check_tag "$tag" main
    assert_no_remote_access "$shown"
  done
}

test_check_tag_absent() {
  section "check_tag fails for a tag origin does not have"
  new_fixture
  assert_equals "tag_commit prints the commit of a lightweight tag" "$(remote_sha refs/tags/v1.0.1)" \
    "$(vc_in "$WORK" vc_tag_commit v1.0.1 2>&1)"
  assert_equals "tag_commit prints nothing for an absent tag" "" "$(vc_in "$WORK" vc_tag_commit v1.1.0 2>&1)"
  reset_logs
  check_tag_fails "an untagged v1.1.0 fails" v1.1.0 "origin has no tag v1.1.0"
  assert_equals "no GitHub request is made" "" "$(cat "$TEST_DIR/gh.log")"
}

test_check_tag_annotated() {
  section "check_tag rejects an annotated tag"
  new_fixture
  remote -c user.name=Test -c user.email=test@example.com tag -a -m "Release v1.1.0" v1.1.0 main
  check_tag_fails "an annotated v1.1.0 fails" v1.1.0 "v1.1.0" "lightweight"
  assert_equals "no GitHub request is made" "" "$(cat "$TEST_DIR/gh.log")"
}

test_check_tag_off_branch() {
  section "check_tag fails for a tag whose commit is not on the base branch"
  local status start
  # behind: the tag's commit is above main's tip. diverged: it branches from
  # the seed commit.
  for status in behind diverged; do
    if [[ "$status" == behind ]]; then start=main; else start=main~1; fi
    new_fixture
    git -C "$WORK" checkout -q --detach "$start"
    commit_all "$WORK" "Change off main"
    git -C "$WORK" push -q origin HEAD:refs/heads/side
    tag_remote v1.1.0 side
    serve_compare v1.1.0 "$status"
    check_tag_fails "a compare status of $status fails" v1.1.0 "v1.1.0 is not on main"
  done
}

test_check_tag_compare_error() {
  section "check_tag reports a failed compare as an API error"
  new_fixture
  # The fake GitHub answers 404 to a request it has no answer for.
  tag_remote v1.1.0
  check_tag_fails "a 404 compare fails as an API error" v1.1.0 "GitHub API GET compare/" "returned 404"
  assert_equals "it does not say the tag is off main" "" "$(grep -F 'not on main' <<<"$CHECK_OUTPUT" || true)"

  serve GET "repos/$REPOSITORY/compare/$(remote_sha refs/tags/v1.1.0)...$(remote_sha refs/heads/main)" 422 \
    '{"message":"Validation Failed","errors":[{"message":"No common ancestor"}]}'
  check_tag_fails "a 422 compare names GitHub's messages" v1.1.0 \
    "GitHub API GET compare/" "returned 422: Validation Failed: No common ancestor"
  assert_equals "a 422 does not say the tag is off main" "" \
    "$(grep -F 'not on main' <<<"$CHECK_OUTPUT" || true)"
}

test_check_tag_each_next() {
  section "check_tag accepts each next version after v1.0.1 and its first candidate"
  local tag
  for tag in v1.0.2 v1.1.0 v2.0.0 v1.0.2-rc.1 v1.1.0-rc.1 v2.0.0-rc.1; do
    new_fixture
    publish "$tag"
    check_tag_passes "$tag on main's tip passes" "$tag"
  done
  assert_equals "main's manifest says 1.0.2-dev" 1.0.2-dev "$(remote_version main)"
  assert_equals "the check lists origin's tags once" 1 "$(grep -c '^ls-remote --tags ' "$TEST_DIR/git.log")"
  new_fixture
  publish v1.1.0 main~1
  check_tag_passes "v1.1.0 on the commit below main's tip passes" v1.1.0
}

test_check_tag_skipped() {
  section "check_tag rejects a tag that skips a version, naming the admin fix"
  local tag
  for tag in v1.0.3 v1.2.0 v3.0.0 v1.1.0-rc.2; do
    new_fixture
    publish "$tag"
    check_tag_fails "$tag fails" "$tag" "$tag does not follow v1.0.1" "$ADMIN_FIX"
  done
  assert_succeeds "the message lists the tags that would follow" grep -qF \
    'the next tag is one of v1.0.2, v1.0.2-rc.1, v1.1.0, v1.1.0-rc.1, v2.0.0 or v2.0.0-rc.1' <<<"$CHECK_OUTPUT"
}

test_check_tag_candidates() {
  section "check_tag after a candidate accepts the next candidate and the releases"
  local tag
  for tag in v1.1.0-rc.2 v1.1.0 v2.0.0; do
    new_fixture
    tag_remote v1.1.0-rc.1
    publish "$tag"
    check_tag_passes "$tag passes after v1.1.0-rc.1" "$tag"
  done
  for tag in v1.1.0-rc.3 v1.1.1; do
    new_fixture
    tag_remote v1.1.0-rc.1
    publish "$tag"
    check_tag_fails "$tag fails after v1.1.0-rc.1" "$tag" "$tag does not follow v1.1.0-rc.1" "$ADMIN_FIX"
  done
}

test_check_tag_not_newest() {
  section "check_tag rejects a tag below another tag on origin"
  new_fixture
  publish v1.1.0
  tag_remote v1.1.1
  check_tag_fails "v1.1.0 fails when v1.1.1 is on origin, naming both ways out" v1.1.0 \
    "v1.1.0 is not the newest tag on origin: v1.1.1 sorts above it. If v1.1.1 was published after v1.1.0 on purpose, v1.1.0 is right: keep it, and move the entries v1.1.0 shipped under their own ## [1.1.0] heading in a pull request. Otherwise one of the two tags is wrong, and a repository admin can delete it and its release."
  publish v1.2.0-rc.1
  tag_remote v1.2.0
  check_tag_fails "a candidate below a newer tag is kept with no changelog move" v1.2.0-rc.1 \
    "v1.2.0-rc.1 is not the newest tag on origin: v1.2.0 sorts above it. If v1.2.0 was published after v1.2.0-rc.1 on purpose, v1.2.0-rc.1 is right: keep it. Otherwise one of the two tags is wrong, and a repository admin can delete it and its release."
}

test_check_tag_first() {
  section "check_tag accepts any well-formed tag on a remote without version tags"
  new_fixture
  remote tag -d v1.0.1 >/dev/null
  publish v0.3.0
  check_tag_passes "v0.3.0 on main passes" v0.3.0
}

test_sourcing
test_version_patterns
test_version_gt
test_semver_order
test_next_version
test_next_dev_version
test_write_workspace_version
test_write_without_version
test_version_spellings
test_unsupported_version_strings
test_indented_headers
test_check_members
test_check_inheritance_literal
test_check_inheritance_spellings
test_lockfile_discovery
test_lockfile_unreadable
test_refresh_lockfiles
test_preflight_without_unreleased
test_preflight_link
test_cut_entries
test_cut_links
test_cut_without_links
test_cut_link_backslashes
test_changelog_section
test_changelog_section_last
test_changelog_section_first_release
test_version_tags
test_no_tags
test_unreadable_origin
test_manifest_at_tag
test_manifest_at_sha
test_changelog_section_at_ref
test_branch_tip_version
test_scoped_header
test_init_credentials_masks
test_init_credentials_extraheader
test_init_credentials_unreadable_config
test_ssh_host
test_init_deploy_key
test_write_known_hosts
test_set_workspace_version_credentials
test_remote_ref_sha_full_name
test_clean_root_unresolved

# The tests below run on the fixture whose main says 1.0.2-dev.
rm -rf -- "$WORK_DIR/template"
build_dev_template
test_push_fast_forward
test_check_tag_form
test_check_tag_absent
test_check_tag_annotated
test_check_tag_off_branch
test_check_tag_compare_error
test_check_tag_each_next
test_check_tag_skipped
test_check_tag_candidates
test_check_tag_not_newest
test_check_tag_first

finish_tests
