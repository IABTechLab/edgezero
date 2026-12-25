#!/usr/bin/env bash
set -euo pipefail

# Logging ssh, linked into a test's bin directory as `ssh` next to the git shim,
# for git's push to git@<host>:<owner>/<repo>.git.
#
# Each call appends to $FAKE_SSH_LOG, and never writes the key there:
#   ssh <arguments>
#   ARGV-LEAK                when an argument contains EDGEZERO__GITHUB__TOKEN or
#                            a line of $FAKE_DEPLOY_KEY, the test's deploy key
#   DEPLOY-KEY-ENV           when EDGEZERO__GITHUB__DEPLOY_KEY is set in its
#                            environment
#   KEY-FILE <path>          the -i file, or KEY-FILE missing
#   KEY-MODE <mode>          its permissions as ls -l prints them
#   KEY-CONTENT same|differs whether it is byte for byte $FAKE_SSH_EXPECTED_KEY
#   KNOWN-HOSTS <line>       each line of the UserKnownHostsFile
#
# It writes nothing else to standard output, which carries the pack protocol.
# It accepts only git-receive-pack, which it runs with the real git at
# $FAKE_GIT_REAL against the bare repository $FAKE_SSH_REMOTE, so that
# repository's hooks still run.

log="${FAKE_SSH_LOG:?}"

printf 'ssh %s\n' "$*" >>"$log"

token="${EDGEZERO__GITHUB__TOKEN:-}"
leak=false
for argument in "$@"; do
  if [[ -n "$token" && "$argument" == *"$token"* ]]; then leak=true; fi
  while IFS= read -r line; do
    line=${line%$'\r'}
    if [[ -n "$line" && "$argument" == *"$line"* ]]; then leak=true; fi
  done <<<"${FAKE_DEPLOY_KEY:-}"
done
if [[ "$leak" == true ]]; then printf 'ARGV-LEAK\n' >>"$log"; fi
if [[ -n "${EDGEZERO__GITHUB__DEPLOY_KEY+set}" ]]; then printf 'DEPLOY-KEY-ENV\n' >>"$log"; fi

key_file=""
known_hosts=""
while (($#)); do
  case "$1" in
    -i)
      key_file="$2"
      shift 2
      ;;
    -o)
      case "$2" in
        UserKnownHostsFile=*) known_hosts="${2#UserKnownHostsFile=}" ;;
      esac
      shift 2
      ;;
    -[BbcDEeFIiJLlmOoPpQRSWw]) shift 2 ;;
    -*) shift ;;
    *) break ;;
  esac
done
remote_command="${*:2}"

if [[ -f "$key_file" ]]; then
  printf 'KEY-FILE %s\n' "$key_file" >>"$log"
  # ls -l prints the same permissions with BSD and GNU tools.
  # shellcheck disable=SC2012
  printf 'KEY-MODE %s\n' "$(ls -l "$key_file" | cut -c1-10)" >>"$log"
  content=differs
  if cmp -s "$key_file" "${FAKE_SSH_EXPECTED_KEY:?}"; then content=same; fi
  printf 'KEY-CONTENT %s\n' "$content" >>"$log"
else
  printf 'KEY-FILE missing\n' >>"$log"
fi
if [[ -f "$known_hosts" ]]; then
  while IFS= read -r line; do
    printf 'KNOWN-HOSTS %s\n' "$line" >>"$log"
  done <"$known_hosts"
fi

case "$remote_command" in
  "git-receive-pack '"*"'") ;;
  *)
    printf 'ssh shim: only git-receive-pack runs, not: %s\n' "$remote_command" >&2
    exit 255
    ;;
esac
exec "${FAKE_GIT_REAL:?}" receive-pack "${FAKE_SSH_REMOTE:?}"
