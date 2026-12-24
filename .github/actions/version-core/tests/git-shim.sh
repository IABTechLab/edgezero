#!/usr/bin/env bash
set -euo pipefail

# Logging git, linked into a test's bin directory as `git`.
#
# Each call appends one line to $FAKE_GIT_LOG: its arguments, then
# GIT_CONFIG_KEY_0= and that variable's value. GIT_CONFIG_VALUE_0 is never
# logged. When an argument contains EDGEZERO__GITHUB__TOKEN or its base64
# header value, an ARGV-LEAK line follows.
#
# Before a push it runs $FAKE_GIT_BEFORE_PUSH, when set, with `bash -c`, so a
# test can move a remote ref between a lookup and the push. That command runs
# with FAKE_GIT_BEFORE_PUSH empty and FAKE_GIT_LOG at /dev/null, so its own git
# calls neither run it again nor appear in the log.
#
# Then it runs the real git at $FAKE_GIT_REAL.

real_git="${FAKE_GIT_REAL:?}"
log="${FAKE_GIT_LOG:?}"

printf '%s GIT_CONFIG_KEY_0=%s\n' "$*" "${GIT_CONFIG_KEY_0-}" >>"$log"

token="${EDGEZERO__GITHUB__TOKEN:-}"
if [[ -n "$token" ]]; then
  encoded=$(printf '%s' "x-access-token:$token" | base64 | tr -d '\n')
  for argument in "$@"; do
    if [[ "$argument" == *"$token"* || "$argument" == *"$encoded"* ]]; then
      printf 'ARGV-LEAK\n' >>"$log"
      break
    fi
  done
fi

# The subcommand is the first argument that is neither an option nor the value
# of -C or -c.
subcommand=""
option_value=false
for argument in "$@"; do
  if [[ "$option_value" == true ]]; then
    option_value=false
    continue
  fi
  case "$argument" in
    -C | -c) option_value=true ;;
    -*) ;;
    *)
      subcommand="$argument"
      break
      ;;
  esac
done

hook="${FAKE_GIT_BEFORE_PUSH:-}"
if [[ "$subcommand" == push && -n "$hook" ]]; then
  FAKE_GIT_BEFORE_PUSH='' FAKE_GIT_LOG=/dev/null bash -c "$hook"
fi

exec "$real_git" "$@"
