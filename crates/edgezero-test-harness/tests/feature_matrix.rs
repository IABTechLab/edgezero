#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn matrix_preserves_every_isolated_build_and_stops_at_the_first_failure() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("cargo");
    let calls = dir.path().join("calls");
    fs::write(
        &bin,
        r#"#!/bin/sh
echo "$*" >> "$CALLS"
case "$*" in
  *"--features cli") exit "${CLI_EXIT:-0}" ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |args: &[&str], cli_exit: &str| {
        fs::write(&calls, "").unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_edgezero-test-harness"))
            .args(["check", "feature-matrix"])
            .args(args)
            .env("PATH", dir.path())
            .env("TMPDIR", dir.path())
            .env("CALLS", &calls)
            .env("CLI_EXIT", cli_exit)
            .output()
            .unwrap();
        (output.status.success(), fs::read_to_string(&calls).unwrap())
    };

    let mut native = String::new();
    for (adapter, wasm) in [
        ("axum", None),
        ("cloudflare", Some("wasm32-unknown-unknown")),
        ("fastly", Some("wasm32-wasip1")),
        ("spin", Some("wasm32-wasip2")),
    ] {
        for target in [
            "native",
            "wasm32-wasip1",
            "wasm32-wasip2",
            "wasm32-unknown-unknown",
        ] {
            if target != "native" && Some(target) != wasm {
                assert_eq!(run(&[adapter, target], "0"), (false, String::new()));
                continue;
            }
            let mut expected = String::new();
            for mask in [0, 1, 2, 4, 3, 5, 6, 7] {
                expected.push_str(&format!("check --offline --locked --package edgezero-adapter-{adapter} --no-default-features --all-targets"));
                if target != "native" {
                    expected.push_str(&format!(" --target {target}"));
                }
                if mask != 0 {
                    let features = [adapter, "cli", "test-utils"]
                        .into_iter()
                        .enumerate()
                        .filter_map(|(i, name)| (mask & (1 << i) != 0).then_some(name))
                        .collect::<Vec<_>>()
                        .join(",");
                    expected.push_str(&format!(" --features {features}"));
                }
                expected.push('\n');
            }
            if target == "native" {
                native.push_str(&expected);
            }
            assert_eq!(run(&[adapter, target], "0"), (true, expected));
        }
    }
    assert_eq!(run(&[], "0"), (true, native));
    for args in [
        &["axum"][..],
        &["other", "native"],
        &["spin", "native", "extra"],
    ] {
        assert_eq!(run(args, "0"), (false, String::new()));
    }
    let (success, log) = run(&[], "17");
    assert!(!success);
    assert_eq!(log.lines().count(), 3);
}
