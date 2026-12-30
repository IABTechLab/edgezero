#!/usr/bin/env bash
set -euo pipefail

# Sourced helpers for runners that test against the release version fixture.
# The runner sources deploy-core's harness.sh first, then this file, and calls
# setup_runner before any other helper. Some helpers also read the runner's
# SCRIPT, the action script under test.
#
# Constants: TOKEN and ENCODED_TOKEN, the base64 header value git sends for it;
# DEPLOY_KEY, a stand-in private key without a final newline; REPOSITORY,
# SERVER_URL and API_URL, the GitHub the fakes stand for; SSH_HOST, the host of
# SERVER_URL; HOST_KEYS, the two SSH host keys the fake GET /meta lists, one per
# line; RELEASE_DATE, the date of every changelog cut; FIRST_ENTRY, the fixture
# changelog's one [Unreleased] entry; REAL_GIT, the git the shims run.
#
# The runner
#   setup_runner <name>         sets WORK_DIR, a scratch directory named after
#                               <name> that is removed on exit; BIN, a directory
#                               in it with the fake curl; LIB, version-lib.sh;
#                               SET_VERSION, set-workspace-version.sh; and
#                               EXPECTED_KEY, a file holding DEPLOY_KEY and one
#                               newline, as the action must write it. It
#                               keeps the developer's git configuration away
#                               from the fixtures and the actions' commits, and
#                               unsets the runner's own GitHub step files and
#                               EDGEZERO__ settings, so none of them reaches the
#                               code under test
#
# The fixture
#   build_fixture_template      builds the fixture once, at $WORK_DIR/template
#   build_dev_template          build_fixture_template, then the template's
#                               main moves to 1.0.2-dev in a commit on top of
#                               the seed commit, which gets the tag v1.0.1;
#                               returns 1 after counting a failure
#   copy_fixture [name]         copies the template to $TEST_DIR/<name> (default
#                               "fixture") and sets TEST_DIR, a new directory
#                               under WORK_DIR for the test's logs, FIXTURE, the
#                               copy, and WORK, its clone with origin pointing at
#                               the copy's remote. GET /meta answers with
#                               HOST_KEYS
#   commit_all <repo> <message> commits every change, even none, with the
#                               fixture's identity and a fixed date
#   commit_version <repo> <version> <message>
#                               sets the workspace version in <repo> with
#                               SET_VERSION and commit_all
#   set_main_version <version>  pushes a commit from WORK that sets main's
#                               workspace version; counts a failure
#   replace_line <file> <old> <new>
#                               replaces the first line equal to <old>; a \n in
#                               <new> starts another line; fails on no match
#   tree_status <repo>          the porcelain status, untracked files included
#   shallow_clone <name>        clones the copy's remote into $FIXTURE/<name>
#                               with --depth 1 and no tags
#   assert_shallow <dir> [description]
#                               asserts that <dir> is a shallow clone
#   new_clone <name>            shallow_clone, then assert_shallow
#   link_git_shim <bin>         links git-shim.sh into <bin> as git and
#                               ssh-shim.sh as ssh; returns 1 after counting a
#                               failure when either is not executable
#
# Running an action
#   run_script <script> <dir> [NAME=value...]
#                               runs <script> from <dir> with BIN first on PATH,
#                               the fakes' logs and canned answers under
#                               TEST_DIR, which is also RUNNER_TEMP, empty step
#                               output and summary files at $TEST_DIR/output and
#                               $TEST_DIR/summary, the GitHub settings above,
#                               the ssh shim pointed at the copy's remote,
#                               DEPLOY_KEY as the shims' FAKE_DEPLOY_KEY, and
#                               each NAME=value. BEFORE_PUSH becomes the git
#                               shim's FAKE_GIT_BEFORE_PUSH. RUN_STATUS is the
#                               exit status, and $TEST_DIR/run.log has the
#                               output
#   run_action_script <dir> [NAME=value...]
#                               run_script with SCRIPT
#   run_finish_release <dir> <tag> [NAME=value...]
#                               run_script with finish-release.sh for <tag> as
#                               a run on main: GITHUB_REF is REF, by default
#                               refs/heads/main, GITHUB_SHA is SHA, by default
#                               <dir>'s HEAD, and the release date is
#                               RELEASE_DATE. The deploy key is DEPLOY_KEY and
#                               one newline. BASE_BRANCH and CHANGELOG pass
#                               through
#   show_run_log                prints run.log indented on standard error
#   assert_run_succeeds <description>
#   assert_run_fails <description> <needle>...
#                               the last run failed, and its output contains
#                               every needle
#   output_value <name>         the value the last run wrote for output <name>
#   reset_logs                  empties the shims' and the fake curl's logs, the
#                               run log and the step files
#
# The fake GitHub, after copy_fixture
#   serve <METHOD> <url-path-and-query> <status> [body]
#                               the fake curl's answer
#   serve_compare <tag> <status> [branch]
#                               GET compare/<tag's commit>...<branch's tip>,
#                               with both read from the copy's remote now,
#                               answers {"status":"<status>"}; branch defaults
#                               to main
#   publish <tag> [ref]         tag_remote <tag> [ref], then serve_compare
#                               against main with status identical when the
#                               tag is on main's tip and ahead otherwise
#   requests <METHOD> [url-path]
#                               the logged requests whose URL starts with
#                               <url-path>
#
# The copy's remote
#   remote <git arguments...>   git in the copy's bare remote
#   remote_sha <ref>            the SHA of <ref>, or nothing when it is absent
#   tag_remote <tag> [ref]      makes the lightweight tag <tag> at <ref>
#                               (default main)
#   parents <ref>               the parents of <ref>, space-separated
#   remote_version <ref>        the workspace version in Cargo.toml at <ref>
#   remote_section <ref> <heading>
#                               that changelog section at <ref>
#   pushes                      the push lines of the git shim's log
#   ssh_log                     the ssh shim's log
#   count_lines                 the number of lines on standard input
#
# Shared assertions
#   assert_nothing_written <description>
#                               the last run pushed, posted and patched nothing
#   assert_no_remote_access [description]
#                               the last run reached neither origin, ssh nor the
#                               GitHub API
#   logged_with_scoped_key <command>
#                               succeeds when $TEST_DIR/git.log, the git shim's
#                               log, has a <command> call and each one carries
#                               http.$SERVER_URL/.extraheader as GIT_CONFIG_KEY_0
#   assert_token_hygiene <clone> [command...]
#                               after a run from <clone>, neither log has the
#                               token in an argument, its .git/config has no
#                               header or token, each git command, by default
#                               ls-remote and fetch, carried the scoped header,
#                               and run.log has the token and the header value
#                               only on their ::add-mask:: lines
#   assert_version_wiring <action.yml> <script> <expected>
#                               the action's EDGEZERO__VERSION__ variables and
#                               their values, one "NAME value" per line, equal
#                               <expected>, and <script> reads each variable
#   assert_github_wiring <action.yml> [lines]
#                               the action's EDGEZERO__GITHUB__ variables come
#                               from the run and the github-token input, then
#                               any further "NAME value" <lines>

FIXTURE_HELPERS_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ACTIONS_ROOT=$(cd -- "$FIXTURE_HELPERS_DIR/../.." && pwd)
REAL_GIT=$(command -v git)
readonly FIXTURE_HELPERS_DIR ACTIONS_ROOT REAL_GIT
readonly TOKEN='test-token-9f2c'
# base64 of x-access-token:test-token-9f2c
readonly ENCODED_TOKEN='eC1hY2Nlc3MtdG9rZW46dGVzdC10b2tlbi05ZjJj'
readonly REPOSITORY='example/application'
readonly SERVER_URL='https://github.example'
# shellcheck disable=SC2034  # for the runners
readonly SSH_HOST='github.example'
readonly API_URL='https://api.github.test'
# Built here so that no file holds a whole PEM block for scanners to flag.
readonly DEPLOY_KEY_LABEL='TEST PRIVATE KEY'
readonly DEPLOY_KEY="-----BEGIN $DEPLOY_KEY_LABEL-----
ZGVwbG95LWtleS1saW5lLW9uZS10ZXN0LTdmM2E=
ZGVwbG95LWtleS1saW5lLXR3by10ZXN0LTJkOWI=
-----END $DEPLOY_KEY_LABEL-----"
readonly HOST_KEYS='ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHRlc3QtaG9zdC1rZXktZWQyNTUxOQ
ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIdGVzdC1ob3N0LWtleS1lY2RzYQ'
# shellcheck disable=SC2034  # for the runners
readonly FIRST_ENTRY='- Add the example entry.'
# Not readonly: a runner can override it for one call.
RELEASE_DATE='2030-02-03'
TEST_DIR=""
FIXTURE=""
WORK=""
RUN_STATUS=0

# ---------------------------------------------------------------------------
# The runner
# ---------------------------------------------------------------------------

setup_runner() {
  WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/edgezero-$1-test.XXXXXX")
  BIN="$WORK_DIR/bin"
  LIB="$ACTIONS_ROOT/version-core/scripts/version-lib.sh"
  SET_VERSION="$ACTIONS_ROOT/set-workspace-version/scripts/set-workspace-version.sh"
  EXPECTED_KEY="$WORK_DIR/expected-deploy-key"
  readonly WORK_DIR BIN LIB SET_VERSION EXPECTED_KEY
  trap 'rm -rf -- "$WORK_DIR"' EXIT
  printf '%s\n' "$DEPLOY_KEY" >"$EXPECTED_KEY"
  export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
  unset GITHUB_ACTION_PATH GITHUB_ENV GITHUB_OUTPUT GITHUB_PATH GITHUB_STATE GITHUB_STEP_SUMMARY \
    GITHUB_REF GITHUB_SERVER_URL GITHUB_SHA \
    EDGEZERO__GITHUB__API_URL EDGEZERO__GITHUB__DEPLOY_KEY EDGEZERO__GITHUB__REPOSITORY EDGEZERO__GITHUB__TOKEN \
    EDGEZERO__VERSION__BASE_BRANCH EDGEZERO__VERSION__CHANGELOG EDGEZERO__VERSION__GIT_USER_NAME \
    EDGEZERO__VERSION__GIT_USER_EMAIL EDGEZERO__VERSION__RELEASE_DATE EDGEZERO__VERSION__TAG \
    EDGEZERO__VERSION__VERSION
  link_fake_github_curl "$BIN"
}

# ---------------------------------------------------------------------------
# The fixture
# ---------------------------------------------------------------------------

build_fixture_template() {
  "$FIXTURE_HELPERS_DIR/make-fixture.sh" "$WORK_DIR/template"
}

build_dev_template() {
  local work="$WORK_DIR/template/work"
  build_fixture_template
  if ! { commit_version "$work" 1.0.2-dev "Set 1.0.2-dev" &&
    git -C "$work" tag v1.0.1 HEAD~1 &&
    git -C "$work" push -q origin main v1.0.1; } >"$WORK_DIR/template.log" 2>&1; then
    cat "$WORK_DIR/template.log" >&2
    fail "the fixture's main moves to 1.0.2-dev"
    return 1
  fi
}

copy_fixture() {
  TEST_DIR=$(mktemp -d "$WORK_DIR/test.XXXXXX")
  FIXTURE="$TEST_DIR/${1:-fixture}"
  WORK="$FIXTURE/work"
  mkdir -p "$FIXTURE"
  cp -R "$WORK_DIR/template/." "$FIXTURE/"
  git -C "$WORK" remote set-url origin "file://$FIXTURE/remote.git"
  serve GET meta 200 "$(jq -nc --arg keys "$HOST_KEYS" '{ssh_keys: ($keys | split("\n"))}')"
}

commit_all() {
  git -C "$1" add -A
  GIT_AUTHOR_DATE=2000-01-01T00:00:01Z GIT_COMMITTER_DATE=2000-01-01T00:00:01Z \
    git -C "$1" -c core.hooksPath=/dev/null -c user.name=Test -c user.email=test@example.com \
    -c commit.gpgsign=false commit -q --allow-empty -m "$2"
}

commit_version() {
  (cd -- "$1" && "$SET_VERSION" "$2") &&
    commit_all "$1" "$3"
}

set_main_version() {
  if ! { commit_version "$WORK" "$1" "Set version $1" && git -C "$WORK" push -q origin main; } \
    >"$TEST_DIR/set-version.log" 2>&1; then
    cat "$TEST_DIR/set-version.log" >&2
    fail "main moves to $1"
  fi
}

replace_line() {
  awk -v old="$2" -v new="$3" '
    !done && $0 == old { $0 = new; done = 1 }
    { print }
    END { exit (done ? 0 : 1) }' "$1" >"$1.edited"
  mv -- "$1.edited" "$1"
}

tree_status() {
  git -C "$1" status --porcelain --untracked-files=all
}

shallow_clone() {
  git clone -q --depth 1 --no-tags "file://$FIXTURE/remote.git" "$FIXTURE/$1"
}

assert_shallow() {
  assert_equals "${2:-the clone is shallow}" true "$(git -C "$1" rev-parse --is-shallow-repository)"
}

new_clone() {
  shallow_clone "$1"
  assert_shallow "$FIXTURE/$1" "the $1 clone is shallow"
}

link_git_shim() {
  local shim
  for shim in git ssh; do
    ln -s "$FIXTURE_HELPERS_DIR/$shim-shim.sh" "$1/$shim"
    if [[ ! -x "$1/$shim" ]]; then
      fail "the $shim shim is executable"
      return 1
    fi
  done
}

# ---------------------------------------------------------------------------
# Running an action
# ---------------------------------------------------------------------------

run_script() {
  local script="$1" dir="$2"
  shift 2
  : >"$TEST_DIR/output"
  : >"$TEST_DIR/summary"
  RUN_STATUS=0
  (cd -- "$dir" && env PATH="$BIN:$PATH" \
    FAKE_GIT_REAL="$REAL_GIT" \
    FAKE_GIT_LOG="$TEST_DIR/git.log" \
    FAKE_GIT_BEFORE_PUSH="${BEFORE_PUSH-}" \
    FAKE_SSH_LOG="$TEST_DIR/ssh.log" \
    FAKE_SSH_REMOTE="$FIXTURE/remote.git" \
    FAKE_SSH_EXPECTED_KEY="$EXPECTED_KEY" \
    FAKE_DEPLOY_KEY="$DEPLOY_KEY" \
    FAKE_GH_DIR="$TEST_DIR/canned" \
    FAKE_GH_LOG="$TEST_DIR/gh.log" \
    RUNNER_TEMP="$TEST_DIR" \
    GITHUB_SERVER_URL="$SERVER_URL" \
    GITHUB_OUTPUT="$TEST_DIR/output" \
    GITHUB_STEP_SUMMARY="$TEST_DIR/summary" \
    EDGEZERO__GITHUB__API_URL="$API_URL" \
    EDGEZERO__GITHUB__REPOSITORY="$REPOSITORY" \
    EDGEZERO__GITHUB__TOKEN="$TOKEN" \
    "$@" \
    "$script") >"$TEST_DIR/run.log" 2>&1 || RUN_STATUS=$?
}

run_action_script() {
  # shellcheck disable=SC2153  # the runner sets SCRIPT
  run_script "$SCRIPT" "$@"
}

run_finish_release() {
  local dir="$1" tag="$2"
  shift 2
  run_script "$ACTIONS_ROOT/finish-release/scripts/finish-release.sh" "$dir" \
    GITHUB_REF="${REF-refs/heads/main}" \
    GITHUB_SHA="${SHA-$(git -C "$dir" rev-parse HEAD)}" \
    EDGEZERO__VERSION__TAG="$tag" \
    EDGEZERO__VERSION__BASE_BRANCH="${BASE_BRANCH-main}" \
    EDGEZERO__VERSION__CHANGELOG="${CHANGELOG-CHANGELOG.md}" \
    EDGEZERO__VERSION__RELEASE_DATE="$RELEASE_DATE" \
    EDGEZERO__GITHUB__DEPLOY_KEY="$DEPLOY_KEY"$'\n' \
    "$@"
}

show_run_log() {
  sed 's/^/      /' "$TEST_DIR/run.log" >&2
}

assert_run_succeeds() {
  if ((RUN_STATUS == 0)); then
    pass "$1"
  else
    fail "$1 (exit $RUN_STATUS)"
    show_run_log
  fi
}

assert_run_fails() {
  local description="$1" needle
  shift
  if ((RUN_STATUS == 0)); then
    fail "$description (expected non-zero exit)"
    return
  fi
  for needle in "$@"; do
    if ! grep -qF -- "$needle" "$TEST_DIR/run.log"; then
      fail "$description (failed, but not with: $needle)"
      show_run_log
      return
    fi
  done
  pass "$description"
}

output_value() {
  awk -v name="$1" 'index($0, name "=") == 1 { print substr($0, length(name) + 2) }' "$TEST_DIR/output"
}

reset_logs() {
  local file
  for file in git.log gh.log ssh.log run.log output summary; do
    : >"$TEST_DIR/$file"
  done
}

# ---------------------------------------------------------------------------
# The fake GitHub
# ---------------------------------------------------------------------------

serve() {
  fake_github_response "$TEST_DIR/canned" "$@"
}

serve_compare() {
  local commit tip
  commit=$(remote rev-parse --verify "refs/tags/$1^{commit}")
  tip=$(remote rev-parse --verify "refs/heads/${3:-main}")
  serve GET "repos/$REPOSITORY/compare/$commit...$tip" 200 "$(jq -nc --arg status "$2" '{status: $status}')"
}

publish() {
  local status=ahead
  tag_remote "$1" "${2:-main}"
  if [[ "$(remote_sha "refs/tags/$1")" == "$(remote_sha refs/heads/main)" ]]; then
    status=identical
  fi
  serve_compare "$1" "$status"
}

requests() {
  awk -v prefix="$1 $API_URL/${2-}" 'index($0, prefix) == 1' "$TEST_DIR/gh.log"
}

# ---------------------------------------------------------------------------
# The copy's remote
# ---------------------------------------------------------------------------

remote() {
  git -C "$FIXTURE/remote.git" "$@"
}

remote_sha() {
  remote rev-parse -q --verify "$1" || true
}

tag_remote() {
  remote tag "$1" "${2:-main}"
}

parents() {
  remote rev-list --parents -n 1 "$1" -- 2>/dev/null | cut -s -d' ' -f2-
}

remote_version() {
  # shellcheck disable=SC2016  # "$1" expands in the child shell
  remote show "$1:Cargo.toml" | bash -c 'source "$1"; vc_read_workspace_version' _ "$LIB"
}

remote_section() {
  remote show "$1:CHANGELOG.md" >"$TEST_DIR/changelog.at-ref"
  # shellcheck disable=SC2016  # "$1" and "$@" expand in the child shell
  bash -c 'source "$1"; vc_changelog_section "$2" "$3"' _ "$LIB" "$TEST_DIR/changelog.at-ref" "$2"
}

pushes() {
  grep '^push ' "$TEST_DIR/git.log" || true
}

ssh_log() {
  cat "$TEST_DIR/ssh.log" 2>/dev/null || true
}

count_lines() {
  wc -l | tr -d ' '
}

# ---------------------------------------------------------------------------
# Shared assertions
# ---------------------------------------------------------------------------

assert_nothing_written() {
  assert_equals "$1: nothing is pushed" "" "$(pushes)"
  assert_equals "$1: nothing is posted or patched" "" "$(requests POST)$(requests PATCH)"
}

assert_no_remote_access() {
  local prefix="${1:+$1: }"
  assert_equals "${prefix}no remote command runs" "" "$(grep -E '^(ls-remote|fetch|push) ' "$TEST_DIR/git.log" || true)"
  assert_equals "${prefix}no ssh runs" "" "$(ssh_log)"
  assert_equals "${prefix}no GitHub request is made" "" "$(cat "$TEST_DIR/gh.log")"
}

logged_with_scoped_key() {
  local lines
  lines=$(grep "^$1 " "$TEST_DIR/git.log") || return 1
  ! grep -qvF -- " GIT_CONFIG_KEY_0=http.$SERVER_URL/.extraheader" <<<"$lines"
}

assert_token_hygiene() {
  local clone="$1" command
  shift
  (($# > 0)) || set -- ls-remote fetch
  assert_equals "the token stays out of arguments and .git/config: no ARGV-LEAK in the git log" "" \
    "$(grep -x ARGV-LEAK "$TEST_DIR/git.log" || true)"
  assert_equals "the fake curl log has no ARGV-LEAK or NO-AUTH" "" \
    "$(grep -xE 'ARGV-LEAK|NO-AUTH' "$TEST_DIR/gh.log" || true)"
  assert_equals "git config --get-regexp extraheader prints nothing" "" \
    "$(git -C "$clone" config --get-regexp extraheader || true)"
  assert_fails "the token is not in .git/config" \
    grep -qF -e "$TOKEN" -e "$ENCODED_TOKEN" "$clone/.git/config"
  for command in "$@"; do
    assert_succeeds "$command carries http.$SERVER_URL/.extraheader as GIT_CONFIG_KEY_0" \
      logged_with_scoped_key "$command"
  done
  assert_equals "run.log has the token and its header value only on their ::add-mask:: lines" \
    "::add-mask::$TOKEN"$'\n'"::add-mask::$ENCODED_TOKEN" \
    "$(grep -F -e "$TOKEN" -e "$ENCODED_TOKEN" "$TEST_DIR/run.log" || true)"
}

assert_version_wiring() {
  local wiring name
  wiring=$(sed -n 's/^ *\(EDGEZERO__VERSION__[A-Z_]*\): *\(.*\)$/\1 \2/p' "$1")
  assert_equals "each input maps to its variable" "$3" "$wiring"
  while read -r name _; do
    assert_succeeds "the script reads $name" grep -qE "[$][{]${name}[^A-Z0-9_]" "$2"
  done <<<"$wiring"
}

assert_github_wiring() {
  # shellcheck disable=SC2016  # GitHub expressions, never expanded
  local expected='EDGEZERO__GITHUB__API_URL ${{ github.api_url }}
EDGEZERO__GITHUB__REPOSITORY ${{ github.repository }}
EDGEZERO__GITHUB__TOKEN ${{ inputs.github-token }}'
  if [[ -n "${2-}" ]]; then expected+=$'\n'"$2"; fi
  assert_equals "the GitHub settings come from the run and the action's inputs" "$expected" \
    "$(sed -n 's/^ *\(EDGEZERO__GITHUB__[A-Z_]*\): *\(.*\)$/\1 \2/p' "$1")"
}
