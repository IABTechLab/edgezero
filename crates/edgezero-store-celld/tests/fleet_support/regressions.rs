use super::{Result, proof, require, supervise, worker_command};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::runtime::Builder;

const FIXTURE: &str = "EDGEZERO_CELLD_FLEET_FIXTURE";
const PHASE: &str = "EDGEZERO_CELLD_FLEET_FIXTURE_PHASE";
const DOCKER: &str = r#"#!/bin/sh
set -eu
dir=$EDGEZERO_CELLD_FLEET_FIXTURE
case $1 in
  create)
    test "$2" = --label
    echo "$3" > "$dir/label"
    echo created > "$dir/owned"
    if test "$EDGEZERO_CELLD_FLEET_FIXTURE_PHASE" = setup-error; then exit 12; fi
    echo deadbeef
    ;;
  ps)
    test "$3" = --filter
    test "$4" = "label=$(cat "$dir/label")"
    if test -f "$dir/owned"; then echo deadbeef; fi
    ;;
  rm)
    test "$3" = deadbeef
    touch "$dir/teardown"
    sleep 0.2
    rm "$dir/owned"
    touch "$dir/removed"
    ;;
  *) exit 99 ;;
esac
"#;

pub(super) fn worker() -> Result<()> {
    let fixture = PathBuf::from(env::var_os(FIXTURE).ok_or("regression fixture path")?);
    let phase = env::var(PHASE)?;
    Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(supervise(fixture.join("docker"), async |resources| {
            fs::write(
                fixture.join("work"),
                resources.path().as_os_str().as_encoded_bytes(),
            )?;
            let result = resources
                .create_container("org.edgezero.fleet-proof=synthetic".to_owned(), &["unused"])?;
            require(result.trim() == "deadbeef", "missing synthetic container")?;
            if phase == "blocked" {
                super::process::command(
                    Command::new("sh")
                        .args(["-c", "echo $$ > \"$1\"; exec sleep 60", "fixture"])
                        .arg(fixture.join("blocked")),
                    Duration::from_secs(60),
                )
                .await?;
            }
            Ok(())
        }))
}

fn fixture() -> TempDir {
    let root = tempfile::tempdir().unwrap();
    let docker = root.path().join("docker");
    fs::write(&docker, DOCKER).unwrap();
    fs::set_permissions(docker, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(root.path().join("unrelated"), "not owned").unwrap();
    root
}

fn owner(root: &Path, phase: &str) -> Child {
    worker_command("regression-owner")
        .unwrap()
        .env(FIXTURE, root)
        .env(PHASE, phase)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn until(mut check: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !check() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn check_removed(root: &Path) {
    until(|| root.join("removed").exists(), "owned container removal");
    let work = fs::read_to_string(root.join("work")).unwrap();
    until(
        || !Path::new(&work).exists(),
        "owned work directory removal",
    );
    assert!(!root.join("owned").exists());
    assert_eq!(
        fs::read_to_string(root.join("unrelated")).unwrap(),
        "not owned"
    );
}

#[test]
fn setup_error_cleans_up_and_a_second_run_succeeds() {
    let root = fixture();
    assert!(!owner(root.path(), "setup-error").wait().unwrap().success());
    check_removed(root.path());
    fs::remove_file(root.path().join("removed")).unwrap();
    assert!(owner(root.path(), "normal").wait().unwrap().success());
    check_removed(root.path());
}

#[test]
fn owner_death_during_a_blocked_command_and_during_teardown_still_cleans_up() {
    for (phase, marker) in [("blocked", "blocked"), ("teardown", "teardown")] {
        let root = fixture();
        let mut parent = owner(root.path(), phase);
        let ready = root.path().join(marker);
        until(
            || ready.exists() && (phase != "blocked" || fs::metadata(&ready).unwrap().len() > 0),
            phase,
        );
        parent.kill().unwrap();
        assert!(!parent.wait().unwrap().success());
        check_removed(root.path());
        if phase == "blocked" {
            let pid = fs::read_to_string(ready).unwrap();
            until(
                || {
                    !Command::new("kill")
                        .args(["-0", pid.trim()])
                        .stderr(Stdio::null())
                        .status()
                        .unwrap()
                        .success()
                },
                "blocked process reaped",
            );
        }
    }
}

#[test]
fn fleet_requires_explicit_official_binary_and_builds_trusted_network_policy() {
    assert!(
        proof::binary(None)
            .unwrap_err()
            .to_string()
            .contains("CELLD_BIN must select")
    );
    let _relative =
        proof::binary(Some("fixture-celld".into())).expect_err("relative celld path must fail");
    let config = proof::config();
    assert_eq!(config["name"], "edgezero-store");
    assert_eq!(config["no_bundle"], true);
    assert_eq!(
        config["migrations"],
        serde_json::json!([{"tag": "v1", "new_sqlite_classes": ["EdgeZeroStore"]}])
    );
    let policy: serde_json::Value =
        serde_json::from_str(config["vars"]["EDGEZERO_STORE_POLICY"].as_str().unwrap()).unwrap();
    assert_eq!(policy["access"]["mode"], "trusted-network");
    assert_eq!(
        policy["access"]["grants"][0]["operations"],
        serde_json::json!(["read", "write", "delete", "list"])
    );
}
