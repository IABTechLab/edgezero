#!/usr/bin/env bash
set -euo pipefail

# Fake GitHub curl, linked into a test's bin directory as `curl`.
#
# Canned responses live in $FAKE_GH_DIR as <key>.json, <key>.status and
# <key>.exit, where <key> is the method, "_", then the URL's path without its
# leading "/" plus any query, with every "/" as "_": GET
# https://host/repos/o/r/pulls?head=o:release/v1 is GET_repos_o_r_pulls?head=o:release_v1.
#
# A <key>.status, with its <key>.json, under $FAKE_GH_DIR/once answers the next
# request for that key only and is then removed.
#
# Each request appends "METHOD URL BODY" (no trailing space without a body) to
# $FAKE_GH_LOG.

method=GET
url=""
output=""
body_file=""
argv_leak=false
for argument in "$@"; do
  if [[ -n "${EDGEZERO__GITHUB__TOKEN:-}" && "$argument" == *"$EDGEZERO__GITHUB__TOKEN"* ]]; then
    argv_leak=true
  fi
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

resource="${url#*://}"
resource="${resource#*/}"
key="${method}_${resource//\//_}"
canned="${FAKE_GH_DIR:?}/$key"
once="$FAKE_GH_DIR/once/$key"
if [[ -f "$once.status" ]]; then
  canned=$once
fi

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
if [[ "$canned" == "$once" ]]; then
  rm -f -- "$once.status" "$once.json"
fi
printf '%s' "$status"
