#!/usr/bin/env bash
# End-to-end checks for the app side of the mise integration, on a copy of
# scripts/fixtures/mise-app pointed at this checkout:
#   - `edgezero tools sync --with-mise` writes the include and task lines,
#   - a path dependency includes this checkout's mise/edgezero.toml and tasks,
#   - shared tasks reject undeclared adapters and run edgezero:check,
#   - edgezero:link / edgezero:unlink round-trip Cargo.toml and tool files.
# Needs mise and a built CLI (EDGEZERO_CLI, default target/debug/edgezero).
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CLI="${EDGEZERO_CLI:-$ROOT/target/debug/edgezero}"
[[ -x "$CLI" ]] || {
  echo "test_mise_app: build the CLI first (cargo build -p edgezero-cli)" >&2
  exit 1
}
WORK="$(mktemp -d "${TMPDIR:-/tmp}/edgezero-mise-app.XXXXXX")"
trap 'rm -rf -- "$WORK"' EXIT
export EDGEZERO_CLI="$CLI" MISE_YES=1 MISE_TRUSTED_CONFIG_PATHS="$WORK"
export MISE_CEILING_PATHS="$WORK" # never read this checkout's own mise.toml

failures=0
pass() { printf '  ok   %s\n' "$1"; }
fail() {
  printf '  FAIL %s\n' "$1"
  failures=$((failures + 1))
}
check() { # name, command...
  local name="$1"
  shift
  if "$@" >"$WORK/out" 2>&1; then pass "$name"; else
    fail "$name"
    sed 's/^/       /' "$WORK/out"
  fi
}
refuse() { # name, command...
  local name="$1"
  shift
  if "$@" >"$WORK/out" 2>&1; then fail "$name (succeeded)"; else pass "$name"; fi
}

APP="$WORK/app"
cp -R "$ROOT/scripts/fixtures/mise-app" "$APP"
cd "$APP"
git init -q && git add -A && git -c user.name=t -c user.email=t@example.invalid commit -qm fixture

echo "== tools sync --with-mise"
check "sync writes mise.toml" "$CLI" tools sync --with-mise --rust-toolchain
check "mise.toml has the include" grep -F "read_toml(path='Cargo.toml')" mise.toml
check "mise.toml has the task include" grep -F '//mise/tasks?ref=' mise.toml
check ".tool-versions keeps app tools" grep -Fx 'terraform 1.9.0' .tool-versions
check ".tool-versions gets EdgeZero's rust" grep -Fx "rust $(awk '$1 == "rust" {print $2}' "$ROOT/.tool-versions")" .tool-versions
cp mise.toml "$WORK/mise.toml.first"
"$CLI" tools sync --with-mise >/dev/null
check "a second sync changes nothing" cmp -s mise.toml "$WORK/mise.toml.first"
# The fixture does not install the bundled CLI from git; EDGEZERO_CLI is used.
sed -i.bak '/^"cargo:https:\/\/github.com\/IABTechLab\/edgezero"/d' mise.toml && rm mise.toml.bak
git add -A && git -c user.name=t -c user.email=t@example.invalid commit -qm synced

echo "== edgezero:link (path dependency: include and tasks from this checkout)"
check "link rewrites Cargo.toml" "$CLI" tools link "$ROOT"
check "Cargo.toml points at this checkout" grep -F "path = \"$ROOT/crates/edgezero-cli\"" Cargo.toml
check "the old value is kept in a marker" grep -F '# edgezero:link was { git = ' Cargo.toml
check "link refuses to run twice" bash -c "! '$CLI' tools link '$ROOT' --allow-dirty"
mise trust -q .
# spin is pinned only by the included mise/edgezero.toml.
check "the include resolves to this checkout's tools" bash -c "mise ls --current 2>/dev/null | grep -E '^spin +$(awk '$1 == "spin" {print $2}' "$ROOT/.tool-versions")'"
check "shared tasks are listed" bash -c "mise tasks ls 2>/dev/null | grep -F 'edgezero:check'"
refuse "tasks reject an undeclared adapter" mise run -q edgezero:build fastly
check "edgezero:check runs" mise run -q edgezero:check
check "edgezero env exports the manifest value" bash -c "[[ \$('$CLI' env --format json) == '{\"GREETING\":\"hello\"}' ]]"
refuse "preflight refuses while linked" mise run -q edgezero:preflight axum

echo "== edgezero:unlink"
check "unlink restores" "$CLI" tools unlink
check "Cargo.toml is restored" bash -c "git diff --quiet -- Cargo.toml"
check ".tool-versions is restored" bash -c "git diff --quiet -- .tool-versions"
check "rust-toolchain.toml is restored" bash -c "git diff --quiet -- rust-toolchain.toml"
check "the backup is removed" test ! -e .edgezero/link-backup

printf '\n%d failure(s)\n' "$failures"
[[ $failures -eq 0 ]]
