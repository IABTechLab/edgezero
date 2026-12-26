#!/usr/bin/env bash
set -euo pipefail

# Tests for the finish-release action. They need git, cargo and jq, and use no
# network or credentials: each test copies the version-core fixture, whose
# remote is a local bare repository with main at 1.0.2-dev and the tag v1.0.1,
# and runs the action in a shallow clone of it without tags, with the fake
# GitHub curl, a logging git and a logging ssh first on PATH. The ssh shim
# takes the push to the fixture's remote.

TESTS_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ACTION_DIR=$(cd -- "$TESTS_DIR/.." && pwd)
CORE_DIR=$(cd -- "$ACTION_DIR/../version-core" && pwd)
readonly TESTS_DIR ACTION_DIR CORE_DIR
readonly SCRIPT="$ACTION_DIR/scripts/finish-release.sh"
readonly RELEASE_WORKFLOW="$ACTION_DIR/../../workflows/release.yml"
readonly GUIDE="$ACTION_DIR/../../../docs/guide/release-actions.md"

# shellcheck source=../../deploy-core/tests/harness.sh
source "$ACTION_DIR/../deploy-core/tests/harness.sh"
# shellcheck source=../../version-core/tests/fixture-helpers.sh
source "$CORE_DIR/tests/fixture-helpers.sh"

readonly LATER_ENTRY='- Add an entry after the tag.'
readonly BOT='github-actions[bot] <41898282+github-actions[bot]@users.noreply.github.com>'

setup_runner finish-release
link_git_shim "$BIN"
build_dev_template
# Every push of every run, for test_no_force.
# shellcheck disable=SC2153  # setup_runner sets WORK_DIR
readonly ALL_PUSHES="$WORK_DIR/all-pushes.log"
: >"$ALL_PUSHES"

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

# finish <clone> <tag> [NAME=value...]: makes $FIXTURE/<clone> a shallow clone
# of the fixture's remote, empties the logs and runs the action there for
# <tag>, then asserts that the run, whether it succeeded or failed, left nothing
# in RUNNER_TEMP. Its pushes are kept for test_no_force.
finish() {
  local clone="$1" before
  shift
  new_clone "$clone"
  reset_logs
  before=$(runner_temp)
  run_finish_release "$FIXTURE/$clone" "$@"
  assert_equals "the run for $clone leaves nothing in RUNNER_TEMP" "$before" "$(runner_temp)"
  pushes >>"$ALL_PUSHES"
}

# runner_temp: the names in RUNNER_TEMP, which is TEST_DIR.
runner_temp() {
  # shellcheck disable=SC2153  # copy_fixture sets TEST_DIR
  LC_ALL=C ls -A "$TEST_DIR"
}

# ssh_option <name>: the value of -o <name>=<value> in the ssh shim's log.
ssh_option() {
  sed -n "s/^ssh .* -o $1=\([^ ]*\) .*/\1/p" "$TEST_DIR/ssh.log"
}

# key_file_used: the deploy key file the ssh shim was given.
key_file_used() {
  sed -n 's/^KEY-FILE //p' "$TEST_DIR/ssh.log"
}

# known_hosts_lines <host>: the ssh shim's KNOWN-HOSTS lines for HOST_KEYS at
# <host>.
known_hosts_lines() {
  local key
  while IFS= read -r key; do
    printf 'KNOWN-HOSTS %s %s\n' "$1" "$key"
  done <<<"$HOST_KEYS"
}

# sync_work: WORK's main moves to the remote's main.
sync_work() {
  git -C "$WORK" fetch -q origin main
  git -C "$WORK" checkout -q main
  git -C "$WORK" reset -q --hard FETCH_HEAD
}

# add_entry: pushes a commit to main that adds LATER_ENTRY to [Unreleased].
add_entry() {
  sync_work
  replace_line "$WORK/CHANGELOG.md" "$FIRST_ENTRY" "$LATER_ENTRY\n$FIRST_ENTRY"
  commit_all "$WORK" "Add a later entry"
  git -C "$WORK" push -q origin main
}

# finish_candidate: the run for v1.1.0-rc.1, tagged on main's tip, succeeds.
finish_candidate() {
  publish v1.1.0-rc.1
  finish candidate v1.1.0-rc.1
  assert_run_succeeds "the run for v1.1.0-rc.1 succeeds"
}

# outputs <version> <tag> <next version> <commit>: the step outputs, in order.
outputs() {
  printf 'version=%s\ntag=%s\nnext-version=%s\ncommit=%s' "$@"
}

# changelog_at <ref>: the changelog at <ref> on the remote.
changelog_at() {
  remote show "$1:CHANGELOG.md"
}

# ---------------------------------------------------------------------------
# Finishing a tag
# ---------------------------------------------------------------------------

test_release() {
  section "a release moves main to the next development version and cuts the changelog"
  copy_fixture
  local tip
  tip=$(remote_sha refs/heads/main)
  publish v1.1.0
  finish clone v1.1.0
  assert_run_succeeds "the run for v1.1.0 succeeds"
  assert_equals "it pushes once" 1 "$(pushes | count_lines)"
  assert_equals "main's tip is Finish v1.1.0" "Finish v1.1.0" "$(remote log -1 --format=%s main)"
  assert_equals "its only parent is the old tip" "$tip" "$(parents main)"
  assert_equals "its author and committer are github-actions[bot]" "$BOT|$BOT" \
    "$(remote log -1 --format='%an <%ae>|%cn <%ce>' main)"
  assert_equals "main says 1.1.1-dev" 1.1.1-dev "$(remote_version main)"
  assert_equals "it changes the manifest, both workspace lockfiles and the changelog" \
    $'CHANGELOG.md\nCargo.lock\nCargo.toml\nexamples/nested/Cargo.lock' "$(remote diff --name-only main~1 main)"
  assert_equals "the root lockfile says 1.1.1-dev for both members" 2 \
    "$(remote show main:Cargo.lock | grep -cxF 'version = "1.1.1-dev"')"
  assert_equals "the changelog has ## [1.1.0] - $RELEASE_DATE" 1 \
    "$(changelog_at main | grep -cxF "## [1.1.0] - $RELEASE_DATE")"
  assert_equals "[1.1.0] holds the entry" "$FIRST_ENTRY" "$(remote_section main 1.1.0)"
  assert_equals "[Unreleased] is empty" "" "$(remote_section main Unreleased)"
  # shellcheck disable=SC2153  # copy_fixture sets TEST_DIR
  assert_equals "the outputs name the tag, the next version and the pushed commit" \
    "$(outputs 1.1.0 v1.1.0 1.1.1-dev "$(remote_sha refs/heads/main)")" "$(cat "$TEST_DIR/output")"
}

test_patch_release() {
  section "a patch release moves main to the next patch's development version"
  copy_fixture
  publish v1.0.2
  finish clone v1.0.2
  assert_run_succeeds "the run for v1.0.2 succeeds"
  assert_equals "main says 1.0.3-dev" 1.0.3-dev "$(remote_version main)"
  assert_equals "[1.0.2] holds the entry" "$FIRST_ENTRY" "$(remote_section main 1.0.2)"
  assert_equals "the next-version output is 1.0.3-dev" 1.0.3-dev "$(output_value next-version)"
}

test_candidate() {
  section "a candidate moves main to the next development version and leaves the changelog"
  copy_fixture
  local tip
  tip=$(remote_sha refs/heads/main)
  finish_candidate
  assert_equals "it pushes once" 1 "$(pushes | count_lines)"
  assert_equals "main's tip is Finish v1.1.0-rc.1 on the old tip" "Finish v1.1.0-rc.1 $tip" \
    "$(remote log -1 --format=%s main) $(parents main)"
  assert_equals "main says 1.1.1-dev" 1.1.1-dev "$(remote_version main)"
  assert_equals "the changelog is unchanged" "$(changelog_at "$tip")" "$(changelog_at main)"
  assert_equals "the outputs name the candidate" \
    "$(outputs 1.1.0-rc.1 v1.1.0-rc.1 1.1.1-dev "$(remote_sha refs/heads/main)")" "$(cat "$TEST_DIR/output")"
}

test_release_after_candidate() {
  section "the release after its candidate only cuts the changelog"
  copy_fixture
  finish_candidate
  publish v1.1.0
  finish release v1.1.0
  assert_run_succeeds "the run for v1.1.0 succeeds"
  assert_equals "it pushes once" 1 "$(pushes | count_lines)"
  assert_equals "Finish v1.1.0 changes only the changelog" "Finish v1.1.0 CHANGELOG.md" \
    "$(remote log -1 --format=%s main) $(remote diff --name-only main~1 main)"
  assert_equals "main still says 1.1.1-dev" 1.1.1-dev "$(remote_version main)"
  assert_equals "[1.1.0] holds the entry" "$FIRST_ENTRY" "$(remote_section main 1.1.0)"
  assert_equals "the next-version output is 1.1.1-dev" 1.1.1-dev "$(output_value next-version)"
}

test_rerun() {
  section "a second run of the same tag pushes nothing"
  copy_fixture
  publish v1.1.0
  finish first v1.1.0
  assert_run_succeeds "the first run succeeds"
  local finished
  finished=$(remote_sha refs/heads/main)
  serve_compare v1.1.0 ahead
  finish second v1.1.0
  assert_run_succeeds "a second run of the same tag succeeds"
  assert_equals "it pushes nothing" "" "$(pushes)"
  assert_equals "main is unchanged" "$finished" "$(remote_sha refs/heads/main)"
  assert_equals "the commit output is empty" "$(outputs 1.1.0 v1.1.0 1.1.1-dev "")" "$(cat "$TEST_DIR/output")"
}

test_base_moved_once() {
  section "main moving before the push builds the commit again on the new tip"
  copy_fixture
  publish v1.1.0
  local other="$FIXTURE/other" moved
  git clone -q "file://$FIXTURE/remote.git" "$other"
  printf '%s\n' 'A change merged while the run read main.' >"$other/notes.txt"
  commit_all "$other" "Add notes"
  moved=$(git -C "$other" rev-parse HEAD)
  # The second push of the same commit changes nothing, so main moves once.
  BEFORE_PUSH="git -C '$other' push -q origin HEAD:refs/heads/main" finish clone v1.1.0
  assert_run_succeeds "the run succeeds after main moved once"
  assert_equals "it pushes twice" 2 "$(pushes | count_lines)"
  assert_equals "Finish v1.1.0's only parent is the moved tip" "$moved" "$(parents main)"
  assert_equals "the moved commit's change is kept" 'A change merged while the run read main.' \
    "$(remote show main:notes.txt)"
  assert_equals "main says 1.1.1-dev" 1.1.1-dev "$(remote_version main)"
  assert_equals "[1.1.0] holds the entry" "$FIRST_ENTRY" "$(remote_section main 1.1.0)"
  assert_equals "the commit output is main's tip" "$(remote_sha refs/heads/main)" "$(output_value commit)"
}

test_base_moved_unreleased_changed() {
  section "main moving with a changed [Unreleased] before the push reads the changelog again"
  copy_fixture
  publish v1.1.0
  local other="$FIXTURE/other" moved
  git clone -q "file://$FIXTURE/remote.git" "$other"
  replace_line "$other/CHANGELOG.md" "$FIRST_ENTRY" "$LATER_ENTRY\n$FIRST_ENTRY"
  commit_all "$other" "Add a later entry"
  moved=$(git -C "$other" rev-parse HEAD)
  # The first attempt cuts the section it read; the second must see the new
  # entry. The second push of the same commit changes nothing.
  BEFORE_PUSH="git -C '$other' push -q origin HEAD:refs/heads/main" finish clone v1.1.0
  assert_run_fails "the run fails when [Unreleased] changed before its first push" \
    "[Unreleased] at v1.1.0 differs from main, so the run cut no changelog section."
  assert_equals "it pushes twice" 2 "$(pushes | count_lines)"
  assert_equals "Finish v1.1.0's only parent is the moved tip" "Finish v1.1.0 $moved" \
    "$(remote log -1 --format=%s main) $(parents main)"
  assert_equals "main says 1.1.1-dev" 1.1.1-dev "$(remote_version main)"
  assert_equals "the changelog is the moved tip's, with no ## [1.1.0]" "$(changelog_at "$moved")" "$(changelog_at main)"
  assert_equals "the commit output is main's tip" "$(remote_sha refs/heads/main)" "$(output_value commit)"
}

test_base_keeps_moving() {
  section "main moving before every push fails after three attempts"
  copy_fixture
  publish v1.1.0
  local other="$FIXTURE/other"
  git clone -q "file://$FIXTURE/remote.git" "$other"
  BEFORE_PUSH="git -C '$other' -c user.name=Test -c user.email=test@example.com commit -q --allow-empty -m 'Move main' &&
    git -C '$other' push -q origin HEAD:refs/heads/main" finish clone v1.1.0
  assert_run_fails "the run fails when main keeps moving" "main moved during three attempts; re-run this run"
  assert_equals "it pushes exactly three times" 3 "$(pushes | count_lines)"
  assert_equals "main's tip is the last move" "$(git -C "$other" rev-parse HEAD)" "$(remote_sha refs/heads/main)"
  assert_equals "no output is written" "" "$(cat "$TEST_DIR/output")"
}

test_push_declined() {
  section "a push the remote declines fails without another attempt"
  copy_fixture
  publish v1.1.0
  local tip hook="$FIXTURE/remote.git/hooks/pre-receive"
  tip=$(remote_sha refs/heads/main)
  mkdir -p "$(dirname -- "$hook")"
  printf '#!/bin/sh\necho "the ruleset declines this push" >&2\nexit 1\n' >"$hook"
  chmod +x "$hook"
  finish clone v1.1.0
  assert_run_fails "a declined push fails with the hook's message" "the ruleset declines this push"
  assert_equals "it pushes once" 1 "$(pushes | count_lines)"
  assert_equals "main is unchanged" "$tip" "$(remote_sha refs/heads/main)"
  local used
  used=$(key_file_used)
  assert_succeeds "the push had the deploy key file" test -n "$used"
  assert_fails "the deploy key file is gone after the failed run" test -e "$used"
  assert_fails "the known_hosts file is gone after the failed run" test -e "$(ssh_option UserKnownHostsFile)"
}

test_unreleased_changed() {
  section "a changed [Unreleased] moves the version, cuts nothing and fails"
  copy_fixture
  publish v1.1.0
  add_entry
  serve_compare v1.1.0 ahead
  local edited
  edited=$(remote_sha refs/heads/main)
  finish clone v1.1.0
  assert_run_fails "the run fails when [Unreleased] changed after the tag" \
    "[Unreleased] at v1.1.0 differs from main, so the run cut no changelog section." \
    "Move the entries v1.1.0 shipped under ## [1.1.0] - $RELEASE_DATE in a pull request, then re-run this run."
  assert_equals "it pushes once" 1 "$(pushes | count_lines)"
  assert_equals "Finish v1.1.0's only parent is the edited tip" "$edited" "$(parents main)"
  assert_equals "main says 1.1.1-dev" 1.1.1-dev "$(remote_version main)"
  assert_equals "the changelog is unchanged, with no ## [1.1.0]" "$(changelog_at "$edited")" "$(changelog_at main)"
  assert_equals "the outputs are written" \
    "$(outputs 1.1.0 v1.1.0 1.1.1-dev "$(remote_sha refs/heads/main)")" "$(cat "$TEST_DIR/output")"
}

test_unreleased_changed_after_candidate() {
  section "a changed [Unreleased] after the candidate pushes nothing and fails"
  copy_fixture
  finish_candidate
  publish v1.1.0
  add_entry
  serve_compare v1.1.0 ahead
  local edited
  edited=$(remote_sha refs/heads/main)
  finish release v1.1.0
  assert_run_fails "the run fails when [Unreleased] changed after the tag" \
    "[Unreleased] at v1.1.0 differs from main"
  assert_nothing_written "a changed [Unreleased] after the candidate"
  assert_equals "main is unchanged" "$edited" "$(remote_sha refs/heads/main)"
  assert_equals "the outputs are written, with an empty commit" \
    "$(outputs 1.1.0 v1.1.0 1.1.1-dev "")" "$(cat "$TEST_DIR/output")"
}

test_heading_present() {
  section "a release heading already on main is not cut again"
  copy_fixture
  publish v1.1.0
  sync_work
  replace_line "$WORK/CHANGELOG.md" '## [Unreleased]' '## [Unreleased]\n\n## [1.1.0] - 2030-01-01'
  commit_all "$WORK" "Move the entries under 1.1.0"
  git -C "$WORK" push -q origin main
  serve_compare v1.1.0 ahead
  local edited
  edited=$(remote_sha refs/heads/main)
  finish clone v1.1.0
  assert_run_succeeds "the run succeeds when ## [1.1.0] is on main"
  assert_equals "it pushes once" 1 "$(pushes | count_lines)"
  assert_equals "main says 1.1.1-dev" 1.1.1-dev "$(remote_version main)"
  assert_equals "the changelog is unchanged" "$(changelog_at "$edited")" "$(changelog_at main)"
}

test_no_changelog() {
  section "an empty changelog input moves the version and touches no changelog"
  copy_fixture
  publish v1.1.0
  CHANGELOG="" finish clone v1.1.0
  assert_run_succeeds "the run without a changelog succeeds"
  assert_equals "main says 1.1.1-dev" 1.1.1-dev "$(remote_version main)"
  assert_equals "it changes the manifest and the lockfiles only" \
    $'Cargo.lock\nCargo.toml\nexamples/nested/Cargo.lock' "$(remote diff --name-only main~1 main)"
  assert_equals "it fetches nothing at the tag" "" "$(grep '^fetch .*refs/tags/v1.1.0 ' "$TEST_DIR/git.log" || true)"
}

test_default_release_date() {
  section "an empty release-date dates the heading today in UTC"
  copy_fixture
  publish v1.1.0
  local before after heading
  before=$(date -u +%Y-%m-%d)
  RELEASE_DATE="" finish clone v1.1.0
  after=$(date -u +%Y-%m-%d)
  assert_run_succeeds "the run without a release date succeeds"
  heading=$(changelog_at main | grep -F '## [1.1.0]' || true)
  if [[ "$heading" == "## [1.1.0] - $before" || "$heading" == "## [1.1.0] - $after" ]]; then
    pass "the heading is dated today in UTC"
  else
    fail "the heading is dated today in UTC ($heading)"
  fi
}

# ---------------------------------------------------------------------------
# Refusals
# ---------------------------------------------------------------------------

test_other_ref() {
  section "a run for another ref or commit fails before any remote access"
  copy_fixture
  publish v1.1.0
  REF=refs/heads/other finish clone v1.1.0
  assert_run_fails "a run on another branch fails" "GITHUB_REF is refs/heads/other, not refs/heads/main"
  assert_no_remote_access "a run on another branch"
  local seed
  seed=$(remote_sha refs/tags/v1.0.1)
  SHA="$seed" finish other v1.1.0
  assert_run_fails "a run for another commit fails" "is not GITHUB_SHA $seed"
  assert_no_remote_access "a run for another commit"
}

test_bad_inputs() {
  section "a missing tag or a bad base-branch fails before any remote access"
  copy_fixture
  publish v1.1.0
  finish clone ""
  assert_run_fails "a missing tag fails" "missing required input 'tag'"
  assert_no_remote_access "a missing tag"
  BASE_BRANCH='main&per_page=1' finish other v1.1.0
  assert_run_fails "a base-branch outside the branch-name pattern fails" "input 'base-branch' must match"
  assert_no_remote_access "a base-branch of main&per_page=1"
  finish malformed 'v1.1.0 '
  assert_run_fails "a malformed tag fails the tag's form check" "'v1.1.0 ' is not a release or candidate tag"
  assert_no_remote_access "a tag of 'v1.1.0 '"
}

test_temp_dir() {
  section "a temporary directory that ssh would misread, or inside the checkout, fails before any remote access"
  copy_fixture
  publish v1.1.0
  local dir clone=0
  for dir in "$TEST_DIR/with space" "$TEST_DIR/percent%h" "$TEST_DIR/tilde~" relative/tmp; do
    clone=$((clone + 1))
    finish "clone$clone" v1.1.0 RUNNER_TEMP="$dir"
    assert_run_fails "a RUNNER_TEMP of $dir fails" \
      "must be an absolute path of letters, digits, '.', '_', '-' and '/', because ssh expands other characters"
    assert_no_remote_access "a RUNNER_TEMP of $dir"
  done
  finish inside v1.1.0 RUNNER_TEMP= TMPDIR="$FIXTURE/inside"
  assert_run_fails "a TMPDIR inside the checkout, without RUNNER_TEMP, fails" \
    "is inside the checkout" "set RUNNER_TEMP to a directory outside it"
  assert_no_remote_access "a TMPDIR inside the checkout"
  assert_equals "nothing is left in the checkout" "" "$(tree_status "$FIXTURE/inside")"
  new_clone sub
  mkdir "$FIXTURE/sub/nested"
  reset_logs
  run_finish_release "$FIXTURE/sub/nested" v1.1.0 RUNNER_TEMP= TMPDIR="$FIXTURE/sub" GITHUB_WORKSPACE="$FIXTURE/sub"
  assert_run_fails "a TMPDIR in GITHUB_WORKSPACE, from a subdirectory of it, fails" \
    "is inside the workspace" "set RUNNER_TEMP to a directory outside it"
  assert_no_remote_access "a TMPDIR in GITHUB_WORKSPACE, from a subdirectory of it"
  assert_equals "no file is left in the workspace" "" \
    "$(find "$FIXTURE/sub" -name 'edgezero-*' -print)"
}

test_bad_tag() {
  section "a tag that fails the tag check writes nothing"
  copy_fixture
  publish v1.2.0
  finish clone v1.2.0
  assert_run_fails "a tag that skips a version fails the tag check" "v1.2.0 does not follow v1.0.1"
  assert_nothing_written "a tag that skips a version"
}

test_base_not_dev() {
  section "a base branch that says no development version fails and writes nothing"
  copy_fixture
  set_main_version 1.1.0
  publish v1.1.0
  finish clone v1.1.0
  assert_run_fails "a base branch that says 1.1.0 fails, naming it" "main says 1.1.0"
  assert_nothing_written "a base branch that says 1.1.0"
}

test_bad_release_date() {
  section "a malformed release-date fails before any remote access"
  copy_fixture
  publish v1.1.0
  RELEASE_DATE=2026-1-2 finish clone v1.1.0
  assert_run_fails "a release-date of 2026-1-2 fails" "input 'release-date' must match"
  assert_no_remote_access "a release-date of 2026-1-2"
}

# ---------------------------------------------------------------------------
# Credentials and outputs
# ---------------------------------------------------------------------------

test_token() {
  section "the token stays out of arguments and .git/config"
  copy_fixture
  publish v1.1.0
  finish clone v1.1.0
  assert_run_succeeds "the run succeeds"
  assert_token_hygiene "$FIXTURE/clone"
}

test_deploy_key() {
  section "the deploy key leaves the environment and reaches only the push's ssh, through a private file in RUNNER_TEMP"
  copy_fixture
  publish v1.1.0
  # Logging wrappers for the commands the script starts before it reads the key.
  local probe="$TEST_DIR/probe" tool real
  mkdir -p "$probe"
  : >"$TEST_DIR/probe.log"
  for tool in date dirname mktemp realpath; do
    real=$(command -v "$tool")
    # shellcheck disable=SC2016 # the wrapper expands these when it runs
    printf '#!/usr/bin/env bash\nprintf "%%s\\n" %q >>%q\nif [[ -n "${EDGEZERO__GITHUB__DEPLOY_KEY+set}" ]]; then printf "%%s DEPLOY-KEY-ENV\\n" %q >>%q; fi\nexec %q "$@"\n' \
      "$tool" "$TEST_DIR/probe.log" "$tool" "$TEST_DIR/probe.log" "$real" >"$probe/$tool"
    chmod +x "$probe/$tool"
  done
  finish clone v1.1.0 PATH="$probe:$BIN:$PATH"
  assert_run_succeeds "the run succeeds"
  for tool in dirname mktemp realpath; do
    assert_succeeds "$tool ran" grep -qx -e "$tool" "$TEST_DIR/probe.log"
  done
  assert_equals "no command the run started before reading the key has it in its environment" "" \
    "$(grep 'DEPLOY-KEY-ENV' "$TEST_DIR/probe.log" || true)"
  local key_path known_path masks="" line
  key_path=$(key_file_used)
  known_path=$(ssh_option UserKnownHostsFile)
  assert_equals "ssh runs once, with the options, the host and git-receive-pack for the repository" \
    "ssh -F /dev/null -i $key_path -o IdentitiesOnly=yes -o IdentityAgent=none -o BatchMode=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile=$known_path -o GlobalKnownHostsFile=/dev/null -o ConnectTimeout=30 git@$SSH_HOST git-receive-pack '$REPOSITORY.git'" \
    "$(grep '^ssh ' "$TEST_DIR/ssh.log")"
  assert_equals "the key file was made in RUNNER_TEMP" "$TEST_DIR/edgezero-deploy-key." "${key_path%.*}."
  assert_equals "the known_hosts file was made in RUNNER_TEMP" "$TEST_DIR/edgezero-known-hosts." "${known_path%.*}."
  assert_equals "the key file had mode 600 and held the key with one final newline" \
    $'KEY-MODE -rw-------\nKEY-CONTENT same' "$(grep -E '^KEY-(MODE|CONTENT) ' "$TEST_DIR/ssh.log")"
  assert_equals "known_hosts held GET /meta's host keys for the push's host" \
    "$(known_hosts_lines "$SSH_HOST")" "$(grep '^KNOWN-HOSTS ' "$TEST_DIR/ssh.log")"
  assert_fails "the key file is gone" test -e "$key_path"
  assert_fails "the known_hosts file is gone" test -e "$known_path"
  assert_equals "the push goes to git@<host>:<owner>/<repo>.git with the ssh command and no header" \
    "push --porcelain git@$SSH_HOST:$REPOSITORY.git HEAD:refs/heads/main GIT_CONFIG_KEY_0= GIT_SSH_COMMAND=ssh -F /dev/null -i $key_path -o IdentitiesOnly=yes -o IdentityAgent=none -o BatchMode=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile=$known_path -o GlobalKnownHostsFile=/dev/null -o ConnectTimeout=30 GIT_SSH_VARIANT=ssh" \
    "$(pushes)"
  assert_equals "no other git command has GIT_SSH_COMMAND or GIT_SSH_VARIANT" "" \
    "$(grep -v '^push ' "$TEST_DIR/git.log" | grep -v ' GIT_SSH_COMMAND= GIT_SSH_VARIANT=$' || true)"
  assert_equals "no argument of git, ssh or curl holds the key or the token" "" \
    "$(grep -hx ARGV-LEAK "$TEST_DIR/git.log" "$TEST_DIR/ssh.log" "$TEST_DIR/gh.log" || true)"
  assert_succeeds "git, ssh and curl ran" test -s "$TEST_DIR/git.log" -a -s "$TEST_DIR/ssh.log" -a -s "$TEST_DIR/gh.log"
  assert_equals "no git, ssh or curl the run started has EDGEZERO__GITHUB__DEPLOY_KEY in its environment" "" \
    "$(grep -hx DEPLOY-KEY-ENV "$TEST_DIR/git.log" "$TEST_DIR/ssh.log" "$TEST_DIR/gh.log" || true)"
  while IFS= read -r line; do masks+="::add-mask::$line"$'\n'; done <<<"$DEPLOY_KEY"
  masks=${masks%$'\n'}
  assert_equals "run.log starts with a mask for each line of the key" "$masks" "$(head -n 4 "$TEST_DIR/run.log")"
  assert_equals "run.log has the key's lines only on their ::add-mask:: lines" "$masks" \
    "$(grep -F -f "$EXPECTED_KEY" "$TEST_DIR/run.log" || true)"
  assert_equals "the step outputs, the summary and the logs never hold a line of the key" "" \
    "$(grep -lF -f "$EXPECTED_KEY" "$TEST_DIR/output" "$TEST_DIR/summary" "$TEST_DIR/git.log" \
      "$TEST_DIR/gh.log" "$TEST_DIR/ssh.log" || true)"
  assert_equals "no file in the clone holds a line of the key" "" \
    "$(grep -rlF -f "$EXPECTED_KEY" "$FIXTURE/clone" || true)"
  assert_equals "the clone's .git/config has no ssh setting" "" \
    "$(git -C "$FIXTURE/clone" config --get-regexp 'ssh' || true)"
}

test_key_without_newline() {
  section "a deploy key without a final newline is written with one"
  copy_fixture
  publish v1.1.0
  finish clone v1.1.0 EDGEZERO__GITHUB__DEPLOY_KEY="$DEPLOY_KEY"
  assert_run_succeeds "the run succeeds"
  assert_equals "the key file had mode 600 and held the key with one final newline" \
    $'KEY-MODE -rw-------\nKEY-CONTENT same' "$(grep -E '^KEY-(MODE|CONTENT) ' "$TEST_DIR/ssh.log")"
}

test_default_server() {
  section "without GITHUB_SERVER_URL the push goes to github.com"
  copy_fixture
  publish v1.1.0
  finish clone v1.1.0 GITHUB_SERVER_URL=
  assert_run_succeeds "the run succeeds"
  assert_equals "the push URL is git@github.com:<owner>/<repo>.git" \
    "push --porcelain git@github.com:$REPOSITORY.git HEAD:refs/heads/main" \
    "$(pushes | sed 's/ GIT_CONFIG_KEY_0=.*//')"
  assert_equals "known_hosts names github.com" "$(known_hosts_lines github.com)" \
    "$(grep '^KNOWN-HOSTS ' "$TEST_DIR/ssh.log")"
}

test_bad_deploy_key() {
  section "a deploy-key that is empty or not a private key fails before any remote access"
  copy_fixture
  publish v1.1.0
  finish clone v1.1.0 EDGEZERO__GITHUB__DEPLOY_KEY=
  assert_run_fails "an empty deploy-key fails" "deploy-key must be a private key"
  assert_no_remote_access "an empty deploy-key"
  local value=$'not-a-private-key-3c8f\nc2VjcmV0LWxpbmUtNmE0ZA=='
  finish other v1.1.0 EDGEZERO__GITHUB__DEPLOY_KEY="$value"
  assert_run_fails "a deploy-key that is not a private key fails" "deploy-key must be a private key"
  assert_no_remote_access "a deploy-key that is not a private key"
  assert_equals "its lines are printed nowhere, not even to mask them" "" \
    "$(grep -lF -e not-a-private-key-3c8f -e c2VjcmV0LWxpbmUtNmE0ZA== "$TEST_DIR/run.log" "$TEST_DIR/output" \
      "$TEST_DIR/summary" || true)"
}

test_meta_without_keys() {
  section "a GET /meta that lists no SSH host keys fails before any push"
  copy_fixture
  publish v1.1.0
  local tip response clone=0
  tip=$(remote_sha refs/heads/main)
  for response in '{"ssh_key_fingerprints":{"SHA256_ED25519":"test"}}' '{"ssh_keys":[]}'; do
    clone=$((clone + 1))
    serve GET meta 200 "$response"
    finish "clone$clone" v1.1.0
    assert_run_fails "a /meta of $response fails" "GitHub API GET /meta lists no usable SSH host keys in ssh_keys"
    assert_nothing_written "a /meta of $response"
    assert_equals "ssh never runs" "" "$(ssh_log)"
    assert_equals "main is unchanged" "$tip" "$(remote_sha refs/heads/main)"
  done
}

test_meta_request_fails() {
  section "a GET /meta request that fails fails before any push"
  copy_fixture
  publish v1.1.0
  local tip
  tip=$(remote_sha refs/heads/main)
  serve GET meta 503 '{"message":"Service Unavailable"}'
  finish clone v1.1.0
  assert_run_fails "a /meta answering 503 fails" "GitHub API GET /meta failed with HTTP 503: Service Unavailable"
  assert_nothing_written "a /meta answering 503"
  printf '7' >"$TEST_DIR/canned/$(fake_github_key GET meta).exit"
  finish other v1.1.0
  assert_run_fails "a /meta request curl cannot make fails" "GitHub API GET /meta failed: curl exited 7"
  assert_nothing_written "a /meta request curl cannot make"
  assert_equals "ssh never runs" "" "$(ssh_log)"
  assert_equals "main is unchanged" "$tip" "$(remote_sha refs/heads/main)"
}

test_git_user() {
  section "git-user-name and git-user-email set the Finish commit's author"
  copy_fixture
  publish v1.1.0
  finish clone v1.1.0 EDGEZERO__VERSION__GIT_USER_NAME='Release Bot' \
    EDGEZERO__VERSION__GIT_USER_EMAIL='release-bot@example.com'
  assert_run_succeeds "the run succeeds"
  assert_equals "git-user-name and git-user-email set the Finish commit's author and committer" \
    'Release Bot <release-bot@example.com>|Release Bot <release-bot@example.com>' \
    "$(remote log -1 --format='%an <%ae>|%cn <%ce>' main)"
}

test_nested_outputs() {
  section "the nested version change leaves the step outputs alone"
  copy_fixture
  publish v1.1.0
  finish clone v1.1.0
  assert_run_succeeds "the run moves main to 1.1.1-dev"
  assert_equals "the version output is the tag's version, not the one set-workspace-version wrote" \
    "$(outputs 1.1.0 v1.1.0 1.1.1-dev "$(remote_sha refs/heads/main)")" "$(cat "$TEST_DIR/output")"
}

# start_job <workflow file>: the start job of a Release workflow, as JSON.
start_job() {
  yq -o json '.jobs.start' "$1"
}

# run_start_step <created_at>: runs the start job's step the way GitHub's bash
# shell does, with a gh that answers the run lookup with <created_at> and logs
# its calls, and a date that says the next day, like a job that starts after
# midnight UTC.
run_start_step() {
  local dir="$WORK_DIR/start-job" script
  rm -rf -- "$dir"
  mkdir -p "$dir/bin"
  cat >"$dir/bin/gh" <<'SH'
#!/usr/bin/env bash
printf '%s\n' "$*" >>"$GH_LOG"
case "$*" in
  "api repos/$GH_REPO/actions/runs/$GITHUB_RUN_ID --jq .created_at") printf '%s\n' "$FAKE_CREATED_AT" ;;
  "workflow run "*) ;;
  *) exit 1 ;;
esac
SH
  printf '#!/usr/bin/env bash\necho 2026-12-26\n' >"$dir/bin/date"
  chmod +x "$dir/bin/gh" "$dir/bin/date"
  : >"$dir/gh.log"
  script=$(yq -r '.jobs.start.steps[0].run' "$RELEASE_WORKFLOW")
  env PATH="$dir/bin:$PATH" GH_LOG="$dir/gh.log" FAKE_CREATED_AT="$1" \
    GH_TOKEN=token GH_REPO=IABTechLab/edgezero TAG=v1.2.0 GITHUB_RUN_ID=4242 \
    bash --noprofile --norc -eo pipefail -c "$script"
}

# The guide's copy of the start job, from the first yaml block after its
# "Finish a release" heading.
guide_start_job() {
  awk '/^### Finish a release$/ { heading = 1 }
    heading && block && /^```$/ { exit }
    block { print }
    heading && /^```yaml$/ { block = 1 }' "$GUIDE" | yq -o json '.jobs.start'
}

test_start_job_date() {
  section "the start job dates the release by its run's creation"
  if ! command -v yq >/dev/null 2>&1; then
    skip "the start job's date (yq not installed)"
    return
  fi
  local status=0
  run_start_step 2026-12-25T23:59:58Z >/dev/null 2>&1 || status=$?
  assert_equals "a start step that runs after midnight succeeds" 0 "$status"
  assert_equals "it dispatches the UTC day the run was created" \
    'workflow run release.yml --ref main -f tag=v1.2.0 -f release-date=2026-12-25' \
    "$(grep '^workflow ' "$WORK_DIR/start-job/gh.log")"
  status=0
  run_start_step '' >/dev/null 2>&1 || status=$?
  assert_equals "a run without a creation time fails" 1 "$status"
  assert_equals "and dispatches nothing" "" "$(grep '^workflow ' "$WORK_DIR/start-job/gh.log" || true)"
  assert_equals "the guide's start job is release.yml's" \
    "$(start_job "$RELEASE_WORKFLOW")" "$(guide_start_job)"
}

test_action_wiring() {
  section "action environment wiring"
  local file="$ACTION_DIR/action.yml"
  # shellcheck disable=SC2016  # GitHub expressions, never expanded
  assert_version_wiring "$file" "$SCRIPT" \
    'EDGEZERO__VERSION__TAG ${{ inputs.tag }}
EDGEZERO__VERSION__BASE_BRANCH ${{ inputs.base-branch }}
EDGEZERO__VERSION__CHANGELOG ${{ inputs.changelog }}
EDGEZERO__VERSION__RELEASE_DATE ${{ inputs.release-date }}
EDGEZERO__VERSION__GIT_USER_NAME ${{ inputs.git-user-name }}
EDGEZERO__VERSION__GIT_USER_EMAIL ${{ inputs.git-user-email }}'
  # shellcheck disable=SC2016  # GitHub expressions, never expanded
  assert_github_wiring "$file" 'EDGEZERO__GITHUB__DEPLOY_KEY ${{ inputs.deploy-key }}'
}

# Runs last, so it sees the pushes of every run above.
test_no_force() {
  section "no push forces"
  assert_succeeds "the runs above pushed" test -s "$ALL_PUSHES"
  assert_equals "every push is a plain HEAD:refs/heads/main to the repository over ssh" "" \
    "$(grep -vF -e "push --porcelain git@$SSH_HOST:$REPOSITORY.git HEAD:refs/heads/main " \
      -e "push --porcelain git@github.com:$REPOSITORY.git HEAD:refs/heads/main " "$ALL_PUSHES" || true)"
  assert_equals "no push has --force, --force-with-lease or a + refspec" "" \
    "$(grep -E -- ' (-f|--force|--force-with-lease)( |=|$)| \+' "$ALL_PUSHES" || true)"
}

test_release
test_patch_release
test_candidate
test_release_after_candidate
test_rerun
test_base_moved_once
test_base_moved_unreleased_changed
test_base_keeps_moving
test_push_declined
test_unreleased_changed
test_unreleased_changed_after_candidate
test_heading_present
test_no_changelog
test_default_release_date
test_other_ref
test_bad_inputs
test_temp_dir
test_bad_tag
test_base_not_dev
test_bad_release_date
test_token
test_deploy_key
test_key_without_newline
test_default_server
test_bad_deploy_key
test_meta_without_keys
test_meta_request_fails
test_git_user
test_nested_outputs
test_start_job_date
test_action_wiring
test_no_force

finish_tests
