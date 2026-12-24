#!/usr/bin/env bash
set -euo pipefail

# finish-release.sh: runs on a push to the base branch. When the push set a
# release or candidate version, it tags the pushed commit v<version>, can create
# the GitHub release, and opens the Start <next> development PR that moves the
# base branch to the next development version. Each part does nothing when its
# result already exists, so a re-run of the same run is safe. It runs from the
# root of a clean checkout of the pushed commit. The composite action passes its
# inputs in the environment.

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=../../version-core/scripts/version-lib.sh
source "$SCRIPT_DIR/../../version-core/scripts/version-lib.sh"

create_release="${EDGEZERO__VERSION__CREATE_RELEASE:-true}"
base="${EDGEZERO__VERSION__BASE_BRANCH:-main}"
# Empty means no changelog, so only an unset variable takes the default.
changelog="${EDGEZERO__VERSION__CHANGELOG-CHANGELOG.md}"
user_name="${EDGEZERO__VERSION__GIT_USER_NAME:-$VC_DEFAULT_GIT_USER_NAME}"
user_email="${EDGEZERO__VERSION__GIT_USER_EMAIL:-$VC_DEFAULT_GIT_USER_EMAIL}"

require_input_matching create-release "$create_release" '^(true|false)$'
vc_check_release_run "$base" "$changelog"

version=""
tag=""
tag_created=false
pr_url=""

finish() {
  if [[ -n "$tag" ]]; then
    notice "$version is tagged $tag${pr_url:+, and $pr_url moves $base to the next development version}"
  fi
  append_output version "$version"
  append_output tag "$tag"
  append_output tag-created "$tag_created"
  append_output next-version-pr-url "$pr_url"
  exit 0
}

# accept_open_pr <what happened>: another run may have opened the bump PR first.
# shellcheck disable=SC2317,SC2329  # vc_push_or_recover and vc_open_pr_or_recover call it
accept_open_pr() {
  local open
  open=$(vc_find_open_pr "$branch" "$base") || exit
  [[ -n "$open" ]] || fail "$1, and no PR from $branch is open; re-run this run to open it"
  read -r _ pr_url <<<"$open"
  finish
}

# create_github_release: creates the release for the tag. Its notes are the
# changelog section the tagged commit has for the version, or [Unreleased] for
# a candidate, which is marked as a prerelease. Notes over the cap end with a
# link to the changelog at the tag.
create_github_release() {
  local heading=$version prerelease=false notes="" response detail status=0
  if vc_is_candidate_version "$version"; then
    # A candidate ships the entries under [Unreleased] and leaves them there.
    heading=Unreleased
    prerelease=true
  fi
  if [[ -n "$changelog" ]]; then
    # The tagged text, so a later run still publishes what the tag shipped.
    notes=$(vc_changelog_section_at_ref "refs/tags/$tag" "$changelog" "$heading") || exit
    notes=$(printf '%s' "$notes" | vc_cap_body "$tag" "$changelog") || exit
  fi
  # shellcheck disable=SC2016  # a jq filter; jq expands $tag and $prerelease
  response=$(printf '%s' "$notes" | vc_api_json_request "the release" POST releases \
    '{tag_name: $tag, name: $tag, body: ., prerelease: $prerelease}' \
    --arg tag "$tag" --argjson prerelease "$prerelease") || status=$?
  if ((status != 5)); then
    vc_require_api_success "$status" "POST releases" "$response"
    return 0
  fi
  detail=$(github_error_text <<<"$response")
  # Another run may have created it first.
  status=0
  response=$(github_api GET "releases/tags/$tag") || status=$?
  ((status != 4)) || fail "GitHub API POST releases returned 422${detail:+ ($detail)}, and no release exists for $tag"
  vc_require_api_success "$status" "GET releases/tags/$tag" "$response"
}

# Nothing may reach the remote for another event, branch or commit.
event_name="${GITHUB_EVENT_NAME:-}"
[[ "$event_name" == push ]] || fail "finish-release runs on push events, not $event_name"
[[ "${GITHUB_REF:-}" == "refs/heads/$base" ]] || fail "GITHUB_REF is ${GITHUB_REF:-}, not refs/heads/$base"
head_sha=$(git rev-parse --verify -q HEAD) || fail "could not read the checked-out HEAD"
[[ "$head_sha" == "${GITHUB_SHA:-}" ]] ||
  fail "the checked-out HEAD $head_sha is not GITHUB_SHA ${GITHUB_SHA:-}; check out the pushed commit"

version=$(vc_read_workspace_version <Cargo.toml) || fail "Cargo.toml has no version under [workspace.package]"
core=$(vc_release_core "$version") || exit
tip=$(vc_branch_tip_version "$base") || exit
read -r _ base_version <<<"$tip"
# Every run checks this, whatever its own version, so a retried older run
# cannot succeed while a newer release or candidate waits for its tag.
if [[ "$base_version" != "$version" ]] && { vc_is_release_version "$base_version" || vc_is_candidate_version "$base_version"; }; then
  base_tag=$(vc_remote_ref_sha "refs/tags/v$base_version") || exit
  [[ -n "$base_tag" ]] ||
    fail "$base says $base_version, which has no tag v$base_version: that release or candidate has not finished. Re-run the run of the push that set $base_version; this run can pass after it"
fi
if vc_is_dev_version "$version"; then
  notice "$version is a development version; there is nothing to tag"
  finish
fi

tag="v$version"
tag_sha=$(vc_remote_ref_sha "refs/tags/$tag") || exit
if [[ -n "$tag_sha" ]]; then
  # A matching tag means an earlier run got this far.
  tagged_manifest=$(vc_manifest_at_ref "refs/tags/$tag") || exit
  tagged_version=$(vc_read_workspace_version <<<"$tagged_manifest") ||
    fail "Cargo.toml at $tag has no version under [workspace.package]"
  [[ "$tagged_version" == "$version" ]] ||
    fail "the tag $tag exists, but its Cargo.toml says $tagged_version, not $version"
else
  newest_release=$(vc_newest_release_tag) || exit
  if [[ -n "$newest_release" ]] && ! vc_version_gt "$core" "$newest_release"; then
    fail "$core is not above the newest release tag v$newest_release, so $tag cannot be created"
  fi
  # A later push that changed Cargo.toml but kept the version must not take
  # the tag. before is the base tip ahead of this push however the PR was
  # merged, so only the push that set the version passes, and so does a re-run
  # of its run.
  [[ -n "${GITHUB_EVENT_PATH:-}" ]] || fail "GITHUB_EVENT_PATH is not set"
  before=$(jq -r '.before // ""' "$GITHUB_EVENT_PATH") || fail "could not read the push event at $GITHUB_EVENT_PATH"
  [[ "$before" =~ ^[0-9a-f]{40}$ ]] || fail "the push event has no before commit SHA, only '$before'"
  [[ "$before" != 0000000000000000000000000000000000000000 ]] ||
    fail "the push's before commit is all zeros, so this push cannot be shown to have set $version"
  before_manifest=$(vc_manifest_at_ref "$before") || exit
  before_version=$(vc_read_workspace_version <<<"$before_manifest") ||
    fail "Cargo.toml at the push's before commit $before has no version under [workspace.package]"
  [[ "$before_version" != "$version" ]] ||
    fail "this push did not set $version: $base already said $version at $before, before the push. Re-run the run of the push that set $version to tag it"
  vc_git push --quiet origin "$GITHUB_SHA:refs/tags/$tag" || fail "could not push the tag $tag to origin"
  tag_created=true
fi

if [[ "$create_release" == true ]]; then
  status=0
  response=$(github_api GET "releases/tags/$tag") || status=$?
  case "$status" in
    0) ;;
    4) create_github_release ;;
    *) vc_require_api_success "$status" "GET releases/tags/$tag" "$response" ;;
  esac
fi

next=$(vc_next_dev_version "$version") || exit
branch="release/start-$next"
title="Start $next development"
# Empty means absent, and the lease then requires it to stay absent. A branch
# left by an earlier bump PR, such as a candidate's, is replaced.
recorded=$(vc_remote_ref_sha "refs/heads/$branch") || exit
tip=$(vc_branch_tip_version "$base") || exit
read -r base_sha base_version <<<"$tip"
if [[ "$base_version" != "$version" ]]; then
  notice "$base says $base_version, not $version, so $title is not needed"
  finish
fi
open=$(vc_find_open_pr "$branch" "$base") || exit
if [[ -n "$open" ]]; then
  read -r _ pr_url <<<"$open"
  finish
fi
vc_commit_version "$base" "$base_sha" "$next" "$title" "$user_name" "$user_email"
vc_push_or_recover "$branch" "$recorded" accept_open_pr
vc_open_pr_or_recover "$branch" "$base" "$title" "Moves $base to $next after $tag." accept_open_pr
pr_url=$VC_PR_URL
finish
