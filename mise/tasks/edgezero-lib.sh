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

# The line `edgezero tools adapters` prints for adapter $1: its id, a tab and the
# path of its own manifest, empty when unset. Fail unless $1 is declared. Like
# the CLI, ignores the case of the id.
adapter_line() {
  local adapters
  adapters="$("$EDGEZERO__TASKS__CLI" tools adapters --manifest "$EDGEZERO_MANIFEST")" || exit 1
  awk -F '\t' -v adapter="$1" '
    tolower($1) == tolower(adapter) { print; found = 1 }
    END { exit !found }
  ' <<<"$adapters" ||
    die "adapter '$1' is not declared in $EDGEZERO_MANIFEST (declared: $(cut -f 1 <<<"$adapters" | tr '\n' ' '))"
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
  adapter_line "$usage_adapter" >/dev/null
  # mise passes a variadic argument as one shell-quoted string and documents
  # eval as the way to unpack it.
  eval "extra=(${usage_args:-})"
  exec_without_settings "$cli" "$@" --adapter "$usage_adapter" ${extra[@]+"${extra[@]}"}
}

linked() { [[ -d .edgezero/link-backup ]]; }
