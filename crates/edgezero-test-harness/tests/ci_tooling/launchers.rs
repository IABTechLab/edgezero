use super::{assert_status, command_output, executable, read, root, with_fake_bin};
use std::fs;
use std::process::Command;

#[test]
fn complete_local_suite_requires_repaired_viceroy_before_any_long_step() {
    let directory = tempfile::tempdir().unwrap();
    let bin = directory.path();
    let calls = bin.join("calls");
    executable(
        &bin.join("rustup"),
        r#"#!/bin/sh
printf 'rustup %s\n' "$*" >> "$TOOLING_CALLS"
printf '%s\n' wasm32-unknown-unknown wasm32-wasip1 wasm32-wasip2
"#,
    );
    for tool in ["cargo", "python3", "node", "shellcheck", "npm"] {
        executable(
            &bin.join(tool),
            &format!("#!/bin/sh\nprintf '{tool} %s\\n' \"$*\" >> \"$TOOLING_CALLS\"\nexit 41\n"),
        );
    }
    let repaired = bin.join("viceroy-readiness");
    executable(&repaired, "#!/bin/sh\n");
    let missing = bin.join("missing-viceroy");
    for selected in [None, Some(&missing), Some(&repaired)] {
        fs::write(&calls, "").unwrap();
        let mut launch = Command::new("/bin/bash");
        launch
            .arg(root().join("scripts/run_tests.sh"))
            .env_clear()
            .env("PATH", with_fake_bin(bin))
            .env("HOME", bin)
            .env("TOOLING_CALLS", &calls);
        if let Some(path) = selected {
            launch.env("VICEROY_BIN", path);
        }
        let output = command_output(&mut launch);
        let recorded = read(&calls);
        let mut calls = recorded.lines().collect::<Vec<_>>();
        if selected == Some(&repaired) {
            assert_status(&output, 41, "preflight allows the first Cargo step");
            assert_eq!(calls.pop(), Some("cargo fetch --locked"));
        } else {
            assert_status(&output, 1, selected);
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("VICEROY_BIN must name the repaired Viceroy")
            );
        }
        assert!(
            calls
                .iter()
                .all(|call| call == &"rustup target list --installed"),
            "{recorded}"
        );
    }
}

fn act_runs(jobs: &str, args: &[&str], docker_host: Option<&str>) -> Vec<Vec<String>> {
    let directory = tempfile::tempdir().unwrap();
    let bin = directory.path();
    let calls = bin.join("calls");
    executable(
        &bin.join("act"),
        r#"#!/bin/sh
case " $* " in
  *' --list '*) echo 'Stage Job'; for job in $ACT_JOB_LIST; do echo "0 $job"; done ;;
  *) printf '%s\n' "$@" --end-- >> "$ACT_CALLS" ;;
esac
"#,
    );
    executable(&bin.join("gh"), "#!/bin/sh\nexit 1\n");
    let mut gates = Command::new("/bin/bash");
    gates
        .arg(root().join("scripts/ci_gates.sh"))
        .arg("--all")
        .args(args)
        .env_clear()
        .env("PATH", with_fake_bin(bin))
        .env("HOME", bin)
        .env("XDG_CACHE_HOME", bin)
        .env("ACT_JOB_LIST", jobs)
        .env("ACT_CALLS", &calls);
    if let Some(host) = docker_host {
        gates.env("DOCKER_HOST", host);
    }
    let output = command_output(&mut gates);
    assert_status(&output, 0, args);
    if !calls.exists() {
        return Vec::new();
    }
    read(calls)
        .split_terminator("--end--\n")
        .map(|call| call.lines().map(str::to_owned).collect())
        .collect()
}

fn act_arg<'a>(call: &'a [String], option: &str) -> &'a str {
    let values: Vec<_> = call
        .windows(2)
        .filter(|pair| pair[0] == option)
        .map(|pair| pair[1].as_str())
        .collect();
    assert_eq!(values.len(), 1, "expected one {option} in {call:?}");
    values[0]
}

fn jobs_and_sockets(runs: &[Vec<String>]) -> Vec<(&str, &str)> {
    runs.iter()
        .map(|call| {
            assert!(
                !call.iter().any(|value| value == "-s"),
                "unexpected credential input: {call:?}"
            );
            (
                act_arg(call, "-j"),
                act_arg(call, "--container-daemon-socket"),
            )
        })
        .collect()
}

#[test]
fn ci_gates_gives_an_ordinary_job_no_docker_socket() {
    for flags in [
        &["format.yml"][..],
        &["--with-docker-jobs", "format.yml"][..],
    ] {
        let runs = act_runs("format", flags, None);
        assert_eq!(jobs_and_sockets(&runs), [("format", "-")]);
    }
}

#[test]
fn ci_gates_gives_the_docker_socket_only_to_docker_jobs_only_when_asked() {
    let jobs = "host-tests native-aws-emulator";
    let socket = "unix:///run/user/1000/docker.sock";
    let skipped = act_runs(jobs, &["test.yml"], Some(socket));
    assert_eq!(jobs_and_sockets(&skipped), [("host-tests", "-")]);
    let opted_in = act_runs(jobs, &["--with-docker-jobs", "test.yml"], Some(socket));
    assert_eq!(
        jobs_and_sockets(&opted_in),
        [("host-tests", "-"), ("native-aws-emulator", socket)]
    );
}
