#!/usr/bin/env bash
set -euo pipefail
# No command this script starts may inherit the deploy key, so only builtins
# run before this line. vc_init_deploy_key reads it from the shell and then
# unsets it.
export -n EDGEZERO__GITHUB__DEPLOY_KEY

# finish-release.sh: runs after a release or candidate tag v<V> is created on
# the base branch. It checks the tag, then pushes one Finish v<V> commit to the
# base branch as a plain fast-forward. That commit moves the branch to the next
# development version, X.Y.(Z+1)-dev, unless the branch already says it, and,
# for a release, moves the [Unreleased] entries the tag shipped under
# ## [V] - <release date>. When the branch moves before the push, the commit is
# built again on the new tip, at most three times in all. A re-run after
# success pushes nothing. It runs from the root of a clean checkout of the base
# branch, in a run on that branch. The composite action passes its inputs in
# the environment. The token does every read; only the push uses the deploy
# key, over SSH, with the host keys that GitHub's GET /meta lists.

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=../../version-core/scripts/version-lib.sh
source "$SCRIPT_DIR/../../version-core/scripts/version-lib.sh"

tag="${EDGEZERO__VERSION__TAG:-}"
base="${EDGEZERO__VERSION__BASE_BRANCH:-main}"
# Empty means no changelog, so only an unset variable takes the default.
changelog="${EDGEZERO__VERSION__CHANGELOG-CHANGELOG.md}"
release_date="${EDGEZERO__VERSION__RELEASE_DATE:-}"
user_name="${EDGEZERO__VERSION__GIT_USER_NAME:-$VC_DEFAULT_GIT_USER_NAME}"
user_email="${EDGEZERO__VERSION__GIT_USER_EMAIL:-$VC_DEFAULT_GIT_USER_EMAIL}"

require_input tag "$tag"
require_input_matching base-branch "$base" "$VC_BRANCH_PATTERN"
if [[ -n "$release_date" ]]; then
  require_input_matching release-date "$release_date" '^[0-9]{4}-[0-9]{2}-[0-9]{2}$'
else
  release_date=$(date -u +%Y-%m-%d) || fail "could not read today's date"
fi
require_cmd git
require_cmd curl
require_cmd jq
require_cmd cargo
require_cmd ssh

# The deploy key and its known_hosts live in RUNNER_TEMP, outside the checkout.
# They are removed on every exit the shell handles; a SIGKILL leaves them in
# RUNNER_TEMP.
key_file=""
known_hosts=""
trap 'cleanup_sensitive_temps "$key_file" "$known_hosts"' EXIT
temp_dir="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
# ssh expands %, ~ and whitespace in the paths it is given, so the directory may
# hold nothing else.
[[ "$temp_dir" =~ ^/[A-Za-z0-9._/-]+$ ]] ||
  fail "the temporary directory '$temp_dir' (RUNNER_TEMP, else TMPDIR, else /tmp) must be an absolute path of letters, digits, '.', '_', '-' and '/', because ssh expands other characters in file paths"
# The checkout is the current directory, as vc_require_clean_root checks below
# against git rev-parse --show-toplevel. The check runs no git, because no git
# command may run before the masks.
checkout=$(canonical_path .) || exit
real_temp_dir=$(canonical_path "$temp_dir") || exit
if is_under "$checkout" "$real_temp_dir"; then
  fail "the temporary directory $real_temp_dir is inside the checkout $checkout; set RUNNER_TEMP to a directory outside it"
fi
# A run started below the checkout's root fails the clean-root check only after
# the key is written, so GITHUB_WORKSPACE, which holds the checkout, is checked too.
if [[ -n "${GITHUB_WORKSPACE:-}" ]]; then
  workspace=$(canonical_path "$GITHUB_WORKSPACE") || exit
  if is_under "$workspace" "$real_temp_dir"; then
    fail "the temporary directory $real_temp_dir is inside the workspace $workspace; set RUNNER_TEMP to a directory outside it"
  fi
fi
key_file=$(mktemp "$temp_dir/edgezero-deploy-key.XXXXXX") || fail "could not create a file for the deploy key"
known_hosts=$(mktemp "$temp_dir/edgezero-known-hosts.XXXXXX") || fail "could not create a file for the known hosts"
# Before any git command, so git's own messages print neither credential.
vc_init_deploy_key "$key_file"
vc_init_credentials
vc_require_clean_root

# Nothing may reach the remote from a run on another branch or commit.
[[ "${GITHUB_REF:-}" == "refs/heads/$base" ]] || fail "GITHUB_REF is ${GITHUB_REF:-}, not refs/heads/$base"
head_sha=$(git rev-parse --verify -q HEAD) || fail "could not read the checked-out HEAD"
[[ "$head_sha" == "${GITHUB_SHA:-}" ]] ||
  fail "the checked-out HEAD $head_sha is not GITHUB_SHA ${GITHUB_SHA:-}; check out the commit the run is for"

version=$(vc_check_tag "$tag" "$base") || exit
next=$(vc_next_dev_version "$version") || exit
next_core=$(vc_release_core "$next") || exit
cut=false
if vc_is_release_version "$version" && [[ -n "$changelog" ]]; then
  cut=true
  # [Unreleased] as the tagged commit had it is what the tag shipped.
  shipped=$(vc_changelog_section_at_ref "refs/tags/$tag" "$changelog" Unreleased) || exit
fi
vc_write_known_hosts "$known_hosts"

attempt=0
while :; do
  attempt=$((attempt + 1))
  commit=""
  differs=false
  tip=$(vc_branch_tip_version "$base") || exit
  read -r tip_sha base_version <<<"$tip"
  vc_is_dev_version "$base_version" ||
    fail "$base says $base_version, not a development version, so $tag cannot finish on it"
  base_core=$(vc_release_core "$base_version") || exit
  git checkout -q --detach "$tip_sha" || fail "could not check out $base at $tip_sha"
  # After a candidate of the same version, the branch already says it.
  if vc_version_gt "$next_core" "$base_core"; then
    vc_run_set_workspace_version "$next"
  fi
  if [[ "$cut" == true ]] && ! vc_changelog_has_heading "$changelog" "$version"; then
    vc_preflight_changelog "$changelog"
    current=$(vc_changelog_section "$changelog" Unreleased) || fail "could not read ## [Unreleased] from $changelog"
    # A change to [Unreleased] after the tag leaves no way to tell which of its
    # entries the tag shipped.
    if [[ "$current" == "$shipped" ]]; then
      vc_cut_changelog "$changelog" "$version" "$release_date"
    else
      differs=true
    fi
  fi
  status=0
  git diff --quiet HEAD -- || status=$?
  case "$status" in
    0) break ;;
    1) ;;
    *) fail_with "$status" "could not compare the checkout with $base's tip (git exited $status)" ;;
  esac
  git -c user.name="$user_name" -c user.email="$user_email" commit -q -a -m "Finish $tag" ||
    fail "could not commit Finish $tag"
  status=0
  vc_push_fast_forward "$key_file" "$known_hosts" HEAD "refs/heads/$base" || status=$?
  case "$status" in
    0)
      commit=$(git rev-parse --verify HEAD) || fail "could not read the pushed commit"
      break
      ;;
    3)
      ((attempt < 3)) || fail "$base moved during three attempts; re-run this run"
      notice "$base moved before the push; building Finish $tag again on its new tip"
      ;;
    *) exit "$status" ;;
  esac
done

append_output version "$version"
append_output tag "$tag"
append_output next-version "$next"
append_output commit "$commit"
if [[ "$differs" == true ]]; then
  fail "[Unreleased] at $tag differs from $base, so the run cut no changelog section. Move the entries $tag shipped under ## [$version] - $release_date in a pull request, then re-run this run."
fi
if [[ -n "$commit" ]]; then
  notice "pushed Finish $tag to $base as $commit"
else
  notice "$base already has what $tag needs; nothing was pushed"
fi
