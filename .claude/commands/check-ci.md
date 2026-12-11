Run the primary Rust gates locally before pushing, then the standalone integration harness. Report each actual result:

1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`
3. `cargo test --workspace --all-targets`
4. `cargo test -p edgezero-core --doc`
5. `cargo check --workspace --all-targets --features "fastly cloudflare spin"`
6. `cargo check -p edgezero-adapter-spin --target wasm32-wasip2 --features spin`

Then run the integration harness, which has its own workspace and lockfile:
`cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml`.

Use `scripts/run_tests.sh` for the complete prescribed suite, including excluded
demo/generated workspaces and target feature matrices. Set `VICEROY_BIN` to the repaired
Viceroy built per `patches/viceroy/README.md` first; the pinned stock release cannot pass
the Fastly suite. Runtime and hosted
qualification have separate gates in `crates/edgezero-test-harness/SUITES.md`.
Retain every failed attempt; a partial or retried pass is not a complete-suite pass.
