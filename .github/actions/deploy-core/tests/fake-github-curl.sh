#!/usr/bin/env bash
set -euo pipefail

# Fake GitHub curl, linked into a test's bin directory as `curl`.
#
# Canned responses live in $FAKE_GH_DIR as <key>.json, <key>.status and
# <key>.exit, where <key> is the method, "_", then the URL's path without its
# leading "/" plus any query, with every "/" as "_": GET
# https://host/repos/o/r/compare/a1b2...c3d4 is GET_repos_o_r_compare_a1b2...c3d4.
#
# Each request appends "METHOD URL BODY" (no trailing space without a body) to
# $FAKE_GH_LOG, then ARGV-LEAK when an argument contains EDGEZERO__GITHUB__TOKEN
# or a line of $FAKE_DEPLOY_KEY, the test's deploy key, NO-AUTH when standard
# input is not the token's Authorization header, and DEPLOY-KEY-ENV when
# EDGEZERO__GITHUB__DEPLOY_KEY is set in its environment.

method=GET
url=""
output=""
body_file=""
argv_leak=false
for argument in "$@"; do
  if [[ -n "${EDGEZERO__GITHUB__TOKEN:-}" && "$argument" == *"$EDGEZERO__GITHUB__TOKEN"* ]]; then
    argv_leak=true
  fi
  while IFS= read -r line; do
    line=${line%$'\r'}
    if [[ -n "$line" && "$argument" == *"$line"* ]]; then argv_leak=true; fi
  done <<<"${FAKE_DEPLOY_KEY:-}"
done
while (($#)); do
  case "$1" in
    --request)
      method="$2"
      shift 2
      ;;
    --output)
      output="$2"
      shift 2
      ;;
    --data-binary)
      body_file="${2#@}"
      shift 2
      ;;
    --write-out | --header) shift 2 ;;
    *)
      url="$1"
      shift
      ;;
  esac
done

auth=$(cat)
entry="$method $url"
if [[ -n "$body_file" ]]; then
  entry+=" $(cat "$body_file")"
fi
printf '%s\n' "$entry" >>"${FAKE_GH_LOG:?}"
if [[ "$argv_leak" == true ]]; then
  printf 'ARGV-LEAK\n' >>"$FAKE_GH_LOG"
fi
if [[ "$auth" != "Authorization: Bearer ${EDGEZERO__GITHUB__TOKEN:-}" ]]; then
  printf 'NO-AUTH\n' >>"$FAKE_GH_LOG"
fi
if [[ -n "${EDGEZERO__GITHUB__DEPLOY_KEY+set}" ]]; then
  printf 'DEPLOY-KEY-ENV\n' >>"$FAKE_GH_LOG"
fi

resource="${url#*://}"
resource="${resource#*/}"
key="${method}_${resource//\//_}"
canned="${FAKE_GH_DIR:?}/$key"

if [[ -f "$canned.exit" ]]; then
  exit "$(cat "$canned.exit")"
fi
status=404
if [[ -f "$canned.status" ]]; then
  status=$(cat "$canned.status")
fi
if [[ -n "$output" && -f "$canned.json" ]]; then
  cat "$canned.json" >"$output"
fi
printf '%s' "$status"
