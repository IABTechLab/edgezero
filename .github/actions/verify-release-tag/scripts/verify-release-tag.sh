#!/usr/bin/env bash
set -euo pipefail

# verify-release-tag.sh: a tag-triggered job runs it right after checkout, so
# that a mistyped or off-branch tag builds nothing. It makes the shared tag
# check: the tag is a lightweight release or candidate tag on origin, its commit
# is on the base branch and it follows the newest other tag. It writes the
# version and changes nothing. It runs in a checkout whose origin is the
# repository, and reads no Cargo.toml. The composite action passes its inputs in
# the environment.

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=../../version-core/scripts/version-lib.sh
source "$SCRIPT_DIR/../../version-core/scripts/version-lib.sh"

tag="${EDGEZERO__VERSION__TAG:-}"
base="${EDGEZERO__VERSION__BASE_BRANCH:-main}"

require_input tag "$tag"
require_input_matching base-branch "$base" "$VC_BRANCH_PATTERN"
require_cmd git
require_cmd curl
require_cmd jq
# Before any git command, so git's own messages print neither credential.
vc_init_credentials

version=$(vc_check_tag "$tag" "$base") || exit
append_output version "$version"
notice "$tag passes the release tag check"
