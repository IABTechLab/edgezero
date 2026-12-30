#!/usr/bin/env bash
set -euo pipefail

# set-workspace-version.sh <version>: sets the workspace version of the
# repository in the current directory and refreshes its lockfiles. It never reads
# or writes a changelog. The composite action passes the version in the
# environment instead of as an argument.

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=../../version-core/scripts/version-lib.sh
source "$SCRIPT_DIR/../../version-core/scripts/version-lib.sh"

(($# <= 1)) || fail "usage: set-workspace-version.sh <version>"
version="${1-${EDGEZERO__VERSION__VERSION:-}}"

[[ -f Cargo.toml ]] || fail "no Cargo.toml here; run from the repository root"
vc_is_release_version "$version" || vc_is_dev_version "$version" || vc_is_candidate_version "$version" ||
  fail "'$version' is not a release, development or candidate version"

# A command missing after the write would leave the tree half changed.
require_cmd cargo
require_cmd git
require_cmd jq
require_cmd realpath
# The lockfiles to refresh come from git, which is first asked after the write.
[[ "$(git rev-parse --is-inside-work-tree 2>/dev/null)" == true ]] ||
  fail "not inside a git work tree; run from the repository root of a checkout"

current=$(vc_read_workspace_version <Cargo.toml) ||
  fail "Cargo.toml has no version under [workspace.package]"
vc_check_inheritance .
vc_check_members . "$current"

vc_write_workspace_version Cargo.toml "$version"
vc_check_members . "$version"
vc_refresh_lockfiles .

append_output version "$version"
