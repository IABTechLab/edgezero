//! The workflow is data for this test, never shell input to the local runner.
use serde_json::Value;
use std::{fs, path::Path};

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

fn workflow() -> Value {
    let yaml = fs::read_to_string(root().join(".github/workflows/test.yml")).unwrap();
    serde_yaml_ng::from_str(&yaml).unwrap()
}

fn launcher() -> String {
    fs::read_to_string(root().join("scripts/run_tests.sh")).unwrap()
}

// These are the only host commands not run locally. A new reason needs review.
const EXCEPTIONS: [(&str, &str); 3] = [
    (
        "Install wasm targets for generated-project checks",
        "network: checked by the local rustup preflight",
    ),
    (
        "Verify the pinned official celld release",
        "release download and GitHub attestation",
    ),
    (
        "Generated native celld KV on the official release (TLS)",
        "official x86_64 Linux binary and Linux trust store",
    ),
];

fn parity(workflow: &Value, local: &str) -> Result<(), String> {
    let job = &workflow["jobs"]["host-tests"];
    let mut exceptions = EXCEPTIONS.to_vec();
    let mut blocks = local.split("\nsection \"").skip(1);
    for step in job["steps"].as_array().ok_or("missing host steps")? {
        let name = step["name"]
            .as_str()
            .or_else(|| step["uses"].as_str())
            .ok_or("unnamed host step")?;
        if let Some(action) = step["uses"].as_str() {
            if step.get("run").is_none()
                && matches!(
                    action.split('@').next().unwrap(),
                    "actions/checkout"
                        | "actions/cache"
                        | "actions-rust-lang/setup-rust-toolchain"
                        | "actions/setup-node"
                        | "actions/upload-artifact"
                )
            {
                continue;
            }
            return Err(format!("unclassified host action: {name}"));
        }
        let command = step["run"].as_str().ok_or(name)?.trim();
        if matches!(name, "Retrieve Rust version" | "Retrieve Node version")
            && command.lines().count() == 1
            && command.starts_with("echo ")
            && command.ends_with(">> \"$GITHUB_OUTPUT\"")
        {
            continue;
        }
        if let Some(index) = exceptions.iter().position(|(id, _)| *id == name) {
            exceptions.remove(index);
            continue;
        }
        let suite = step["if"]
            .as_str()
            .unwrap_or("all")
            .replace("matrix.suite == '", "")
            .replace('\'', "")
            .replace(" || ", ",");
        let block = blocks
            .next()
            .ok_or_else(|| format!("missing local step: {name}"))?;
        let (label, body) = block.split_once('\n').ok_or(name)?;
        let expected_label = format!("{suite}: {name}\"");
        if label != expected_label {
            return Err(format!("expected {expected_label}, found {label}"));
        }

        let mut expected = Vec::new();
        let scoped = step.get("env").is_some() || step.get("working-directory").is_some();
        if scoped {
            expected.push("(".to_string());
        }
        if let Some(env) = step["env"].as_object() {
            for (k, v) in env {
                let value = v
                    .as_str()
                    .ok_or(name)?
                    .replace("${{ github.workspace }}", "$ROOT_DIR");
                expected.push(format!("export {k}=\"{value}\""));
            }
        }
        if let Some(dir) = step["working-directory"].as_str() {
            expected.push(format!("cd {dir}"));
        }
        for line in command.lines().map(str::trim) {
            match line {
                "target=\"$GITHUB_WORKSPACE/crates/edgezero-test-harness/target\"" => {
                    expected.push("target=\"${CARGO_TARGET_DIR:-$ROOT_DIR/crates/edgezero-test-harness/target}\"".into());
                    expected.push(
                        "if [[ \"$target\" != /* ]]; then target=\"$ROOT_DIR/$target\"; fi".into(),
                    );
                }
                "echo \"EDGEZERO_TEST_HARNESS_BIN=$target/debug/edgezero-test-harness\" >> \"$GITHUB_ENV\"" => {
                    expected.push(
                        "export EDGEZERO_TEST_HARNESS_BIN=\"$target/debug/edgezero-test-harness\""
                            .into(),
                    )
                }
                // The local invocation uses a fresh output directory. automatic_ci verifies the exact CI path.
                _ if name == "Run Axum integration suite"
                    && line.starts_with("run=\"$GITHUB_WORKSPACE/") => {}
                _ if name == "Run Axum integration suite" => {
                    expected.push(line.trim_end_matches(" --output \"$run\"").into())
                }
                _ => expected.push(line.to_string()),
            }
        }
        if scoped {
            expected.push(")".into());
        }
        let actual: Vec<_> = body.trim().lines().map(str::trim).collect();
        if expected != actual {
            return Err(format!("{name}: expected {expected:?}, got {actual:?}"));
        }
    }
    if !exceptions.is_empty() {
        return Err(format!("stale exceptions: {exceptions:?}"));
    }
    if !blocks
        .next()
        .is_some_and(|block| block.starts_with("Additional local checks\""))
    {
        return Err("unexpected local-only step in host sequence".into());
    }
    Ok(())
}

#[test]
fn every_portable_host_step_runs_locally() {
    let flow = workflow();
    let local = launcher();
    parity(&flow, &local).unwrap();
    for missing in [
        "--all-features",
        "cargo fetch --locked",
        "RUSTDOCFLAGS",
        "cd examples/app-demo",
        "scripts/run_test_nonzero.sh",
    ] {
        assert!(
            parity(&flow, &local.replacen(missing, "missing", 1)).is_err(),
            "{missing}"
        );
    }
    let mut changed = flow.clone();
    let steps = changed["jobs"]["host-tests"]["steps"]
        .as_array_mut()
        .unwrap();
    steps
        .iter_mut()
        .find(|step| step["name"] == "Core doctests")
        .unwrap()["if"] = "matrix.suite == 'cli'".into();
    assert!(parity(&changed, &local).is_err());
    let mut changed = flow.clone();
    changed["jobs"]["host-tests"]["steps"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"name":"new","run":"cargo test"}));
    assert!(parity(&changed, &local).is_err());
    let mut changed = flow;
    changed["jobs"]["host-tests"]["steps"]
        .as_array_mut()
        .unwrap()
        .retain(|step| step["name"] != EXCEPTIONS[1].0);
    assert!(
        parity(&changed, &local)
            .unwrap_err()
            .contains("stale exceptions")
    );
}

#[cfg(unix)]
#[test]
fn local_runner_executes_checks_in_context_and_stops_on_failure() {
    use std::{os::unix::fs::PermissionsExt, process::Command};
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let target = dir.join("build/debug");
    fs::create_dir_all(&target).unwrap();
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::create_dir_all(dir.join("examples/app-demo")).unwrap();
    fs::write(dir.join("scripts/run_tests.sh"), launcher()).unwrap();
    let log = dir.join("calls");
    for name in [
        "cargo",
        "rustup",
        "node",
        "python3",
        "shellcheck",
        "scripts/check_shared_dep_pins.sh",
        "scripts/test_integration.sh",
        "scripts/run_test_nonzero.sh",
        "build/debug/edgezero-test-harness",
    ] {
        let path = dir.join(name);
        fs::write(
            &path,
            r#"#!/bin/bash
echo "$PWD|${RUSTDOCFLAGS:-}|${0##*/} $*" >> "$CALLS"
case "$1" in
  target) printf '%s\n' wasm32-unknown-unknown wasm32-wasip1 wasm32-wasip2 ;;
  doc) exit "${DOC_EXIT:-0}" ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut cmd = Command::new("bash");
    cmd.arg(dir.join("scripts/run_tests.sh"))
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
        .env("CALLS", &log)
        .env("CARGO_TARGET_DIR", "build")
        .env("VICEROY_BIN", dir.join("cargo"));
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let calls = fs::read_to_string(&log).unwrap();
    assert!(calls.contains("|edgezero-test-harness check feature-matrix"));
    assert!(calls.contains("|-D warnings|cargo doc "));
    assert!(calls.contains("/examples/app-demo||cargo test --locked --workspace --all-targets"));
    assert!(calls.contains("test_integration.sh --adapter spin --suite ci"));
    fs::remove_file(&log).unwrap();
    assert_eq!(
        cmd.env("DOC_EXIT", "17").output().unwrap().status.code(),
        Some(17)
    );
    assert!(
        !fs::read_to_string(log)
            .unwrap()
            .contains("check_shared_dep_pins.sh")
    );
}
