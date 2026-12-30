#!/usr/bin/env bash
set -euo pipefail

# Logging git, linked into a test's bin directory as `git`.
#
# Each call appends one line to $FAKE_GIT_LOG: its arguments, then
# GIT_CONFIG_KEY_0=, GIT_SSH_COMMAND= and GIT_SSH_VARIANT= with those variables'
# values. GIT_CONFIG_VALUE_0 is never logged. When an argument contains
# EDGEZERO__GITHUB__TOKEN, its base64 header value or a line of
# $FAKE_DEPLOY_KEY, the test's deploy key, an ARGV-LEAK line follows. When
# EDGEZERO__GITHUB__DEPLOY_KEY is set in its environment, a DEPLOY-KEY-ENV line
# follows.
#
# Before a push it runs $FAKE_GIT_BEFORE_PUSH, when set, with `bash -c`, so a
# test can move a remote ref between a lookup and the push. That command runs
# with FAKE_GIT_BEFORE_PUSH empty and FAKE_GIT_LOG at /dev/null, so its own git
# calls neither run it again nor appear in the log.
#
# Then it runs the real git at $FAKE_GIT_REAL.

real_git="${FAKE_GIT_REAL:?}"
log="${FAKE_GIT_LOG:?}"

printf '%s GIT_CONFIG_KEY_0=%s GIT_SSH_COMMAND=%s GIT_SSH_VARIANT=%s\n' \
  "$*" "${GIT_CONFIG_KEY_0-}" "${GIT_SSH_COMMAND-}" "${GIT_SSH_VARIANT-}" >>"$log"

token="${EDGEZERO__GITHUB__TOKEN:-}"
encoded=""
if [[ -n "$token" ]]; then
  encoded=$(printf '%s' "x-access-token:$token" | base64 | tr -d '\n')
fi
for argument in "$@"; do
  leak=false
  if [[ -n "$token" && ("$argument" == *"$token"* || "$argument" == *"$encoded"*) ]]; then leak=true; fi
  while IFS= read -r line; do
    line=${line%$'\r'}
    if [[ -n "$line" && "$argument" == *"$line"* ]]; then leak=true; fi
  done <<<"${FAKE_DEPLOY_KEY:-}"
  if [[ "$leak" == true ]]; then
    printf 'ARGV-LEAK\n' >>"$log"
    break
  fi
done
if [[ -n "${EDGEZERO__GITHUB__DEPLOY_KEY+set}" ]]; then
  printf 'DEPLOY-KEY-ENV\n' >>"$log"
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
