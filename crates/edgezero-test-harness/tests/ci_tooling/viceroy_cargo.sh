#!/bin/sh
set -eu

# One call per row; the fixture paths and the exercised arguments are tab-free.
printf '%s\t' cargo "$PWD" "${RUSTUP_TOOLCHAIN:-}" "${CARGO_HOME:-}" "${CARGO_TARGET_DIR:-}" "$@" >>"$CARGO_LOG"
printf '\n' >>"$CARGO_LOG"

has_arg() {
  needle=$1
  shift
  for arg in "$@"; do
    if [ "$needle" = "$arg" ]; then return 0; fi
  done
  return 1
}

if [ "${FAIL_COMMAND:-}" = "$1" ] && { [ -z "${FAIL_FILTER:-}" ] || has_arg "$FAIL_FILTER" "$@"; }; then
  exit 37
fi

case $1 in
  --version) echo 'cargo 1.100.1 fixture' ;;
  install)
    while [ "$1" != --root ]; do shift; done
    mkdir -p "$2/bin"
    printf '#!/bin/sh\necho "viceroy %s"\n' "${INSTALLED_VERSION:-0.23.0}" >"$2/bin/viceroy"
    chmod +x "$2/bin/viceroy"
    ;;
  test)
    count=0
    list=false
    if has_arg --list "$@"; then list=true; fi
    if [ -z "${ZERO_TESTS:-}" ]; then
      while IFS= read -r name; do
        if "$list"; then
          printf '%s: test\n' "$name"
        elif [ -z "${MISSING_PASS:-}" ] && [ "$name" != "${MISSING_NAME:-}" ]; then
          printf 'test %s ... ok\n' "$name"
          count=$((count + 1))
        fi
      done <<'TEST_NAMES'
body::tests::readiness_preserves_bytes_without_polling_the_source_again
body::tests::readiness_preserves_between_bytes_timeout_without_repolling_source
body::tests::readiness_empty_frames_yield_to_the_selection_timer
body::tests::readiness_decoder_no_output_yields_to_the_selection_timer
config::backends::timeout_tests::configured_timeout_readback_preserves_values_and_rejects_absence_or_overflow
object_store::tests::test_kv_store_concurrent_conditional_inserts_have_one_winner
object_store::tests::test_kv_store_generation_match_requires_live_item
TEST_NAMES
    fi
    if ! "$list"; then
      # Keep a positive summary even with missing sentinel passes: the guard
      # must check individual results, not just the number in the summary.
      if [ -z "${ZERO_TESTS:-}" ] && [ "$count" = 0 ]; then count=1; fi
      printf 'test result: ok. %s passed; 0 failed; 0 ignored;\n' "$count"
    fi
    ;;
  build)
    mkdir -p "$CARGO_TARGET_DIR/debug"
    printf 'repaired executable' >"$CARGO_TARGET_DIR/debug/viceroy"
    chmod +x "$CARGO_TARGET_DIR/debug/viceroy"
    if [ -n "${MUTATE_STOCK:-}" ]; then
      echo '# mutated' >>"$RUNNER_TEMP/viceroy-stock/bin/viceroy"
    fi
    ;;
  fetch) ;;
  *) exit 99 ;;
esac
