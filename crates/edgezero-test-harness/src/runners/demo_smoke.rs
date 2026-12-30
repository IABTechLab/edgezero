//! Smoke app-demo itself, not the request-fidelity fixture. Only the compiled
//! artifacts and declared app inputs cross into each disposable local project.

use super::*;
use std::str::FromStr;

mod cases;
mod runtime;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    Kv,
    Config,
    Secrets,
    KeyOverride,
}

impl Kind {
    const ALL: [Self; 4] = [Self::Kv, Self::Config, Self::Secrets, Self::KeyOverride];

    fn name(self) -> &'static str {
        match self {
            Self::Kv => "kv",
            Self::Config => "config",
            Self::Secrets => "secrets",
            Self::KeyOverride => "config_key_override",
        }
    }
}

impl FromStr for Kind {
    type Err = &'static str;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.name() == value)
            .ok_or("unknown smoke kind: expected kv, config, secrets, or config_key_override")
    }
}

const BUILD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const CLI_TIMEOUT: Duration = Duration::from_secs(60);

fn command_log(command: &mut Command, log: &Path, expected: i32, timeout: Duration) -> Result<()> {
    check_cancelled(&CANCELLED)?;
    let mut process = Process::spawn(command, log)?;
    let deadline = Instant::now() + timeout;
    while process.child_status()?.is_none() {
        check_cancelled(&CANCELLED)?;
        if Instant::now() >= deadline {
            let cleanup = process.finish();
            return Err(format!(
                "demo smoke command timed out after {timeout:?}; see {}; cleanup: {cleanup:?}",
                log.display()
            )
            .into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    process.wait_exit_code(expected)?;
    Ok(())
}

fn log_excerpt(log: &Path) -> Result<String> {
    let mut bytes = Vec::new();
    fs::File::open(log)?
        .take(32 * 1024)
        .read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub(super) fn require_spin_floor(output: &str) -> Result<()> {
    let version = output
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("spin "))
        .and_then(|line| line.split_whitespace().next())
        .ok_or("could not read Spin CLI version (requires >= 4.1)")?;
    // The original guard compared only major and minor, including patch prereleases.
    let mut parts = version.split('.');
    let mut number = || parts.next().and_then(|part| part.parse::<u64>().ok());
    let current = number().zip(number()).ok_or("invalid Spin CLI version")?;
    require(
        current >= (4, 1),
        format!("Spin CLI {version} is too old: spin-sdk 8 needs >= 4.1 for WASI HTTP 0.3"),
    )
}

pub(crate) fn run(args: &Args, output: &Path, records: &mut Records) -> Result<()> {
    let adapter = &args.adapter;
    let log_dir = output.join("demo-smoke");
    fs::create_dir(&log_dir)?;
    eprintln!(
        "{adapter} demo smoke: building app-demo; logs: {}",
        log_dir.display()
    );
    let scratch = tempfile::Builder::new()
        .prefix("edgezero-demo-smoke-")
        .tempdir()?;
    let build = runtime::Build::new(adapter, scratch.path(), &log_dir)?;
    let groups = args.smoke_kind.as_slice();
    let groups = if groups.is_empty() {
        &Kind::ALL
    } else {
        groups
    };
    for &kind in groups {
        check_cancelled(&CANCELLED)?;
        let logs = log_dir.join(kind.name());
        fs::create_dir(&logs)?;
        let mut checks = cases::Checks::new(records, adapter, kind);
        let result = (|| {
            let fixture = build.stage(scratch.path().join(kind.name()), &logs)?;
            cases::run(&fixture, kind, args.readiness_timeout, &mut checks)
        })();
        eprintln!(
            "{adapter} demo smoke {}: {}",
            kind.name(),
            if result.is_ok() { "pass" } else { "fail" }
        );
        records.push(json!({
            "event":"demo-smoke-group","adapter":adapter,"kind":kind.name(),
            "status":if result.is_ok() {"pass"} else {"fail"},
            "log_directory":logs,"qualification":false,
            "error":result.as_ref().err().map(ToString::to_string),
        }))?;
        result?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_smoke_selection_is_explicit_and_independent_of_other_suites() {
        let parse = |words: &str| Args::parse_from(words.split_whitespace().map(str::to_owned));
        assert_eq!(parse("").unwrap().adapter, "fastly");
        for adapter in ["axum", "cloudflare", "fastly", "spin"] {
            assert!(
                parse(&format!("--adapter {adapter} --suite demo-smoke"))
                    .unwrap()
                    .smoke_kind
                    .is_none()
            );
            for kind in Kind::ALL {
                let args = parse(&format!(
                    "--smoke-kind {} --adapter {adapter} --suite demo-smoke",
                    kind.name()
                ))
                .unwrap();
                assert_eq!(args.smoke_kind, Some(kind));
            }
        }
        for invalid in [
            "--suite demo-smoke",
            "--suite demo-smoke --adapter all",
            "--suite demo-smoke --adapter cf",
            "--suite demo-smoke --adapter axum --smoke-kind nope",
            "--suite ci --adapter axum --smoke-kind kv",
            "--smoke-kind kv",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn spin_version_floor_checks_major_and_minor() {
        for accepted in [
            "spin 4.1.0-beta",
            "spin 4.10.0",
            "spin 10.0.0",
            "spin 4.3.1 (rev)",
        ] {
            require_spin_floor(accepted).unwrap();
        }
        for rejected in [
            "spin 4.0.9",
            "spin 3.99.0",
            "spin 4.x.1",
            "spin 5",
            "bad 5.0.0",
            "",
        ] {
            assert!(require_spin_floor(rejected).is_err(), "{rejected}");
        }
    }
}
