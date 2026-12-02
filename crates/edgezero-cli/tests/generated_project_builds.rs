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
mod tests {
    use std::env;
    use std::path::Path;
    use std::process::{Command, ExitStatus};

    /// Targets installed for the toolchain that builds `project`. A wasm
    /// check is skipped when its target is absent (e.g. a local run where
    /// the project sits outside a checkout that pins the wasm targets); CI
    /// installs every required wasm target, so the full set always runs there.
    fn installed_targets(project: &Path) -> String {
        Command::new("rustup")
            .args(["target", "list", "--installed"])
            .current_dir(project)
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap_or_default()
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
        let validate = Command::new(env!("CARGO_BIN_EXE_edgezero"))
            .args(["config", "validate"])
            .current_dir(&project)
            .status()
            .expect("run `edgezero config validate` on the generated workspace");
        assert!(
            validate.success(),
            "generated workspace should pass `edgezero config validate`",
        );

        // Also exercise --strict so the capability matrix
        // (`strict_capability_completeness`) and the handler-path
        // rule (`strict_handler_paths`) fire against a freshly
        // generated project. A scaffold that emits a triggers list
        // with a malformed handler or a manifest that violates the
        // adapter capability matrix would silently pass plain
        // validate but fail under strict.
        let validate_strict = Command::new(env!("CARGO_BIN_EXE_edgezero"))
            .args(["config", "validate", "--strict"])
            .current_dir(&project)
            .status()
            .expect("run `edgezero config validate --strict` on the generated workspace");
        assert!(
            validate_strict.success(),
            "generated workspace should pass `edgezero config validate --strict`",
        );

        // Host target: the whole workspace, including the generated CLI
        // crate that imports `edgezero_cli`.
        let host = Command::new(env!("CARGO"))
            .args(["check", "--workspace"])
            .current_dir(&project)
            .status()
            .expect("run `cargo check` on the generated workspace");
        assert!(
            host.success(),
            "generated workspace should compile for the host target",
        );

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
            let wasm = Command::new(env!("CARGO"))
                .args([
                    "check",
                    "-p",
                    &crate_name,
                    "--target",
                    target,
                    "--features",
                    adapter,
                ])
                .current_dir(&project)
                .status()
                .expect("run `cargo check` for a wasm adapter target");
            assert!(
                wasm.success(),
                "generated {adapter} adapter should compile for {target}",
            );
        }
    }
}
