#!/usr/bin/env bash
set -euo pipefail

# Sourced helper library for the deploy engine and adapter wrappers. Defines the
# shared shell helpers (annotations, output/env writers, input guards, lifecycle
# log and version-parse helpers, tar and cli-bin safety checks). It is never
# executed directly; callers source it right after their own strict-mode
# preamble. It reads no environment on sourcing; github_api reads the
# EDGEZERO__GITHUB__* settings when called.

escape_annotation() {
  local value="$*"
  value=${value//%/%25}
  value=${value//$'\r'/%0D}
  value=${value//$'\n'/%0A}
  printf '%s' "$value"
}

fail() {
  local message
  message=$(escape_annotation "$*")
  echo "::error::$message" >&2
  exit 1
}

notice() {
  local message
  message=$(escape_annotation "$*")
  echo "::notice::$message" >&2
}

warning() {
  local message
  message=$(escape_annotation "$*")
  echo "::warning::$message" >&2
}

# Fail with the SAME exit status the underlying tool returned.
#
# `fail` always exits 1, which erases a provider CLI's exit code. Callers that
# wrap a CLI must preserve it: an operator's `if: steps.x.outcome` logic and any
# retry tooling keys off the real status, and a rollback that exited 3 is not the
# same event as one that exited 1.
fail_with() {
  local code="$1"
  shift
  local message
  message=$(escape_annotation "$*")
  echo "::error::$message" >&2
  # Guard against a 0/blank status turning a failure into a silent success.
  [[ "$code" =~ ^[0-9]+$ ]] && ((code != 0)) || code=1
  exit "$code"
}

require_cmd() {
  command -v "$1" >/dev/null 2>&1 || fail "required command '$1' was not found"
}

require_yq_v4() {
  require_cmd yq
  yq --version 2>&1 | grep -qE 'mikefarah/yq.*version v?4\.' ||
    fail "Mike Farah yq v4 is required"
}

append_output() {
  local name="$1"
  local value="$2"
  [[ "$name" =~ ^[A-Za-z_][A-Za-z0-9_-]*$ ]] || fail "invalid output name '$name'"
  if [[ "$value" == *$'\n'* || "$value" == *$'\r'* ]]; then
    fail "output '$name' contains a newline or carriage return"
  fi
  if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    printf '%s=%s\n' "$name" "$value" >>"$GITHUB_OUTPUT"
  else
    printf '%s=%s\n' "$name" "$value"
  fi
}

append_env() {
  local name="$1"
  local value="$2"
  [[ "$name" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]] || fail "invalid environment name '$name'"
  if [[ "$value" == *$'\n'* || "$value" == *$'\r'* ]]; then
    fail "environment value '$name' contains a newline or carriage return"
  fi
  if [[ -n "${GITHUB_ENV:-}" ]]; then
    printf '%s=%s\n' "$name" "$value" >>"$GITHUB_ENV"
  else
    export "$name=$value"
  fi
}

canonical_path() {
  require_cmd realpath
  local path
  path=$(realpath "$1" 2>/dev/null) || fail "could not resolve path '$1'"
  printf '%s\n' "$path"
}

relative_to() {
  local root="${1%/}"
  local path="${2%/}"
  if [[ "$path" == "$root" ]]; then
    printf '.\n'
  elif [[ "$path" == "$root"/* ]]; then
    printf '%s\n' "${path#"$root"/}"
  else
    printf '%s\n' "$path"
  fi
}

is_under() {
  local root="${1%/}"
  local path="${2%/}"
  [[ "$path" == "$root" || "$path" == "$root"/* ]]
}

json_get() {
  require_cmd jq
  jq -er ".$2" "$1"
}

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{ print $1 }'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{ print $1 }'
  else
    fail "required command 'sha256sum' or 'shasum' was not found"
  fi
}

# Hex sha256 of an ARBITRARY string (no trailing newline added), for building a
# collision-free identity when `sanitize_ref` would fold distinct inputs together
# (e.g. `apps/api` and `apps-api` both sanitize to `apps-api`).
sha256_string() {
  if command -v sha256sum >/dev/null 2>&1; then
    printf '%s' "$1" | sha256sum | awk '{ print $1 }'
  elif command -v shasum >/dev/null 2>&1; then
    printf '%s' "$1" | shasum -a 256 | awk '{ print $1 }'
  else
    fail "required command 'sha256sum' or 'shasum' was not found"
  fi
}

read_tool_version() {
  local file="$1"
  local tool="$2"
  awk -v tool="$tool" '$1 == tool { print $2; found=1; exit } END { if (!found) exit 1 }' "$file"
}

sanitize_ref() {
  printf '%s' "$1" | tr -c 'A-Za-z0-9_.=-' '-'
}

# The CLI binary name becomes a path component and is then chmod'd and executed,
# so it must be a bare filename — never a path, traversal, or dotfile.
validate_cli_bin() {
  local name="$1"
  [[ -n "$name" ]] || fail "CLI binary name must not be empty"
  case "$name" in
    */* | *\\* | *..*) fail "CLI binary name must not contain path separators or '..': '$name'" ;;
    .*) fail "CLI binary name must not start with '.': '$name'" ;;
  esac
  [[ "$name" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]] ||
    fail "CLI binary name may contain only letters, digits, '.', '_', '-': '$name'"
}

# Refuse an archive that could write outside the extraction directory: absolute
# paths, traversal, or symlink/hardlink members.
assert_safe_tarball() {
  local tarball="$1" member
  while IFS= read -r member; do
    case "$member" in
      /* | *..*) fail "refusing unsafe CLI archive member '$member'" ;;
    esac
  done < <(tar -tf "$tarball")
  # NOT `tar -tvf … | grep -q …`. Under `set -o pipefail`, grep -q exits on the
  # FIRST match, tar takes SIGPIPE, and the pipeline reports tar's failure — so
  # the `if` would be false exactly when a link WAS found, letting the unsafe
  # archive through. Capture first, then match.
  local listing
  listing=$(tar -tvf "$tarball")
  if grep -qE '^[lh]' <<<"$listing"; then
    fail "refusing CLI archive containing a symlink or hardlink member"
  fi
}

# ── GitHub REST API ───────────────────────────────────────────────────────────

# github_api <method> <path> [body-file]
#
# Requests <path> under $EDGEZERO__GITHUB__REPOSITORY, or under the API root
# when <path> starts with /, as /meta does. Prints the response body
# and returns 0 for 2xx, 4 for 404 and 5 for 422, so a caller can branch on an
# absent or rejected resource.
#
# Under `set -e`, capture the status with `body=$(github_api ...) || status=$?`.
# In that form a failure only leaves the command substitution: any status other
# than 0, 4 or 5 means `::error::` is already printed, and the caller must exit
# with that status. That error names GitHub's message when the response is JSON.
github_api() {
  local method="$1" path="$2" body_file="${3:-}"
  local repository="${EDGEZERO__GITHUB__REPOSITORY:-}"
  local token="${EDGEZERO__GITHUB__TOKEN:-}"
  local api_url="${EDGEZERO__GITHUB__API_URL:-https://api.github.com}"

  [[ "$repository" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] ||
    fail "repository must use owner/name form"
  [[ -n "$token" && "$token" != *[$'\r\n']* ]] ||
    fail "github-token must be non-empty and contain no line breaks"
  [[ "$api_url" =~ ^https://[^/]+(/[^[:space:]]*)?$ ]] ||
    fail "api-url must be an https URL"
  require_cmd curl

  local url="$api_url/repos/$repository/$path"
  if [[ "$path" == /* ]]; then
    url="$api_url$path"
  fi

  local body_args=()
  if [[ -n "$body_file" ]]; then
    body_args=(--header 'Content-Type: application/json' --data-binary "@$body_file")
  fi

  local response_file
  response_file=$(mktemp "${RUNNER_TEMP:-/tmp}/edgezero-github-api.XXXXXX") ||
    fail "could not create a file for the GitHub API response"

  # The token goes on standard input so it never appears in the process list.
  # No EXIT trap: it would replace the caller's.
  local curl_status=0 http_code
  http_code=$(printf 'Authorization: Bearer %s\n' "$token" | curl --silent --show-error \
    --request "$method" \
    --output "$response_file" \
    --write-out '%{http_code}' \
    --header 'Accept: application/vnd.github+json' \
    --header @- \
    --header 'X-GitHub-Api-Version: 2022-11-28' \
    "${body_args[@]+"${body_args[@]}"}" \
    "$url") || curl_status=$?

  local result=0 failure="" detail=""
  if ((curl_status != 0)); then
    failure="failed: curl exited $curl_status"
  else
    case "$http_code" in
      2??) ;;
      404) result=4 ;;
      422) result=5 ;;
      *) failure="failed with HTTP $http_code" ;;
    esac
  fi
  if [[ -n "$failure" ]]; then
    if ((curl_status == 0)); then
      detail=$(github_error_text <"$response_file")
    fi
    rm -f -- "$response_file"
    fail "GitHub API $method $path $failure${detail:+: $detail}"
  fi

  cat "$response_file"
  rm -f -- "$response_file"
  return "$result"
}

# github_error_text: prints, on one line, the message of the GitHub API error
# response on standard input and the messages in its errors array. It prints
# nothing for a response that is not a JSON object, such as an HTML error page,
# or when jq is missing.
github_error_text() {
  command -v jq >/dev/null 2>&1 || return 0
  jq -r '
    select(type == "object")
    | [.message | strings | select(. != "")] as $message
    | [(.errors | arrays)[] | (strings, (objects | .message | strings)) | select(. != "")] as $errors
    | $message + (if $errors == [] then [] else [$errors | join("; ")] end)
    | join(": ")
    | gsub("[\r\n]+"; " ")' 2>/dev/null || true
}

# ── Lifecycle helpers (deploy / healthcheck / rollback wrappers) ──────────────

# GitHub Actions does NOT enforce `required: true` on action inputs: an omitted
# or empty input is simply the empty string, and the step runs anyway. So the
# wrappers must check for themselves — otherwise an empty service-id or version
# silently reaches the provider.
require_input() {
  local name="$1" value="$2"
  [[ -n "$value" ]] || fail "missing required input '$name'"
}

require_input_matching() {
  local name="$1" value="$2" pattern="$3"
  require_input "$name" "$value"
  [[ "$value" =~ $pattern ]] || fail "input '$name' must match $pattern"
}

# For a required input whose VALUE must not reach this step (a credential): the
# wrapper passes a precomputed `<input> != '' && 'true' || 'false'` flag, and we
# assert presence without ever seeing the secret.
require_present() {
  local name="$1" present="$2"
  [[ "$present" == "true" ]] || fail "missing required input '$name'"
}

# The published application CLI artifact currently targets Linux x86-64.
# Fail with a clear message rather than a confusing exec error later.
require_linux_x86_64() {
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64 | Linux-amd64) ;;
    *) fail "the application CLI artifact supports only Linux x86-64 runners" ;;
  esac
}

# Create a private log file that is REMOVED when the caller exits, whatever the
# exit status. Provider CLIs print request URLs, service metadata, and — with
# debug flags — credential material; leaving a raw log behind in RUNNER_TEMP
# hands it to every later step in the job.
#
# Sets the global LIFECYCLE_LOG. Callers must have `set -euo pipefail`.
LIFECYCLE_LOG=""
new_private_log() {
  # Prefer the per-invocation action workspace: cleanup.sh removes it wholesale, so
  # the (possibly provider-output-bearing) log dies with it even if this EXIT trap
  # never fires — e.g. a SIGKILL after a cancellation grace period, which no trap and
  # no chmod 600 survives. Fall back to RUNNER_TEMP for a direct/test run that mints
  # no workspace. The EXIT trap remains the primary, immediate cleanup.
  local dir="${EDGEZERO__ACTION__WORKSPACE:-${RUNNER_TEMP:-/tmp}}"
  LIFECYCLE_LOG=$(mktemp "$dir/edgezero-lifecycle.XXXXXX")
  chmod 600 "$LIFECYCLE_LOG"
  # shellcheck disable=SC2064  # expand LIFECYCLE_LOG now, not at trap time
  trap "cleanup_sensitive_temps '$LIFECYCLE_LOG'" EXIT
}

# EXIT-trap cleanup for sensitive temp files (the private log; an inline config).
# A removal FAILURE must not be swallowed: these files can hold provider output
# or raw config, so a leftover is a real exposure the spec requires the action to
# surface (§13, "Cleanup fails → mark the action failed"). The original exit code
# is preserved; only a clean (0) exit is escalated to 1, so a real error is never
# masked. Re-installing callers pass ALL files to remove (a bare `trap` REPLACES).
cleanup_sensitive_temps() {
  local rc=$?
  local file failed=0
  for file in "$@"; do
    [[ -e "$file" ]] || continue
    rm -f -- "$file" || failed=1
  done
  if [[ "$failed" -ne 0 ]]; then
    echo "::error::failed to remove a sensitive temporary file" >&2
    [[ "$rc" -eq 0 ]] && rc=1
  fi
  exit "$rc"
}

# Read a canonical `<key>=<digits>` line from a log.
#
# ANCHORED at both ends on purpose. An unanchored prefix match reads
# `version=15.2.0` as `15` and `version=12abc` as `12`, threading a version that
# was never deployed into the healthcheck and rollback that follow. If the value
# is not exactly digits, we have not parsed a version — we have guessed one.
read_numeric_line() {
  local key="$1" log="$2"
  grep -oE "^${key}=[0-9]+\$" "$log" | tail -n 1 | cut -d= -f2 || true
}

read_bool_line() {
  local key="$1" log="$2"
  grep -oE "^${key}=(true|false)\$" "$log" | tail -n 1 | cut -d= -f2 || true
}

# Refuse to proceed unless the working tree at <git_root> is clean (no unstaged,
# staged, or untracked changes). A credential-bearing action must operate only on
# COMMITTED source so what it deploys/pushes corresponds to a `source-revision` that
# can be reconciled later. `label` names the subject in the error.
assert_committed_source() {
  local git_root="$1" label="$2"
  if ! git -C "$git_root" diff --quiet --ignore-submodules -- ||
    ! git -C "$git_root" diff --cached --quiet --ignore-submodules -- ||
    [[ -n "$(git -C "$git_root" ls-files --others --exclude-standard)" ]]; then
    fail "committed source is required; the working tree for '$label' is dirty"
  fi
}

# The app CLI to invoke — the ABSOLUTE path the download step resolved, when
# available, else the bare name.
#
# Bare-name resolution goes through PATH, where provider tooling can shadow an
# application CLI with the same name. Invoking the absolute path is immune to
# PATH ordering. `EDGEZERO__APP__CLI__PATH` comes from download-app-cli.sh's
# `app-cli-path` output.
resolve_app_cli() {
  local path="${EDGEZERO__APP__CLI__PATH:-}"
  if [[ -n "$path" ]]; then
    printf '%s\n' "$path"
  else
    printf '%s\n' "${EDGEZERO__APP__CLI__BIN:?EDGEZERO__APP__CLI__PATH or EDGEZERO__APP__CLI__BIN is required}"
  fi
}
