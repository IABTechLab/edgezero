#!/usr/bin/env bash
set -euo pipefail

# open-release-pr.sh: computes the next release or candidate version from the
# newest tag on origin and the bump, builds release/v<version> as one commit on
# the base branch's tip with set-workspace-version, and opens or refreshes its
# pull request. It runs from the root of a checkout without changes to tracked
# files. The composite action passes its inputs in the environment.

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=../../version-core/scripts/version-lib.sh
source "$SCRIPT_DIR/../../version-core/scripts/version-lib.sh"

bump="${EDGEZERO__VERSION__BUMP:-}"
prerelease="${EDGEZERO__VERSION__PRERELEASE:-false}"
base="${EDGEZERO__VERSION__BASE_BRANCH:-main}"
# Empty means no changelog, so only an unset variable takes the default.
changelog="${EDGEZERO__VERSION__CHANGELOG-CHANGELOG.md}"
user_name="${EDGEZERO__VERSION__GIT_USER_NAME:-github-actions[bot]}"
user_email="${EDGEZERO__VERSION__GIT_USER_EMAIL:-41898282+github-actions[bot]@users.noreply.github.com}"
# set-workspace-version reads the same variable, with the same default.
export EDGEZERO__VERSION__CHANGELOG="$changelog"

require_input_matching bump "$bump" '^(patch|minor|major)$'
require_input_matching prerelease "$prerelease" '^(true|false)$'
# The branch name also goes into a GitHub API query.
require_input_matching base-branch "$base" '^[A-Za-z0-9][A-Za-z0-9._/-]*$'
require_cmd git
require_cmd curl
require_cmd jq
require_cmd cargo
# Before any git command, so git's own messages print neither credential.
vc_init_credentials
top=$(git rev-parse --show-toplevel 2>/dev/null) ||
  fail "not inside a git work tree; run from the repository root of a checkout"
[[ "$(canonical_path "$top")" == "$(canonical_path .)" ]] ||
  fail "run from the repository root of the checkout, $top"
# The release commit takes every change to a tracked file. Only status 1 means
# git found changes.
status=0
git diff --quiet HEAD -- || status=$?
case "$status" in
  0) ;;
  1) fail "the checkout has changes to tracked files; run from a clean checkout" ;;
  *) fail_with "$status" "could not compare the checkout with HEAD (git exited $status)" ;;
esac

# is_current <branch SHA> <base SHA>: the branch is one commit whose only parent
# is the base tip.
is_current() {
  local parents
  [[ -n "$1" && -n "$2" ]] || return 1
  vc_git fetch --quiet --no-tags --depth 1 origin "$1" || fail "could not fetch $branch at $1 from origin"
  parents=$(vc_commit_parents "$1") || exit
  [[ "$parents" == "$2" ]]
}

# release_body <changelog file, or empty for none>: the PR body, the choice and
# the result on the first line, then the changelog section the version ships.
release_body() {
  local section=""
  if [[ -n "$1" ]]; then
    section=$(vc_changelog_section "$1" "$heading") || fail "could not read ## [$heading] from $changelog"
  fi
  printf '%s\n' "$first_line"
  if [[ -n "$section" ]]; then
    printf '\n%s\n' "$section"
  fi
}

finish() {
  append_output version "$version"
  append_output pr-url "$1"
  exit 0
}

# finish_current <number> <url> <branch SHA>: writes the PR's body again from
# the changelog at the branch tip, so a body update that failed is repaired.
finish_current() {
  local copy="" body status=0
  if [[ -n "$changelog" ]]; then
    copy=$(mktemp "${RUNNER_TEMP:-/tmp}/edgezero-changelog.XXXXXX") ||
      fail "could not create a file for the changelog"
    # A subshell, so a failed fetch still reaches the cleanup below.
    (vc_file_at_ref "$3" "$changelog" >"$copy") && body=$(release_body "$copy") || status=$?
    rm -f -- "$copy"
    ((status == 0)) || exit "$status"
  else
    body=$(release_body "") || exit
  fi
  vc_update_pr_body "$1" "$body"
  finish "$2"
}

# recover <what happened>: reads the branch, the base tip and the PR again, and
# accepts a PR that is now current. Anything else stays as it is for the next
# run to rebuild.
recover() {
  local branch_sha base_tip open number url
  branch_sha=$(vc_remote_ref_sha "refs/heads/$branch") || exit
  base_tip=$(vc_remote_ref_sha "refs/heads/$base") || exit
  open=$(vc_find_open_pr "$branch") || exit
  if [[ -n "$open" ]] && is_current "$branch_sha" "$base_tip"; then
    read -r number url <<<"$open"
    finish_current "$number" "$url" "$branch_sha"
  fi
  fail "$1, and $branch is ${branch_sha:-absent}, which is not one commit on the tip of $base with an open PR. It was left as it is; run the workflow again to rebuild it"
}

# Every later use of the base, the currency check and the build included, is
# this one tip, whose version was checked.
base_sha=$(vc_remote_ref_sha "refs/heads/$base") || exit
[[ -n "$base_sha" ]] || fail "origin has no branch $base"
base_manifest=$(vc_manifest_at_ref "$base_sha") || exit
base_version=$(vc_read_workspace_version <<<"$base_manifest") ||
  fail "Cargo.toml on $base has no version under [workspace.package]"
vc_is_dev_version "$base_version" ||
  fail "$base says $base_version, not a development version: the tag for it, or the Start development PR after that tag, is still pending"

newest=$(vc_newest_tag) || exit
[[ -n "$newest" ]] || fail "origin has no release or candidate tag to count from"
version=$(vc_next_version "$newest" "$bump") || exit
heading=$version
if [[ "$prerelease" == true ]]; then
  candidate=$(vc_next_candidate_number "$version") || exit
  version="$version-rc.$candidate"
  # A candidate ships the entries under [Unreleased] and leaves them there.
  heading=Unreleased
fi
branch="release/v$version"
first_line="$bump: v$newest to $version"

newest_release=$(vc_newest_release_tag) || exit
core=$(vc_release_core "$version") || exit
if [[ -n "$newest_release" ]] && ! vc_version_gt "$core" "$newest_release"; then
  fail "$core is not above the newest release tag v$newest_release"
fi
tag_sha=$(vc_remote_ref_sha "refs/tags/v$version") || exit
[[ -z "$tag_sha" ]] || fail "the tag v$version already exists"
release_prs=$(vc_list_release_prs "$base") || exit
others=$(awk -v branch="$branch" 'NF && $2 != branch { printf "%s%s from %s", separator, $3, $2; separator = ", " }' \
  <<<"$release_prs")
[[ -z "$others" ]] ||
  fail "another release PR is open: $others. Close it before starting $branch, so only one release is in progress"

# Empty means absent, and the lease then requires it to stay absent.
recorded=$(vc_remote_ref_sha "refs/heads/$branch") || exit

pr=$(vc_find_open_pr "$branch") || exit
pr_number=""
pr_url=""
if [[ -n "$pr" ]]; then
  read -r pr_number pr_url <<<"$pr"
  if is_current "$recorded" "$base_sha"; then
    finish_current "$pr_number" "$pr_url" "$recorded"
  fi
fi

git checkout -q --detach "$base_sha" || fail "could not check out $base at $base_sha"
vc_run_set_workspace_version "$version"
git -c user.name="$user_name" -c user.email="$user_email" commit -q -a -m "Release v$version" ||
  fail "could not commit Release v$version"
body=$(release_body "$changelog") || exit

status=0
vc_push_lease HEAD "refs/heads/$branch" "$recorded" || status=$?
case "$status" in
  0) ;;
  3) recover "the push to $branch was rejected" ;;
  *) exit "$status" ;;
esac
if [[ -n "$pr_number" ]]; then
  if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
    printf '%s\n' "The branch $branch was rebuilt on $base at $base_sha for $pr_url, replacing any commits pushed to it by hand." \
      >>"$GITHUB_STEP_SUMMARY"
  fi
  vc_update_pr_body "$pr_number" "$body"
  finish "$pr_url"
fi
status=0
created=$(vc_open_pr "$branch" "$base" "Release v$version" "$body") || status=$?
case "$status" in
  0) ;;
  # Another run may have opened the PR first.
  5) recover "GitHub answered 422 to opening the PR from $branch" ;;
  *) exit "$status" ;;
esac
read -r _ pr_url <<<"$created"
finish "$pr_url"
