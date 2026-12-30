#![allow(
    clippy::disallowed_methods,
    reason = "test subprocess redirects all stdio and owns a bounded process group"
)]

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use tempfile::NamedTempFile;
use tokio::{
    runtime::Runtime,
    signal::unix::{SignalKind, signal},
};

pub type Env = BTreeMap<&'static str, OsString>;
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
pub const LICENSED_TIMEOUT: Duration = Duration::from_secs(600);
const POLL: Duration = Duration::from_millis(50);
const LOG_BYTES: u64 = 131_072;
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub fn watch_interrupts(runtime: &Runtime) -> Result<()> {
    let (mut interrupt, mut terminate) = runtime.block_on(async {
        Ok::<_, io::Error>((
            signal(SignalKind::interrupt())?,
            signal(SignalKind::terminate())?,
        ))
    })?;
    runtime.spawn(async move {
        tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
        INTERRUPTED.store(true, Ordering::Relaxed);
    });
    Ok(())
}

pub fn check_interrupt() -> Result<()> {
    ensure!(!INTERRUPTED.load(Ordering::Relaxed), "proof interrupted");
    Ok(())
}

pub fn child_environment(path: Option<OsString>, work: &Path) -> Env {
    BTreeMap::from([
        ("PATH", path.unwrap_or_else(|| "/usr/bin:/bin".into())),
        ("HOME", work.join("home").into_os_string()),
        ("TMPDIR", work.as_os_str().to_owned()),
        ("NO_COLOR", "1".into()),
        ("AWS_ACCESS_KEY_ID", "DUMMYLOCAL".into()),
        ("AWS_SECRET_ACCESS_KEY", "DUMMYLOCAL".into()),
        ("AWS_REGION", "us-east-1".into()),
        ("AWS_EC2_METADATA_DISABLED", "true".into()),
        (
            "AWS_CONFIG_FILE",
            work.join("absent-aws-config").into_os_string(),
        ),
        (
            "AWS_SHARED_CREDENTIALS_FILE",
            work.join("absent-aws-credentials").into_os_string(),
        ),
        ("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS", "false".into()),
        ("RUST_LOG", "off".into()),
    ])
}

pub fn selected_binary(name: &str, value: Option<OsString>) -> Result<PathBuf> {
    let binary = value
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .with_context(|| format!("{name} requires an explicitly selected absolute executable"))?;
    let metadata = binary
        .metadata()
        .with_context(|| format!("{name}: {}", binary.display()))?;
    ensure!(
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
        "{name} must be executable: {}",
        binary.display()
    );
    Ok(binary)
}

pub struct Process {
    child: Child,
    log: NamedTempFile,
    exited: bool,
}

impl Process {
    pub fn start(
        binary: impl AsRef<OsStr>,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        cwd: &Path,
        env: Option<&Env>,
    ) -> Result<Self> {
        let log = NamedTempFile::new_in(cwd)?;
        let output = File::options().append(true).open(log.path())?;
        let mut command = Command::new(binary.as_ref());
        command
            .args(args)
            .current_dir(cwd)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output);
        if let Some(env) = env {
            command.env_clear().envs(env);
        }
        let child = command
            .spawn()
            .with_context(|| format!("spawning {}", binary.as_ref().to_string_lossy()))?;
        Ok(Self {
            child,
            log,
            exited: false,
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn output(&self) -> Result<String> {
        let mut file = self.log.reopen()?;
        file.seek(SeekFrom::Start(
            file.metadata()?.len().saturating_sub(LOG_BYTES),
        ))?;
        let mut bytes = Vec::new();
        file.take(LOG_BYTES).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn status(&mut self) -> Result<Option<ExitStatus>> {
        let status = self.child.try_wait()?;
        self.exited = status.is_some();
        Ok(status)
    }

    pub fn wait(&mut self, timeout: Duration, cancellable: bool) -> Result<ExitStatus> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if cancellable {
                check_interrupt()?;
            }
            if let Some(status) = self.status()? {
                return Ok(status);
            }
            thread::sleep(POLL);
        }
        bail!("child exit timed out:\n{}", self.output()?)
    }

    pub fn success(&mut self, timeout: Duration, cancellable: bool) -> Result<String> {
        let status = self.wait(timeout, cancellable)?;
        let output = self.output()?;
        ensure!(status.success(), "child failed: {status}\n{output}");
        Ok(output)
    }

    pub fn kill(&mut self) -> Result<()> {
        if !self.exited {
            // The child leads the group we created, and has not yet been reaped.
            // SAFETY: kill takes only integer arguments and does not dereference memory.
            let result = unsafe { libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL) };
            if result != 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(error.into());
                }
            }
            self.child.wait()?;
            self.exited = true;
        }
        Ok(())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Err(error) = self.kill() {
            eprintln!("failed to clean up child group {}: {error:#}", self.pid());
        }
    }
}

pub fn wait_for(
    label: &str,
    mut process: Option<&mut Process>,
    mut check: impl FnMut(&mut Option<&mut Process>) -> Result<bool>,
) -> Result<()> {
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    let mut last = None;
    while Instant::now() < deadline {
        check_interrupt()?;
        if let Some(child) = process.as_deref_mut() {
            ensure!(
                child.status()?.is_none(),
                "{label} process exited:\n{}",
                child.output()?
            );
        }
        match check(&mut process) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => last = Some(error),
        }
        thread::sleep(POLL);
    }
    bail!("waiting for {label} failed: {last:?}")
}

pub fn run(
    binary: impl AsRef<OsStr>,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    cwd: &Path,
    env: &Env,
    timeout: Duration,
) -> Result<String> {
    check_interrupt()?;
    Process::start(binary, args, cwd, Some(env))?.success(timeout, true)
}

pub struct Docker<'a> {
    work: &'a Path,
    name: String,
    network: String,
    own_network: bool,
    own_container: bool,
}

impl<'a> Docker<'a> {
    pub fn launch(work: &'a Path, image: &str) -> Result<(Self, String)> {
        let unique = work
            .file_name()
            .context("missing temp directory name")?
            .to_string_lossy();
        let name = format!("{unique}-{}", std::process::id());
        let network = format!("{name}-network");
        let mut owned = Self {
            work,
            name,
            network,
            own_network: false,
            own_container: false,
        };
        owned
            .command(["image", "inspect", image])
            .context("requires the pinned DynamoDB Local image in the Docker cache")?;
        owned.own_network = true;
        owned.command(["network", "create", &owned.network])?;
        owned.own_container = true;
        owned.command([
            "run",
            "-d",
            "--pull=never",
            "--name",
            &owned.name,
            "--network",
            &owned.network,
            "--publish",
            "127.0.0.1::8000",
            image,
            "-jar",
            "DynamoDBLocal.jar",
            "-inMemory",
            "-sharedDb",
            "-disableTelemetry",
        ])?;
        let address = owned.command(["port", &owned.name, "8000/tcp"])?;
        Ok((owned, address))
    }

    fn command<const N: usize>(&self, args: [&str; N]) -> Result<String> {
        check_interrupt()?;
        // Let an in-progress Docker create return before cleaning it up on interruption.
        Process::start("docker", args, self.work, None)?.success(COMMAND_TIMEOUT, false)
    }

    pub fn cleanup(&mut self) -> Result<()> {
        let mut errors = Vec::new();
        for (owned, args) in [
            (&mut self.own_container, ["rm", "-f", self.name.as_str()]),
            (
                &mut self.own_network,
                ["network", "rm", self.network.as_str()],
            ),
        ] {
            if !*owned {
                continue;
            }
            let outcome = Process::start("docker", args, self.work, None)
                .and_then(|mut child| child.success(Duration::from_secs(15), false));
            match outcome {
                Ok(_) => *owned = false,
                Err(error) => errors.push(format!("docker {args:?}: {error:#}")),
            }
        }
        ensure!(
            errors.is_empty(),
            "Docker cleanup failed: {}",
            errors.join("; ")
        );
        Ok(())
    }
}

impl Drop for Docker<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.cleanup() {
            eprintln!("{error:#}");
        }
    }
}

pub fn peak_rss(pid: u32) -> Result<u64> {
    fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|status| {
            let line = status
                .lines()
                .find_map(|line| line.strip_prefix("VmHWM:"))?;
            let mut fields = line.split_whitespace();
            let kib = fields.next()?.parse::<u64>().ok()?;
            (fields.next()? == "kB").then(|| kib * 1024)
        })
        .context("licensed-size proof requires Linux VmHWM")
}
