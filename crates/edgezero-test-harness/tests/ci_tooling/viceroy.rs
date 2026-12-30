use super::workflows::{adapter_job, named, step_running};
use super::{assert_status, command_output, executable, read, root, with_fake_bin};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const HELPER: &str = "scripts/ci_viceroy.sh";
const PATCH: &str = "patches/viceroy/0.23.0-body-readiness.patch";
const VERSION: &str = "0.23.0";
const PINS: [&str; 3] = [
    "VICEROY_REVISION",
    "VICEROY_LOCK_SHA256",
    "VICEROY_PATCH_SHA256",
];

fn digest(bytes: impl AsRef<[u8]>) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn viceroy_caches_are_isolated_exact_keyed_and_never_gate_readiness() {
    let adapter = adapter_job();
    for (name, directory, key) in [
        ("Cache pinned stock Viceroy", "viceroy-stock", "stock-key"),
        (
            "Cache isolated Viceroy readiness build",
            "viceroy-readiness",
            "repair-key",
        ),
    ] {
        let cache = named(adapter, name);
        assert_eq!(
            cache["with"]["path"],
            format!("${{{{ runner.temp }}}}/{directory}")
        );
        assert_eq!(cache["uses"], "actions/cache@v5");
        assert_eq!(cache["if"], "matrix.adapter == 'fastly'");
        assert!(cache["with"].get("restore-keys").is_none());
        let cache_key = cache["with"]["key"].as_str().unwrap();
        for part in [
            "runner.os",
            "runner.arch",
            &format!("steps.viceroy-version.outputs.{key}"),
        ] {
            assert!(cache_key.contains(part), "{name} misses {part}");
        }
    }
    for (name, pin) in PINS.into_iter().zip([
        "cc939fe9313e5462bbacba73ed4130c0a0e380ab",
        "b21765b918ab7884ec04ba7aa84789abf4803e7195685c63159d99c2b4264abb",
        "a88bed3be799828a008cb0c469ad5aea7fa797a24efead5afae8d201b87798db",
    ]) {
        assert_eq!(adapter["env"][name], pin, "{name}");
    }
    assert_eq!(
        adapter["env"][PINS[2]],
        digest(fs::read(root().join(PATCH)).unwrap())
    );
    for mode in ["keys", "stock", "repair"] {
        let step = step_running(adapter, &format!("bash {HELPER} {mode}"));
        assert_eq!(step["if"], "matrix.adapter == 'fastly'", "{mode}");
        assert!(step.get("continue-on-error").is_none(), "{mode}");
    }
}

struct Fixture {
    directory: TempDir,
    workspace: PathBuf,
    runner: PathBuf,
    upstream: PathBuf,
    stock: PathBuf,
    pins: [String; 3],
}

struct Call<'a> {
    tool: &'a str,
    cwd: &'a str,
    toolchain: &'a str,
    cargo_home: &'a str,
    target: &'a str,
    args: Vec<&'a str>,
}

fn calls(log: &str) -> impl Iterator<Item = Call<'_>> {
    log.lines().map(|line| {
        let mut fields = line.split_terminator('\t');
        Call {
            tool: fields.next().unwrap(),
            cwd: fields.next().unwrap(),
            toolchain: fields.next().unwrap(),
            cargo_home: fields.next().unwrap(),
            target: fields.next().unwrap(),
            args: fields.collect(),
        }
    })
}

fn is_regression_run(call: &Call<'_>) -> bool {
    call.args.starts_with(&["test"]) && !call.args.contains(&"--list")
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let bin = directory.path().join("bin");
        let workspace = directory.path().join("workspace");
        let upstream = directory.path().join("upstream");
        let runner = directory.path().join("runner");
        for path in [
            &bin,
            &workspace.join("scripts"),
            &upstream.join("src"),
            &runner,
            &workspace.join("patches/viceroy"),
        ] {
            fs::create_dir_all(path).unwrap();
        }
        fs::write(
            workspace.join(".tool-versions"),
            format!("rust 1.100.1\nviceroy {VERSION}\n"),
        )
        .unwrap();
        fs::copy(
            root().join("scripts/run_test_nonzero.sh"),
            workspace.join("scripts/run_test_nonzero.sh"),
        )
        .unwrap();
        let lock = "fixture lock\n";
        let stock_body = "stock body\n";
        fs::write(upstream.join("Cargo.lock"), lock).unwrap();
        fs::write(upstream.join("Cargo.toml"), "fixture manifest\n").unwrap();
        let body = upstream.join("src/body.rs");
        fs::write(&body, stock_body).unwrap();
        let git = |args: &[&str]| {
            let result = command_output(
                Command::new("git")
                    .current_dir(&upstream)
                    .args(args)
                    .env_clear()
                    .env("PATH", with_fake_bin(&bin))
                    .env("HOME", directory.path())
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", "/dev/null"),
            );
            assert_status(&result, 0, args);
            String::from_utf8(result.stdout).unwrap()
        };
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=CI Test",
            "-c",
            "user.email=ci@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-qm",
            "fixture",
        ]);
        git(&["tag", &format!("v{VERSION}")]);
        let revision = git(&["rev-parse", "HEAD"]).trim().to_owned();
        fs::write(&body, "repaired body\n").unwrap();
        let patch = git(&["diff"]);
        fs::write(&body, stock_body).unwrap();
        fs::write(workspace.join(PATCH), &patch).unwrap();

        executable(
            &bin.join("rustc"),
            r#"#!/bin/sh
if [ -n "${FAIL_RUSTC:-}" ]; then exit 39; fi
printf '%s\n' "${FAKE_RUSTC:-rustc 1.100.1 fixture}"
"#,
        );
        executable(
            &bin.join("uname"),
            r#"#!/bin/sh
if [ -n "${FAIL_UNAME:-}" ]; then exit 40; fi
printf '%s\n' "${FAKE_PLATFORM:-Linux x86_64}"
"#,
        );
        executable(
            &bin.join("rustup"),
            r#"#!/bin/sh
printf '%s\t' rustup "$PWD" "$RUSTUP_TOOLCHAIN" "" "" "$@" >> "$CARGO_LOG"
printf '\n' >> "$CARGO_LOG"
if [ "${FAIL_COMMAND:-}" = rustup ]; then exit 37; fi
"#,
        );
        executable(&bin.join("cargo"), include_str!("viceroy_cargo.sh"));
        let stock = runner.join("viceroy-stock/bin/viceroy");
        Self {
            directory,
            workspace,
            runner,
            upstream,
            stock,
            pins: [revision, digest(lock), digest(patch)],
        }
    }

    fn github_output(&self) -> PathBuf {
        self.directory.path().join("output")
    }

    fn github_path(&self) -> PathBuf {
        self.directory.path().join("path")
    }

    fn log_path(&self) -> PathBuf {
        self.directory.path().join("calls")
    }

    fn run(&self, mode: &str, extra: &[(&str, &str)]) -> Output {
        let github_output = self.github_output();
        fs::write(&github_output, "").unwrap();
        command_output(
            Command::new("/bin/bash")
                .arg(root().join(HELPER))
                .arg(mode)
                .env_clear()
                .env("PATH", with_fake_bin(&self.directory.path().join("bin")))
                .env("HOME", self.directory.path())
                .env("XDG_CACHE_HOME", self.directory.path())
                .env("TMPDIR", self.directory.path())
                .env("GITHUB_WORKSPACE", &self.workspace)
                .env("RUNNER_TEMP", &self.runner)
                .env("GITHUB_OUTPUT", github_output)
                .env("GITHUB_PATH", self.github_path())
                .env("CARGO_LOG", self.log_path())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_ALLOW_PROTOCOL", "file")
                .env("GIT_CONFIG_COUNT", "1")
                .env(
                    "GIT_CONFIG_KEY_0",
                    format!("url.{}.insteadOf", self.upstream.display()),
                )
                .env(
                    "GIT_CONFIG_VALUE_0",
                    "https://github.com/fastly/Viceroy.git",
                )
                .envs(PINS.into_iter().zip(&self.pins))
                .envs(extra.iter().copied()),
        )
    }

    fn ok(&self, mode: &str, extra: &[(&str, &str)]) -> String {
        assert_status(&self.run(mode, extra), 0, (mode, extra));
        read(self.github_output())
    }

    fn rejects(&self, mode: &str, extra: &[(&str, &str)], status: i32) -> Output {
        let result = self.run(mode, extra);
        assert_status(&result, status, (mode, extra));
        assert_eq!(read(self.github_output()), "", "{mode}, {extra:?}");
        result
    }

    fn log(&self) -> String {
        read(self.log_path())
    }
}

#[test]
fn stock_cache_miss_installs_locked_pin_verified_hit_preserves_exact_binary() {
    let f = Fixture::new();
    f.ok("stock", &[]);
    let before = fs::read(&f.stock).unwrap();
    f.ok("stock", &[]);
    let log = f.log();
    let installs: Vec<_> = calls(&log)
        .filter(|call| call.args.starts_with(&["install"]))
        .collect();
    assert_eq!(installs.len(), 1);
    assert!(installs[0].args.contains(&"--locked"));
    assert!(installs[0].args.contains(&format!("={VERSION}").as_str()));
    assert_eq!(fs::read(&f.stock).unwrap(), before);
    assert!(
        read(f.github_path())
            .lines()
            .any(|line| Path::new(line) == f.stock.parent().unwrap())
    );
}

fn stock_revalidates(damage: &str) {
    let f = Fixture::new();
    f.ok("stock", &[]);
    let mut extra: &[(&str, &str)] = &[];
    match damage {
        "binary" => executable(&f.stock, "#!/bin/sh\necho 'viceroy 0.23.0'\n# changed\n"),
        "version" => {
            let wrong = "#!/bin/sh\necho 'viceroy 0.23.00'\n";
            executable(&f.stock, wrong);
            fs::write(
                f.runner.join("viceroy-stock/executable.sha256"),
                format!("{}\n", digest(wrong)),
            )
            .unwrap();
        }
        "identity" => fs::remove_file(f.runner.join("viceroy-stock/inputs.sha256")).unwrap(),
        "compiler" => extra = &[("FAKE_RUSTC", "rustc different compiler")],
        _ => unreachable!("unknown damage {damage}"),
    }
    f.ok("stock", extra);
    assert_eq!(
        calls(&f.log())
            .filter(|call| call.args.starts_with(&["install"]))
            .count(),
        2,
        "{damage}"
    );
}

// Keep each former parameterized Node case individually runnable.
macro_rules! cases {
    ($check:ident; $($test:ident => ($($argument:expr),*)),+ $(,)?) => {
        $(#[test] fn $test() { $check($($argument),*); })+
    };
}

cases!(stock_revalidates;
    stock_cache_revalidates_binary => ("binary"),
    stock_cache_revalidates_version => ("version"),
    stock_cache_revalidates_identity => ("identity"),
    stock_cache_revalidates_compiler => ("compiler"),
);

#[test]
fn repair_refuses_preexisting_source_and_leaves_it_untouched() {
    let f = Fixture::new();
    f.ok("stock", &[]);
    let source = f.runner.join("viceroy-readiness-source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("keep"), "local work\n").unwrap();
    let result = f.rejects("repair", &[], 1);
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("refusing to replace existing Viceroy source")
    );
    assert_eq!(read(source.join("keep")), "local work\n");
    assert_eq!(
        calls(&f.log())
            .filter(|call| !call.args.starts_with(&["--version"]))
            .count(),
        1
    );
}

#[test]
fn stock_install_failure_or_wrong_version_cannot_publish_runtime() {
    let f = Fixture::new();
    f.rejects("stock", &[("FAIL_COMMAND", "install")], 37);
    f.rejects("stock", &[("INSTALLED_VERSION", "0.23.00")], 1);
    assert!(!f.github_path().exists());
}

fn keys(output: &str) -> BTreeMap<&str, &str> {
    output
        .lines()
        .map(|line| line.split_once('=').unwrap())
        .collect()
}

#[test]
fn cache_keys_bind_compiler_platform_upstream_lock_patch_and_profile() {
    let f = Fixture::new();
    let original = f.ok("keys", &[]);
    let baseline = keys(&original);
    assert_eq!(baseline["version"], VERSION);
    let hash = regex::Regex::new(r"^[a-f0-9]{64}$").unwrap();
    assert!(hash.is_match(baseline["stock-key"]));
    assert!(hash.is_match(baseline["repair-key"]));
    assert_ne!(baseline["stock-key"], baseline["repair-key"]);
    for (variable, value) in [
        ("FAKE_RUSTC", "rustc different compiler"),
        ("FAKE_PLATFORM", "Linux aarch64"),
        ("RUSTFLAGS", "-C opt-level=1"),
        ("CARGO_PROFILE_DEV_OPT_LEVEL", "2"),
    ] {
        let changed = f.ok("keys", &[(variable, value)]);
        let changed = keys(&changed);
        for key in ["stock-key", "repair-key"] {
            assert_ne!(changed[key], baseline[key], "{variable} must change {key}");
        }
    }
    for variable in &PINS[..2] {
        let changed = f.ok("keys", &[(variable, "different")]);
        assert_ne!(
            keys(&changed)["repair-key"],
            baseline["repair-key"],
            "{variable}"
        );
    }
    let patch = f.workspace.join(PATCH);
    let modified = read(&patch) + "\n";
    fs::write(patch, &modified).unwrap();
    let changed = f.ok("keys", &[(PINS[2], &digest(modified))]);
    assert_ne!(keys(&changed)["repair-key"], baseline["repair-key"]);
    assert!(read(root().join(HELPER)).contains("profile=dev debug=0 incremental=0"));
}

fn cache_keys_reject_incomplete_identity(variable: &str, value: &str, status: i32) {
    Fixture::new().rejects("keys", &[(variable, value)], status);
}

cases!(cache_keys_reject_incomplete_identity;
    cache_keys_reject_rustc_failure => ("FAIL_RUSTC", "1", 39),
    cache_keys_reject_cargo_version_failure => ("FAIL_COMMAND", "--version", 37),
    cache_keys_reject_uname_failure => ("FAIL_UNAME", "1", 40),
);

#[test]
fn repair_miss_and_hit_execute_guarded_regressions_without_changing_stock() {
    let f = Fixture::new();
    f.ok("stock", &[]);
    let before = fs::read(&f.stock).unwrap();
    let repair = f.runner.join("viceroy-readiness");
    for attempt in 1..=2 {
        let output = f.ok("repair", &[]);
        assert_eq!(
            output.trim().strip_prefix("executable=").map(Path::new),
            Some(repair.join("target/debug/viceroy").as_path())
        );
        let log = f.log();
        let executions: Vec<_> = calls(&log).filter(is_regression_run).collect();
        assert_eq!(executions.len(), attempt);
        for execution in executions {
            assert_eq!(Path::new(execution.cargo_home), repair.join("cargo-home"));
            assert_eq!(Path::new(execution.target), repair.join("target"));
            assert!(execution.args.contains(&"--offline") && execution.args.contains(&"--locked"));
        }
        assert_eq!(
            calls(&log)
                .filter(|call| call.args.starts_with(&["test"]) && call.args.contains(&"--list"))
                .count(),
            attempt
        );
        assert_eq!(
            calls(&log)
                .filter(|call| call.args.starts_with(&["build"]))
                .count(),
            attempt
        );
        let target_calls: Vec<_> = calls(&log).filter(|call| call.tool == "rustup").collect();
        assert_eq!(target_calls.len(), attempt);
        for call in target_calls {
            assert_eq!(call.args, ["target", "add", "wasm32-unknown-unknown"]);
            assert_eq!(
                Path::new(call.cwd),
                f.runner
                    .canonicalize()
                    .unwrap()
                    .join("viceroy-readiness-source")
            );
            assert_eq!(call.toolchain, "1.100.1");
        }
        let last_target = calls(&log)
            .enumerate()
            .filter(|(_, call)| call.tool == "rustup")
            .last()
            .unwrap()
            .0;
        let last_regression = calls(&log)
            .enumerate()
            .filter(|(_, call)| is_regression_run(call))
            .last()
            .unwrap()
            .0;
        assert!(
            last_target < last_regression,
            "the adapter target is installed before the regression build"
        );
        assert_eq!(fs::read(&f.stock).unwrap(), before);
    }
}

fn warm_repair_fails_closed(extra: &[(&str, &str)], status: i32, diagnostic: &str) {
    let f = Fixture::new();
    f.ok("stock", &[]);
    f.ok("repair", &[]);
    let result = f.rejects("repair", extra, status);
    assert!(
        String::from_utf8_lossy(&result.stderr).contains(diagnostic),
        "missing diagnostic {diagnostic:?} for {extra:?}"
    );
}

cases!(warm_repair_fails_closed;
    warm_repair_rustup_failure => (&[("FAIL_COMMAND", "rustup")], 37, ""),
    warm_repair_fetch_failure => (&[("FAIL_COMMAND", "fetch")], 37, ""),
    warm_repair_test_failure => (&[("FAIL_COMMAND", "test"), ("FAIL_FILTER", "--lib")], 37, ""),
    warm_repair_build_failure => (&[("FAIL_COMMAND", "build")], 37, ""),
    warm_repair_zero_tests => (&[("ZERO_TESTS", "1")], 1, "selected test suite contains zero tests"),
    warm_repair_missing_passes => (&[("MISSING_PASS", "1")], 1, "required sentinel test not passed:"),
    warm_repair_missing_sentinel => (&[("MISSING_NAME", "config::backends::timeout_tests::configured_timeout_readback_preserves_values_and_rejects_absence_or_overflow")], 1, "required sentinel test not passed: config::backends::timeout_tests::"),
    warm_repair_stock_mutated => (&[("MUTATE_STOCK", "1")], 1, ""),
);

fn repair_rejects_mismatched_pin(variable: &str) {
    let f = Fixture::new();
    f.ok("stock", &[]);
    f.rejects("repair", &[(variable, &"0".repeat(64))], 1);
    assert_eq!(
        calls(&f.log())
            .filter(|call| call.args.starts_with(&["test"]))
            .count(),
        0
    );
}

cases!(repair_rejects_mismatched_pin;
    repair_rejects_mismatched_revision => (PINS[0]),
    repair_rejects_mismatched_lock => (PINS[1]),
    repair_rejects_mismatched_patch => (PINS[2]),
);
