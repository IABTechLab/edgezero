#!/usr/bin/env bash
set -euo pipefail

# Sourced assertion harness for the action test runners. A runner sources it,
# runs its tests and ends with finish_tests. The fake_github_* helpers set up
# fake-github-curl.sh.

# ---------------------------------------------------------------------------
# Tiny assertion harness
# ---------------------------------------------------------------------------
tests_passed=0
tests_failed=0
tests_skipped=0

pass() {
  tests_passed=$((tests_passed + 1))
  printf '  \033[32mok\033[0m   %s\n' "$1"
}

# A test that could NOT run (non-Linux runner, missing yq, a failed `git init`).
# Counted and reported SEPARATELY from passes, so a green run that silently skipped
# whole suites is visible rather than masquerading as full coverage.
skip() {
  tests_skipped=$((tests_skipped + 1))
  printf '  \033[33mskip\033[0m %s\n' "$1"
}

fail() {
  tests_failed=$((tests_failed + 1))
  printf '  \033[31mFAIL\033[0m %s\n' "$1" >&2
}

# assert_succeeds "<description>" <command...>
assert_succeeds() {
  local description="$1"
  shift
  if "$@" >/dev/null 2>&1; then pass "$description"; else fail "$description"; fi
}

# assert_fails "<description>" <command...>
assert_fails() {
  local description="$1"
  shift
  if "$@" >/dev/null 2>&1; then fail "$description (expected non-zero exit)"; else pass "$description"; fi
}

# assert_fails_with "<description>" "<expected-stderr-substring>" <command...>
# Asserts the command fails AND fails for the expected REASON. A bare exit-code
# check can pass by accident when the command would have failed later anyway
# (e.g. a missing required variable AFTER the scrub check we meant to exercise).
assert_fails_with() {
  local description="$1" needle="$2"
  shift 2
  local out
  if out=$("$@" 2>&1); then
    fail "$description (expected non-zero exit)"
  elif [[ "$out" == *"$needle"* ]]; then
    pass "$description"
  else
    fail "$description (failed, but not with: $needle)"
  fi
}

# assert_equals "<description>" "<expected>" "<actual>"
assert_equals() {
  local description="$1" expected="$2" actual="$3"
  if [[ "$expected" == "$actual" ]]; then
    pass "$description"
  else
    fail "$description"
    diff <(printf '%s\n' "$expected") <(printf '%s\n' "$actual") >&2 || true
  fi
}

section() { printf '\n== %s ==\n' "$1"; }

# link_fake_github_curl <bin-dir>: put the fake GitHub curl in <bin-dir>. PATH
# lookup skips a file that is not executable, which would let requests reach the
# real curl, so that is a failure.
link_fake_github_curl() {
  local bin_dir="$1" fake
  fake="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/fake-github-curl.sh"
  mkdir -p "$bin_dir"
  ln -s "$fake" "$bin_dir/curl"
  if [[ ! -x "$bin_dir/curl" ]]; then
    fail "the fake curl is executable"
    return 1
  fi
}

# fake_github_key <METHOD> <url-path-and-query>: the name of a canned response's
# files, by the rule in fake-github-curl.sh.
fake_github_key() {
  local resource="${2#/}"
  printf '%s_%s' "$1" "${resource//\//_}"
}

# fake_github_response <dir> <METHOD> <url-path-and-query> <status> [json-file-or-body]
fake_github_response() {
  local dir="$1" status="$4" body="${5-}" canned
  canned="$dir/$(fake_github_key "$2" "$3")"
  mkdir -p "$dir"
  printf '%s' "$status" >"$canned.status"
  if [[ -f "$body" ]]; then
    cat "$body" >"$canned.json"
  elif [[ -n "$body" ]]; then
    printf '%s\n' "$body" >"$canned.json"
  fi
}

# Print the totals and return 1 when any test failed.
finish_tests() {
  printf '\nPassed: %d  Failed: %d  Skipped: %d\n' "$tests_passed" "$tests_failed" "$tests_skipped"
  [[ "$tests_failed" -eq 0 ]]
}
