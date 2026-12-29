#!/usr/bin/env bash
# End-to-end checks for the app side of the mise integration, on a copy of
# scripts/fixtures/mise-app pointed at this checkout:
#   - `edgezero tools sync --with-mise` writes the include and task lines,
#   - a path dependency includes this checkout's mise/edgezero.toml and tasks,
#   - shared tasks reject undeclared adapters, run edgezero:check and pass
#     their arguments through, but not their own EDGEZERO__TASKS__* settings,
#   - edgezero:preflight gates config changes on the diff's exit code,
#   - edgezero:upgrade picks a newer tag and never an older one,
#   - edgezero:link / edgezero:unlink round-trip Cargo.toml and tool files.
# Needs mise and a built CLI (EDGEZERO__TASKS__CLI, default target/debug/edgezero).
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CLI="${EDGEZERO__TASKS__CLI:-$ROOT/target/debug/edgezero}"
[[ -x "$CLI" ]] || {
  echo "test_mise_app: build the CLI first (cargo build -p edgezero-cli)" >&2
  exit 1
}
WORK="$(mktemp -d "${TMPDIR:-/tmp}/edgezero-mise-app.XXXXXX")"
trap 'rm -rf -- "$WORK"' EXIT
export EDGEZERO__TASKS__CLI="$CLI" MISE_YES=1 MISE_TRUSTED_CONFIG_PATHS="$WORK"
export MISE_CEILING_PATHS="$WORK"       # never read this checkout's own mise.toml
export MISE_TASK_RUN_AUTO_INSTALL=false # the tasks here need no adapter tools
# Nothing from this machine's own mise setup, in particular no `experimental`.
export MISE_CONFIG_DIR="$WORK/mise-config" MISE_CACHE_DIR="$WORK/mise-cache"
unset MISE_EXPERIMENTAL CI EDGEZERO__TASKS__APP_CLI EDGEZERO__TASKS__CHECK_EXTRA \
  EDGEZERO__TASKS__DEPLOY_APPROVED EDGEZERO__TASKS__TRACK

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
refuse() { # name, expected message, command...
  local name="$1" message="$2"
  shift 2
  if "$@" >"$WORK/out" 2>&1; then
    fail "$name (succeeded)"
  elif ! grep -F -- "$message" "$WORK/out" >/dev/null; then
    fail "$name (failed without: $message)"
    sed 's/^/       /' "$WORK/out"
  else
    pass "$name"
  fi
}
commit() { git add -A && git -c user.name=t -c user.email=t@example.invalid commit -qm "$1"; }
last_call() { [[ "$(tail -n 1 "$FAKE_LOG")" == "$1" ]] || { tail -n 1 "$FAKE_LOG" && false; }; }

# Stands in for the CLI: records its arguments and the EDGEZERO__* names it
# receives, and answers `config diff` with a changed value that reads like an
# empty diff.
FAKE="$WORK/fake-cli"
export FAKE_LOG="$WORK/fake-log" FAKE_ENV="$WORK/fake-env"
cat >"$FAKE" <<'SH'
#!/usr/bin/env bash
if [[ "${1:-} ${2:-}" == "config diff" ]]; then
  echo '-  "note": "no changes planned"'
  exit "${FAKE_DIFF_STATUS:-0}"
fi
{ printf '<%s>' "$@" && echo; } >>"$FAKE_LOG"
compgen -e | grep '^EDGEZERO__' >"$FAKE_ENV" || true
SH
chmod +x "$FAKE"

APP="$WORK/app"
cp -R "$ROOT/scripts/fixtures/mise-app" "$APP"
cd "$APP"
git init -q && commit fixture

echo "== tools check"
check "a stale .tool-versions is out of date, not an override" bash -c "'$CLI' tools check | grep -E '^rust +older '"

echo "== tools sync --with-mise"
check "sync writes mise.toml" "$CLI" tools sync --with-mise --rust-toolchain
check "mise.toml has the include" grep -F "read_toml(path='Cargo.toml')" mise.toml
check "mise.toml has the task include" grep -F '//mise/tasks?ref=' mise.toml
check ".tool-versions keeps app tools" grep -Fx 'terraform 1.9.0' .tool-versions
check ".tool-versions gets EdgeZero's rust" grep -Fx "rust $(awk '$1 == "rust" {print $2}' "$ROOT/.tool-versions")" .tool-versions
cp mise.toml "$WORK/mise.toml.first"
"$CLI" tools sync --with-mise >/dev/null
check "a second sync changes nothing" cmp -s mise.toml "$WORK/mise.toml.first"
# The fixture does not install the bundled CLI from git; EDGEZERO__TASKS__CLI is used.
sed -i.bak '/^"cargo:https:\/\/github.com\/IABTechLab\/edgezero"/d' mise.toml && rm mise.toml.bak
commit synced

echo "== edgezero:link (path dependency: include and tasks from this checkout)"
check "link rewrites Cargo.toml" "$CLI" tools link "$ROOT"
check "Cargo.toml points at this checkout" grep -F "path = \"$ROOT/crates/edgezero-cli\"" Cargo.toml
check "the old value is kept in a marker" grep -F '# edgezero:link was { git = ' Cargo.toml
check "link refuses to run twice" bash -c "! '$CLI' tools link '$ROOT' --allow-dirty"
mise trust -q .
# spin is pinned only by the included mise/edgezero.toml.
check "the include resolves to this checkout's tools" bash -c "mise ls --current 2>/dev/null | grep -E '^spin +$(awk '$1 == "spin" {print $2}' "$ROOT/.tool-versions")'"
check "shared tasks are listed" bash -c "mise tasks ls 2>/dev/null | grep -F 'edgezero:check'"
refuse "tasks reject an undeclared adapter" "adapter 'fastly' is not declared" mise run -q edgezero:build fastly
check "edgezero:check runs" mise run -q edgezero:check
check "edgezero env exports the manifest value" bash -c "[[ \$('$CLI' env --format json) == '{\"GREETING\":\"hello\"}' ]]"
refuse "preflight refuses while linked" "edgezero:link is active" mise run -q edgezero:preflight axum

echo "== shared tasks"
check "build passes arguments through" env EDGEZERO__TASKS__CLI="$FAKE" mise run -q edgezero:build axum -- --flag 'two words' '*'
check "  unsplit and unexpanded" last_call '<build><--adapter><axum><--flag><two words><*>'
check "build runs without arguments" env EDGEZERO__TASKS__CLI="$FAKE" mise run -q edgezero:build axum
check "  and adds none" last_call '<build><--adapter><axum>'
check "config-push uses the app's CLI" env EDGEZERO__TASKS__APP_CLI="$FAKE" mise run -q edgezero:config-push axum -- --dry-run
check "  with its arguments" last_call '<config><push><--adapter><axum><--dry-run>'
with_settings() {
  env EDGEZERO__TASKS__CLI="$FAKE" EDGEZERO__TASKS__CHECK_EXTRA=true \
    EDGEZERO__STORES__KV__CACHE__NAME=cache mise run -q "$@"
}
only_app_settings() { diff "$FAKE_ENV" - <<<EDGEZERO__STORES__KV__CACHE__NAME; }
check "serve runs with task settings" with_settings edgezero:serve axum
check "  and passes on only the app's settings" only_app_settings
check "deploy runs with task settings" with_settings edgezero:deploy axum --allow-linked
check "  as the last command" last_call '<deploy><--adapter><axum>'
check "  and passes on only the app's settings" only_app_settings

echo one >first.txt && echo one >second.txt
tracked_check() {
  EDGEZERO__TASKS__CLI="$FAKE" EDGEZERO__TASKS__TRACK=first.txt,second.txt \
    EDGEZERO__TASKS__CHECK_EXTRA="touch '$WORK/extra'" mise run edgezero:check
}
check "check runs with tracked files" tracked_check
check "  and the app's extra command" test -e "$WORK/extra"
calls="$(wc -l <"$FAKE_LOG")"
check "check is skipped while they are unchanged" tracked_check
check "  without calling the CLI" test "$(wc -l <"$FAKE_LOG")" -eq "$calls"
sleep 1.1 && echo two >second.txt
check "check reruns after the second file changes" tracked_check
check "  calling the CLI" test "$(wc -l <"$FAKE_LOG")" -gt "$calls"

preflight() { # diff exit code, args...
  FAKE_DIFF_STATUS="$1" CI=true EDGEZERO__TASKS__APP_CLI="$FAKE" mise run -q edgezero:preflight cloudflare --allow-linked "${@:2}" </dev/null
}
printf 'name = "mise-app-worker"\naccount_id = "acc123"\n[vars]\nname = "not-the-worker"\n' >wrangler.toml
check "preflight passes without config changes" preflight 0
identity() { [[ "$(preflight 0 | grep '^  ')" == $'  name = "mise-app-worker"\n  account_id = "acc123"' ]]; }
check "  and prints the worker's identity" identity
refuse "preflight needs approval for config changes" "need EDGEZERO__TASKS__DEPLOY_APPROVED=1" preflight 1
check "preflight accepts --yes" preflight 1 --yes
EDGEZERO__TASKS__DEPLOY_APPROVED=1 check "preflight accepts the CI approval" preflight 1
refuse "preflight stops when the diff fails, even with --yes" "config diff failed" preflight 2 --yes
check "preflight says when it skips the diff" bash -c "mise run -q edgezero:preflight axum --allow-linked 2>&1 | grep -F 'config diff skipped'"
rm -f first.txt second.txt wrangler.toml

echo "== edgezero:unlink"
check "unlink restores" "$CLI" tools unlink
check "Cargo.toml is restored" bash -c "git diff --quiet -- Cargo.toml"
check ".tool-versions is restored" bash -c "git diff --quiet -- .tool-versions"
check "rust-toolchain.toml is restored" bash -c "git diff --quiet -- rust-toolchain.toml"
check "the backup is removed" test ! -e .edgezero/link-backup

echo "== git include and edgezero:upgrade"
# A local stand-in for the GitHub repository, holding this checkout's mise files.
mkdir "$WORK/remote" && cp -R "$ROOT/mise" "$WORK/remote/"
(cd "$WORK/remote" && git init -q && commit mise && git tag v1.0.1 && git tag v1.1.0 && git tag v1.2.0-rc.1)
ln -s remote "$WORK/remote.git"
export GIT_CONFIG_COUNT=1 GIT_CONFIG_VALUE_0=https://github.com/IABTechLab/edgezero
export GIT_CONFIG_KEY_0="url.file://$WORK/remote.insteadOf"
check "a tag dependency loads the shared tasks" bash -c "mise tasks ls | grep -F 'edgezero:upgrade'"
check "upgrade finds the newer tag" bash -c "mise run -q edgezero:upgrade --dry-run | grep -Fx '+edgezero-cli = { git = \"$GIT_CONFIG_VALUE_0\", tag = \"v1.1.0\" }'"
sed -i.bak 's/tag = "v1.0.1"/tag = "v1.2.0-rc.1"/' Cargo.toml && rm Cargo.toml.bak
commit "a newer pre-release"
check "upgrade never picks an older tag" bash -c "mise run -q edgezero:upgrade | grep -F 'already at v1.2.0-rc.1'"
check "  and leaves the app alone" bash -c '[[ -z "$(git status --porcelain)" ]]'

printf '\n%d failure(s)\n' "$failures"
[[ $failures -eq 0 ]]
