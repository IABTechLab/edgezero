//! Process and Docker ownership stays in the detached supervisor until cleanup.
use super::{Result, require};
use nix::{
    errno::Errno,
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::{TempDir, tempfile};
use tokio::time::{sleep, timeout};

const TICK: Duration = Duration::from_millis(20);
const LIMIT: u64 = 64 * 1024;

pub(super) struct Process(Option<Child>);

impl Process {
    pub(super) fn spawn(command: &mut Command) -> io::Result<Self> {
        Ok(Self(Some(
            command.process_group(0).stdin(Stdio::null()).spawn()?,
        )))
    }

    pub(super) fn status(&mut self) -> io::Result<Option<ExitStatus>> {
        let Some(child) = self.0.as_mut() else {
            return Ok(None);
        };
        #[cfg(all(target_os = "linux", not(target_env = "uclibc")))]
        if !ready_to_reap(child)? {
            return Ok(None);
        }
        let status = child.try_wait()?;
        if status.is_some() {
            self.0 = None;
        }
        Ok(status)
    }

    pub(super) fn stop(&mut self) -> Result<()> {
        let Some(child) = self.0.as_mut() else {
            return Ok(());
        };
        // Signal the group while we still own its unreaped leader.
        let group = group_id(child)?;
        kill_group(child)?;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if self.status()?.is_some() {
                return Ok(());
            }
            thread::sleep(TICK);
        }
        Err(format!("process group {group} did not exit after SIGKILL").into())
    }
}

#[cfg(all(target_os = "linux", not(target_env = "uclibc")))]
fn ready_to_reap(child: &Child) -> io::Result<bool> {
    use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
    let flags = WaitPidFlag::WEXITED | WaitPidFlag::WNOWAIT | WaitPidFlag::WNOHANG;
    match waitid(Id::Pid(group_id(child)?), flags) {
        Ok(WaitStatus::StillAlive) | Err(Errno::EINTR) => Ok(false),
        Ok(_) => {
            // Stop leftover descendants before releasing the leader's group ID.
            kill_group(child)?;
            Ok(true)
        }
        Err(error) => Err(error.into()),
    }
}

fn group_id(child: &Child) -> io::Result<Pid> {
    i32::try_from(child.id())
        .map(Pid::from_raw)
        .map_err(io::Error::other)
}

fn kill_group(child: &Child) -> io::Result<()> {
    match killpg(group_id(child)?, Signal::SIGKILL) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            eprintln!("fleet process cleanup failed: {error}");
        }
    }
}

struct Capture {
    name: String,
    process: Process,
    stdout: File,
    stderr: File,
}

impl Capture {
    fn start(command: &mut Command) -> Result<Self> {
        let stdout = tempfile()?;
        let stderr = tempfile()?;
        let name = command.get_program().to_string_lossy().into_owned();
        let process = Process::spawn(
            command
                .stdout(stdout.try_clone()?)
                .stderr(stderr.try_clone()?),
        )?;
        Ok(Self {
            name,
            process,
            stdout,
            stderr,
        })
    }

    fn poll(&mut self) -> Result<Option<String>> {
        use std::io::{Seek as _, SeekFrom};
        let Some(status) = self.process.status()? else {
            return Ok(None);
        };
        let tail = |file: &mut File| -> Result<String> {
            file.seek(SeekFrom::Start(
                file.metadata()?.len().saturating_sub(LIMIT),
            ))?;
            let mut bytes = Vec::new();
            file.take(LIMIT).read_to_end(&mut bytes)?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        };
        let out = tail(&mut self.stdout)?;
        if !status.success() {
            return Err(format!(
                "{} failed ({status}): {out}{}",
                self.name,
                tail(&mut self.stderr)?
            )
            .into());
        }
        Ok(Some(out))
    }
}

pub(super) async fn command(command: &mut Command, budget: Duration) -> Result<String> {
    let mut capture = Capture::start(command)?;
    timeout(budget, async {
        loop {
            if let Some(output) = capture.poll()? {
                return Ok(output);
            }
            sleep(TICK).await;
        }
    })
    .await
    .map_err(|elapsed| format!("{} exceeded {budget:?}: {elapsed}", capture.name))?
}

fn cleanup_command(command: &mut Command) -> Result<String> {
    let mut capture = Capture::start(command)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(output) = capture.poll()? {
            return Ok(output);
        }
        thread::sleep(TICK);
    }
    Err(format!("{} exceeded cleanup deadline", capture.name).into())
}

pub(super) struct Resources {
    // These fields own resources in cleanup order, independently of any async proof future.
    nodes: Vec<Process>,
    container_label: Option<String>,
    work: TempDir,
    docker: PathBuf,
}

impl Resources {
    pub(super) fn new(docker: PathBuf) -> Result<Self> {
        Ok(Self {
            nodes: Vec::new(),
            container_label: None,
            work: tempfile::Builder::new()
                .prefix("edgezero-fleet-")
                .tempdir()?,
            docker,
        })
    }

    pub(super) fn path(&self) -> &Path {
        self.work.path()
    }

    pub(super) fn docker(&self) -> Command {
        Command::new(&self.docker)
    }

    pub(super) fn create_container(&mut self, label: String, args: &[&str]) -> Result<String> {
        require(
            self.container_label.is_none(),
            "a fleet container is already registered",
        )?;
        // Register before issuing the request and wait for its result even if
        // the owner disappears while Docker is creating the container.
        let mut create = self.docker();
        create.args(["create", "--label", &label]).args(args);
        self.container_label = Some(label);
        cleanup_command(&mut create)
    }

    pub(super) fn finish(&mut self) -> Result<()> {
        let mut errors = Vec::new();
        for mut node in self.nodes.drain(..).rev() {
            if let Err(error) = node.stop() {
                errors.push(error.to_string());
            }
        }
        if let Some(label) = &self.container_label {
            let remove = || -> Result<()> {
                let ids = cleanup_command(self.docker().args([
                    "ps",
                    "-aq",
                    "--filter",
                    &format!("label={label}"),
                ]))?;
                for id in ids.lines().map(str::trim).filter(|id| !id.is_empty()) {
                    require(
                        id.bytes().all(|byte| byte.is_ascii_hexdigit()),
                        "invalid Docker container ID",
                    )?;
                    cleanup_command(self.docker().args(["rm", "-f", id]))?;
                }
                Ok(())
            };
            match remove() {
                Ok(()) => self.container_label = None,
                Err(error) => errors.push(error.to_string()),
            }
        }
        require(errors.is_empty(), &errors.join("; "))
    }

    pub(super) fn kill_owner_node(&mut self) -> Result<()> {
        self.nodes.pop().ok_or("missing node B")?.stop()
    }

    pub(super) fn diagnostics(&self) {
        for node in ["a", "b"] {
            if let Ok(log) = File::open(self.path().join(format!("node-{node}.log"))) {
                let mut bytes = Vec::new();
                let _read = log.take(LIMIT).read_to_end(&mut bytes);
                eprintln!("celld {node} log:\n{}", String::from_utf8_lossy(&bytes));
            }
        }
    }

    pub(super) fn node(&mut self, mut command: Command, name: &str) -> Result<()> {
        let path = self.path().join(format!("node-{name}.log"));
        let log = fs::File::create(path)?;
        self.nodes.push(Process::spawn(
            command.stdout(log.try_clone()?).stderr(log),
        )?);
        Ok(())
    }
}

impl Drop for Resources {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            eprintln!("fleet cleanup failed: {error}");
        }
    }
}
