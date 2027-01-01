#!/usr/bin/env bash
# Run the pull-request workflows locally with act, job by job, and print a
# pass/skip/fail table. See docs/guide/mise.md ("ci-gates").
#
#   scripts/ci_gates.sh [--all] [--with-docker-jobs] [--list] [--job <id>]... [workflow.yml ...] [-- act args]
#
# --all               also run path-filtered workflows whose paths did not change
# --with-docker-jobs  run jobs that need the host Docker socket (gives them control of it)
# --list              print the jobs that would run, and exit
# --job <id>          run only this job (repeatable)
set -euo pipefail
command -v act >/dev/null || {
  echo "ci_gates: act is not installed; run it as 'mise run ci-gates', which installs the pinned act" >&2
  exit 127
}
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

all=false docker_jobs=false list=false
workflows=() act_args=() only_jobs=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --all) all=true ;;
    --with-docker-jobs) docker_jobs=true ;;
    --list) list=true ;;
    --job)
      only_jobs+=("$2")
      shift
      ;;
    --)
      shift
      act_args=("$@")
      break
      ;;
    *.yml) workflows+=("$1") ;;
    *)
      echo "ci_gates: unknown argument: $1" >&2
      exit 64
      ;;
  esac
  shift
done
[[ ${#workflows[@]} -gt 0 ]] || workflows=(format.yml test.yml fastly-installer-check.yml deploy-action.yml)

skip_file=.github/act/skip.txt
skip_reason() { # workflow job
  awk -v wf="$1" -v job="$2" '$1 == wf && $2 == job { $1 = ""; $2 = ""; sub(/^ +/, ""); print; exit }' "$skip_file"
}

# The pull request would change everything since this commit. The workflows' scope
# steps read it: a local checkout has no merge commit to compare.
base="$(git merge-base HEAD origin/main 2>/dev/null || git merge-base HEAD main 2>/dev/null || echo HEAD)"

# A path-filtered workflow runs only when its pull_request paths changed against main.
paths_changed() { # workflow
  local file=".github/workflows/$1" patterns
  patterns="$(yq -r '.on.pull_request.paths // [] | .[]' "$file" 2>/dev/null || true)"
  [[ -n "$patterns" ]] || return 0
  local changed
  changed="$( (
    git diff --name-only "$base"
    git diff --name-only
  ) | sort -u)"
  while IFS= read -r pattern; do
    local regex
    regex="^$(sed -e 's/[.]/\\./g' -e 's/\*\*/.@/g' -e 's/\*/[^\/]*/g' -e 's/\.@/.*/g' <<<"$pattern")$"
    grep -E "$regex" >/dev/null <<<"$changed" && return 0
  done <<<"$patterns"
  return 1
}

# act also exits 0 for a job it did not run, so a pass needs the job's own
# success in the log.
job_result() { # job log
  if grep -F 'Skipping unsupported platform' "$2" >/dev/null; then
    echo "FAIL (.actrc maps no image to its runner)"
  elif grep -E "^\[$1\] [^ |]+ +Job succeeded$" "$2" >/dev/null; then
    echo pass
  else
    echo "skip (its if: was false, or a job it needs was skipped)"
  fi
}

cache="${XDG_CACHE_HOME:-$HOME/.cache}/edgezero/act"
mkdir -p "$cache/artifacts" "$cache/cache-server"
secret_args=()
# act does not apply the workflows' `permissions:`, so a job can do whatever the
# token allows. An explicit token therefore wins over the gh login.
token="${MISE_GITHUB_TOKEN:-}"
[[ -n "$token" ]] || token="$(gh auth token 2>/dev/null)" || token=""
if [[ -n "$token" ]]; then
  export GITHUB_TOKEN="$token"
  secret_args=(-s GITHUB_TOKEN)
fi

echo "ci-gates: skipped (from $skip_file):"
grep -v '^#' "$skip_file" | sed '/^$/d; s/^/  /'

# In a git worktree, .git is a file naming a directory outside the checkout;
# mount that directory at the same path so git works inside the job.
mount_args=()
if [[ -f .git ]]; then
  common="$(cd "$(git rev-parse --git-common-dir)" && pwd)"
  mount_args=(--container-options "-v $common:$common")
fi

results=()
matched_jobs=$'\n'
failed=0
for workflow in "${workflows[@]}"; do
  if [[ "$all" != true ]] && ! paths_changed "$workflow"; then
    results+=("$workflow - skip (paths unchanged; --all runs it)")
    continue
  fi
  jobs="$(act pull_request -W ".github/workflows/$workflow" -e .github/act/pull_request.json --list 2>/dev/null |
    awk 'NR > 1 && NF { print $2 }' | sort -u)"
  for job in $jobs; do
    if [[ ${#only_jobs[@]} -gt 0 ]] && ! printf '%s\n' "${only_jobs[@]}" | grep -Fx -- "$job" >/dev/null; then
      continue
    fi
    matched_jobs+="$job"$'\n'
    reason="$(skip_reason "$workflow" "$job")"
    # Without a value, act mounts the host's Docker socket into every job.
    socket_args=(--container-daemon-socket -)
    if [[ -n "$reason" ]]; then
      if [[ "$docker_jobs" == true && "$reason" == *Docker* ]]; then
        socket_args=(--container-daemon-socket "${DOCKER_HOST:-unix:///var/run/docker.sock}")
      else
        results+=("$workflow $job skip ($reason)")
        continue
      fi
    fi
    if [[ "$list" == true ]]; then
      results+=("$workflow $job would run")
      continue
    fi
    log="$cache/$workflow-$job.log"
    echo "ci-gates: $workflow / $job (log: $log)"
    if CLICOLOR_FORCE=0 act pull_request -W ".github/workflows/$workflow" -j "$job" -e .github/act/pull_request.json \
      --log-prefix-job-id --env "EDGEZERO__CI_GATES__BASE=$base" \
      --cache-server-path "$cache/cache-server" --artifact-server-path "$cache/artifacts" \
      ${secret_args[@]+"${secret_args[@]}"} "${socket_args[@]}" \
      ${mount_args[@]+"${mount_args[@]}"} ${act_args[@]+"${act_args[@]}"} >"$log" 2>&1; then
      result="$(job_result "$job" "$log")"
    else
      result=FAIL
    fi
    results+=("$workflow $job $result")
    [[ "$result" != FAIL* ]] || failed=$((failed + 1))
  done
done

printf '\n%-28s %-34s %s\n' WORKFLOW JOB RESULT
for row in ${results[@]+"${results[@]}"}; do
  read -r workflow job rest <<<"$row"
  printf '%-28s %-34s %s\n' "$workflow" "$job" "$rest"
done
for job in ${only_jobs[@]+"${only_jobs[@]}"}; do
  if [[ "$matched_jobs" != *$'\n'"$job"$'\n'* ]]; then
    echo "ci_gates: --job $job matched no job in: ${workflows[*]} (--all includes path-filtered workflows)" >&2
    failed=$((failed + 1))
  fi
done
[[ $failed -eq 0 ]]
