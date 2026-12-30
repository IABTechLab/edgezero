use super::*;
use std::{fs, os::unix::fs::PermissionsExt as _};

const OFFICIAL: &str = "#!/bin/sh\ncase \"$1\" in --version) echo 'celld 0.6.3';; --help) echo 'celld help';; *) exit 1;; esac\n";

fn executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn fixture(binary: &str, guard: &str) -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let selected = root.path().join("celld");
    executable(&selected, binary);
    fs::create_dir(root.path().join("scripts")).unwrap();
    executable(&root.path().join("scripts/run_test_nonzero.sh"), guard);
    (root, selected)
}

#[test]
fn explicit_executable_is_required() {
    for malformed in [None, Some("celld".into())] {
        assert_eq!(
            selected_binary(malformed).unwrap_err().to_string(),
            PREREQUISITE
        );
    }
    let (root, selected) = fixture(OFFICIAL, "#!/bin/sh\nexit 99\n");
    fs::set_permissions(&selected, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        run_selected(root.path(), &selected)
            .unwrap_err()
            .to_string()
            .contains("Permission denied")
    );
    assert!(!root.path().join("calls").exists());
}

#[test]
fn release_is_checked_before_either_target() {
    for (script, reason) in [
        (OFFICIAL.replace("0.6.3", "0.6.2"), "not the pinned"),
        (
            OFFICIAL.replace("celld help", "--store-api-config"),
            "modified build",
        ),
    ] {
        let (root, selected) = fixture(&script, "#!/bin/sh\necho run >> calls\n");
        assert!(
            run_selected(root.path(), &selected)
                .unwrap_err()
                .to_string()
                .contains(reason)
        );
        assert!(!root.path().join("calls").exists());
    }
}

#[test]
fn both_targets_run_serially_with_exact_sentinels_and_isolated_environment() {
    let (root, selected) = fixture(
        OFFICIAL,
        "#!/bin/sh\nset -eu\ntest \"$RUST_TEST_THREADS\" = 1\ntest \"$CELLD_BIN\" = \"$PWD/celld\"\ntest \"$EDGEZERO_CELLD_STORE_SERVICE\" = \"$PWD/services/celld-store\"\ntest -z \"${EDGEZERO_CELLD_RECORDS_ENDPOINT:-}\"\nprintf 'call\\n' >> calls\nprintf '%s\\n' \"$@\" >> calls\n",
    );
    run_selected(root.path(), &selected).unwrap();
    let actual = fs::read_to_string(root.path().join("calls")).unwrap();
    assert_eq!(
        actual,
        concat!(
            "call\n--ignored\ngenerated_native_consumer_uses_stock_celld_store_service\ngenerated_native_consumer_uses_stock_celld_store_records\ncargo\ntest\n--offline\n--locked\n-p\nedgezero-cli\n--no-default-features\n--features\ncli,edgezero-adapter-axum\n--test\ncelld_generated_proof\ngenerated_native_consumer_uses_stock_celld_store_\n",
            "call\n--ignored\nstock_celld_public_contract_races_and_lost_acknowledgement\ncargo\ntest\n--offline\n--locked\n-p\nedgezero-store-celld\n--no-default-features\n--features\nrecords\n--test\nstock_records_interop\n",
        )
    );
}

#[test]
fn guarded_command_failure_stops_before_second_target() {
    let (root, selected) = fixture(
        OFFICIAL,
        "#!/bin/sh\necho run >> calls\necho 'sentinel failure' >&2\nexit 9\n",
    );
    let error = run_selected(root.path(), &selected)
        .unwrap_err()
        .to_string();
    assert!(error.contains("sentinel failure"), "{error}");
    assert_eq!(
        fs::read_to_string(root.path().join("calls")).unwrap(),
        "run\n"
    );
}

#[test]
fn capture_deadline_reaps_the_command_group() {
    use nix::{sys::signal, unistd::Pid};
    let dir = tempfile::tempdir().unwrap();
    let ready = dir.path().join("child");
    let mut command = Command::new("sh");
    command
        .args(["-c", "sleep 60 & echo $! > \"$1\"; wait", "fixture"])
        .arg(&ready);
    let error = capture(&mut command, Duration::from_millis(500))
        .unwrap_err()
        .to_string();
    assert!(error.contains("deadline"), "{error}");
    let pid = fs::read_to_string(ready)
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let gone = signal::kill(Pid::from_raw(pid), None).is_err();
        let zombie = fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit_once(") ")
                .is_some_and(|(_, fields)| fields.starts_with('Z'))
        });
        if gone || zombie {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "blocked descendant survived cleanup"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn changed_executable_prevents_second_target() {
    let (root, selected) = fixture(
        OFFICIAL,
        "#!/bin/sh\necho run >> calls\necho '# changed' >> \"$CELLD_BIN\"\n",
    );
    assert!(
        run_selected(root.path(), &selected)
            .unwrap_err()
            .to_string()
            .contains("changed during proof")
    );
    assert_eq!(
        fs::read_to_string(root.path().join("calls")).unwrap(),
        "run\n"
    );
}
