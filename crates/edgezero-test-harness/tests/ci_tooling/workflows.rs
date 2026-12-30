use super::{assert_status, command_output, read, root};
use serde_yaml_ng::Value;
use std::process::Command;
use std::sync::LazyLock;

const HOST: &str = "host-tests";
const ADAPTERS: &str = "adapter-wasm-tests";
const WORKSPACE: &str = "matrix.suite == 'workspace'";
const HARNESS_TEST: &str =
    "cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml";
const CHECK: &str = "CARGO_NET_OFFLINE=true scripts/test_integration.sh check";
const FEATURE_MATRIX: &str = r#""$EDGEZERO_TEST_HARNESS_BIN" check feature-matrix"#;

static TEST: LazyLock<Value> = LazyLock::new(|| workflow("test.yml"));
static FORMAT: LazyLock<Value> = LazyLock::new(|| workflow("format.yml"));

fn parse_workflow(source: &str) -> Result<Value, String> {
    let value: Value = serde_yaml_ng::from_str(source).map_err(|error| error.to_string())?;
    if !value.is_mapping() || !value["jobs"].is_mapping() {
        return Err("workflow and jobs must both be mappings".into());
    }
    Ok(value)
}

fn workflow(file: &str) -> Value {
    let path = root().join(".github/workflows").join(file);
    parse_workflow(&read(&path)).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

pub(super) fn adapter_job() -> &'static Value {
    &TEST["jobs"][ADAPTERS]
}

fn steps(job: &Value) -> &[Value] {
    job["steps"].as_sequence().expect("job must have steps")
}

fn host_steps() -> &'static [Value] {
    steps(&TEST["jobs"][HOST])
}

fn jobs(workflow: &Value) -> impl Iterator<Item = &Value> {
    workflow["jobs"].as_mapping().unwrap().values()
}

fn run(step: &Value) -> &str {
    step["run"].as_str().unwrap_or_default()
}

pub(super) fn named<'a>(job: &'a Value, name: &str) -> &'a Value {
    steps(job)
        .iter()
        .find(|step| step["name"] == name)
        .unwrap_or_else(|| panic!("missing step {name:?}"))
}

pub(super) fn step_running<'a>(job: &'a Value, command: &str) -> &'a Value {
    steps(job)
        .iter()
        .find(|step| has_line(run(step), command))
        .unwrap_or_else(|| panic!("missing step running {command:?}"))
}

fn has_line(text: &str, command: &str) -> bool {
    text.lines().any(|line| line.trim() == command)
}

#[test]
fn cli_only_compilation_is_isolated_from_adapter_feature_unification() {
    let command =
        "cargo check --offline --locked -p edgezero-cli --lib --no-default-features --features cli";
    step_running(&FORMAT["jobs"]["format"], command);
    assert!(has_line(
        &read(root().join("scripts/run_tests.sh")),
        command
    ));
}

#[test]
fn workflow_yaml_preserves_trigger_keys_and_scalar_types() {
    assert_eq!(
        TEST["on"],
        serde_yaml_ng::from_str::<Value>("push: {branches: [main]}\npull_request: null\n").unwrap()
    );
    assert_eq!(TEST["jobs"][HOST]["strategy"]["fail-fast"], false);
    let checkout = host_steps()
        .iter()
        .find(|step| step["uses"] == "actions/checkout@v6")
        .expect("host checkout step");
    assert_eq!(checkout["with"]["persist-credentials"], false);
    let toolchain = host_steps()
        .iter()
        .find(|step| uses_rust_setup(step))
        .expect("host toolchain step");
    assert_eq!(toolchain["with"]["cache"], "false");
    let fetch = run(named(&TEST["jobs"][HOST], "Fetch dependencies (locked)"));
    assert!(fetch.starts_with("cargo fetch --locked\n"));
    assert!(has_line(
        fetch,
        "cargo fetch --locked --manifest-path examples/app-demo/Cargo.toml"
    ));
}

#[test]
fn workflow_parsing_runs_without_external_tools_in_path() {
    let empty = tempfile::tempdir().unwrap();
    let output = command_output(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "workflows::workflow_yaml_preserves_trigger_keys_and_scalar_types",
            ])
            .env("PATH", empty.path()),
    );
    assert_status(&output, 0, "in-process YAML with empty PATH");
    assert!(String::from_utf8_lossy(&output.stdout).contains("test result: ok. 1 passed"));
}

#[test]
fn workflow_parsing_rejects_malformed_yaml_duplicate_keys_and_non_mappings() {
    assert_eq!(
        parse_workflow("jobs: {}\n").unwrap()["jobs"],
        Value::Mapping(Default::default())
    );
    for source in [
        "jobs: [\n",
        "jobs:\n  duplicate: {}\n  duplicate: {}\n",
        "jobs: {}\njobs: {}\n",
        "jobs: []\n",
        "jobs: null\n",
        "[]\n",
        "",
    ] {
        assert!(parse_workflow(source).is_err(), "accepted {source:?}");
    }
}

#[test]
fn acceptance_guards_reuse_one_native_harness_built_before_consumers() {
    let build_at = host_steps()
        .iter()
        .position(|step| step["name"] == "Build native test harness")
        .expect("native harness build");
    let build = &host_steps()[build_at];
    assert_eq!(
        build["if"],
        "matrix.suite == 'workspace' || matrix.suite == 'cli'"
    );
    assert!(has_line(
        run(build),
        r#"cargo build --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml --target-dir "$target""#
    ));
    assert!(has_line(
        run(build),
        r#"echo "EDGEZERO_TEST_HARNESS_BIN=$target/debug/edgezero-test-harness" >> "$GITHUB_ENV""#
    ));
    for name in [
        "Repository dependency and forwarding checks",
        "Outbound evidence tool contracts",
        "Shared outbound policy contracts",
        "Bundled demo logging and fallback TCP contracts",
    ] {
        let at = host_steps()
            .iter()
            .position(|step| step["name"] == name)
            .unwrap_or_else(|| panic!("missing step {name:?}"));
        assert!(build_at < at, "{name} runs before the harness build");
    }
    let evidence = run(named(
        &TEST["jobs"][HOST],
        "Outbound evidence tool contracts",
    ));
    for flag in ["--manifest", "--coverage"] {
        assert!(has_line(
            evidence,
            &format!(r#""$EDGEZERO_TEST_HARNESS_BIN" acceptance {flag}"#)
        ));
    }
    assert!(!evidence.split_whitespace().any(|token| token == "node"));
    assert!(!evidence.contains("cargo run"));
}

#[test]
fn script_package_remains_locked_without_test_workflow_or_local_installs() {
    let bootstrap = regex::Regex::new(
        r"\bnpm\s+ci\s+--prefix(?:\s+|=)scripts\b|\bmise\s+run\s+scripts:install\b",
    )
    .unwrap();
    for step in jobs(&TEST).flat_map(steps) {
        assert!(
            !bootstrap.is_match(run(step)),
            "unexpected scripts package install: {step:?}"
        );
    }
    assert!(!bootstrap.is_match(&read(root().join("scripts/run_tests.sh"))));

    // Other JS script contracts still use this separately installed package.
    let parse_json = |path: &str| -> serde_json::Value {
        serde_json::from_str(&read(root().join(path))).unwrap()
    };
    let manifest = parse_json("scripts/package.json");
    let lock = parse_json("scripts/package-lock.json");
    assert_eq!(manifest["private"], true);
    let dependencies = manifest["dependencies"].as_object().unwrap();
    assert!(!dependencies.is_empty());
    assert_eq!(
        lock["packages"][""]["dependencies"],
        manifest["dependencies"]
    );
    let version = regex::Regex::new(r"^\d+\.\d+\.\d+$").unwrap();
    for (name, pinned) in dependencies {
        assert!(
            version.is_match(pinned.as_str().unwrap()),
            "not an exact pin: {name}"
        );
        let resolved = &lock["packages"][format!("node_modules/{name}")];
        assert_eq!(&resolved["version"], pinned, "{name}");
        assert!(
            resolved["integrity"]
                .as_str()
                .unwrap()
                .starts_with("sha512-"),
            "{name}"
        );
    }
    let mise: toml::Value = toml::from_str(&read(root().join("mise.toml"))).unwrap();
    assert!(
        mise["tasks"]["test:js"]["depends"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task.as_str() == Some("scripts:install"))
    );
}

#[test]
fn tooling_guards_run_in_the_workspace_harness_tests_ci_and_locally() {
    require_workspace_owner(HARNESS_TEST);
    assert!(has_line(
        &read(root().join("scripts/run_tests.sh")),
        HARNESS_TEST
    ));
    for retired in [
        "scripts/ci_tooling.test.mjs",
        "scripts/run_test_nonzero.test.mjs",
        "scripts/qualify_response_egress.test.mjs",
    ] {
        assert!(
            jobs(&TEST)
                .flat_map(steps)
                .all(|step| !run(step).contains(retired)),
            "CI still calls {retired}"
        );
        assert!(
            !read(root().join("scripts/run_tests.sh")).contains(retired),
            "local runner still calls {retired}"
        );
    }
}

#[test]
fn cross_runtime_fixtures_and_acceptance_assets_have_one_test_home() {
    for path in [
        "fixtures/reusable-app/Cargo.toml",
        "fixtures/request-fidelity/Cargo.toml",
        "acceptance/outbound-cutover-cases.json",
        "acceptance/ts-outbound-qualification-runbook.md",
    ] {
        assert!(
            root()
                .join("crates/edgezero-test-harness")
                .join(path)
                .is_file(),
            "{path}"
        );
    }
    for path in [
        "tests/fixtures/reusable-app",
        "tests/fixtures/request-fidelity",
    ] {
        assert!(!root().join(path).exists(), "{path}");
    }
}

#[test]
fn every_adapter_uses_the_same_ci_and_local_integration_suite_entrypoint() {
    let launcher = "scripts/test_integration.sh";
    assert!(root().join(launcher).is_file());
    assert!(!root().join("scripts/smoke_test_reusable_app.sh").exists());
    let local = read(root().join("scripts/run_tests.sh"));
    for adapter in ["axum", "fastly", "cloudflare", "spin"] {
        let invocation = format!("{launcher} --adapter {adapter} --suite ci");
        assert!(local.contains(&invocation), "missing {invocation}");
    }
    assert!(!local.contains("check_adapter_feature_matrix.sh"));
    assert_eq!(
        steps(adapter_job())
            .iter()
            .filter(|step| run(step)
                .contains("scripts/test_integration.sh --adapter ${{ matrix.adapter }} --suite ci"))
            .count(),
        1
    );
    assert!(
        host_steps()
            .iter()
            .any(|step| step["if"] == "matrix.suite == 'axum'"
                && run(step).contains("scripts/test_integration.sh --adapter axum --suite ci"))
    );
}

fn uses_rust_setup(step: &Value) -> bool {
    step["uses"]
        .as_str()
        .is_some_and(|action| action.starts_with("actions-rust-lang/setup-rust-toolchain@"))
}

#[test]
fn explicit_cargo_caches_are_the_sole_owners_in_both_workflows() {
    for job in jobs(&TEST).chain(jobs(&FORMAT)) {
        let setups: Vec<_> = steps(job)
            .iter()
            .filter(|step| uses_rust_setup(step))
            .collect();
        if setups.is_empty() {
            continue;
        }
        assert_eq!(
            setups.len(),
            1,
            "{}",
            job["name"].as_str().unwrap_or_default()
        );
        assert_eq!(setups[0]["with"]["cache"], "false");
        assert_eq!(
            steps(job)
                .iter()
                .filter(|step| step["uses"] == "actions/cache@v5"
                    && step["with"]["path"]
                        .as_str()
                        .is_some_and(|paths| paths.contains("~/.cargo/registry/")))
                .count(),
            1,
            "{}",
            job["name"].as_str().unwrap_or_default()
        );
    }
}

fn require_workspace_owner(command: &str) -> &'static Value {
    let mut owners = jobs(&TEST)
        .chain(jobs(&FORMAT))
        .flat_map(steps)
        .filter(|step| has_line(run(step), command));
    let owner = owners
        .next()
        .unwrap_or_else(|| panic!("missing owner for {command}"));
    assert!(owners.next().is_none(), "multiple owners for {command}");
    assert!(
        host_steps().iter().any(|step| std::ptr::eq(step, owner)),
        "not in host-tests: {command}"
    );
    assert_eq!(owner["if"], WORKSPACE, "{command}");
    assert!(owner.get("continue-on-error").is_none(), "{command}");
    owner
}

#[test]
fn rustdoc_and_repository_checks_run_once_in_the_workspace_host() {
    let docs = require_workspace_owner(
        "cargo doc --offline --locked --workspace --all-features --no-deps",
    );
    assert_eq!(docs["env"]["RUSTDOCFLAGS"], "-D warnings");
    for command in [CHECK, FEATURE_MATRIX] {
        assert_eq!(run(require_workspace_owner(command)).trim(), command);
    }
}

#[test]
fn consolidated_static_checks_follow_every_locked_dependency_fetch() {
    let check = host_steps()
        .iter()
        .position(|step| run(step).trim() == CHECK)
        .expect("default static check");
    for command in [
        "cargo fetch --locked",
        "cargo fetch --locked --manifest-path examples/app-demo/Cargo.toml",
        "cargo fetch --locked --manifest-path examples/geo-kv-prototype/Cargo.toml",
        "cargo fetch --locked --manifest-path examples/geo-spin-loader/Cargo.toml",
        "cargo fetch --locked --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml",
        "cargo fetch --locked --manifest-path crates/edgezero-test-harness/fixtures/request-fidelity/Cargo.toml",
        "cargo fetch --locked --manifest-path crates/edgezero-test-harness/Cargo.toml",
    ] {
        let fetch = host_steps()
            .iter()
            .position(|step| has_line(run(step), command));
        assert!(
            fetch.is_some_and(|at| at < check),
            "{command} must precede {CHECK}"
        );
    }
    let workflow = read(root().join(".github/workflows/test.yml"));
    for retired in [
        "check_brotli_dependency_contract.mjs",
        "check_flate_dependency_contract.mjs",
        "check_serde_json_map_contract.mjs",
        "check_forwarding_example.mjs",
        "check_forwarding_example.test.mjs",
        "check_outbound_legacy_api.sh",
        "check_outbound_docs_contract.mjs",
    ] {
        assert!(
            !workflow.contains(retired),
            "workflow still calls {retired}"
        );
    }
}

#[test]
fn app_demo_lock_is_fetched_and_its_build_root_cached_in_both_jobs() {
    let fetch = "cargo fetch --locked --manifest-path examples/app-demo/Cargo.toml";
    for job in [&TEST["jobs"][HOST], adapter_job()] {
        step_running(job, fetch);
        let cache = named(job, "Cache Cargo dependencies");
        assert!(has_line(
            cache["with"]["path"].as_str().unwrap(),
            "examples/app-demo/target/"
        ));
    }
}

#[test]
fn only_pull_request_runs_share_a_concurrency_group_and_cancel_each_other() {
    let codeql = workflow("codeql.yml");
    let expected = serde_yaml_ng::from_str::<Value>(
        "group: ${{ github.workflow }}-${{ github.event_name == 'pull_request' && github.ref || github.run_id }}\ncancel-in-progress: ${{ github.event_name == 'pull_request' }}\n"
    ).unwrap();
    for (file, workflow) in [
        ("test.yml", &*TEST),
        ("format.yml", &*FORMAT),
        ("codeql.yml", &codeql),
    ] {
        assert_eq!(workflow["concurrency"], expected, "{file}");
    }
}

#[test]
fn axum_feature_sets_are_linted_in_the_format_job_not_a_separate_runner() {
    let format = &FORMAT["jobs"]["format"];
    let lint = run(named(
        format,
        "Run cargo clippy (axum adapter feature sets)",
    ));
    for features in ["axum", "axum,test-utils"] {
        assert!(lint.contains(&format!("cargo clippy --locked -p edgezero-adapter-axum --no-default-features --features {features} --all-targets -- -D warnings")), "{features}");
    }
    assert!(
        run(named(
            format,
            "Run cargo clippy (native lifecycle fixtures)"
        ))
        .contains("-p fixture-core -p fixture-axum --all-targets -- -D warnings")
    );
    let adapters: Vec<_> = FORMAT["jobs"]["adapter-clippy"]["strategy"]["matrix"]["include"]
        .as_sequence()
        .unwrap()
        .iter()
        .map(|entry| entry["adapter"].as_str().unwrap())
        .collect();
    assert_eq!(adapters, ["cloudflare", "fastly", "spin"]);
}

#[test]
fn advisory_aws_emulator_runs_on_pushes_and_prs_that_change_its_inputs() {
    let scope = &TEST["jobs"]["native-aws-emulator-scope"];
    let emulator = &TEST["jobs"]["native-aws-emulator"];
    assert_eq!(scope["if"], "github.event_name == 'pull_request'");
    assert_eq!(
        scope["outputs"]["changed"],
        "${{ steps.paths.outputs.changed }}"
    );
    assert_eq!(emulator["needs"], "native-aws-emulator-scope");
    assert_eq!(
        emulator["if"],
        "${{ !cancelled() && (github.event_name == 'push' || needs.native-aws-emulator-scope.outputs.changed == 'true') }}"
    );
    let paths = steps(scope)
        .iter()
        .find(|step| step["id"] == "paths")
        .expect("missing path filter");
    let script = run(paths);
    assert!(
        has_line(script, r"crates/ \"),
        "path filter must include the harness"
    );
    for expected in [
        "git diff --name-only --no-renames HEAD^1 HEAD --",
        "scripts/run_test_nonzero.sh",
        ".github/workflows/test.yml",
        ".tool-versions Cargo.toml Cargo.lock",
        ".cargo/config.toml .cargo/config",
    ] {
        assert!(script.contains(expected), "missing {expected:?}");
    }
    for retired in [
        ":(exclude)",
        "run_native_aws_integration.mjs",
        "native_aws_test_admin.mjs",
    ] {
        assert!(!script.contains(retired), "stale scope filter {retired}");
    }
    step_running(
        emulator,
        "CARGO_NET_OFFLINE=true scripts/test_integration.sh provider aws",
    );
}

#[test]
fn adapter_clippy_caches_cover_both_isolated_fixture_build_roots() {
    let cache = steps(&FORMAT["jobs"]["adapter-clippy"])
        .iter()
        .find(|step| step["uses"] == "actions/cache@v5")
        .unwrap();
    for path in [
        "crates/edgezero-test-harness/fixtures/reusable-app/target/",
        "crates/edgezero-test-harness/fixtures/request-fidelity/target/",
    ] {
        assert!(
            has_line(cache["with"]["path"].as_str().unwrap(), path),
            "{path}"
        );
    }
}

#[test]
fn fastly_fixture_clippy_lints_every_feature_gated_target() {
    let step = named(
        &FORMAT["jobs"]["adapter-clippy"],
        "Clippy ${{ matrix.adapter }} lifecycle fixture",
    );
    let lines = run(step).lines().map(str::trim).collect::<Vec<_>>();
    assert!(lines.windows(3).any(|lines| lines
        == [
            r#"if [[ "${ADAPTER}" == fastly ]]; then"#,
            "feature_args=(--all-features)",
            "fi"
        ]));
    assert!(run(step).contains(r#""${feature_args[@]}" --all-targets -- -D warnings"#));
}

#[test]
fn required_host_check_names_stay_intact_and_aggregate_fails_closed() {
    let host = &TEST["jobs"][HOST];
    assert_eq!(
        host["strategy"]["matrix"]["suite"],
        serde_yaml_ng::from_str::<Value>("[workspace, cli, axum, app-demo]").unwrap()
    );
    assert_eq!(host["name"], "${{ matrix.suite }} tests");
    assert_eq!(adapter_job()["name"], "${{ matrix.adapter }} wasm tests");
    assert_eq!(FORMAT["jobs"]["format"]["name"], "cargo fmt");
    let aggregate = &TEST["jobs"]["cargo-test"];
    assert_eq!(aggregate["name"], "cargo test");
    assert_eq!(aggregate["needs"], HOST);
    assert_eq!(aggregate["if"], "always()");
    let gate = steps(aggregate).last().unwrap();
    assert_eq!(
        gate["env"]["HOST_TESTS_RESULT"],
        "${{ needs.host-tests.result }}"
    );
    // Pin the only supported shell shape before executing it.
    assert_eq!(run(gate).trim(), r#"test "$HOST_TESTS_RESULT" = success"#);
    for result in ["success", "failure", "cancelled", "skipped", ""] {
        let output = command_output(
            Command::new("/bin/bash")
                .args(["-euo", "pipefail", "-c", run(gate)])
                .env_clear()
                .env("HOST_TESTS_RESULT", result),
        );
        assert_status(&output, i32::from(result != "success"), result);
    }
}
