#!/usr/bin/env bash
set -euo pipefail

# Sourced helpers for runners that test against the release version fixture.
# The runner sources deploy-core's harness.sh first, then this file, and calls
# setup_runner before any other helper. Some helpers also read the runner's
# SCRIPT, the action script under test.
#
# Constants: TOKEN and ENCODED_TOKEN, the base64 header value git sends for it;
# REPOSITORY, SERVER_URL, API_URL, PULLS, RELEASES and PR_URL, the GitHub the
# fakes stand for; RELEASE_DATE, the date of every changelog cut; FIRST_ENTRY, the
# fixture changelog's one [Unreleased] entry; REAL_GIT, the git the shim runs.
#
# The runner
#   setup_runner <name>         sets WORK_DIR, a scratch directory named after
#                               <name> that is removed on exit; BIN, a directory
#                               in it with the fake curl; LIB, version-lib.sh;
#                               and SET_VERSION, set-workspace-version.sh. It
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
#                               the copy's remote
#   commit_all <repo> <message> commits every change, even none, with the
#                               fixture's identity and a fixed date
#   merge_all <repo> <commit>   merges <commit> into <repo>'s HEAD in a merge
#                               commit, with commit_all's identity a second later
#   squash_merge <branch> <message>
#                               WORK's main moves to the remote's main, takes
#                               <branch> from the remote as one commit titled
#                               <message> and is pushed, as a squash merge on
#                               GitHub; MERGED_FROM is main's tip before it
#   commit_version <repo> <version> <message>
#                               sets the workspace version in <repo> with
#                               SET_VERSION, cuts the changelog on RELEASE_DATE
#                               for a release version, and commit_all
#   set_main_version <version>  pushes a commit from WORK that sets main's
#                               workspace version; counts a failure
#   replace_line <file> <old> <new>
#                               replaces the first line equal to <old>; a \n in
#                               <new> starts another line; fails on no match
#   push_entries <bytes>        replaces FIRST_ENTRY in WORK's changelog with
#                               ASCII entries that come to <bytes> bytes, at
#                               least 3, joined by newlines, and pushes that
#                               commit to main
#   tree_status <repo>          the porcelain status, untracked files included
#   shallow_clone <name>        clones the copy's remote into $FIXTURE/<name>
#                               with --depth 1 and no tags
#   assert_shallow <dir> [description]
#                               asserts that <dir> is a shallow clone
#   new_clone <name>            shallow_clone, then assert_shallow
#   link_git_shim <bin>         links git-shim.sh into <bin> as git; returns 1
#                               after counting a failure when it is not
#                               executable
#
# Running an action
#   run_script <script> <dir> [NAME=value...]
#                               runs <script> from <dir> with BIN first on PATH,
#                               the fakes' logs and canned answers under
#                               TEST_DIR, empty step output and summary files at
#                               $TEST_DIR/output and $TEST_DIR/summary, the
#                               GitHub settings above, and each NAME=value.
#                               BEFORE_PUSH becomes the shim's
#                               FAKE_GIT_BEFORE_PUSH. RUN_STATUS is the exit
#                               status, and $TEST_DIR/run.log has the output
#   run_action_script <dir> [NAME=value...]
#                               run_script with SCRIPT
#   run_finish_release <dir> <before> [NAME=value...]
#                               run_script with finish-release.sh as the run of
#                               a push to main whose event has the before commit
#                               <before>. GITHUB_SHA is SHA, by default <dir>'s
#                               HEAD. EVENT_NAME, REF, CREATE_RELEASE,
#                               BASE_BRANCH and CHANGELOG pass through
#   show_run_log                prints run.log indented on standard error
#   assert_run_succeeds <description>
#   assert_run_fails <description> <needle>...
#                               the last run failed, and its output contains
#                               every needle
#   output_value <name>         the value the last run wrote for output <name>
#   reset_logs                  empties the git shim's and the fake curl's logs
#
# The fake GitHub, after copy_fixture
#   serve <METHOD> <url-path-and-query> <status> [body]
#                               the fake curl's answer
#   serve_once <METHOD> <url-path-and-query> <status> [body]
#                               like serve, but for the next such request only
#   serve_later <METHOD> <url-path-and-query> <status> [body]
#                               like serve, but the answer only takes effect when
#                               the command swap_answers prints runs, for
#                               example as BEFORE_PUSH
#   swap_answers                prints that command
#   pr_lookup <branch>          the pulls query that finds an open PR from
#                               <branch>
#   serve_new_pr_from <branch>  no PR is open from <branch>, and opening one
#                               gives PR 9
#   serve_open_pr_from <branch> <number>
#                               PR <number> is open from <branch>, and its body
#                               can be written
#   serve_release <tag>         no GitHub release exists for <tag>, and creating
#                               one succeeds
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
#   request_json <METHOD> <url-path-and-query>
#                               the JSON sent with each request to exactly that
#                               URL
#   request_bodies <METHOD> <url-path-and-query>
#                               the .body of each of those
#   request_body_bytes <METHOD> <url-path-and-query>
#                               the size in bytes of the .body sent with the
#                               one request to exactly that URL
#   pull_json <number> <head ref> [head repository] [base]
#                               a pull request in the shape GitHub returns, at
#                               $PR_URL/<number>, from REPOSITORY into main by
#                               default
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
#   count_lines                 the number of lines on standard input
#
# Shared assertions
#   assert_nothing_written <description>
#                               the last run pushed, posted and patched nothing,
#                               and the remote has no release/ branch
#   assert_no_remote_access [description]
#                               the last run reached neither origin nor the
#                               GitHub API
#   logged_with_scoped_key <command>
#                               succeeds when $TEST_DIR/git.log, the git shim's
#                               log, has a <command> call and each one carries
#                               http.$SERVER_URL/.extraheader as GIT_CONFIG_KEY_0
#   assert_token_hygiene <clone>
#                               after a run from <clone>, neither log has the
#                               token in an argument, its .git/config has no
#                               header or token, ls-remote, fetch and push each
#                               carried the scoped header, and run.log has the
#                               token and the header value only on their
#                               ::add-mask:: lines
#   cap_link <ref>              the last line of a text capped with a link to the
#                               changelog at <ref>
#   assert_sent_at_cap <METHOD> <url-path-and-query> <text>
#                               the .body sent with the one request to exactly
#                               that URL is 60000 bytes and equals <text>
#   assert_sent_capped <METHOD> <url-path-and-query> <text> <ref>
#                               that .body is at most 60000 bytes and more than
#                               59000, ends with a blank line and cap_link <ref>,
#                               and before them is the start of <text>, cut at
#                               the end of a line
#   assert_version_wiring <action.yml> <script> <expected>
#                               the action's EDGEZERO__VERSION__ variables and
#                               their values, one "NAME value" per line, equal
#                               <expected>, and <script> reads each variable
#   assert_github_wiring <action.yml>
#                               the action's EDGEZERO__GITHUB__ variables come
#                               from the run and the github-token input

FIXTURE_HELPERS_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ACTIONS_ROOT=$(cd -- "$FIXTURE_HELPERS_DIR/../.." && pwd)
REAL_GIT=$(command -v git)
readonly FIXTURE_HELPERS_DIR ACTIONS_ROOT REAL_GIT
readonly TOKEN='test-token-9f2c'
# base64 of x-access-token:test-token-9f2c
readonly ENCODED_TOKEN='eC1hY2Nlc3MtdG9rZW46dGVzdC10b2tlbi05ZjJj'
readonly REPOSITORY='example/application'
readonly SERVER_URL='https://github.example'
readonly API_URL='https://api.github.test'
readonly PULLS='repos/example/application/pulls'
# shellcheck disable=SC2034  # for the runners
readonly RELEASES='repos/example/application/releases'
readonly PR_URL='https://github.example/example/application/pull'
# shellcheck disable=SC2034  # for the runners
readonly FIRST_ENTRY='- Add the example entry.'
# Not readonly: a runner can override it for one call.
RELEASE_DATE='2030-02-03'
TEST_DIR=""
FIXTURE=""
WORK=""
RUN_STATUS=0
MERGED_FROM=""

# ---------------------------------------------------------------------------
# The runner
# ---------------------------------------------------------------------------

setup_runner() {
  WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/edgezero-$1-test.XXXXXX")
  BIN="$WORK_DIR/bin"
  LIB="$ACTIONS_ROOT/version-core/scripts/version-lib.sh"
  SET_VERSION="$ACTIONS_ROOT/set-workspace-version/scripts/set-workspace-version.sh"
  readonly WORK_DIR BIN LIB SET_VERSION
  trap 'rm -rf -- "$WORK_DIR"' EXIT
  export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
  unset GITHUB_ACTION_PATH GITHUB_ENV GITHUB_OUTPUT GITHUB_PATH GITHUB_STATE GITHUB_STEP_SUMMARY \
    GITHUB_EVENT_NAME GITHUB_EVENT_PATH GITHUB_REF GITHUB_SHA \
    EDGEZERO__GITHUB__API_URL EDGEZERO__GITHUB__REPOSITORY EDGEZERO__GITHUB__TOKEN \
    EDGEZERO__VERSION__BUMP EDGEZERO__VERSION__PRERELEASE EDGEZERO__VERSION__BASE_BRANCH \
    EDGEZERO__VERSION__CHANGELOG EDGEZERO__VERSION__CREATE_RELEASE EDGEZERO__VERSION__GIT_USER_NAME \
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
  if ! { commit_version "$work" 1.0.2-dev "Start 1.0.2 development" &&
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
}

commit_all() {
  git -C "$1" add -A
  GIT_AUTHOR_DATE=2000-01-01T00:00:01Z GIT_COMMITTER_DATE=2000-01-01T00:00:01Z \
    git -C "$1" -c core.hooksPath=/dev/null -c user.name=Test -c user.email=test@example.com \
    -c commit.gpgsign=false commit -q --allow-empty -m "$2"
}

merge_all() {
  GIT_AUTHOR_DATE=2000-01-01T00:00:02Z GIT_COMMITTER_DATE=2000-01-01T00:00:02Z \
    git -C "$1" -c core.hooksPath=/dev/null -c user.name=Test -c user.email=test@example.com \
    -c commit.gpgsign=false merge -q --no-ff --no-edit "$2" >/dev/null
}

squash_merge() {
  git -C "$WORK" fetch -q origin main
  git -C "$WORK" checkout -q main
  git -C "$WORK" reset -q --hard FETCH_HEAD
  # shellcheck disable=SC2034  # for the runners
  MERGED_FROM=$(git -C "$WORK" rev-parse HEAD)
  git -C "$WORK" fetch -q origin "refs/heads/$1"
  git -C "$WORK" merge -q --squash FETCH_HEAD >/dev/null
  commit_all "$WORK" "$2"
  git -C "$WORK" push -q origin main
}

commit_version() {
  (cd -- "$1" && "$SET_VERSION" "$2" &&
    bash -c 'source "$1"; ! vc_is_release_version "$2" || vc_cut_changelog CHANGELOG.md "$2" "$3"' \
      _ "$LIB" "$2" "$RELEASE_DATE") &&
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

# Each entry but the last is 99 bytes, and the last takes the rest, 3 to 102.
push_entries() {
  local changelog="$WORK/CHANGELOG.md"
  awk -v total="$1" -v entry="$FIRST_ENTRY" '
    !done && $0 == entry {
      pad = "x"
      while (length(pad) < 128) pad = pad pad
      lines = int((total - 3) / 100)
      for (i = 1; i <= lines; i++) print substr(sprintf("- Entry %06d %s", i, pad), 1, 99)
      print substr(sprintf("- Entry %06d %s", lines + 1, pad), 1, total - 100 * lines)
      done = 1
      next
    }
    { print }
    END { exit (done ? 0 : 1) }' "$changelog" >"$changelog.filled"
  mv -- "$changelog.filled" "$changelog"
  commit_all "$WORK" "Add many entries"
  git -C "$WORK" push -q origin main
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
  ln -s "$FIXTURE_HELPERS_DIR/git-shim.sh" "$1/git"
  if [[ ! -x "$1/git" ]]; then
    fail "the git shim is executable"
    return 1
  fi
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
  local dir="$1" before="$2"
  shift 2
  jq -n --arg before "$before" '{before: $before}' >"$TEST_DIR/event.json"
  run_script "$ACTIONS_ROOT/finish-release/scripts/finish-release.sh" "$dir" \
    GITHUB_EVENT_NAME="${EVENT_NAME-push}" \
    GITHUB_REF="${REF-refs/heads/main}" \
    GITHUB_SHA="${SHA-$(git -C "$dir" rev-parse HEAD)}" \
    GITHUB_EVENT_PATH="$TEST_DIR/event.json" \
    EDGEZERO__VERSION__CREATE_RELEASE="${CREATE_RELEASE-true}" \
    EDGEZERO__VERSION__BASE_BRANCH="${BASE_BRANCH-main}" \
    EDGEZERO__VERSION__CHANGELOG="${CHANGELOG-CHANGELOG.md}" \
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
  : >"$TEST_DIR/git.log"
  : >"$TEST_DIR/gh.log"
}

# ---------------------------------------------------------------------------
# The fake GitHub
# ---------------------------------------------------------------------------

serve() {
  fake_github_response "$TEST_DIR/canned" "$@"
}

serve_once() {
  fake_github_response "$TEST_DIR/canned/once" "$@"
}

serve_later() {
  fake_github_response "$TEST_DIR/later" "$@"
}

swap_answers() {
  printf "cp -R '%s/later/.' '%s/canned/'" "$TEST_DIR" "$TEST_DIR"
}

pr_lookup() {
  printf '%s?state=open&head=%s:%s' "$PULLS" "${REPOSITORY%%/*}" "$1"
}

serve_new_pr_from() {
  serve GET "$(pr_lookup "$1")" 200 '[]'
  serve POST "$PULLS" 201 "$(pull_json 9 "$1")"
}

serve_open_pr_from() {
  serve GET "$(pr_lookup "$1")" 200 "[$(pull_json "$2" "$1")]"
  serve PATCH "$PULLS/$2" 200 "$(pull_json "$2" "$1")"
}

serve_release() {
  serve GET "$RELEASES/tags/$1" 404 '{"message":"Not Found"}'
  serve POST "$RELEASES" 201 '{"id":1}'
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

request_json() {
  awk -v prefix="$1 $API_URL/$2 " 'index($0, prefix) == 1 { print substr($0, length(prefix) + 1) }' \
    "$TEST_DIR/gh.log"
}

request_bodies() {
  request_json "$@" | jq -r '.body'
}

request_body_bytes() {
  request_json "$@" | jq -j '.body' | LC_ALL=C wc -c | tr -d ' '
}

pull_json() {
  jq -nc --argjson number "$1" --arg ref "$2" --arg repository "${3:-$REPOSITORY}" --arg base "${4:-main}" \
    --arg url "$PR_URL/$1" \
    '{number: $number, html_url: $url, head: {ref: $ref, repo: {full_name: $repository}}, base: {ref: $base}}'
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

count_lines() {
  wc -l | tr -d ' '
}

# ---------------------------------------------------------------------------
# Shared assertions
# ---------------------------------------------------------------------------

assert_nothing_written() {
  assert_equals "$1: nothing is pushed" "" "$(pushes)"
  assert_equals "$1: nothing is posted or patched" "" "$(requests POST)$(requests PATCH)"
  assert_equals "$1: no release branch exists" "" "$(remote for-each-ref refs/heads/release)"
}

assert_no_remote_access() {
  local prefix="${1:+$1: }"
  assert_equals "${prefix}no remote command runs" "" "$(grep -E '^(ls-remote|fetch|push) ' "$TEST_DIR/git.log" || true)"
  assert_equals "${prefix}no GitHub request is made" "" "$(cat "$TEST_DIR/gh.log")"
}

logged_with_scoped_key() {
  local lines
  lines=$(grep "^$1 " "$TEST_DIR/git.log") || return 1
  ! grep -qvF -- " GIT_CONFIG_KEY_0=http.$SERVER_URL/.extraheader" <<<"$lines"
}

assert_token_hygiene() {
  local clone="$1" command
  assert_equals "the token stays out of arguments and .git/config: no ARGV-LEAK in the git log" "" \
    "$(grep -x ARGV-LEAK "$TEST_DIR/git.log" || true)"
  assert_equals "the fake curl log has no ARGV-LEAK or NO-AUTH" "" \
    "$(grep -xE 'ARGV-LEAK|NO-AUTH' "$TEST_DIR/gh.log" || true)"
  assert_equals "git config --get-regexp extraheader prints nothing" "" \
    "$(git -C "$clone" config --get-regexp extraheader || true)"
  assert_fails "the token is not in .git/config" \
    grep -qF -e "$TOKEN" -e "$ENCODED_TOKEN" "$clone/.git/config"
  for command in ls-remote fetch push; do
    assert_succeeds "$command carries http.$SERVER_URL/.extraheader as GIT_CONFIG_KEY_0" \
      logged_with_scoped_key "$command"
  done
  assert_equals "run.log has the token and its header value only on their ::add-mask:: lines" \
    "::add-mask::$TOKEN"$'\n'"::add-mask::$ENCODED_TOKEN" \
    "$(grep -F -e "$TOKEN" -e "$ENCODED_TOKEN" "$TEST_DIR/run.log" || true)"
}

cap_link() {
  printf 'The section continues in the changelog: %s/%s/blob/%s/CHANGELOG.md\n' "$SERVER_URL" "$REPOSITORY" "$1"
}

assert_sent_at_cap() {
  assert_equals "the text sent is 60000 bytes" 60000 "$(request_body_bytes "$1" "$2")"
  assert_equals "the text sent is the whole text" "$3" "$(request_bodies "$1" "$2")"
}

assert_sent_capped() {
  local size sent kept link
  link=$(cap_link "$4")
  size=$(request_body_bytes "$1" "$2")
  assert_succeeds "the text sent is at most 60000 bytes ($size)" test "$size" -le 60000
  assert_succeeds "the text sent is more than 59000 bytes ($size)" test "$size" -gt 59000
  sent=$(request_bodies "$1" "$2")
  kept=${sent%$'\n\n'"$link"}
  assert_equals "it ends with a blank line and the link" "$sent" "$kept"$'\n\n'"$link"
  assert_succeeds "before them is the start of the full text, cut at the end of a line" \
    test "${3:0:$((${#kept} + 1))}" == "$kept"$'\n'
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
  assert_equals "the GitHub settings come from the run and the token input" \
    'EDGEZERO__GITHUB__API_URL ${{ github.api_url }}
EDGEZERO__GITHUB__REPOSITORY ${{ github.repository }}
EDGEZERO__GITHUB__TOKEN ${{ inputs.github-token }}' \
    "$(sed -n 's/^ *\(EDGEZERO__GITHUB__[A-Z_]*\): *\(.*\)$/\1 \2/p' "$1")"
}
