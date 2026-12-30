use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::thread;
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::json;

use super::local_aws::fake::FakeEmulator;
use super::{AGENT_TOKEN, Endpoints, IMAGES};

// The test binary is our subprocess executable, so each scenario owns its own
// signal handler, environment, and work directory. Never mutate parent state.
#[test]
#[ignore = "subprocess fixture; launched by AWS runner tests"]
fn aws_runner_subprocess() {
    if std::env::var_os("MOCK_AWS_RUNNER").is_some() {
        ctrlc::set_handler(crate::request_cancellation).unwrap();
        if let Err(error) = super::run(&crate::repository_root()) {
            eprintln!("Native AWS integration failed: {error}");
            std::process::exit(1);
        }
    }
}

#[derive(Default)]
struct Scenario {
    fail_pull: bool,
    bad_port: bool,
    missing_docker: bool,
    empty_suite: bool,
    missing_record: bool,
    missing_local: bool,
    suite_code: u8,
    hang: bool,
    hold: bool,
    slow_cleanup: bool,
    fail_cleanup: bool,
}

const DOCKER: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$MOCK_AWS_LOG"
case "$1" in
    pull) test "$FAIL_PULL" = false ;;
    port) printf '%s\n' "$MOCK_AWS_PORT" ;;
    logs) printf 'synthetic-service-log\n' >&2 ;;
    rm)
      if [ "$SLOW_CLEANUP" = true ]; then
        printf 'cleanup-start\n' >> "$MOCK_AWS_LOG"
        sleep 0.2
      fi
      test "$FAIL_CLEANUP" = false
      ;;
esac
"#;

const CARGO: &str = r#"#!/bin/sh
printf 'cargo %s\n' "$*" >> "$MOCK_AWS_LOG"
[ "$RUST_TEST_THREADS" = 1 ] || exit 97
for endpoint in "$EDGEZERO_AWS_TEST_DYNAMODB_ENDPOINT" "$EDGEZERO_AWS_TEST_SECRETS_ENDPOINT" "$EDGEZERO_AWS_TEST_AGENT_ENDPOINT"; do
  [ "$endpoint" = "http://$MOCK_AWS_PORT" ] || exit 98
done
[ "$EDGEZERO_AWS_TEST_AGENT_DIRECTORY" = "$TMPDIR/configs" ] || exit 99
[ "$EDGEZERO_AWS_TEST_AGENT_TOKEN" = 'local-agent-token' ] || exit 100
[ -f "$TMPDIR/configs/probe:test:ready" ] || exit 101
printf 'work %s\n' "$TMPDIR" >> "$MOCK_AWS_LOG"
case "$*" in
  *native_aws_emulator_proof*)
    names='generated_native_aws_emulator_contracts'
    if [ "$MISSING_RECORD" = false ]; then names="$names generated_native_aws_emulator_contracts_records"; fi
    ;;
  *dynamodb_records_local*)
    names='dynamodb_records_local_contract'
    if [ "$MISSING_LOCAL" = false ]; then names="$names dynamodb_records_local_simulated_expiry_reopen"; fi
    ;;
  *) exit 102 ;;
esac
case "$*" in
  *--list*)
    if [ "$EMPTY_SUITE" = false ]; then
      for name in $names; do printf '%s: test\n' "$name"; done
    fi
    ;;
  *)
    if [ "$HANG" = true ]; then
      mkdir "$TMPDIR/generated-project"
      printf log > "$TMPDIR/generated-log"
      printf 'runtime-start\n' >> "$MOCK_AWS_LOG"
      sleep 60
    fi
    if [ "$HOLD" = true ] && [ ! -f "$RUNTIME_RELEASE" ]; then
      printf 'runtime-held\n' >> "$MOCK_AWS_LOG"
      while [ ! -f "$RUNTIME_RELEASE" ]; do sleep 0.02; done
    fi
    if [ "$SUITE_CODE" -ne 0 ]; then exit "$SUITE_CODE"; fi
    for name in $names; do printf 'test %s ... ok\n' "$name"; done
    printf 'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n'
    ;;
esac
"#;

fn executable(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Fixture {
    _root: tempfile::TempDir,
    log: PathBuf,
    tmp: PathBuf,
    ready: FakeEmulator,
    command: Command,
}

impl Fixture {
    fn new(scenario: Scenario) -> Self {
        let root = tempfile::tempdir().unwrap();
        let tmp = root.path().join("tmp");
        let tools = root.path().join("tools");
        let log = root.path().join("docker.log");
        fs::create_dir(&tmp).unwrap();
        fs::create_dir(&tools).unwrap();
        executable(&tools.join("docker"), DOCKER);
        executable(&tools.join("cargo"), CARGO);
        let ready = FakeEmulator::start(|call| {
            if call.method == "GET" {
                (200, "agent-ready\n".to_owned())
            } else {
                (200, "{}".to_owned())
            }
        });
        let path = if scenario.missing_docker {
            root.path().join("nonexistent").display().to_string()
        } else {
            format!("{}:/usr/bin:/bin", tools.display())
        };
        let port = if scenario.bad_port {
            "0.0.0.0:8000"
        } else {
            ready.endpoint().strip_prefix("http://").unwrap()
        };
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--ignored",
                "--exact",
                "provider::aws::tests::aws_runner_subprocess",
                "--nocapture",
            ])
            .env_clear()
            .env("PATH", path)
            .env("TMPDIR", &tmp)
            .env("MOCK_AWS_RUNNER", "1")
            .env("MOCK_AWS_LOG", &log)
            .env("MOCK_AWS_PORT", port)
            .env("FAIL_PULL", scenario.fail_pull.to_string())
            .env("EMPTY_SUITE", scenario.empty_suite.to_string())
            .env("MISSING_RECORD", scenario.missing_record.to_string())
            .env("MISSING_LOCAL", scenario.missing_local.to_string())
            .env("SUITE_CODE", scenario.suite_code.to_string())
            .env("HANG", scenario.hang.to_string())
            .env("HOLD", scenario.hold.to_string())
            .env("RUNTIME_RELEASE", root.path().join("release"))
            .env("SLOW_CLEANUP", scenario.slow_cleanup.to_string())
            .env("FAIL_CLEANUP", scenario.fail_cleanup.to_string());
        Self {
            _root: root,
            log,
            tmp,
            ready,
            command,
        }
    }

    fn run(&mut self) -> Output {
        let stdout = self._root.path().join("runner.stdout");
        let stderr = self._root.path().join("runner.stderr");
        let mut child = self
            .command
            .stdout(File::create(&stdout).unwrap())
            .stderr(File::create(&stderr).unwrap())
            .spawn()
            .unwrap();
        let status = crate::wait_for_exit(&mut child, Instant::now() + Duration::from_secs(15))
            .unwrap()
            .unwrap_or_else(|| {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("fake AWS runner timed out");
            });
        Output {
            status,
            stdout: fs::read(stdout).unwrap(),
            stderr: fs::read(stderr).unwrap(),
        }
    }

    fn spawn(&mut self) -> RunningChild {
        let stdout = File::create(self._root.path().join("runner.stdout")).unwrap();
        let stderr = File::create(self._root.path().join("runner.stderr")).unwrap();
        RunningChild(self.command.stdout(stdout).stderr(stderr).spawn().unwrap())
    }

    fn wait_until(&self, child: &mut RunningChild, marker: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.log().contains(marker) {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "runner ended before {marker}"
            );
            assert!(
                Instant::now() < deadline,
                "synthetic runner must reach {marker}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn run_interrupted(&mut self, marker: &str) {
        let mut child = self.spawn();
        self.wait_until(&mut child, marker);
        kill(
            Pid::from_raw(i32::try_from(child.0.id()).unwrap()),
            Signal::SIGTERM,
        )
        .unwrap();
        let status = crate::wait_for_exit(&mut child.0, Instant::now() + Duration::from_secs(12))
            .unwrap()
            .expect("interrupted runner exited");
        assert!(!status.success());
        self.assert_clean();
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn assert_clean(&self) {
        let log = self.log();
        assert_eq!(
            log.lines()
                .filter(|line| line.starts_with("rm -f edgezero-aws-"))
                .count(),
            3,
            "{log}"
        );
        assert!(log.contains("network rm edgezero-aws-"), "{log}");
        assert!(fs::read_dir(&self.tmp).unwrap().next().is_none());
    }
}

struct RunningChild(Child);

impl Drop for RunningChild {
    fn drop(&mut self) {
        if self.0.try_wait().is_ok_and(|status| status.is_none()) {
            let _ = kill(
                Pid::from_raw(i32::try_from(self.0.id()).unwrap()),
                Signal::SIGTERM,
            );
            if crate::wait_for_exit(&mut self.0, Instant::now() + Duration::from_secs(5))
                .is_ok_and(|status| status.is_none())
            {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }
}

fn failed(output: &Output, diagnostic: &str) {
    assert!(!output.status.success(), "unexpected successful fixture");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(diagnostic),
        "expected {diagnostic:?} in {stderr:?}"
    );
}

#[test]
fn missing_docker_fails_instead_of_skipping() {
    let mut fixture = Fixture::new(Scenario {
        missing_docker: true,
        ..Scenario::default()
    });
    failed(&fixture.run(), "No such file or directory");
    assert!(fs::read_dir(&fixture.tmp).unwrap().next().is_none());
}

#[test]
fn startup_failures_collect_logs_and_clean_every_resource() {
    for (scenario, diagnostic) in [
        (
            Scenario {
                fail_pull: true,
                ..Scenario::default()
            },
            "exit status: 1",
        ),
        (
            Scenario {
                bad_port: true,
                ..Scenario::default()
            },
            "exclusively loopback",
        ),
    ] {
        let mut fixture = Fixture::new(scenario);
        let output = fixture.run();
        failed(&output, diagnostic);
        failed(&output, "synthetic-service-log");
        let log = fixture.log();
        assert!(log.contains(&format!("pull {}", IMAGES[0])));
        assert!(log.find("logs edgezero-aws-").unwrap() < log.find("rm -f edgezero-aws-").unwrap());
        assert!(!log.contains("cargo "));
        assert!(
            fixture.ready.calls().is_empty(),
            "bad publication never reaches a service"
        );
        fixture.assert_clean();
    }
}

#[test]
fn readiness_checks_all_services_with_dummy_credentials() {
    let mut fixture = Fixture::new(Scenario::default());
    let output = fixture.run();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let calls = fixture.ready.calls();
    assert_eq!(
        calls
            .iter()
            .map(|call| call.method.as_str())
            .collect::<Vec<_>>(),
        ["POST", "POST", "GET"]
    );
    assert_eq!(calls[0].target, "DynamoDB_20120810.ListTables");
    assert_eq!(calls[1].target, "secretsmanager.ListSecrets");
    assert_eq!(
        calls[2].path,
        "/applications/probe/environments/test/configurations/ready"
    );
    assert_eq!(calls[2].authorization, format!("Bearer {AGENT_TOKEN}"));
    for call in &calls[..2] {
        let scope = call
            .authorization
            .split_once("Credential=DUMMYLOCAL/")
            .unwrap()
            .1;
        let (date, region) = scope.split_once('/').unwrap();
        assert_eq!(date.len(), 8);
        assert!(date.bytes().all(|byte| byte.is_ascii_digit()));
        assert!(region.starts_with("us-east-1/"));
        assert_eq!(call.payload, json!({}));
    }
    fixture.assert_clean();
}

#[test]
fn readiness_rejects_an_unexpected_agent_response() {
    let fake = FakeEmulator::start(|_| (200, "{}".to_owned()));
    let endpoints = Endpoints {
        dynamo: fake.endpoint().to_owned(),
        moto: fake.endpoint().to_owned(),
        agent: fake.endpoint().to_owned(),
    };
    let dynamo = super::FixtureClient::new(&endpoints.dynamo, super::Service::DynamoDb).unwrap();
    let moto = super::FixtureClient::new(&endpoints.moto, super::Service::SecretsManager).unwrap();
    let agent = super::Endpoint::new(&endpoints.agent).unwrap();
    let error = super::readiness(&dynamo, &moto, agent).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("unexpected Agent readiness response")
    );
}

#[test]
fn suite_failure_is_propagated_with_service_stderr_logs() {
    let mut fixture = Fixture::new(Scenario {
        suite_code: 17,
        ..Scenario::default()
    });
    let output = fixture.run();
    failed(&output, "exit status: 17");
    failed(&output, "synthetic-service-log");
    assert!(!fixture.log().contains("--test dynamodb_records_local"));
    fixture.assert_clean();
}

#[test]
fn a_zero_test_suite_fails_the_nonzero_guard() {
    let mut fixture = Fixture::new(Scenario {
        empty_suite: true,
        ..Scenario::default()
    });
    failed(&fixture.run(), "selected test suite contains zero tests");
    fixture.assert_clean();
}

#[test]
fn generated_records_and_both_local_cases_are_mandatory() {
    for (scenario, missing) in [
        (
            Scenario {
                missing_record: true,
                ..Scenario::default()
            },
            "generated_native_aws_emulator_contracts_records",
        ),
        (
            Scenario {
                missing_local: true,
                ..Scenario::default()
            },
            "dynamodb_records_local_simulated_expiry_reopen",
        ),
    ] {
        let mut fixture = Fixture::new(scenario);
        let output = fixture.run();
        failed(&output, "required sentinel test not listed");
        failed(&output, missing);
        fixture.assert_clean();
    }
}

#[test]
fn successful_runner_executes_both_suites_serially_on_one_pinned_stack() {
    let mut fixture = Fixture::new(Scenario::default());
    let output = fixture.run();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = fixture.log();
    let cargo = log
        .lines()
        .filter(|line| line.starts_with("cargo "))
        .collect::<Vec<_>>();
    assert_eq!(
        cargo,
        [
            "cargo test --offline --locked -p edgezero-cli --test native_aws_emulator_proof -- --ignored --list",
            "cargo test --offline --locked -p edgezero-cli --test native_aws_emulator_proof -- --ignored",
            "cargo test --offline --locked -p edgezero-store-aws --no-default-features --features dynamodb-records --test dynamodb_records_local -- --ignored --list",
            "cargo test --offline --locked -p edgezero-store-aws --no-default-features --features dynamodb-records --test dynamodb_records_local -- --ignored",
        ]
    );
    let work = log
        .lines()
        .filter(|line| line.starts_with("work "))
        .collect::<Vec<_>>();
    assert_eq!(work.len(), 4);
    assert!(work.windows(2).all(|pair| pair[0] == pair[1]));
    assert_eq!(
        log.lines()
            .filter(|line| line.starts_with("network create "))
            .count(),
        1
    );
    for (port, image) in [8000, 5000, 2772].into_iter().zip(IMAGES) {
        let digest = image.split_once("@sha256:").unwrap().1;
        assert_eq!(digest.len(), 64);
        assert!(
            digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert_eq!(
            log.lines()
                .filter(|line| *line == format!("pull {image}"))
                .count(),
            1
        );
        assert_eq!(
            log.lines()
                .filter(|line| line.starts_with("run -d --pull=never")
                    && line.contains(&format!("--publish 127.0.0.1::{port}"))
                    && line.contains(image))
                .count(),
            1
        );
    }
    fixture.assert_clean();
}

#[test]
fn interrupting_active_suite_cleans_generated_files() {
    Fixture::new(Scenario {
        hang: true,
        ..Scenario::default()
    })
    .run_interrupted("runtime-start");
}

#[test]
fn interrupting_one_runner_leaves_a_concurrent_runner_intact() {
    let mut survivor = Fixture::new(Scenario {
        hold: true,
        ..Scenario::default()
    });
    let mut surviving_child = survivor.spawn();
    survivor.wait_until(&mut surviving_child, "runtime-held");
    let mut stopped = Fixture::new(Scenario {
        hang: true,
        ..Scenario::default()
    });
    stopped.run_interrupted("runtime-start");
    assert!(surviving_child.0.try_wait().unwrap().is_none());
    assert_eq!(fs::read_dir(&survivor.tmp).unwrap().count(), 1);
    assert!(!survivor.log().contains("network rm "));
    fs::write(survivor._root.path().join("release"), "").unwrap();
    let status = crate::wait_for_exit(
        &mut surviving_child.0,
        Instant::now() + Duration::from_secs(5),
    )
    .unwrap()
    .expect("surviving runner did not finish");
    assert!(status.success());
    let survivor_log = survivor.log();
    let survivor_network = survivor_log
        .lines()
        .find_map(|line| line.strip_prefix("network create "))
        .unwrap();
    assert!(!stopped.log().contains(survivor_network));
    survivor.assert_clean();
}

#[test]
fn interruption_during_teardown_cannot_produce_a_green_run() {
    Fixture::new(Scenario {
        slow_cleanup: true,
        ..Scenario::default()
    })
    .run_interrupted("cleanup-start");
}

#[test]
fn cleanup_error_after_success_fails_and_still_tries_remaining_resources() {
    let mut fixture = Fixture::new(Scenario {
        fail_cleanup: true,
        ..Scenario::default()
    });
    failed(&fixture.run(), "docker failed: exit status: 1");
    fixture.assert_clean();
}
