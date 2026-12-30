#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

command -v cargo >/dev/null 2>&1 || {
  echo "cargo is required but was not found in PATH" >&2
  exit 1
}

command -v rustup >/dev/null 2>&1 || {
  echo "rustup is required to verify the wasm32-wasip1 / wasm32-wasip2 targets" >&2
  exit 1
}

for target in wasm32-unknown-unknown wasm32-wasip1 wasm32-wasip2; do
  if ! rustup target list --installed | grep -Fx "$target" >/dev/null; then
    echo "$target target is not installed. Run 'rustup target add $target' before re-running this script." >&2
    exit 1
  fi
done

if [[ -z "${VICEROY_BIN:-}" || ! -x "$VICEROY_BIN" ]]; then
  echo "VICEROY_BIN must name the repaired Viceroy built per patches/viceroy/README.md; the pinned stock runtime lacks hostcalls the Fastly suite asserts" >&2
  exit 1
fi

for tool in python3 node shellcheck; do
  command -v "$tool" >/dev/null || {
    echo "$tool is required to run the host tests" >&2
    exit 1
  }
done

section() {
  printf '\n==> %s\n' "$1"
}

# Keep these commands in host-tests order. The harness checks each block
# against its workflow step, including the matrix, environment and directory.
section "all: Fetch dependencies (locked)"
cargo fetch --locked
cargo fetch --locked --manifest-path examples/app-demo/Cargo.toml
cargo fetch --locked --manifest-path examples/geo-kv-prototype/Cargo.toml
cargo fetch --locked --manifest-path examples/geo-spin-loader/Cargo.toml
cargo fetch --locked --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml
cargo fetch --locked --manifest-path crates/edgezero-test-harness/Cargo.toml
cargo fetch --locked --manifest-path crates/edgezero-test-harness/fixtures/request-fidelity/Cargo.toml

section "workspace,cli: Build native test harness"
target="${CARGO_TARGET_DIR:-$ROOT_DIR/crates/edgezero-test-harness/target}"
if [[ "$target" != /* ]]; then target="$ROOT_DIR/$target"; fi
cargo build --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml --target-dir "$target"
export EDGEZERO_TEST_HARNESS_BIN="$target/debug/edgezero-test-harness"

section "workspace: Repository dependency and forwarding checks"
CARGO_NET_OFFLINE=true scripts/test_integration.sh check

section "workspace: Outbound evidence tool contracts"
"$EDGEZERO_TEST_HARNESS_BIN" acceptance --manifest
"$EDGEZERO_TEST_HARNESS_BIN" acceptance --coverage

section "workspace: Build strict public API documentation"
(
  export RUSTDOCFLAGS="-D warnings"
  cargo doc --offline --locked --workspace --all-features --no-deps
)

section "workspace: Shared dependency pins agree"
./scripts/check_shared_dep_pins.sh

section "cli: Nested AppConfig audit"
cargo run -q --bin check_no_nested_app_config --features nested-app-config-check -- examples/app-demo crates/edgezero-cli/src/templates

section "cli: Nested AppConfig checker tests"
cargo test -p edgezero-cli --features nested-app-config-check --bin check_no_nested_app_config

section "cli: Check standalone CLI feature combinations"
cargo check -p edgezero-cli --bin check_no_nested_app_config --no-default-features --features nested-app-config-check
cargo clippy -p edgezero-cli --lib --no-default-features -- -D warnings
cargo clippy -p edgezero-cli --bin check_no_nested_app_config --no-default-features --features nested-app-config-check -- -D warnings
cargo clippy -p edgezero-cli --all-targets --no-default-features --features cli -- -D warnings

section "workspace: ShellCheck helper scripts"
shellcheck -x --severity=warning scripts/*.sh

section "workspace: Lifecycle fixture host tests"
scripts/run_test_nonzero.sh outbound_evidence_assembly_retains_case_counts_and_hashes cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml outbound_evidence_assembly_retains_case_counts_and_hashes
cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml
cargo test --locked --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml -p fixture-core --features qualification
cargo test --locked --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml -p fixture-core --features qualification,native-body-witness
cargo test --locked --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml -p fixture-axum --features progress --bin fixture-axum-outbound-progress

section "workspace: Run production hosting subprocess tests"
scripts/run_test_nonzero.sh both_signals_stop_idle_processes cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features axum,test-utils --test production_hosting

section "workspace: Check portable production handlers on WASM"
for target in wasm32-wasip1 wasm32-wasip2 wasm32-unknown-unknown; do
  cargo check --offline --locked -p edgezero-core --test production_handlers --target "$target"
done

section "workspace: Shared outbound policy contracts"
scripts/run_test_nonzero.sh --inventory unit/core cargo test --offline --locked -p edgezero-core --features test-utils --lib

section "axum: Run Axum integration suite"
CARGO_NET_OFFLINE=true ./scripts/test_integration.sh --adapter axum --suite ci

section "workspace: Check opt-in lifecycle qualification fixtures"
(
  export EDGEZERO_QUALIFICATION_ARTIFACT="0000000000000000000000000000000000000000000000000000000000000000"
  export EDGEZERO_QUALIFICATION_REVISION="0000000000000000000000000000000000000000"
  cargo check --locked --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml -p fixture-axum --features qualification
  cargo check --locked --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml -p fixture-fastly --features qualification --bin fixture-fastly-qualification --target wasm32-wasip1
  cargo check --locked --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml -p fixture-cloudflare --features qualification --target wasm32-unknown-unknown
  cargo check --locked --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml -p fixture-cloudflare --features records --target wasm32-unknown-unknown
  cargo check --locked --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml -p fixture-spin --features qualification --target wasm32-wasip2
)

section "workspace: Test app-config refusal without compiled implementation"
cargo test -p edgezero-core --lib runtime_approved_diagnostic_tracks_compiled_availability

section "workspace: Run workspace tests"
cargo test --workspace --all-targets

section "workspace: Core doctests"
cargo test -p edgezero-core --doc

section "workspace: Immutable core Geo outcome"
scripts/run_test_nonzero.sh geo_owned_outcome_survives_public_request_mutation cargo test --offline --locked -p edgezero-core --lib geo_

section "workspace: Native Geo disabled implementation and policy unit contracts"
scripts/run_test_nonzero.sh geo_protected_policy_reuses_network_bounds cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features axum --lib geo::
scripts/run_test_nonzero.sh geo_unavailable_selection_fails_before_runner_resources cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features axum --lib geo_

section "workspace: Native Geo supplied-provider unit contract without built-in"
scripts/run_test_nonzero.sh source_admission_precedes_header_inspection_and_provider_calls cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features axum --lib source_admission_precedes_header_inspection_and_provider_calls

section "workspace: Native Geo enabled implementation and managed dispatch unit contracts"
scripts/run_test_nonzero.sh geo_cloudfront_parsing_matches_spec cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features geo-cloudfront --lib geo::
scripts/run_test_nonzero.sh geo_managed_resolution_runs_once_from_owned_ingress cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features geo-cloudfront --lib geo_
cargo test --offline --locked -p edgezero-adapter-axum --features geo-cloudfront --lib service::tests

section "workspace: Native Geo disabled built-in hosting (loopback only)"
scripts/run_test_nonzero.sh geo_hosting_rejects_unavailable_cloudfront cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features axum,test-utils --test production_hosting geo_hosting_rejects_unavailable_cloudfront

section "workspace: Native Geo supplied provider without built-in (loopback only)"
for sentinel in geo_hosting_supplied_provider_without_builtin geo_hosting_default_off_untrusted_supplied_and_failure_stay_outcomes geo_hosting_reserved_identity_never_initializes_or_listens; do
  scripts/run_test_nonzero.sh "$sentinel" cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features axum,test-utils --test production_hosting "$sentinel"
done

section "workspace: Native Geo real-peer hosting (loopback only)"
sentinels=$(printf '%s\n' geo_hosting_proves_real_peer_and_shared_outcome geo_hosting_default_off_untrusted_supplied_and_failure_stay_outcomes geo_hosting_reserved_identity_never_initializes_or_listens)
scripts/run_test_nonzero.sh "$sentinels" cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features geo-cloudfront,test-utils --test production_hosting geo_hosting
json_sentinels=$(printf '%s\n' native_default_errors_json_cap_and_logs_keep_sentinels_private native_custom_renderer_keeps_ownership_but_framework_json_parse_text_stays_fixed)
scripts/run_test_nonzero.sh "$json_sentinels" cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features geo-cloudfront,test-utils --test production_hosting json

section "workspace: Portable KV Geo and managed listener (loopback only)"
cargo fmt --manifest-path examples/geo-kv-prototype/Cargo.toml -- --check
cargo clippy --offline --locked --manifest-path examples/geo-kv-prototype/Cargo.toml --all-targets --all-features -- -D warnings
cargo test --offline --locked --manifest-path examples/geo-kv-prototype/Cargo.toml
cargo test --offline --locked --manifest-path examples/geo-kv-prototype/Cargo.toml --all-features
scripts/run_test_nonzero.sh conflicting_rebuild_keeps_the_existing_pin_readable cargo test --offline --locked -p edgezero-core --features geo-kv-build --lib geo::kv
scripts/run_test_nonzero.sh geo_kv_manifest_defaults_and_overrides_require_usable_forwarding cargo test --offline --locked -p edgezero-adapter-axum --features geo-kv --lib geo_kv_manifest_defaults_and_overrides_require_usable_forwarding
cargo check --offline --locked -p edgezero-core --no-default-features --features geo-kv --target wasm32-unknown-unknown
scripts/run_test_nonzero.sh kv_geo_listener_checks_reader_provenance_and_pinned_objects cargo test --offline --locked -p edgezero-adapter-axum --features geo-kv,geo-cloudfront,test-utils --test production_hosting kv_geo

section "workspace: Spin KV operator loader"
cargo fmt --manifest-path examples/geo-spin-loader/Cargo.toml -- --check
cargo clippy --offline --locked --manifest-path examples/geo-spin-loader/Cargo.toml --all-targets -- -D warnings
cargo test --offline --locked --manifest-path examples/geo-spin-loader/Cargo.toml
cargo check --offline --locked --manifest-path examples/geo-spin-loader/Cargo.toml --target wasm32-wasip2
python3 -m unittest discover -s examples/geo-spin-loader -p test_load.py

section "workspace: Native Geo public examples"
cargo test --offline --locked -p edgezero-adapter-axum --features geo-cloudfront --doc

section "workspace: Native AWS provider and startup contracts (loopback only)"
cargo test --offline --locked -p edgezero-store-aws --no-default-features --features appconfig-agent --lib
cargo test --offline --locked -p edgezero-store-aws --no-default-features --features secrets-manager --lib
cargo test --offline --locked -p edgezero-store-aws --no-default-features --features dynamodb-kv --lib
cargo test --offline --locked -p edgezero-store-aws --all-features --lib
scripts/run_test_nonzero.sh production_runner_loads_envelope_and_real_sdk_secret_before_serving_mixed_stores cargo test --offline --locked -p edgezero-adapter-axum --features aws-stores,test-utils --test native_aws_startup

section "workspace: Axum native AWS store unit tests (loopback only)"
scripts/run_test_nonzero.sh 'dynamodb_local_ready_and_non_send_deferred_sources_validate_without_polling
dynamodb_only_needs_no_local_root_and_checks_actual_feature
development_capture_refuses_binding_locator_without_consulting_its_value
strict_secret_selection_rejects_aliases_but_accepts_a_supplied_id
real_env_entrypoint_captures_named_tokens_and_rejects_non_unicode_inputs
secret_namespace_limits_are_checked_before_preparation' \
  cargo test --offline --locked -p edgezero-adapter-axum --features aws-stores,aws-dynamodb --lib

section "workspace: Native celld independent provider and startup contracts (loopback only)"
scripts/run_test_nonzero.sh settings_and_limits_reject_unknown_or_mixed_fields cargo test --offline --locked -p edgezero-store-celld --no-default-features --lib
scripts/run_test_nonzero.sh public_setup_is_probe_free_and_runtime_deadlines_are_fresh cargo test --offline --locked -p edgezero-store-celld --no-default-features --features kv --lib
scripts/run_test_nonzero.sh public_setup_is_probe_free_and_runtime_deadlines_are_fresh cargo test --offline --locked -p edgezero-store-celld --all-features --lib
scripts/run_test_nonzero.sh provider_policy_sources_and_mapping_counters_are_independent cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features native-bindings --lib
scripts/run_test_nonzero.sh public_runner_prepares_without_probe_and_initializer_reads_live_kv cargo test --offline --locked -p edgezero-adapter-axum --features celld-kv,test-utils --test native_celld_startup
mixed_sentinels=$'sessions_select_actual_aws_celld_and_mixed_variants\nproduction_runner_loads_envelope_and_real_sdk_secret_before_serving_mixed_stores\npublic_runner_prepares_without_probe_and_initializer_reads_live_kv'
scripts/run_test_nonzero.sh "$mixed_sentinels" cargo test --offline --locked -p edgezero-adapter-axum --features aws-stores,aws-dynamodb,celld-kv,test-utils --lib --test native_aws_startup --test native_celld_startup

section "cli: Bundled demo logging and fallback TCP contracts"
scripts/run_test_nonzero.sh --include-ignored demo_fallbacks_enforce_body_cap_over_tcp cargo test --offline --locked -p edgezero-cli --features demo-example --test demo_logging

section "cli: Run EdgeZero CLI tests"
cargo test -p edgezero-cli --all-targets

section "cli: Adapter CLI dispatch tests"
cargo test -p edgezero-adapter-axum -p edgezero-adapter-cloudflare -p edgezero-adapter-fastly -p edgezero-adapter-spin --all-targets --no-default-features --features cli

section "workspace: Verify exact outbound capability matrices"
scripts/run_test_nonzero.sh adapter_capability_matrix_matches_contracts cargo test --offline --locked -p edgezero-adapter-axum --no-default-features --features cli --lib adapter_capability_matrix_matches_contracts
scripts/run_test_nonzero.sh adapter_capability_matrix_matches_contracts cargo test --offline --locked -p edgezero-adapter-cloudflare --no-default-features --features cli --lib adapter_capability_matrix_matches_contracts
scripts/run_test_nonzero.sh adapter_capability_matrix_matches_contracts cargo test --offline --locked -p edgezero-adapter-fastly --no-default-features --features cli --lib adapter_capability_matrix_matches_contracts
scripts/run_test_nonzero.sh adapter_capability_matrix_matches_contracts cargo test --offline --locked -p edgezero-adapter-spin --no-default-features --features cli --lib adapter_capability_matrix_matches_contracts

section "workspace: Cloudflare native bounded secret tests"
scripts/run_test_nonzero.sh bounded_secret_read_uses_injected_clock cargo test --offline --locked -p edgezero-adapter-cloudflare --features cloudflare --test secret_store_bounded

section "workspace: Check feature compilation"
cargo check --workspace --all-targets --features "fastly cloudflare spin"

section "workspace: Check native adapter feature matrices"
"$EDGEZERO_TEST_HARNESS_BIN" check feature-matrix

section "cli: Generated native AWS startup (loopback only)"
(
  export EDGEZERO_GENERATED_TEST_TARGET_DIR="$ROOT_DIR/target"
  scripts/run_test_nonzero.sh --ignored generated_cli_build_features_and_native_aws_startup_are_proven_together cargo test --offline --locked -p edgezero-cli --test native_store_generated_proof
)

section "cli: Generated native DynamoDB KV (loopback only)"
(
  export EDGEZERO_GENERATED_TEST_TARGET_DIR="$ROOT_DIR/target"
  scripts/run_test_nonzero.sh --ignored generated_cli_default_off_and_enabled_dynamodb_crud_list_ttl_restart cargo test --offline --locked -p edgezero-cli --test dynamodb_generated_proof
)

section "cli: Generated native celld startup and KV (deterministic loopback fixture)"
(
  export EDGEZERO_GENERATED_TEST_TARGET_DIR="$ROOT_DIR/target"
  scripts/run_test_nonzero.sh --ignored generated_celld_default_off_kv_restart cargo test --offline --locked -p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum --test celld_generated_proof generated_celld_default_off_kv_restart
)

section "cli: EdgeZero store service tests"
node --test services/celld-store/test/*.test.mjs

section "cli: Verify generated project builds and fallback TCP policy"
scripts/run_test_nonzero.sh --ignored generated_workspace_compiles cargo test --offline --locked -p edgezero-cli --test generated_project_builds

section "app-demo: Run app-demo workspace tests"
(
  cd examples/app-demo
  cargo test --locked --workspace --all-targets
)

section "app-demo: Check app-demo wasm targets"
(
  cd examples/app-demo
  cargo check --locked -p app-demo-adapter-cloudflare --target wasm32-unknown-unknown --no-default-features --features cloudflare
  cargo check --locked -p app-demo-adapter-fastly --target wasm32-wasip1 --no-default-features --features fastly
  cargo check --locked -p app-demo-adapter-spin --target wasm32-wasip2 --no-default-features --features spin
)

section "Additional local checks"
cargo check --offline --locked -p edgezero-cli --lib --no-default-features --features cli
cargo test -p edgezero-adapter-fastly --no-default-features --features cli
scripts/test_integration.sh --adapter fastly --suite ci
scripts/test_integration.sh --adapter cloudflare --suite ci
scripts/test_integration.sh --adapter spin --suite ci

echo "All tests completed successfully."
