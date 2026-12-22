# shellcheck shell=bash
# Helpers for the shared edgezero:* tasks. Sourced, not run; not executable,
# so mise does not list it as a task.

# The CLI that owns the app's typed config (config push/diff), or the bundled one.
EDGEZERO_CLI="${EDGEZERO_CLI:-edgezero}"
EDGEZERO_APP_CLI="${EDGEZERO_APP_CLI:-$EDGEZERO_CLI}"
EDGEZERO_MANIFEST="${EDGEZERO_MANIFEST:-edgezero.toml}"

die() {
  printf 'edgezero: %s\n' "$*" >&2
  exit 1
}

# Adapters the manifest declares, one per line.
declared_adapters() {
  [[ -f "$EDGEZERO_MANIFEST" ]] || die "no $EDGEZERO_MANIFEST in $(pwd)"
  sed -n 's/^\[adapters\.\([A-Za-z0-9_-]*\)\]$/\1/p' "$EDGEZERO_MANIFEST" | LC_ALL=C sort -u
}

# Fail unless the manifest declares adapter $1.
require_adapter() {
  local adapter="$1" declared
  declared="$(declared_adapters)"
  if ! grep -Fx -- "$adapter" >/dev/null <<<"$declared"; then
    die "adapter '$adapter' is not declared in $EDGEZERO_MANIFEST (declared: $(tr '\n' ' ' <<<"$declared"))"
  fi
}

linked() { [[ -d .edgezero/link-backup ]]; }
