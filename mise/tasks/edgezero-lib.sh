# shellcheck shell=bash
# Helpers for the shared edgezero:* tasks. Sourced, not run; not executable,
# so mise does not list it as a task. macOS runs these under bash 3.2 with BSD
# tools, so no GNU-only sed or awk, and no bare expansion of an empty array.

# The CLI that owns the app's typed config (config push/diff), or the bundled one.
EDGEZERO__TASKS__CLI="${EDGEZERO__TASKS__CLI:-edgezero}"
EDGEZERO__TASKS__APP_CLI="${EDGEZERO__TASKS__APP_CLI:-$EDGEZERO__TASKS__CLI}"
# build, serve and deploy read this variable themselves; the other commands
# need it as --manifest.
EDGEZERO_MANIFEST="${EDGEZERO_MANIFEST:-edgezero.toml}"

die() {
  printf 'edgezero: %s\n' "$*" >&2
  exit 1
}

# Adapters the manifest declares, one per line: the id in any
# [adapters.<id>] or [adapters.<id>.<section>] header.
declared_adapters() {
  [[ -f "$EDGEZERO_MANIFEST" ]] || die "no $EDGEZERO_MANIFEST in $(pwd)"
  sed -n 's/^[[:space:]]*\[adapters\.\([A-Za-z0-9_-]*\)[].].*/\1/p' "$EDGEZERO_MANIFEST" | LC_ALL=C sort -u
}

# Fail unless the manifest declares adapter $1.
require_adapter() {
  local adapter="$1" declared
  declared="$(declared_adapters)"
  if ! grep -Fx -- "$adapter" >/dev/null <<<"$declared"; then
    die "adapter '$adapter' is not declared in $EDGEZERO_MANIFEST (declared: $(tr '\n' ' ' <<<"$declared"))"
  fi
}

# Replace this task with a command, without the tasks' own settings: the CLI
# passes EDGEZERO__* variables on to the app (`edgezero serve` for Spin does).
exec_without_settings() {
  unset "${!EDGEZERO__TASKS__@}"
  exec "$@"
}

# Replace this task with: <cli> <subcommand...> --adapter <adapter> [args...]
run_for_adapter() {
  local cli="$1" extra=()
  shift
  # shellcheck disable=SC2154 # usage_* variables come from the task's #USAGE spec
  require_adapter "$usage_adapter"
  # mise passes a variadic argument as one shell-quoted string and documents
  # eval as the way to unpack it.
  eval "extra=(${usage_args:-})"
  exec_without_settings "$cli" "$@" --adapter "$usage_adapter" ${extra[@]+"${extra[@]}"}
}

# The adapter's own manifest, from [adapters.<id>.adapter]; empty when unset.
# Like the CLI, relative to the directory of $EDGEZERO_MANIFEST.
adapter_manifest() {
  local path root
  path="$(awk -v header="[adapters.$1.adapter]" '
    /^[[:space:]]*\[/ { inside = ($1 == header); next }
    inside
  ' "$EDGEZERO_MANIFEST" | sed -n 's/^[[:space:]]*manifest[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p')"
  root="$(dirname "$EDGEZERO_MANIFEST")"
  if [[ -n "$path" && "$path" != /* && "$root" != . ]]; then
    path="$root/$path"
  fi
  printf '%s\n' "$path"
}

linked() { [[ -d .edgezero/link-backup ]]; }
