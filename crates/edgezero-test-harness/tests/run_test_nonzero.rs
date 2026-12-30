use serde_json::Value;
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io::{BufRead as _, BufReader};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const HARNESS: &str = env!("CARGO_BIN_EXE_edgezero-test-harness");
const GUARD: &str = "scripts/run_test_nonzero.sh";
const SENTINEL: &str = "tests::sentinel";
const SELECTIONS: [&str; 3] = ["", "--ignored", "--include-ignored"];
const FASTLY_SENTINEL: &str =
    "outbound::fastly_impl::tests::native_bodyless_disposition_precedes_caps_and_sdk_reads";
// The interrupted record from run 41004602092, job 123896528448.
const VICEROY: &str = "2026-10-30T04:54:37.540446Z ERROR Backend connection error for 'ez_b31v1_b9a7c76e3ec6916758e259f8dc3e932c30f858c644a3c8cef480baa258e2606b' (http://127.0.0.1:9/): error trying to connect: tcp connect error: Connection refused (os error 111)";
const VICEROY_STRUCTURED: &str = "2026-12-10T07:23:29.794789Z ERROR error=Backend connection error for 'ez_b31v2_7cefadba27333d076560e624fd26c21faad3cdcf660d7284c1bb8295bacef323' (http://127.0.0.1:62000/) error.sources=[client error (Connect), tcp connect error, Connection refused (os error 61)]";
const FAILED_SUMMARY: &str = "test result: FAILED. 1 passed; 1 failed; 0 ignored;\n";
const FALSE_SUCCESS: &str = "test result: ok. 1 passed; 1 failed; 0 ignored;\n";

const FAKE_CARGO: &str = r#"#!/usr/bin/env bash
set -eu
actual=$(printf '%s\n' "$@")
if [[ ${*: -1} == --list ]]; then
    [[ $actual == "$FAKE_LIST_ARGS" ]] || exit 86
    printf 'listed\n' >&2
    printf '%s' "$FAKE_LIST_OUTPUT"
    exit "$FAKE_LIST_STATUS"
fi
[[ $actual == "$FAKE_RUN_ARGS" ]] || exit 87
printf 'executed\n'
if [[ -n ${FAKE_ACK:-} ]]; then
    printf 'streamed stdout\n'
    printf 'streamed stderr\n' >&2
    for ((i=0; i<500; i++)); do
        [[ ! -e $FAKE_ACK ]] || break
        sleep 0.01
    done
    [[ -e $FAKE_ACK ]] || exit 88
fi
printf '%s' "$FAKE_STDOUT"
printf '%s' "$FAKE_STDERR" >&2
exit "$FAKE_EXIT"
"#;

fn executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

struct Fixture(TempDir);

struct Run<'a> {
    selection: &'a str,
    inventory: Option<(&'a str, &'a [&'a str])>,
    harness_bin: &'a str,
    listed: &'a [&'a str],
    required: &'a str,
    stdout: Option<&'a str>,
    stderr: &'a str,
    exit: i32,
    list_exit: i32,
}

impl Default for Run<'_> {
    fn default() -> Self {
        Self {
            selection: "",
            inventory: None,
            harness_bin: HARNESS,
            listed: &[SENTINEL],
            required: "sentinel",
            stdout: None,
            stderr: "",
            exit: 0,
            list_exit: 0,
        }
    }
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        executable(&temp.path().join("cargo"), FAKE_CARGO);
        Self(temp)
    }

    fn command(&self, run: Run<'_>) -> Command {
        let mut command = Command::new("bash");
        command.current_dir(ROOT).arg(GUARD);
        let mut cargo_args = Vec::new();
        if !run.selection.is_empty() {
            command.arg(run.selection);
        }
        if let Some((environment, args)) = run.inventory {
            command
                .args(["--inventory", environment, "cargo"])
                .args(args);
            cargo_args.extend_from_slice(args);
        } else {
            command.arg(run.required).arg(self.0.path().join("cargo"));
        }
        let mut list_args = cargo_args.clone();
        list_args.push("--");
        if !run.selection.is_empty() {
            list_args.push(run.selection);
            cargo_args.extend(["--", run.selection]);
        }
        list_args.push("--list");
        let path = env::join_paths(
            std::iter::once(self.0.path().to_path_buf())
                .chain(env::split_paths(&env::var_os("PATH").unwrap())),
        )
        .unwrap();
        command
            .env("PATH", path)
            .env("LC_ALL", "C")
            .env("EDGEZERO_TEST_HARNESS_BIN", run.harness_bin)
            .env("FAKE_LIST_ARGS", list_args.join("\n"))
            .env("FAKE_RUN_ARGS", cargo_args.join("\n"))
            .env("FAKE_LIST_OUTPUT", records(run.listed, ": test\n"))
            .env("FAKE_LIST_STATUS", run.list_exit.to_string())
            .env(
                "FAKE_STDOUT",
                run.stdout.map_or_else(|| passed(run.listed), str::to_owned),
            )
            .env("FAKE_STDERR", run.stderr)
            .env("FAKE_EXIT", run.exit.to_string())
            .env_remove("FAKE_ACK");
        command
    }

    fn run(&self, run: Run<'_>) -> Output {
        self.command(run).output().unwrap()
    }
}

#[track_caller]
fn status(output: &Output, expected: i32, case: &str) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "{case}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn executed(output: &Output) -> usize {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| *line == "executed")
        .count()
}

#[track_caller]
fn diagnostic(output: &Output, expected: &str) {
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(expected),
        "missing {expected:?}: {output:?}"
    );
}

fn summary(n: usize) -> String {
    format!(
        "test result: ok. {n} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
    )
}

fn records(names: &[&str], suffix: &str) -> String {
    names.iter().map(|name| format!("{name}{suffix}")).collect()
}

fn pass_records(names: &[&str]) -> String {
    names
        .iter()
        .map(|name| format!("test {name} ... ok\n"))
        .collect()
}

fn passed(names: &[&str]) -> String {
    pass_records(names) + &summary(names.len())
}

fn interrupted(name: &str) -> String {
    format!("test {name} ... {VICEROY}\n")
}

fn split(name: &str) -> String {
    interrupted(name) + "ok\n"
}

fn suffixed(name: &str) -> String {
    format!("test {name} ... ok{VICEROY}\n")
}

fn split_suffixed(name: &str) -> String {
    format!("test {name} ... {VICEROY}\n{VICEROY}\nok{VICEROY}\n")
}

#[test]
fn forwards_each_selection_and_preserves_execution_failure() {
    let fixture = Fixture::new();
    for selection in SELECTIONS {
        for exit in [0, 42] {
            let output = fixture.run(Run {
                selection,
                exit,
                ..Run::default()
            });
            status(&output, exit, selection);
            assert_eq!(executed(&output), 1);
        }
        let output = fixture.run(Run {
            selection,
            stdout: Some(&summary(0)),
            ..Run::default()
        });
        status(&output, 1, selection);
        diagnostic(&output, "no positive passed-test summary");
        assert_eq!(executed(&output), 1);
    }
    let output = fixture.run(Run {
        stdout: Some(""),
        exit: 43,
        ..Run::default()
    });
    status(&output, 43, "execution failure without a summary");
}

#[test]
fn rejects_empty_or_missing_sentinels_and_preserves_listing_failure_before_execution() {
    let fixture = Fixture::new();
    for (listed, error) in [
        (&[][..], "selected test suite contains zero tests"),
        (
            &["tests::sentinel_suffix"][..],
            "required sentinel test not listed: sentinel",
        ),
    ] {
        let output = fixture.run(Run {
            listed,
            ..Run::default()
        });
        status(&output, 1, error);
        diagnostic(&output, error);
        assert_eq!(executed(&output), 0);
    }
    for required in ["", " ", "\nsentinel", "sentinel\n\nother"] {
        let output = fixture.run(Run {
            required,
            ..Run::default()
        });
        status(&output, 2, required);
        diagnostic(&output, "required sentinel names must be nonempty");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("listed\n"));
        assert_eq!(executed(&output), 0);
    }
    let output = fixture.run(Run {
        list_exit: 128,
        ..Run::default()
    });
    status(&output, 128, "listing failure");
    assert_eq!(executed(&output), 0);
}

#[test]
fn shared_dependency_helper_invokes_the_bash_guard() {
    let helper =
        fs::read_to_string(Path::new(ROOT).join("scripts/check_shared_dep_pins.sh")).unwrap();
    assert!(helper.lines().any(|line| {
        line.trim_start()
            .starts_with("bash scripts/run_test_nonzero.sh ")
    }));
    assert!(!helper.lines().any(|line| {
        line.trim_start()
            .starts_with("sh scripts/run_test_nonzero.sh ")
    }));
}

#[test]
fn successful_exit_needs_named_passes_and_only_successful_summaries() {
    let fixture = Fixture::new();
    let named_pass = pass_records(&[SENTINEL]);
    let unrelated = passed(&["tests::unrelated"]);
    for (case, stdout) in [
        ("empty execution", String::new()),
        ("zero passed", summary(0)),
        (
            "only ignored",
            format!("test {SENTINEL} ... ignored\n{}", summary(0)),
        ),
        ("named pass without summary", named_pass.clone()),
        ("failed summary", named_pass.clone() + FAILED_SUMMARY),
        (
            "failed binary after passing one",
            passed(&[SENTINEL]) + FAILED_SUMMARY,
        ),
        (
            "successful summary with failures",
            named_pass + FALSE_SUCCESS,
        ),
        ("unnamed positive summary", summary(1)),
        ("quiet output", format!("running 1 test\n.\n{}", summary(1))),
        (
            "terse output",
            format!("running 2 tests\n..\n{}", summary(2)),
        ),
        ("unrelated pass", unrelated.clone()),
        ("suffixed name", passed(&["tests::sentinel_suffix"])),
        ("prefixed name", passed(&["tests::not_sentinel"])),
        (
            "ignored sentinel",
            format!("test {SENTINEL} ... ignored\n{unrelated}"),
        ),
        (
            "failed sentinel",
            format!("test {SENTINEL} ... FAILED\n{unrelated}"),
        ),
        (
            "listing record",
            format!("{SENTINEL}: test\n{}", summary(1)),
        ),
        ("no name boundary", passed(&["not_tests::sentinel_extra"])),
    ] {
        let output = fixture.run(Run {
            stdout: Some(&stdout),
            ..Run::default()
        });
        status(&output, 1, case);
        assert_eq!(executed(&output), 1);
    }
}

#[test]
fn accepts_wasm_summaries_multiple_binaries_and_stderr() {
    let fixture = Fixture::new();
    for stdout in [
        format!(
            "running 1 test\ntest {SENTINEL} ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 filtered out; finished in 0.01s\n"
        ),
        summary(0) + &passed(&[SENTINEL]) + &summary(0),
    ] {
        let output = fixture.run(Run {
            stdout: Some(&stdout),
            ..Run::default()
        });
        status(&output, 0, &stdout);
        assert_eq!(executed(&output), 1);
    }
    let output = fixture.run(Run {
        stdout: Some(""),
        stderr: &passed(&[SENTINEL]),
        ..Run::default()
    });
    status(&output, 0, "names and summary on stderr");
    assert!(String::from_utf8_lossy(&output.stdout).contains(&format!("test {SENTINEL} ... ok")));
}

#[test]
fn accepts_viceroy_interrupted_and_suffixed_test_records() {
    let fixture = Fixture::new();
    let name = FASTLY_SENTINEL;
    let colored = VICEROY
        .replacen("Z ", "Z\x1b[0m ", 1)
        .replace("ERROR", "\x1b[31mERROR\x1b[0m");
    for (record, passed_count) in [
        (suffixed(name), 1),
        (split_suffixed(name), 1),
        (
            split_suffixed(name)
                .replacen(" ... ", " - should panic ... ", 1)
                .replace("\nok", "\n\x1b[32mok\x1b[0m")
                .replace('\n', "\r\n"),
            1,
        ),
        (
            format!("test {name} - should panic ... \x1b[32mok\x1b[0m{VICEROY}\r\n"),
            1,
        ),
        (split(name), 280),
        (
            format!("test {name} ... \x1b[2m{colored}\n\x1b[32mok\x1b[0m\n"),
            1,
        ),
        (format!("test {name} ... {VICEROY}\n{VICEROY}\nok\n"), 1),
        (format!("test {name} ... \n{VICEROY}\nok\n"), 1),
        (
            format!(
                "test {name} ... {VICEROY_STRUCTURED}\n{VICEROY_STRUCTURED}\nok{VICEROY_STRUCTURED}\n"
            ),
            1,
        ),
        (format!("test {name} - should panic ... {VICEROY}\nok\n"), 1),
    ] {
        let stdout = record + &summary(passed_count);
        let output = fixture.run(Run {
            listed: &[name],
            required: name,
            stdout: Some(&stdout),
            ..Run::default()
        });
        status(&output, 0, &stdout);
    }
}

#[test]
fn rejects_unrecognized_viceroy_suffixes() {
    let fixture = Fixture::new();
    for completion in [
        format!("okay{VICEROY}"),
        format!("ok extra{VICEROY}"),
        format!("ok{}", VICEROY.split_once("Z ").unwrap().1),
        format!("ok{}", VICEROY.replacen("2026-", "26-", 1)),
        format!(
            "ok{}",
            VICEROY.replace("Backend connection error for", "unrelated log for")
        ),
        format!("FAILED{VICEROY}"),
        format!("ignored{VICEROY}"),
    ] {
        for prefix in [format!("test {SENTINEL} ... "), interrupted(SENTINEL)] {
            let stdout = format!("{prefix}{completion}\n{}", summary(1));
            status(
                &fixture.run(Run {
                    stdout: Some(&stdout),
                    ..Run::default()
                }),
                1,
                &stdout,
            );
        }
    }
}

#[test]
fn viceroy_passes_still_need_a_successful_summary_and_exit() {
    let fixture = Fixture::new();
    for record in [
        split(SENTINEL),
        suffixed(SENTINEL),
        split_suffixed(SENTINEL),
    ] {
        for ending in ["", &summary(0), FAILED_SUMMARY, FALSE_SUCCESS] {
            let stdout = format!("{record}{ending}");
            status(
                &fixture.run(Run {
                    stdout: Some(&stdout),
                    ..Run::default()
                }),
                1,
                &stdout,
            );
        }
        let stdout = record + &summary(1);
        status(
            &fixture.run(Run {
                stdout: Some(&stdout),
                exit: 42,
                ..Run::default()
            }),
            42,
            &stdout,
        );
    }
}

#[test]
fn viceroy_split_completion_requires_a_matching_test_and_unbroken_interruption() {
    let fixture = Fixture::new();
    let pending = interrupted(SENTINEL);
    for prefix in [
        format!("{VICEROY}\n"),
        format!("test {SENTINEL} ... \n"),
        pending.clone() + "FAILED\n",
        pending.clone() + "ignored\n",
        pending.clone() + "\n",
        pending.clone() + "unrecognized log\n",
        pending.clone() + "2026-10-30T04:54:37.540446Z ERROR unrelated log\n",
        pending.clone() + "test tests::unrelated ... \n",
        pending.clone() + "test tests::unrelated ... ok\n",
        pending.clone() + &summary(1),
        format!("test {SENTINEL} ... unrelated log\n{VICEROY}\n"),
        format!(
            "test {SENTINEL} ... {}\n",
            VICEROY.split_once("Z ").unwrap().1
        ),
        interrupted("tests::unrelated"),
        interrupted("tests::not_sentinel"),
        interrupted("tests::sentinel_suffix"),
        summary(1),
    ] {
        for completion in ["ok\n", &format!("ok{VICEROY}\n")] {
            let stdout = format!("{prefix}{completion}{}", summary(1));
            status(
                &fixture.run(Run {
                    stdout: Some(&stdout),
                    ..Run::default()
                }),
                1,
                &stdout,
            );
        }
    }
    for detail in ["", "ok extra\n", " ok\n"] {
        let stdout = format!("{pending}{detail}{}", summary(1));
        status(
            &fixture.run(Run {
                stdout: Some(&stdout),
                ..Run::default()
            }),
            1,
            &stdout,
        );
    }
}

#[test]
fn literal_namespace_suffixes_and_every_required_name_apply_to_plain_and_split_passes() {
    let fixture = Fixture::new();
    let listed = [SENTINEL, "tests::sentinel[0]", "tests::second"];
    let required = "sentinel\nsentinel[0]\nsecond";
    for record in [|name: &str| pass_records(&[name]), split] {
        let run = |included: &[&str]| {
            let stdout = included.iter().map(|name| record(name)).collect::<String>()
                + &summary(included.len());
            fixture.run(Run {
                listed: &listed,
                required,
                stdout: Some(&stdout),
                ..Run::default()
            })
        };
        status(&run(&listed), 0, "all listed names passed");
        for missing in listed {
            let included: Vec<_> = listed.into_iter().filter(|name| *name != missing).collect();
            let output = run(&included);
            status(&output, 1, missing);
            diagnostic(
                &output,
                &format!(
                    "required sentinel test not passed: {}",
                    missing.rsplit("::").next().unwrap()
                ),
            );
        }
    }
    let output = fixture.run(Run {
        listed: &["tests::sentinel_extra"],
        required: "sentinel.*",
        ..Run::default()
    });
    status(
        &output,
        1,
        "listing may not treat required names as regexes",
    );
    assert_eq!(executed(&output), 0);
    let output = fixture.run(Run {
        listed: &["tests::sentinel.*"],
        required: "sentinel.*",
        stdout: Some(&passed(&["tests::sentinel_extra"])),
        ..Run::default()
    });
    status(
        &output,
        1,
        "execution may not treat required names as regexes",
    );
    assert_eq!(executed(&output), 1);
}

#[test]
fn preserves_command_and_tee_failures_independently() {
    let fixture = Fixture::new();
    executable(
        &fixture.0.path().join("tee"),
        "#!/usr/bin/env bash\ncat >/dev/null\nexit 73\n",
    );
    for (exit, expected) in [(0, 73), (42, 42)] {
        let output = fixture.run(Run {
            exit,
            ..Run::default()
        });
        status(&output, expected, "execution and tee statuses");
    }
}

#[test]
fn streams_both_output_channels_while_the_child_is_running() {
    let fixture = Fixture::new();
    let acknowledgement = fixture.0.path().join("streamed");
    let mut process = fixture
        .command(Run::default())
        .env("FAKE_ACK", &acknowledgement)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = false;
    let mut stderr = false;
    for line in BufReader::new(process.stdout.take().unwrap()).lines() {
        match line.unwrap().as_str() {
            "streamed stdout" => stdout = true,
            "streamed stderr" => stderr = true,
            _ => (),
        }
        if stdout && stderr && !acknowledgement.exists() {
            fs::write(&acknowledgement, "observed").unwrap();
        }
    }
    let output = process.wait_with_output().unwrap();
    status(
        &output,
        0,
        "the fake exits 88 unless both lines are observed before it finishes",
    );
    assert!(stdout && stderr);
}

fn inventory() -> Value {
    serde_json::from_str(include_str!("../acceptance/outbound-cutover-cases.json")).unwrap()
}

fn check_inventory(environment: &str, selection: &str) {
    let fixture = Fixture::new();
    let manifest = inventory();
    let rows = manifest["cases"].as_array().unwrap();
    let prefix = format!(
        "{GUARD} {}--inventory {environment} cargo ",
        if selection.is_empty() {
            String::new()
        } else {
            format!("{selection} ")
        }
    );
    let commands: BTreeSet<_> = rows
        .iter()
        .filter_map(|row| row["command"].as_str()?.strip_prefix(&prefix))
        .collect();
    assert!(
        !commands.is_empty(),
        "no reviewed Cargo commands for {environment}"
    );
    for cargo in commands {
        let args: Vec<_> = cargo.split(' ').collect();
        let names: BTreeSet<_> = rows
            .iter()
            .filter(|row| {
                row["implementation"] == "ready"
                    && row["command"]
                        .as_str()
                        .and_then(|s| s.strip_prefix(&prefix))
                        == Some(cargo)
                    && environment.split(',').any(|env| row["environment"] == env)
            })
            .flat_map(|row| {
                std::iter::once(&row["sentinel"])
                    .chain(row["additional_sentinels"].as_array().into_iter().flatten())
            })
            .map(|name| name.as_str().unwrap())
            .collect();
        assert!(
            names.len() > 1,
            "inventory must require multiple sentinels: {environment} {cargo}"
        );
        let names: Vec<_> = names.into_iter().collect();
        let baseline = || Run {
            selection,
            inventory: Some((environment, &args)),
            listed: &names,
            ..Run::default()
        };
        let mut extra = names.clone();
        extra.push("unrelated::test");
        let output = fixture.run(Run {
            listed: &extra,
            ..baseline()
        });
        status(&output, 0, cargo);
        assert_eq!(executed(&output), 1, "{cargo}");
        status(
            &fixture.run(Run {
                exit: 42,
                ..baseline()
            }),
            42,
            cargo,
        );
        for missing in &names {
            let listed: Vec<_> = names
                .iter()
                .copied()
                .filter(|name| name != missing)
                .collect();
            let output = fixture.run(Run {
                listed: &listed,
                ..baseline()
            });
            status(&output, 1, missing);
            diagnostic(
                &output,
                &format!("required sentinel test not listed: {missing}"),
            );
            assert_eq!(executed(&output), 0);
        }
        let (name, other) = names.split_last().unwrap();
        let prefixed = format!("other::{name}");
        let suffixed_name = format!("{name}_suffix");
        let mut listed = other.to_vec();
        listed.push(&prefixed);
        let output = fixture.run(Run {
            listed: &listed,
            ..baseline()
        });
        status(&output, 1, "nonexact inventory listing");
        diagnostic(
            &output,
            &format!("required sentinel test not listed: {name}"),
        );
        assert_eq!(executed(&output), 0);
        let output = fixture.run(Run {
            stdout: Some(&passed(other)),
            ..baseline()
        });
        status(&output, 1, "listed but not passed");
        diagnostic(
            &output,
            &format!("required sentinel test not passed: {name}"),
        );
        for record in [
            |name: &str| pass_records(&[name]),
            split,
            suffixed,
            split_suffixed,
        ] {
            for (replacement, expected) in [(*name, 0), (&prefixed, 1), (&suffixed_name, 1)] {
                let stdout = pass_records(other) + &record(replacement) + &summary(names.len());
                let output = fixture.run(Run {
                    stdout: Some(&stdout),
                    ..baseline()
                });
                status(&output, expected, replacement);
                if expected != 0 {
                    diagnostic(
                        &output,
                        &format!("required sentinel test not passed: {name}"),
                    );
                }
            }
        }
    }
}

#[test]
fn axum_inventory() {
    check_inventory("axum/native-tcp,unit/axum,axum/http1,axum", "");
}
#[test]
fn axum_chunked_inventory() {
    check_inventory("axum/http1-chunked", "--include-ignored");
}
#[test]
fn core_inventory() {
    check_inventory("unit/core", "");
}
#[test]
fn cloudflare_inventory() {
    check_inventory("unit/cloudflare", "");
}
#[test]
fn fastly_inventory() {
    check_inventory("unit/fastly", "");
}

#[test]
fn inventory_demands_the_prebuilt_harness_and_an_exact_reviewed_command() {
    let fixture = Fixture::new();
    for (environment, harness_bin, expected, message) in [
        (
            "unit/core",
            "",
            2,
            "requires an executable EDGEZERO_TEST_HARNESS_BIN",
        ),
        ("unknown", HARNESS, 1, "no ready test sentinels"),
        ("unit/core", HARNESS, 1, "no ready test sentinels"),
        (
            "unit/core,unit/core",
            HARNESS,
            1,
            "invalid or duplicate sentinel environment",
        ),
    ] {
        let output = fixture.run(Run {
            inventory: Some((environment, &["test", "--wrong-suite"])),
            harness_bin,
            ..Run::default()
        });
        status(&output, expected, environment);
        diagnostic(&output, message);
        assert!(!String::from_utf8_lossy(&output.stderr).contains("listed\n"));
        assert_eq!(executed(&output), 0);
    }
    let guard = fs::read_to_string(Path::new(ROOT).join(GUARD)).unwrap();
    assert!(guard.contains(r#""$EDGEZERO_TEST_HARNESS_BIN" acceptance --sentinels"#));
    for forbidden in [
        "check_outbound_cutover_evidence",
        "test_integration.sh",
        "cargo run",
    ] {
        assert!(
            !guard.contains(forbidden),
            "inventory guard must not call {forbidden}"
        );
    }
}

#[test]
fn inventory_deduplicates_required_names_shared_by_multiple_cases() {
    let manifest = inventory();
    let rows = manifest["cases"].as_array().unwrap();
    let command = rows
        .iter()
        .find(|row| {
            row["environment"] == "unit/core"
                && row["implementation"] == "ready"
                && row["command"]
                    .as_str()
                    .unwrap()
                    .contains("--inventory unit/core cargo ")
        })
        .unwrap()["command"]
        .as_str()
        .unwrap();
    let names: Vec<_> = rows
        .iter()
        .filter(|row| {
            row["implementation"] == "ready"
                && row["environment"] == "unit/core"
                && row["command"] == command
        })
        .flat_map(|row| {
            std::iter::once(&row["sentinel"])
                .chain(row["additional_sentinels"].as_array().into_iter().flatten())
        })
        .map(|name| name.as_str().unwrap())
        .collect();
    let expected: BTreeSet<_> = names.iter().copied().collect();
    assert!(
        expected.len() < names.len(),
        "fixture must contain repeated names"
    );
    let output = Command::new(HARNESS)
        .current_dir(ROOT)
        .args([
            "acceptance",
            "--sentinels",
            "unit/core",
            "--command",
            command,
        ])
        .output()
        .unwrap();
    status(&output, 0, command);
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), expected.len());
    assert_eq!(stdout.lines().collect::<BTreeSet<_>>(), expected);
}
