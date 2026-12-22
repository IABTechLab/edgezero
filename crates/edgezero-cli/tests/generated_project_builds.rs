//! Opt-in integration test: a freshly scaffolded project compiles.
//!
//! Ignored by default — it runs `cargo check` on a generated workspace
//! (host plus each adapter's wasm target), which recompiles the edgezero
//! stack and may fetch crates (minutes, not milliseconds). The fast
//! `generator` unit tests assert that the scaffold resolves edgezero crates
//! to local path dependencies; this test additionally proves the generated
//! workspace — the CLI crate that imports `edgezero_cli`, and the
//! target-gated adapter entrypoints — compiles end to end.
//!
//! Run it explicitly (and in CI):
//!
//! ```sh
//! cargo test -p edgezero-cli --test generated_project_builds -- --ignored
//! ```

#[cfg(test)]
#[path = "support/fallback_tcp.rs"]
mod fallback_tcp;

#[cfg(test)]
#[expect(
    clippy::disallowed_methods,
    reason = "test harness runs `cargo` with inherited stdio to show build output; the `--format json` stdout policy does not apply"
)]
mod tests {
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitStatus, Stdio};

    fn require_listed_test(output: &str, sentinel: &str) -> Result<(), String> {
        let tests: Vec<_> = output
            .lines()
            .filter_map(|line| line.trim().strip_suffix(": test"))
            .collect();
        if tests.is_empty() {
            return Err("generated core test listing contained zero tests".to_owned());
        }
        let matches = tests
            .iter()
            .filter(|name| {
                **name == sentinel
                    || name
                        .strip_suffix(sentinel)
                        .is_some_and(|prefix| prefix.ends_with("::"))
            })
            .count();
        if matches != 1 {
            return Err(format!(
                "expected exactly one generated `{sentinel}` test, found {matches}"
            ));
        }
        Ok(())
    }

    #[test]
    fn generated_core_test_gate_rejects_zero_tests() {
        let error = require_listed_test("0 tests, 0 benchmarks\n", "generated_outbound_http_smoke")
            .expect_err("a zero-test listing must fail closed");
        assert!(error.contains("zero tests"));
    }

    /// Targets installed for the toolchain that builds `project`. A wasm
    /// check is skipped when its target is absent (e.g. a local run where
    /// the project sits outside a checkout that pins the wasm targets); CI
    /// installs every required wasm target, so the full set always runs there.
    fn installed_targets(project: &Path) -> String {
        Command::new("rustup")
            .args(["target", "list", "--installed"])
            .current_dir(project)
            .output()
            .map_or_default(|out| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Run the generated `scaffold-probe-cli` with `args` in `project`.
    fn run_scaffold_probe(project: &Path, args: &[&str]) -> ExitStatus {
        Command::new(env!("CARGO"))
            .args(["run", "-p", "scaffold-probe-cli", "--quiet", "--"])
            .args(args)
            .current_dir(project)
            .status()
            .unwrap_or_else(|err| panic!("run generated CLI with {args:?}: {err}"))
    }

    fn assert_runtime_config_rejected(project: &Path) {
        // The generated CLI inherits shared typed validation, including failures
        // before manifest access. A missing manifest also prevents real provider
        // calls if this validation regresses.
        for command in ["push", "diff"] {
            for adapter in ["axum", "cloudflare", "fastly"] {
                let output = Command::new(env!("CARGO"))
                    .args([
                        "run",
                        "-p",
                        "scaffold-probe-cli",
                        "--quiet",
                        "--",
                        "config",
                        command,
                        "--adapter",
                        adapter,
                        "--manifest",
                        "missing-manifest.toml",
                        "--runtime-config",
                        "missing-runtime.toml",
                    ])
                    .current_dir(project)
                    .output()
                    .expect("run generated config command");
                let diagnostic = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                assert_eq!(output.status.code(), Some(2_i32), "{diagnostic}");
                assert!(
                    diagnostic.contains(&format!("--runtime-config is only supported with --adapter spin (got `--adapter {adapter}`)")),
                    "{diagnostic}"
                );
            }
        }
    }

    fn assert_cargo_success(project: &Path, args: &[&str], expectation: &str) {
        let status = Command::new(env!("CARGO"))
            .args(args)
            .current_dir(project)
            .status()
            .unwrap_or_else(|err| panic!("run cargo with {args:?}: {err}"));
        assert!(status.success(), "{expectation}");
    }

    fn assert_edgezero_success(project: &Path, args: &[&str], expectation: &str) {
        let status = Command::new(env!("CARGO_BIN_EXE_edgezero"))
            .args(args)
            .current_dir(project)
            .status()
            .unwrap_or_else(|err| panic!("run edgezero with {args:?}: {err}"));
        assert!(status.success(), "{expectation}");
    }

    fn verify_generated_core_tests(project: &Path, core_package: &str) {
        let listed = Command::new(env!("CARGO"))
            .args(["test", "-p", core_package, "--lib", "--", "--list"])
            .current_dir(project)
            .output()
            .expect("list generated core tests");
        assert!(
            listed.status.success(),
            "generated core test list should succeed"
        );
        let listed_stdout = String::from_utf8_lossy(&listed.stdout);
        for sentinel in [
            "generated_outbound_http_smoke",
            "follow_demo_uses_supplied_head_client_and_app_deadline",
            "follow_demo_allows_canonical_equivalent_origins",
            "scripted_batch_preserves_receipts_through_mixed_collection",
            "fanout_rejects_delivered_and_completed_unresolved_slots",
            "scripted_batch_cutoff_retains_only_earlier_completions",
            "scripted_batch_expired_cutoff_keeps_preflight_outcomes",
        ] {
            require_listed_test(&listed_stdout, sentinel)
                .expect("generated core sentinel must be listed exactly once");
        }
        assert_cargo_success(
            project,
            &["test", "-p", core_package, "--lib"],
            "generated core tests should pass",
        );
    }

    fn generated_axum_binary(project: &Path) -> PathBuf {
        let version_output = Command::new("rustc")
            .arg("-vV")
            .current_dir(project)
            .output()
            .expect("native Rust target");
        assert!(
            version_output.status.success(),
            "rustc native target must be available"
        );
        let version = String::from_utf8(version_output.stdout).expect("rustc version");
        let host = version
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .expect("rustc host triple");
        let output = Command::new(env!("CARGO"))
            .args([
                "build",
                "--offline",
                "--locked",
                "-p",
                "scaffold-probe-adapter-axum",
                "--target",
                host,
                "--message-format=json-render-diagnostics",
            ])
            .current_dir(project)
            .stderr(Stdio::inherit())
            .output()
            .expect("build generated Axum entrypoint");
        assert!(
            output.status.success(),
            "generated Axum entrypoint must build"
        );
        let manifest = project
            .join("crates/scaffold-probe-adapter-axum/Cargo.toml")
            .canonicalize()
            .expect("generated Axum manifest");
        let manifests: Vec<_> = output
            .stdout
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| {
                serde_json::from_slice::<serde_json::Value>(line).expect("Cargo JSON record")
            })
            .filter(|record| {
                record["reason"] == "compiler-artifact"
                    && record["target"]["name"] == "scaffold-probe-adapter-axum"
                    && record["target"]["kind"] == serde_json::json!(["bin"])
                    && record["profile"]["test"] == false
                    && record["manifest_path"].as_str().is_some_and(|path| {
                        Path::new(path)
                            .canonicalize()
                            .is_ok_and(|candidate| candidate == manifest)
                    })
            })
            .map(|record| {
                PathBuf::from(
                    record["executable"]
                        .as_str()
                        .expect("native binary executable"),
                )
            })
            .collect();
        assert_eq!(manifests.len(), 1, "one generated Axum executable");
        manifests.into_iter().next().expect("generated Axum binary")
    }

    fn assert_generated_fallback_tcp(project: &Path) {
        let binary = generated_axum_binary(project);
        let state = tempfile::tempdir().expect("isolated generated runtime state");
        let mut command = Command::new(binary);
        command.current_dir(state.path());
        super::fallback_tcp::assert_fallbacks(command, "generated", b"scaffold-probe app");
    }

    fn assert_generated_fastly_logging_validation(project: &Path) {
        let generated: toml::Value = toml::from_str(
            &fs::read_to_string(project.join("edgezero.toml")).expect("generated manifest"),
        )
        .expect("valid generated TOML");
        assert_eq!(
            generated["adapters"]["fastly"]["logging"]["endpoint"].as_str(),
            Some("scaffold_probe_log"),
            "Fastly uses the project-specific named endpoint, never a reserved stream"
        );
        let bins = project.join("crates/scaffold-probe-core/src/bin");
        fs::create_dir_all(&bins).expect("temporary compile probes");
        for (case, endpoint, valid) in [("valid", "probe_logs", true), ("invalid", "ts:log", false)]
        {
            let manifest = format!("logging-{case}.toml");
            let document = toml::toml! { [adapters.fastly.logging] endpoint = endpoint };
            fs::write(project.join(&manifest), toml::to_string(&document).unwrap())
                .expect("probe manifest");
            let bin = format!("logging-{case}");
            fs::write(
                bins.join(format!("{bin}.rs")),
                format!(
                    "edgezero_core::app!(\"../../{manifest}\", LoggingProbe);\nfn main() {{}}\n"
                ),
            )
            .expect("fresh compilation unit avoids manifest-cache assumptions");
            let output = Command::new(env!("CARGO"))
                .args([
                    "check",
                    "--offline",
                    "--locked",
                    "-p",
                    "scaffold-probe-core",
                    "--bin",
                    &bin,
                ])
                .current_dir(project)
                .output()
                .expect("compile actual app! probe");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.success(), valid, "{case}: {stderr}");
            if !valid {
                assert!(stderr.contains(&manifest), "{stderr}");
                assert!(
                    stderr.contains("[adapters.fastly.logging].endpoint"),
                    "{stderr}"
                );
                assert!(
                    !stderr.contains(endpoint),
                    "endpoint must not be echoed: {stderr}"
                );
            }
        }
    }

    #[test]
    #[ignore = "compiles a generated workspace and may fetch crates; run explicitly"]
    #[expect(
        clippy::print_stderr,
        reason = "an opt-in test surfacing a skipped wasm check"
    )]
    fn generated_workspace_compiles() {
        let temp = tempfile::tempdir().expect("temp dir");
        let new_status = Command::new(env!("CARGO_BIN_EXE_edgezero"))
            .arg("new")
            .arg("scaffold-probe")
            .arg("--dir")
            .arg(temp.path())
            .status()
            .expect("run `edgezero new`");
        assert!(new_status.success(), "`edgezero new` should succeed");

        let project = temp.path().join("scaffold-probe");

        // The scaffold's `edgezero.toml` + `<name>.toml` + AppConfig
        // must be internally consistent (no `#[secret]` field
        // without a matching `[stores.secrets]`, no env-overlay
        // mismatches). `edgezero config validate` exercises the
        // typed config validator end-to-end. We do this BEFORE
        // `cargo check` so a manifest/config drift surfaces as a
        // fast, clear error -- not as a compilation cascade from
        // a downstream macro tripping over the bad config.
        assert_edgezero_success(
            &project,
            &["config", "validate"],
            "generated workspace should pass `edgezero config validate`",
        );

        // Also exercise --strict so the capability matrix
        // (`strict_capability_completeness`) and the handler-path
        // rule (`strict_handler_paths`) fire against a freshly
        // generated project. A scaffold that emits a triggers list
        // with a malformed handler or a manifest that violates the
        // adapter capability matrix would silently pass plain
        // validate but fail under strict.
        assert_edgezero_success(
            &project,
            &["config", "validate", "--strict"],
            "generated workspace should pass `edgezero config validate --strict`",
        );

        // Cargo's own lints sit outside `-D warnings`; deny them here so the
        // host and wasm checks below fail on the unused dependencies Cargo
        // reports. Cargo skips `[dev-dependencies]`, so an unused
        // dev-dependency still passes.
        let root_manifest = project.join("Cargo.toml");
        let mut manifest = fs::read_to_string(&root_manifest).expect("read generated Cargo.toml");
        manifest.push_str(
            "\n[workspace.lints.cargo]\nunused_dependencies = \"deny\"\nunused_workspace_dependencies = \"deny\"\n",
        );
        fs::write(&root_manifest, manifest).expect("deny Cargo's unused-dependency lints");

        assert_cargo_success(
            &project,
            &["fmt", "--all", "--", "--check"],
            "generated workspace should be rustfmt-clean",
        );

        // Host target: the whole workspace, including the generated CLI
        // crate that imports `edgezero_cli`.
        assert_cargo_success(
            &project,
            &["check", "--workspace"],
            "generated workspace should compile for the host target",
        );

        assert_cargo_success(
            &project,
            &[
                "clippy",
                "--workspace",
                "--all-targets",
                "--all-features",
                "--",
                "-D",
                "warnings",
            ],
            "generated workspace should pass strict clippy",
        );

        verify_generated_core_tests(&project, "scaffold-probe-core");
        // Typed config validation via the generated `<name>-cli` binary.
        // The raw `edgezero config validate` above exercises the manifest
        // schema and capability matrix; the generated CLI additionally
        // runs the user's `#[derive(Validate)]` impl on `AppConfig` plus
        // the `#[app]` macro-emitted `#[secret]` discovery. Without this
        // step, template drift that compiles but produces an invalid
        // typed config (e.g. `#[secret]` on a non-scalar field) would
        // slip through.
        assert!(
            run_scaffold_probe(&project, &["config", "validate", "--strict"]).success(),
            "generated typed CLI should pass `config validate --strict`",
        );
        // Exercise the `config gc` subcommand PARSER (clap arg definitions), not
        // just its compilation: template drift that broke the gc args would compile
        // but fail to parse. `config diff` is covered by the push/diff flow.
        assert!(
            run_scaffold_probe(&project, &["config", "gc", "--help"]).success(),
            "generated typed CLI should parse `config gc --help`",
        );

        assert_runtime_config_rejected(&project);

        // Per-adapter wasm targets: where target-gated template code lives
        // (entrypoint signatures, macro-generated unsafe exports).
        let targets = installed_targets(&project);
        for (adapter, target) in [
            ("cloudflare", "wasm32-unknown-unknown"),
            ("fastly", "wasm32-wasip1"),
            ("spin", "wasm32-wasip2"),
        ] {
            if !targets.contains(target) {
                assert!(
                    env::var_os("CI").is_none(),
                    "generated {adapter} wasm check requires installed target {target} in CI",
                );
                eprintln!("skipping {adapter} wasm check: target {target} not installed");
                continue;
            }
            let crate_name = format!("scaffold-probe-adapter-{adapter}");
            assert_cargo_success(
                &project,
                &[
                    "check",
                    "-p",
                    &crate_name,
                    "--target",
                    target,
                    "--features",
                    adapter,
                ],
                &format!("generated {adapter} adapter should compile for {target}"),
            );
        }
        assert_generated_fallback_tcp(&project);
        assert_generated_fastly_logging_validation(&project);
    }
}
