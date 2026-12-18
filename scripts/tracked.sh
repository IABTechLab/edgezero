#!/usr/bin/env bash
# Run a command on tracked files, failing loudly when git cannot list them
# or nothing matches (so a gate never passes on an empty file list).
#
#   scripts/tracked.sh <pathspec>... -- <command> [args...]
set -euo pipefail
specs=()
while [[ $# -gt 0 && "$1" != "--" ]]; do
  specs+=("$1")
  shift
done
[[ "${1:-}" == "--" && $# -ge 2 ]] || {
  echo "usage: tracked.sh <pathspec>... -- <command> [args...]" >&2
  exit 64
}
shift
files=()
while IFS= read -r -d '' file; do files+=("$file"); done < <(git ls-files -z -- "${specs[@]}")
git ls-files --error-unmatch -- . >/dev/null 2>&1 || {
  echo "tracked.sh: git cannot list tracked files here" >&2
  exit 1
}
[[ ${#files[@]} -gt 0 ]] || {
  echo "tracked.sh: no tracked files match: ${specs[*]}" >&2
  exit 1
}
exec "$@" "${files[@]}"
