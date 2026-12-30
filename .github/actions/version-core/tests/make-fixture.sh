#!/usr/bin/env bash
set -euo pipefail

# make-fixture.sh <dir>: the release version fixture. <dir>/remote.git is a bare
# remote, and <dir>/work tracks it as origin with main pushed. The work tree is
# a path-only Cargo workspace whose root and nested lockfiles come from Cargo.
# crates/beta/Cargo.lock is a copy of the root lockfile that Cargo never reads.

dir="${1:?fixture directory is required}"
repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../../.." && pwd)
mkdir -p "$dir"
dir=$(cd -- "$dir" && pwd)
work="$dir/work"

export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1

# Under asdf, cargo fails to pick a toolchain in a directory without a
# .tool-versions above it, so every clone of the fixture goes under <dir>.
cp "$repo_root/.tool-versions" "$dir/.tool-versions"

git init -q --bare -b main "$dir/remote.git"
git init -q -b main "$work"
git -C "$work" remote add origin "file://$dir/remote.git"

mkdir -p "$work/crates/alpha/src" "$work/crates/beta/src" "$work/examples/nested/src"
: >"$work/crates/alpha/src/lib.rs"
: >"$work/crates/beta/src/lib.rs"
: >"$work/examples/nested/src/lib.rs"

cat >"$work/Cargo.toml" <<'TOML'
[workspace]
members = ["crates/alpha", "crates/beta"]
exclude = ["examples/nested"]
resolver = "2"

[workspace.package]
authors = []
edition = "2021"
version = "0.1.0"

[workspace.metadata.example]
version = "0.1.0"
TOML

cat >"$work/crates/alpha/Cargo.toml" <<'TOML'
[package]
name = "alpha"
version.workspace = true
edition.workspace = true
TOML

cat >"$work/crates/beta/Cargo.toml" <<'TOML'
[package]
name = "beta"
version = { workspace = true }
edition.workspace = true

[dependencies]
alpha = { path = "../alpha" }
TOML

cat >"$work/examples/nested/Cargo.toml" <<'TOML'
[package]
name = "nested"
version = "0.1.0"
edition = "2021"

[workspace]

[dependencies]
alpha = { path = "../../crates/alpha" }
TOML

cat >"$work/CHANGELOG.md" <<'MARKDOWN'
# Changelog

## [Unreleased]

- Add the example entry.

## [0.0.9] - 2026-01-01

- Add the first entry.

[Unreleased]: https://example.invalid/compare/v0.0.9...HEAD
[0.0.9]: https://example.invalid/releases/tag/v0.0.9
MARKDOWN

(cd -- "$work" && cargo generate-lockfile --quiet)
(cd -- "$work/examples/nested" && cargo generate-lockfile --quiet)
cp "$work/Cargo.lock" "$work/crates/beta/Cargo.lock"

git -C "$work" add -A
GIT_AUTHOR_DATE=2000-01-01T00:00:00Z GIT_COMMITTER_DATE=2000-01-01T00:00:00Z \
  git -C "$work" -c core.hooksPath=/dev/null -c user.name=Test -c user.email=test@example.com \
  -c commit.gpgsign=false commit -qm seed
git -C "$work" push -q -u origin main
