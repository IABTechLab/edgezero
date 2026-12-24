#!/usr/bin/env bash
set -euo pipefail

# verify-release-tag.sh: a tag-triggered job runs it right after checkout. It
# fails unless the tag is a release or candidate tag and the workspace version in
# ./Cargo.toml equals it without its v. The composite action passes its input in
# the environment.

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=../../version-core/scripts/version-lib.sh
source "$SCRIPT_DIR/../../version-core/scripts/version-lib.sh"

tag="${EDGEZERO__VERSION__TAG:-}"
require_input tag "$tag"
version=${tag#v}
if [[ "$tag" != v* ]] || ! { vc_is_release_version "$version" || vc_is_candidate_version "$version"; }; then
  fail "'$tag' is not a release or candidate tag"
fi

[[ -f Cargo.toml ]] || fail "there is no Cargo.toml in $PWD; check out the tagged commit first"
workspace_version=$(vc_read_workspace_version <Cargo.toml) ||
  fail "Cargo.toml has no version under [workspace.package]"
[[ "$workspace_version" == "$version" ]] ||
  fail "the tag $tag does not match the workspace version $workspace_version"
