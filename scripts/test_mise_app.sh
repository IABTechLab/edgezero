#!/usr/bin/env bash
# End-to-end checks for the app side of the mise integration, on a copy of
# scripts/fixtures/mise-app pointed at this checkout:
#   - `edgezero tools sync --with-mise` writes the include and task lines,
#   - a path dependency includes this checkout's mise/edgezero.toml and tasks,
#   - shared tasks reject undeclared adapters, run edgezero:check and pass
#     their arguments through, but not their own EDGEZERO__TASKS__* settings,
#   - every task works on the manifest EDGEZERO_MANIFEST names, and
#     edgezero:provision works before the adapter manifest exists,
#   - edgezero:check refuses a linked app in CI, unless told to allow it,
#   - edgezero:preflight gates config changes on the diff's exit code,
#   - any TOML spelling of the manifest's adapters works,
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
unset MISE_EXPERIMENTAL CI EDGEZERO_MANIFEST EDGEZERO__TASKS__APP_CLI \
  EDGEZERO__TASKS__CHECK_EXTRA EDGEZERO__TASKS__DEPLOY_APPROVED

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
# empty diff. The CLI itself reads the manifest.
FAKE="$WORK/fake-cli"
export FAKE_LOG="$WORK/fake-log" FAKE_ENV="$WORK/fake-env" REAL_CLI="$CLI"
cat >"$FAKE" <<'SH'
#!/usr/bin/env bash
[[ "${1:-} ${2:-}" != "tools adapters" ]] || exec "$REAL_CLI" "$@"
{ printf '<%s>' "$@" && echo; } >>"$FAKE_LOG"
if [[ "${1:-} ${2:-}" == "config diff" ]]; then
  echo '-  "note": "no changes planned"'
  exit "${FAKE_DIFF_STATUS:-0}"
fi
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
check "edgezero:check runs while linked" mise run -q edgezero:check
CI=true refuse "  but not in CI" "so CI would check the local checkout" mise run -q edgezero:check
CI=true refuse "  nor does a build there" "so CI would check the local checkout" mise run -q edgezero:build axum
CI=true check "  unless it allows a link" mise run -q edgezero:check --allow-linked
check "edgezero env exports the manifest value" bash -c "[[ \$('$CLI' env --format json) == '{\"GREETING\":\"hello\"}' ]]"
refuse "preflight refuses while linked" "edgezero:link is active" mise run -q edgezero:preflight axum
CI=true check "preflight passes its own --allow-linked on in CI" mise run -q edgezero:preflight axum --allow-linked

echo "== shared tasks"
check "build passes arguments through" env EDGEZERO__TASKS__CLI="$FAKE" mise run -q edgezero:build axum -- --flag 'two words' '*'
check "  unsplit and unexpanded" last_call '<build><--adapter><axum><--flag><two words><*>'
check "build runs without arguments" env EDGEZERO__TASKS__CLI="$FAKE" mise run -q edgezero:build axum
check "  and adds none" last_call '<build><--adapter><axum>'
check "config-push uses the app's CLI" env EDGEZERO__TASKS__APP_CLI="$FAKE" mise run -q edgezero:config-push axum -- --dry-run
check "  with its arguments" last_call '<config><push><--manifest><edgezero.toml><--adapter><axum><--dry-run>'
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

extra_check() { EDGEZERO__TASKS__CHECK_EXTRA="echo run >>'$WORK/extra'" mise run -q edgezero:check; }
check "check runs the app's extra command" extra_check
check "check runs again when nothing changed" extra_check
check "  with the extra command" test "$(wc -l <"$WORK/extra")" -eq 2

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

echo "== other TOML spellings of the manifest"
cp edgezero.toml "$WORK/edgezero.toml.first"
respell() { sed "$@" "$WORK/edgezero.toml.first" >edgezero.toml; }
for spelling in 's/^\[adapters.cloudflare.adapter\]/[adapters."cloudflare".adapter]/' \
  's/^\[adapters.cloudflare.adapter\]/[ adapters . cloudflare . adapter ]/' \
  "s/^manifest = \"wrangler.toml\"/manifest = 'wrangler.toml'/"; do
  respell "$spelling"
  check "the target of $(grep -A 2 cloudflare edgezero.toml | grep "[]']")" identity
done
respell '/^\[adapters.cloudflare/,/^$/s/^/# /'
refuse "a commented adapter is not declared" "adapter 'cloudflare' is not declared" preflight 0
cp "$WORK/edgezero.toml.first" edgezero.toml
printf '[adapters.axum.build]\n' >"$WORK/no-path.toml"
no_path() { [[ "$("$CLI" tools adapters --manifest "$WORK/no-path.toml")" == $'axum\t' ]]; }
check "an adapter without its own manifest keeps its empty path" no_path
check "ids ignore case, as in the CLI" env EDGEZERO__TASKS__CLI="$FAKE" mise run -q edgezero:build Axum

echo "== EDGEZERO_MANIFEST"
mkdir env old spin
cp edgezero.toml mise-app.toml env/
cp mise-app.toml spin/
printf 'name = "env-worker"\naccount_id = "env456"\n' >env/wrangler.toml
echo 'not a manifest' >old/edgezero.toml && touch -t 202001010000 old/edgezero.toml
cat >spin/edgezero.toml <<'TOML'
[app]
name = "mise-app"

[adapters.spin.adapter]
crate = "."
manifest = "spin.toml"
TOML
printf '[package]\nname = "mise-app-adapter-spin"\nversion = "0.1.0"\nedition = "2024"\n' >spin/Cargo.toml
export EDGEZERO_MANIFEST=env/edgezero.toml
check "check validates it" mise run -q edgezero:check
EDGEZERO_MANIFEST=old/edgezero.toml refuse "  and an older one after it" "old/edgezero.toml" mise run -q edgezero:check
check "config-push gets it" env EDGEZERO__TASKS__APP_CLI="$FAKE" mise run -q edgezero:config-push cloudflare
check "  as --manifest" last_call '<config><push><--manifest><env/edgezero.toml><--adapter><cloudflare>'
check "provision gets it" env EDGEZERO__TASKS__CLI="$FAKE" mise run -q edgezero:provision cloudflare
check "  as --manifest" last_call '<provision><--manifest><env/edgezero.toml><--adapter><cloudflare>'
check "preflight compares it" preflight 0
check "  with --manifest" last_call '<config><diff><--manifest><env/edgezero.toml><--adapter><cloudflare><--exit-code>'
env_identity() { [[ "$(preflight 0 | grep '^  ')" == $'  name = "env-worker"\n  account_id = "env456"' ]]; }
check "  and prints the target next to it" env_identity
export EDGEZERO_MANIFEST=spin/edgezero.toml
refuse "check needs Spin's own manifest" "spin manifest" mise run -q edgezero:check
check "provision runs before Spin's manifest exists" mise run -q edgezero:provision spin -- --local --dry-run
unset EDGEZERO_MANIFEST
rm -rf env old spin wrangler.toml

echo "== edgezero:unlink"
cp Cargo.toml "$WORK/Cargo.toml.linked"
sed -i.bak 's/^edgezero-cli = { /edgezero-cli = { default-features = false, /' Cargo.toml && rm Cargo.toml.bak
refuse "unlink keeps an edited dependency" "edgezero-cli in Cargo.toml changed since linking" "$CLI" tools unlink
cp "$WORK/Cargo.toml.linked" Cargo.toml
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
sed -i.bak 's/^edgezero-core/  edgezero-core/' Cargo.toml && rm Cargo.toml.bak
commit "an indented dependency"
upgrade_diff() { [[ "$(mise run -q edgezero:upgrade --dry-run | grep '^+[^+]')" == "$1" ]]; }
check "upgrade moves every dependency to the newer tag" upgrade_diff "+  edgezero-core = { git = \"$GIT_CONFIG_VALUE_0\", tag = \"v1.1.0\" }
+edgezero-cli = { git = \"$GIT_CONFIG_VALUE_0\", tag = \"v1.1.0\" }"
check "  and writes nothing in a dry run" bash -c '[[ -z "$(git status --porcelain)" ]]'
sed -i.bak 's/tag = "v1.0.1"/tag = "v1.2.0-rc.1"/' Cargo.toml && rm Cargo.toml.bak
commit "a newer pre-release"
check "upgrade never picks an older tag" bash -c "mise run -q edgezero:upgrade | grep -F 'already at v1.2.0-rc.1'"
check "  and leaves the app alone" bash -c '[[ -z "$(git status --porcelain)" ]]'

echo "== Rust pinned by rust-toolchain.toml"
# The line the guide documents, on an app that stays behind EdgeZero's Rust.
rust_pin="$(grep -m 1 '^rust = { version = ' "$ROOT/docs/guide/mise-apps.md")"
printf '[toolchain]\nchannel = "1.98.1"\n' >rust-toolchain.toml
mise_rust() { mise ls --current --json rust | tr -d ' \n' | sed 's/.*"version":"\([^"]*\)".*/\1/'; }
check "without the pin, EdgeZero's Rust wins" test "$(mise_rust)" != 1.98.1
awk -v pin="$rust_pin" '{ print } $0 == "[tools]" { print pin }' mise.toml >"$WORK/mise.toml.rust"
cp "$WORK/mise.toml.rust" mise.toml
check "with it, mise uses the app's Rust" test "$(mise_rust)" == 1.98.1
# shellcheck source=../.github/actions/build-app-cli/scripts/build-app-cli.sh
action_rust="$(source "$ROOT/.github/actions/build-app-cli/scripts/build-app-cli.sh" && resolve_rust_toolchain auto "$APP" "$APP" "$ROOT")"
check "  and so do the deploy actions" test "$action_rust" == 1.98.1
check "  and tools check reports no conflict" bash -c "'$CLI' tools check | grep -E '^rust +override ' && ! '$CLI' tools check | grep toolchain-conflict"

echo "== this repository"
root_tasks() { MISE_TRUSTED_CONFIG_PATHS="$ROOT" mise -C "$ROOT" tasks ls --all --no-header >"$WORK/root-tasks"; }
check "its own tasks are listed" root_tasks
check "  including the gates" grep '^lint:sh ' "$WORK/root-tasks"
check "  but not the app tasks" bash -c "! grep '^edgezero:' '$WORK/root-tasks'"

printf '\n%d failure(s)\n' "$failures"
[[ $failures -eq 0 ]]
