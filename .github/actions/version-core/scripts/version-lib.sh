#!/usr/bin/env bash
set -euo pipefail

# Sourced library for the release version actions: version patterns and order,
# the workspace version and its lockfiles, the changelog cut, remote git access
# with a scoped credential header, pull request lookups and the tag check.
# Sourcing it only defines functions, sets VERSION_CORE_DIR and sources
# deploy-core's common.sh; each function checks for the commands it needs.
#
# Callers often run these functions inside $(...), if or ||, where errexit is
# off, so every command that can fail stops explicitly. A failed remote lookup
# must never look like an empty answer.

VERSION_CORE_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
readonly VERSION_CORE_DIR
# shellcheck source=../../deploy-core/scripts/common.sh
source "$VERSION_CORE_DIR/../../deploy-core/scripts/common.sh"

readonly VC_RELEASE_PATTERN='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'
readonly VC_DEV_PATTERN='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)-dev$'
readonly VC_CANDIDATE_PATTERN='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)-rc\.([1-9][0-9]*)$'
# A base branch name also goes into a GitHub API query.
# shellcheck disable=SC2034  # the action scripts validate their input with it
readonly VC_BRANCH_PATTERN='^[A-Za-z0-9][A-Za-z0-9._/-]*$'
# The default author of the commits the actions make: GitHub's Actions bot.
# shellcheck disable=SC2034  # the action scripts take them as their defaults
readonly VC_DEFAULT_GIT_USER_NAME='github-actions[bot]'
# shellcheck disable=SC2034  # the action scripts take them as their defaults
readonly VC_DEFAULT_GIT_USER_EMAIL='41898282+github-actions[bot]@users.noreply.github.com'
# Tool reports, not GitHub's documentation, put GitHub's limits at about 65536
# characters for a pull request body and about 125000 for release notes, so
# the actions cap both below the smaller one.
readonly VC_BODY_LIMIT=60000
readonly VC_UNRELEASED_LINK_PATTERN='^\[Unreleased\]:[[:space:]]*([^[:space:]]+)/compare/([^[:space:]]+)\.\.\.HEAD[[:space:]]*$'

# ── Versions ──────────────────────────────────────────────────────────────────

vc_is_release_version() { [[ "$1" =~ $VC_RELEASE_PATTERN ]]; }
vc_is_dev_version() { [[ "$1" =~ $VC_DEV_PATTERN ]]; }
vc_is_candidate_version() { [[ "$1" =~ $VC_CANDIDATE_PATTERN ]]; }

vc_release_core() {
  local version="$1"
  vc_is_release_version "$version" || vc_is_dev_version "$version" || vc_is_candidate_version "$version" ||
    fail "'$version' is not a release, development or candidate version"
  printf '%s\n' "${version%%-*}"
}

# vc_numbers_gt "<a>" "<b>": compares two equally long lists of space-separated
# numbers left to right, in base 10 so a leading zero is never octal.
vc_numbers_gt() {
  local -a a b
  local i
  read -r -a a <<<"$1"
  read -r -a b <<<"$2"
  for ((i = 0; i < ${#a[@]}; i++)); do
    if ((10#${a[i]} > 10#${b[i]})); then return 0; fi
    if ((10#${a[i]} < 10#${b[i]})); then return 1; fi
  done
  return 1
}

vc_version_gt() {
  if ! vc_is_release_version "$1" || ! vc_is_release_version "$2"; then
    fail "version_gt compares release versions, not '$1' and '$2'"
  fi
  vc_numbers_gt "${1//./ }" "${2//./ }"
}

# Prints the numbers that order a release or candidate version: X Y Z, then 1 0
# for a release or 0 N for a candidate, so a candidate sorts below its release
# and candidates sort by N.
vc_semver_key() {
  local version="$1" core
  if vc_is_release_version "$version"; then
    printf '%s 1 0\n' "${version//./ }"
  elif vc_is_candidate_version "$version"; then
    core=${version%%-*}
    printf '%s 0 %s\n' "${core//./ }" "${version##*.}"
  else
    fail "'$version' is not a release or candidate version"
  fi
}

vc_semver_gt() {
  local a b
  a=$(vc_semver_key "$1") || exit
  b=$(vc_semver_key "$2") || exit
  vc_numbers_gt "$a" "$b"
}

# Follows semver.inc: from a candidate, patch gives its own release, and minor
# or major does too when the parts below are already 0.
vc_next_version() {
  local version="$1" choice="$2" candidate=false major minor patch
  case "$choice" in
    patch | minor | major) ;;
    *) fail "the version choice must be patch, minor or major, not '$choice'" ;;
  esac
  if vc_is_candidate_version "$version"; then
    candidate=true
  elif ! vc_is_release_version "$version"; then
    fail "'$version' is not a release or candidate version"
  fi
  IFS=. read -r major minor patch <<<"${version%%-*}"
  major=$((10#$major))
  minor=$((10#$minor))
  patch=$((10#$patch))
  case "$choice" in
    patch)
      if [[ "$candidate" == false ]]; then patch=$((patch + 1)); fi
      ;;
    minor)
      if [[ "$candidate" == false ]] || ((patch != 0)); then minor=$((minor + 1)); fi
      patch=0
      ;;
    major)
      if [[ "$candidate" == false ]] || ((minor != 0 || patch != 0)); then major=$((major + 1)); fi
      minor=0
      patch=0
      ;;
  esac
  printf '%s.%s.%s\n' "$major" "$minor" "$patch"
}

vc_next_dev_version() {
  local core major minor patch
  core=$(vc_release_core "$1") || exit
  IFS=. read -r major minor patch <<<"$core"
  printf '%s.%s.%s-dev\n' "$major" "$minor" "$((10#$patch + 1))"
}

# ── Workspace manifest and lockfiles ──────────────────────────────────────────

# vc_rewrite_file <file> <awk arguments...>: replaces <file> with awk's output
# through a temporary file and mv, because `sed -i` takes different arguments on
# GNU and BSD. When awk fails, <file> is untouched and awk's status is returned.
vc_rewrite_file() {
  local file="$1" temporary status=0
  shift
  temporary=$(mktemp "$file.XXXXXX") || fail "could not create a temporary file next to $file"
  # mktemp creates the file with mode 0600; copying first keeps the original mode.
  if ! cp -p -- "$file" "$temporary"; then
    rm -f -- "$temporary"
    fail "could not copy $file"
  fi
  awk "$@" "$file" >"$temporary" || status=$?
  if ((status != 0)); then
    rm -f -- "$temporary"
    return "$status"
  fi
  if ! mv -- "$temporary" "$file"; then
    rm -f -- "$temporary"
    fail "could not replace $file"
  fi
}

# Reads a manifest on stdin. It reads to the end rather than exiting at the
# match, so a writer on the other end of a pipe never gets SIGPIPE.
vc_read_workspace_version() {
  awk '
    /^\[/ { section = $0; sub(/[ \t]*(#.*)?$/, "", section); next }
    !found && section == "[workspace.package]" && /^version = "/ {
      value = $0
      sub(/^version = "/, "", value)
      sub(/".*$/, "", value)
      found = 1
    }
    END {
      if (found) print value
      exit (found ? 0 : 1)
    }'
}

vc_write_workspace_version() {
  local manifest="$1" version="$2"
  # shellcheck disable=SC2016  # an awk program; awk expands $0
  vc_rewrite_file "$manifest" -v version="$version" '
    /^\[/ { section = $0; sub(/[ \t]*(#.*)?$/, "", section) }
    !done && section == "[workspace.package]" && /^version = "[^"]*"/ {
      rest = $0
      sub(/^version = "[^"]*"/, "", rest)
      $0 = "version = \"" version "\"" rest
      done = 1
    }
    { print }
    END { exit (done ? 0 : 1) }' || fail "$manifest has no version line under [workspace.package]"
}

# Prints `cargo metadata --no-deps` for the workspace that contains <dir>.
vc_workspace_metadata() {
  require_cmd cargo
  (cd -- "$1" && cargo metadata --no-deps --format-version 1) || fail "cargo metadata failed in $1"
}

# Succeeds when the [package] section of <manifest> inherits the workspace version.
vc_manifest_inherits_version() {
  awk '
    /^\[/ { section = $0; sub(/[ \t]*(#.*)?$/, "", section); next }
    section != "[package]" { next }
    /^version\.workspace[ \t]*=[ \t]*true[ \t]*(#.*)?$/ { found = 1 }
    /^version[ \t]*=[ \t]*[{][ \t]*workspace[ \t]*=[ \t]*true[ \t]*[}][ \t]*(#.*)?$/ { found = 1 }
    END { exit (found ? 0 : 1) }' "$1"
}

# A member with a literal version, even one equal to the workspace's, would keep
# it after the write.
vc_check_inheritance() {
  local root="$1" metadata members name manifest missing=""
  metadata=$(vc_workspace_metadata "$root") || exit
  require_cmd jq
  members=$(jq -r '.packages[] | "\(.name)\t\(.manifest_path)"' <<<"$metadata") ||
    fail "could not read the members from cargo metadata in $root"
  while IFS=$'\t' read -r name manifest; do
    [[ -n "$name" ]] || continue
    vc_manifest_inherits_version "$manifest" || missing+=" $name"
  done <<<"$members"
  [[ -z "$missing" ]] ||
    fail "these members do not inherit the workspace version (version.workspace = true):$missing"
}

vc_check_members() {
  local root="$1" version="$2" metadata others
  metadata=$(vc_workspace_metadata "$root") || exit
  require_cmd jq
  others=$(jq -r --arg version "$version" \
    '[.packages[] | select(.version != $version) | "\(.name) \(.version)"] | join(", ")' <<<"$metadata") ||
    fail "could not read the member versions from cargo metadata in $root"
  [[ -z "$others" ]] || fail "these members do not report $version: $others"
}

# Succeeds when <lockfile> has a path entry for one of the space-separated
# <members>: a package record with that name and no source line.
vc_lockfile_has_member_entry() {
  awk -v members="$2" '
    BEGIN {
      RS = ""
      count = split(members, names, " ")
      for (i = 1; i <= count; i++) wanted["name = \"" names[i] "\""] = 1
    }
    {
      count = split($0, lines, "\n")
      named = 0
      sourced = 0
      for (i = 1; i <= count; i++) {
        if (lines[i] in wanted) named = 1
        if (lines[i] ~ /^source = /) sourced = 1
      }
      if (named && !sourced) found = 1
    }
    END { exit (found ? 0 : 1) }' "$1"
}

# Lockfiles without a member's path entry never change with the version, so
# they are left out without a warning.
vc_lockfile_workspaces() {
  local root="$1" metadata members lockfiles lockfile status dir dir_metadata workspace_root expected
  metadata=$(vc_workspace_metadata "$root") || exit
  require_cmd jq
  members=$(jq -r '[.packages[].name] | join(" ")' <<<"$metadata") ||
    fail "could not read the members from cargo metadata in $root"
  require_cmd git
  # Without core.quotePath=false, git prints a non-ASCII path quoted and escaped.
  lockfiles=$(git -C "$root" -c core.quotePath=false ls-files -- ':(glob)**/Cargo.lock') ||
    fail "could not list the lockfiles tracked under $root"
  while IFS= read -r lockfile; do
    [[ -n "$lockfile" ]] || continue
    # A tracked lockfile that cannot be read might be one the version changes.
    [[ -f "$root/$lockfile" && -r "$root/$lockfile" ]] ||
      fail "cannot read the tracked lockfile $lockfile"
    status=0
    vc_lockfile_has_member_entry "$root/$lockfile" "$members" || status=$?
    case "$status" in
      0) ;;
      1) continue ;;
      *) fail "could not read the tracked lockfile $lockfile" ;;
    esac
    dir=$(dirname -- "$lockfile")
    dir_metadata=$(vc_workspace_metadata "$root/$dir") || exit
    workspace_root=$(jq -r '.workspace_root' <<<"$dir_metadata") ||
      fail "could not read the workspace root from cargo metadata in $root/$dir"
    # Cargo reports the resolved path, and a temporary directory can sit behind
    # a symlink, as it does on macOS.
    workspace_root=$(canonical_path "$workspace_root") || exit
    expected=$(canonical_path "$root/$dir") || exit
    if [[ "$workspace_root" == "$expected" ]]; then
      printf '%s\n' "$dir"
    else
      warning "skipping $lockfile: not a workspace root"
    fi
  done <<<"$lockfiles"
}

vc_refresh_lockfiles() {
  local root="$1" dirs dir
  dirs=$(vc_lockfile_workspaces "$root") || exit
  require_cmd cargo
  while IFS= read -r dir; do
    [[ -n "$dir" ]] || continue
    # Not --offline: a runner with an empty Cargo home has to download what the
    # resolution reads.
    (cd -- "$root/$dir" && cargo metadata --format-version 1 >/dev/null) ||
      fail "could not refresh $dir/Cargo.lock"
  done <<<"$dirs"
}

# ── Changelog ─────────────────────────────────────────────────────────────────

# Succeeds when <file> has a line starting with `## [<heading>]`, compared as
# text so the dots in a version match only dots.
vc_changelog_has_heading() {
  awk -v heading="## [$2]" 'index($0, heading) == 1 { found = 1 } END { exit (found ? 0 : 1) }' "$1"
}

vc_preflight_changelog() {
  local file="$1" version="$2" current_version="$3" links link
  vc_changelog_has_heading "$file" Unreleased || fail "$file has no ## [Unreleased] heading"
  if vc_changelog_has_heading "$file" "$version" && [[ "$current_version" != "$version" ]]; then
    fail "$file already has ## [$version], but the workspace version is $current_version"
  fi
  links=$(awk '/^\[Unreleased\]:/' "$file") || fail "could not read $file"
  while IFS= read -r link; do
    [[ -z "$link" || "$link" =~ $VC_UNRELEASED_LINK_PATTERN ]] ||
      fail "the [Unreleased] link definition in $file must end in /compare/<ref>...HEAD: $link"
  done <<<"$links"
}

vc_cut_changelog() {
  local file="$1" version="$2" date="$3" link base="" previous=""
  # The heading exists only on a re-run, which the preflight has accepted.
  if vc_changelog_has_heading "$file" "$version"; then
    return 0
  fi
  link=$(awk '!found && /^\[Unreleased\]:/ { print; found = 1 }' "$file") || fail "could not read $file"
  if [[ -n "$link" ]]; then
    [[ "$link" =~ $VC_UNRELEASED_LINK_PATTERN ]] ||
      fail "the [Unreleased] link definition in $file must end in /compare/<ref>...HEAD: $link"
    base=${BASH_REMATCH[1]}
    previous=${BASH_REMATCH[2]}
  fi
  # The link parts reach awk through ENVIRON, because awk -v would turn their
  # backslashes into escapes.
  # shellcheck disable=SC2016  # an awk program; awk expands $0
  VC_LINK_BASE="$base" VC_LINK_PREVIOUS="$previous" vc_rewrite_file "$file" -v version="$version" -v date="$date" '
    BEGIN {
      base = ENVIRON["VC_LINK_BASE"]
      previous = ENVIRON["VC_LINK_PREVIOUS"]
    }
    !cut && index($0, "## [Unreleased]") == 1 {
      print
      print ""
      print "## [" version "] - " date
      cut = 1
      next
    }
    base != "" && !linked && /^\[Unreleased\]:/ {
      print "[Unreleased]: " base "/compare/v" version "...HEAD"
      print "[" version "]: " base "/compare/" previous "...v" version
      linked = 1
      next
    }
    { print }
    END { exit (cut ? 0 : 1) }' || fail "$file has no ## [Unreleased] heading"
}

# Prints the body under `## [<heading>]` up to the next `## [` or the first link
# definition, without leading or trailing blank lines. The definitions at the end
# of the file are not part of the last section.
vc_changelog_section() {
  awk -v heading="## [$2]" '
    index($0, "## [") == 1 {
      inside = !seen && index($0, heading) == 1
      if (inside) seen = 1
      next
    }
    !inside { next }
    /^\[[^]]+\]: / {
      inside = 0
      next
    }
    /^[ \t]*$/ {
      if (started) blanks = blanks "\n"
      next
    }
    {
      printf "%s%s\n", blanks, $0
      blanks = ""
      started = 1
    }' "$1"
}

# ── Remote access ─────────────────────────────────────────────────────────────

# The base64 value git sends as `AUTHORIZATION: basic <value>`.
vc_encoded_credential() {
  local token="${EDGEZERO__GITHUB__TOKEN:-}"
  [[ -n "$token" && "$token" != *[$'\r\n']* ]] ||
    fail "github-token must be non-empty and contain no line breaks"
  require_cmd base64
  # GNU base64 wraps long output and BSD base64 does not.
  printf '%s' "x-access-token:$token" | base64 | tr -d '\n'
}

vc_init_credentials() {
  local encoded status=0
  encoded=$(vc_encoded_credential) || exit
  printf '::add-mask::%s\n' "$EDGEZERO__GITHUB__TOKEN" "$encoded"
  require_cmd git
  # A header left by a checkout that persisted credentials would be sent
  # alongside this one. Only status 1 means git found none.
  git config --get-regexp '^http\..*extraheader$' >/dev/null || status=$?
  case "$status" in
    1) ;;
    0) fail "git already has an http extraheader configured; check out with persist-credentials: false" ;;
    *) fail "could not read the git configuration to check for an http extraheader (git exited $status)" ;;
  esac
}

# The header reaches git only through the environment of this one command, and
# only for GITHUB_SERVER_URL, so it is never in an argument or in .git/config.
vc_git() {
  local encoded server="${GITHUB_SERVER_URL:-https://github.com}"
  encoded=$(vc_encoded_credential) || exit
  require_cmd git
  GIT_CONFIG_COUNT=1 \
    GIT_CONFIG_KEY_0="http.${server%/}/.extraheader" \
    GIT_CONFIG_VALUE_0="AUTHORIZATION: basic $encoded" \
    git "$@"
}

vc_remote_version_tags() {
  local refs ref version
  refs=$(vc_git ls-remote --tags origin) || fail "could not list the tags on origin"
  while read -r _ ref; do
    [[ "$ref" == refs/tags/v* ]] || continue
    version=${ref#refs/tags/v}
    # The patterns also drop the peeled ^{} entries of annotated tags.
    if vc_is_release_version "$version" || vc_is_candidate_version "$version"; then
      printf '%s\n' "$version"
    fi
  done <<<"$refs"
}

vc_newest_release_tag() {
  local versions version newest=""
  versions=$(vc_remote_version_tags) || exit
  while IFS= read -r version; do
    vc_is_release_version "$version" || continue
    if [[ -z "$newest" ]] || vc_version_gt "$version" "$newest"; then
      newest=$version
    fi
  done <<<"$versions"
  if [[ -n "$newest" ]]; then printf '%s\n' "$newest"; fi
}

vc_newest_tag() {
  local versions version newest=""
  versions=$(vc_remote_version_tags) || exit
  while IFS= read -r version; do
    [[ -n "$version" ]] || continue
    if [[ -z "$newest" ]] || vc_semver_gt "$version" "$newest"; then
      newest=$version
    fi
  done <<<"$versions"
  if [[ -n "$newest" ]]; then printf '%s\n' "$newest"; fi
}

vc_next_candidate_number() {
  local core="$1" versions version number highest=0
  vc_is_release_version "$core" || fail "'$core' is not a release version"
  versions=$(vc_remote_version_tags) || exit
  while IFS= read -r version; do
    [[ "$version" == "$core"-rc.* ]] || continue
    number=$((10#${version##*.}))
    if ((number > highest)); then highest=$number; fi
  done <<<"$versions"
  printf '%s\n' "$((highest + 1))"
}

# vc_remote_ref_sha <ref> takes a full ref name such as refs/heads/main. A short
# name would match nothing below and read as an absent ref, which a lease treats
# as "must not exist".
vc_remote_ref_sha() {
  local ref="$1" refs
  [[ "$ref" == refs/* ]] || fail "remote_ref_sha needs a full ref name such as refs/heads/main, not '$ref'"
  refs=$(vc_git ls-remote origin "$ref") || fail "could not read $ref on origin"
  # ls-remote matches a pattern against the end of each ref, so keep only <ref>.
  awk -v ref="$ref" '$2 == ref { print $1 }' <<<"$refs"
}

# vc_tag_commit <tag>: prints the commit of refs/tags/<tag> on origin, or nothing
# when origin has no such tag. For an annotated tag, origin lists the tag object
# and, as <tag>^{}, its commit; such a tag fails.
vc_tag_commit() {
  local tag="$1" refs sha ref commit=""
  refs=$(vc_git ls-remote origin "refs/tags/$tag" "refs/tags/$tag^{}") ||
    fail "could not read the tag $tag on origin"
  while read -r sha ref; do
    case "$ref" in
      "refs/tags/$tag") commit=$sha ;;
      "refs/tags/$tag^{}") fail "$tag is an annotated tag; release and candidate tags must be lightweight" ;;
    esac
  done <<<"$refs"
  if [[ -n "$commit" ]]; then printf '%s\n' "$commit"; fi
}

vc_file_at_ref() {
  local ref="$1" path="$2"
  vc_git fetch --quiet --no-tags --depth 1 origin "$ref" || fail "could not fetch $ref from origin"
  git cat-file blob "FETCH_HEAD:$path" || fail "$ref has no $path"
}

vc_manifest_at_ref() {
  vc_file_at_ref "$1" Cargo.toml
}

# vc_changelog_section_at_ref <ref> <changelog> <heading>: vc_changelog_section
# of <changelog> as <ref> has it on origin.
vc_changelog_section_at_ref() {
  local text
  text=$(vc_file_at_ref "$1" "$2") || exit
  vc_changelog_section - "$3" <<<"$text" || fail "could not read ## [$3] from $2"
}

# vc_branch_tip_version <branch>: prints the SHA of <branch>'s tip on origin and
# the workspace version in Cargo.toml there, separated by a space. A caller that
# builds on the tip uses that SHA, so it builds on the version it checked.
vc_branch_tip_version() {
  local branch="$1" sha manifest version
  sha=$(vc_remote_ref_sha "refs/heads/$branch") || exit
  [[ -n "$sha" ]] || fail "origin has no branch $branch"
  manifest=$(vc_manifest_at_ref "$sha") || exit
  version=$(vc_read_workspace_version <<<"$manifest") ||
    fail "Cargo.toml on $branch has no version under [workspace.package]"
  printf '%s %s\n' "$sha" "$version"
}

# `git rev-list --parents` shows no parent for a commit fetched with --depth 1,
# but the commit object still names them.
vc_commit_parents() {
  local commit
  commit=$(git cat-file commit "$1") || fail "could not read commit $1"
  # The header ends at the first blank line; the message may say anything.
  awk '/^$/ { body = 1 } !body && /^parent / { print $2 }' <<<"$commit"
}

vc_push_lease() {
  local local_ref="$1" remote_ref="$2" expected_sha="$3" output status=0
  output=$(vc_git push --porcelain --force-with-lease="$remote_ref:$expected_sha" \
    origin "$local_ref:$remote_ref" 2>&1) || status=$?
  if ((status == 0)); then
    return 0
  fi
  if grep -qE '^!.*\[rejected\] \(stale info\)$' <<<"$output"; then
    return 3
  fi
  printf '%s\n' "$output" >&2
  fail "could not push $local_ref to $remote_ref on origin"
}

# vc_push_or_recover <branch> <recorded SHA> <recover>: pushes HEAD to <branch>
# with the lease on <recorded SHA>. When the lease rejects the push, it runs
# <recover> with what happened. <recover> runs in this shell and must exit.
vc_push_or_recover() {
  local branch="$1" recorded="$2" recover="$3" status=0
  vc_push_lease HEAD "refs/heads/$branch" "$recorded" || status=$?
  case "$status" in
    0) ;;
    3) "$recover" "the push to $branch was rejected" ;;
    *) exit "$status" ;;
  esac
}

# vc_push_fast_forward <local ref> <remote ref>: pushes without any force, so a
# token that may bypass the rule against non-fast-forward pushes still cannot
# rewrite <remote ref>. Returns 3, printing nothing, when <remote ref> moved
# and the push would not fast-forward it. Any other refusal, such as a
# declining hook or ruleset, prints git's output and fails.
vc_push_fast_forward() {
  local local_ref="$1" remote_ref="$2" output status=0
  [[ "$local_ref" != +* ]] || fail "push_fast_forward never forces, so '$local_ref' must not start with +"
  output=$(vc_git push --porcelain origin "$local_ref:$remote_ref" 2>&1) || status=$?
  if ((status == 0)); then
    return 0
  fi
  if grep -qE '^!.*\[rejected\] \((fetch first|non-fast-forward)\)$' <<<"$output"; then
    return 3
  fi
  printf '%s\n' "$output" >&2
  fail "could not push $local_ref to $remote_ref on origin"
}

# ── Pull requests ─────────────────────────────────────────────────────────────

# vc_require_api_success <status> <request> [response]: stops unless a
# github_api status is 0. github_api has already reported every status except 4
# and 5. A 422 names GitHub's messages from <response>.
vc_require_api_success() {
  local status="$1" request="$2" detail
  case "$status" in
    0) ;;
    4) fail "GitHub API $request returned 404" ;;
    5)
      detail=$(github_error_text <<<"${3-}")
      fail "GitHub API $request returned 422${detail:+: $detail}"
      ;;
    *) exit "$status" ;;
  esac
}

# vc_find_open_pr <branch> <base>: prints "<number> <url>" of the open PR from
# <branch> of this repository into <base>, or nothing.
vc_find_open_pr() {
  local branch="$1" base="$2" repository="${EDGEZERO__GITHUB__REPOSITORY:-}" response status=0
  require_cmd jq
  # GitHub ignores a head filter without the owner and returns every open PR.
  response=$(github_api GET "pulls?state=open&head=${repository%%/*}:$branch") || status=$?
  vc_require_api_success "$status" "GET pulls" "$response"
  jq -r --arg ref "$branch" --arg repository "$repository" --arg base "$base" '
    map(select(.head.ref == $ref and .head.repo.full_name == $repository and .base.ref == $base))
    | .[0] // empty
    | "\(.number) \(.html_url)"' <<<"$response" ||
    fail "GitHub API GET pulls returned a malformed response"
}

vc_list_release_prs() {
  local base="$1" repository="${EDGEZERO__GITHUB__REPOSITORY:-}" page=1 response status count
  require_cmd jq
  while :; do
    status=0
    response=$(github_api GET "pulls?state=open&base=$base&per_page=100&page=$page") || status=$?
    vc_require_api_success "$status" "GET pulls" "$response"
    jq -r --arg repository "$repository" '
      .[]
      | select(.head.repo.full_name == $repository and (.head.ref | startswith("release/v")))
      | "\(.number) \(.head.ref) \(.html_url)"' <<<"$response" ||
      fail "GitHub API GET pulls returned a malformed response"
    count=$(jq 'length' <<<"$response") || fail "GitHub API GET pulls returned a malformed response"
    if ((count < 100)); then
      return 0
    fi
    page=$((page + 1))
  done
}

# vc_api_json_request <what> <method> <path> <jq filter> [jq arguments...]:
# github_api <method> <path> with the JSON that <jq filter> builds from the text
# on standard input, which the filter reads as `.`. The text reaches jq on
# standard input, so a long changelog section is never a single oversized
# argument. <what> names the request in its own failures. It prints the
# response and returns github_api's status: 0, 4 for 404 or 5 for 422. Any
# other status means an ::error:: is already printed and the caller must stop
# with that status, as vc_require_api_success does.
vc_api_json_request() {
  local what="$1" method="$2" path="$3" filter="$4" request status=0
  shift 4
  require_cmd jq
  request=$(mktemp "${RUNNER_TEMP:-/tmp}/edgezero-github-request.XXXXXX") ||
    fail "could not create a file for $what"
  if ! jq -Rsc "$@" "$filter" >"$request"; then
    rm -f -- "$request"
    fail "could not build $what"
  fi
  # A subshell, so github_api's own failure still reaches the cleanup below.
  (github_api "$method" "$path" "$request") || status=$?
  rm -f -- "$request"
  return "$status"
}

# vc_cap_body <ref> <changelog>: prints the text on standard input unchanged
# when it is at most VC_BODY_LIMIT bytes. A longer text is cut after the last
# whole line that leaves room for a blank line and a line that links
# <changelog> at <ref> on GitHub for the rest, so the result never exceeds the
# limit and is the same for the same text. Bytes are counted with wc -c under
# LC_ALL=C, because ${#x} and awk's length count characters in some bash and awk
# versions and locales and bytes in others. The text goes through a file, never
# an argument, because a changelog section can be longer than one argument may
# be.
vc_cap_body() {
  local ref="$1" changelog="$2" file size server pointer budget status=0
  file=$(mktemp "${RUNNER_TEMP:-/tmp}/edgezero-body.XXXXXX") || fail "could not create a file for the text"
  # A subshell, so a failure still reaches the cleanup below.
  (
    cat >"$file" || fail "could not read the text to cap"
    size=$(LC_ALL=C wc -c <"$file" | tr -d ' ') || fail "could not measure the text to cap"
    if ((size <= VC_BODY_LIMIT)); then
      cat -- "$file" || fail "could not print the text to cap"
      exit 0
    fi
    server="${GITHUB_SERVER_URL:-https://github.com}"
    pointer="The section continues in the changelog: ${server%/}/${EDGEZERO__GITHUB__REPOSITORY:-}/blob/$ref/${changelog#./}"
    budget=$((VC_BODY_LIMIT - 2 - $(printf '%s' "$pointer" | LC_ALL=C wc -c)))
    # head keeps one byte past the budget, so a line that ends exactly at the
    # budget keeps its newline. The \001 leaves the last line unfinished in
    # every case, and sed drops it: the part of a line the cut split, or only
    # the \001.
    { LC_ALL=C head -c "$((budget + 1))" "$file" && printf '\001'; } | LC_ALL=C sed '$d' ||
      fail "could not cut the text to cap"
    printf '\n%s\n' "$pointer"
  ) || status=$?
  rm -f -- "$file"
  return "$status"
}

vc_open_pr() {
  local branch="$1" base="$2" title="$3" body="$4" response status=0
  require_cmd jq
  # shellcheck disable=SC2016  # a jq filter; jq expands $title, $head and $base
  response=$(printf '%s' "$body" | vc_api_json_request "the pull request" POST pulls \
    '{title: $title, head: $head, base: $base, body: .}' \
    --arg title "$title" --arg head "$branch" --arg base "$base") || status=$?
  if ((status == 5)); then
    github_error_text <<<"$response"
    return 5
  fi
  vc_require_api_success "$status" "POST pulls" "$response"
  jq -r '"\(.number) \(.html_url)"' <<<"$response" ||
    fail "GitHub API POST pulls returned a malformed response"
}

# vc_open_pr_or_recover <branch> <base> <title> <body> <recover>: opens the PR
# and sets the global VC_PR_URL to its URL. When GitHub answers 422, another
# run may have opened the PR first, so it runs <recover> with what happened and
# GitHub's messages. <recover> runs in this shell and must exit.
vc_open_pr_or_recover() {
  local branch="$1" recover="$5" created status=0
  created=$(vc_open_pr "$branch" "$2" "$3" "$4") || status=$?
  case "$status" in
    0) ;;
    5) "$recover" "GitHub answered 422 to opening the PR from $branch${created:+ ($created)}" ;;
    *) exit "$status" ;;
  esac
  # shellcheck disable=SC2034  # the action scripts read it
  read -r _ VC_PR_URL <<<"$created"
}

vc_update_pr_body() {
  local number="$1" body="$2" response status=0
  [[ "$number" =~ ^[1-9][0-9]*$ ]] || fail "'$number' is not a pull request number"
  response=$(printf '%s' "$body" | vc_api_json_request "the pull request" PATCH "pulls/$number" '{body: .}') ||
    status=$?
  vc_require_api_success "$status" "PATCH pulls/$number" "$response"
}

# ── The tag check ─────────────────────────────────────────────────────────────

# vc_check_tag <tag> <base>: prints the version of <tag> without its v. It fails,
# naming <tag>, unless:
# 1. <tag> is v followed by a release or candidate version. Nothing remote is
#    read before this passes.
# 2. <tag> is a lightweight tag on origin whose commit is an ancestor of the tip
#    of <base> on origin.
# 3. No other release or candidate tag on origin sorts above it.
# 4. With P the newest other tag, its version is one of the next versions after
#    P, or a candidate of one of them numbered one above that version's newest
#    candidate on origin. Without P it passes.
vc_check_tag() {
  local tag="$1" base="$2" version commit tip response compare versions other others="" newest="" \
    choice next highest number candidate expected="" list status=0 follows=false
  local fix='A repository admin can delete the tag and its release; the next release needs the right tag.'
  version=${tag#v}
  if [[ "$tag" != v* ]] || ! { vc_is_release_version "$version" || vc_is_candidate_version "$version"; }; then
    fail "'$tag' is not a release or candidate tag: v followed by X.Y.Z or X.Y.Z-rc.N"
  fi

  commit=$(vc_tag_commit "$tag") || exit
  [[ -n "$commit" ]] || fail "origin has no tag $tag"
  tip=$(vc_remote_ref_sha "refs/heads/$base") || exit
  [[ -n "$tip" ]] || fail "origin has no branch $base to check $tag against"
  require_cmd jq
  # The status is ahead or identical exactly when the first commit is an
  # ancestor of the second, so no clone needs history.
  response=$(github_api GET "compare/$commit...$tip") || status=$?
  vc_require_api_success "$status" "GET compare/$commit...$tip for $tag" "$response"
  compare=$(jq -er '.status | strings' <<<"$response") ||
    fail "GitHub API GET compare/$commit...$tip for $tag returned a malformed response"
  case "$compare" in
    ahead | identical) ;;
    *) fail "$tag is not on $base: its commit $commit is not an ancestor of $base's tip $tip (compare status: $compare)" ;;
  esac

  # Origin lists each tag once, so leaving out the version under check leaves
  # every other tag.
  versions=$(vc_remote_version_tags) || exit
  while IFS= read -r other; do
    [[ -n "$other" && "$other" != "$version" ]] || continue
    others+="$other"$'\n'
    if [[ -z "$newest" ]] || vc_semver_gt "$other" "$newest"; then
      newest=$other
    fi
  done <<<"$versions"
  if [[ -z "$newest" ]]; then
    printf '%s\n' "$version"
    return 0
  fi
  if vc_semver_gt "$newest" "$version"; then
    fail "$tag is not the newest tag on origin: v$newest sorts above it. $fix"
  fi

  for choice in patch minor major; do
    next=$(vc_next_version "$newest" "$choice") || exit
    highest=0
    while IFS= read -r other; do
      [[ "$other" == "$next"-rc.* ]] || continue
      number=$((10#${other##*.}))
      if ((number > highest)); then highest=$number; fi
    done <<<"$others"
    for candidate in "$next" "$next-rc.$((highest + 1))"; do
      if [[ "$version" == "$candidate" ]]; then follows=true; fi
      case "$expected " in
        *" v$candidate "*) ;;
        *) expected+=" v$candidate" ;;
      esac
    done
  done
  if [[ "$follows" != true ]]; then
    # " va vb vc" reads "va, vb or vc". It always has at least two entries.
    expected=${expected# }
    list=${expected% *}
    fail "$tag does not follow v$newest, the newest other tag on origin:" \
      "the next tag is one of ${list// /, } or ${expected##* }. $fix"
  fi
  printf '%s\n' "$version"
}

# ── Setting the version ───────────────────────────────────────────────────────

# vc_check_release_run <base>: the checks finish-release makes after its own
# inputs and before any git command.
vc_check_release_run() {
  require_input_matching base-branch "$1" "$VC_BRANCH_PATTERN"
  require_cmd git
  require_cmd curl
  require_cmd jq
  require_cmd cargo
  # Before any git command, so git's own messages print neither credential.
  vc_init_credentials
  vc_require_clean_root
}

# Fails unless the current directory is the root of a work tree whose tracked
# files match HEAD, because a commit made there with `commit -a` takes every
# change to a tracked file. Only status 1 from git diff means changes; any
# other failure exits with git's status.
vc_require_clean_root() {
  local top root here status=0
  require_cmd git
  top=$(git rev-parse --show-toplevel 2>/dev/null) ||
    fail "not inside a git work tree; run from the repository root of a checkout"
  root=$(canonical_path "$top") || exit
  here=$(canonical_path .) || exit
  # Two paths that both failed to resolve would otherwise compare equal.
  [[ -n "$root" && -n "$here" ]] || fail "could not resolve $top and the current directory to compare them"
  [[ "$root" == "$here" ]] || fail "run from the repository root of the checkout, $top"
  git diff --quiet HEAD -- || status=$?
  case "$status" in
    0) ;;
    1) fail "the checkout has changes to tracked files; run from a clean checkout" ;;
    *) fail_with "$status" "could not compare the checkout with HEAD (git exited $status)" ;;
  esac
}

# Runs set-workspace-version as a child without the token or the caller's
# GitHub file commands, so its `version` output cannot replace the caller's. Its
# standard output goes to standard error, so none of it reaches a caller that
# captures output.
vc_run_set_workspace_version() {
  env -u GITHUB_ENV -u GITHUB_OUTPUT -u GITHUB_PATH -u GITHUB_STATE -u GITHUB_STEP_SUMMARY \
    -u EDGEZERO__GITHUB__TOKEN \
    "$VERSION_CORE_DIR/../../set-workspace-version/scripts/set-workspace-version.sh" "$1" >&2 ||
    fail "could not set the workspace version to $1"
}

# vc_commit_version <base> <SHA> <version> <message> <author name> <author email>:
# checks out <SHA>, the tip of <base>, detached, sets the workspace version to
# <version> and commits every change as <message>. The caller pushes HEAD.
vc_commit_version() {
  local base="$1" sha="$2" version="$3" message="$4" name="$5" email="$6"
  git checkout -q --detach "$sha" || fail "could not check out $base at $sha"
  vc_run_set_workspace_version "$version"
  git -c user.name="$name" -c user.email="$email" commit -q -a -m "$message" ||
    fail "could not commit $message"
}
