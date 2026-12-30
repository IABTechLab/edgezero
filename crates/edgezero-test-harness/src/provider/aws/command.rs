//! Bounded command capture for the emulator lifecycle and its guarded proofs.

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use nix::sys::signal::Signal;

use crate::{
    CANCELLED, Process, Result, SignalTarget, check_cancelled, signal_target, wait_for_exit,
};

const OUTPUT_LIMIT: u64 = 10 * 1024 * 1024;

pub(super) struct Output {
    pub stdout: String,
    pub stderr: String,
}

pub(super) fn capture(work: &Path, command: &mut Command, timeout: Duration) -> Result<Output> {
    check_cancelled(&CANCELLED)?;
    run(work, command, timeout, |command, log, stdout, deadline| {
        let mut process = Process::spawn_with_stdout(command, log, stdout)?;
        let status = await_status(deadline, [log, stdout], || {
            check_cancelled(&CANCELLED)?;
            Ok(process.child_status()?)
        })?;
        if let Some(code) = status.code() {
            process.wait_exit_code(code)?;
        } else {
            process.wait_success()?;
        }
        Ok(status)
    })
}

pub(super) fn cleanup(work: &Path, command: &mut Command, timeout: Duration) -> Result<Output> {
    // A cancellation of the experiment must not cancel Docker teardown. Unlike the
    // experiment processes, these bounded groups are not added to LIVE_GROUPS.
    run(work, command, timeout, |command, log, stdout, deadline| {
        let mut child = command
            .process_group(0)
            .stdin(Stdio::null())
            .stderr(File::create(log)?)
            .stdout(File::create(stdout)?)
            .spawn()?;
        let status = await_status(deadline, [log, stdout], || Ok(child.try_wait()?));
        let stopped = stop(&mut child);
        let status = status?;
        stopped?;
        Ok(status)
    })
}

fn stop(child: &mut Child) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let stopped = signal_target(
        SignalTarget::Group(child.id()),
        Some(Signal::SIGKILL),
        deadline,
    );
    if stopped.is_err() {
        let _ = child.kill();
    }
    wait_for_exit(child, deadline)?.ok_or("cleanup command did not exit after SIGKILL")?;
    stopped?;
    Ok(())
}

fn await_status(
    deadline: Instant,
    outputs: [&Path; 2],
    mut status: impl FnMut() -> Result<Option<ExitStatus>>,
) -> Result<ExitStatus> {
    loop {
        if Instant::now() >= deadline {
            return Err("command exceeded its deadline".into());
        }
        for path in outputs {
            if fs::metadata(path)?.len() > OUTPUT_LIMIT {
                return Err("command output exceeded its limit".into());
            }
        }
        if let Some(status) = status()? {
            return Ok(status);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn run(
    work: &Path,
    command: &mut Command,
    timeout: Duration,
    execute: impl FnOnce(&mut Command, &Path, &Path, Instant) -> Result<ExitStatus>,
) -> Result<Output> {
    let temp = tempfile::tempdir_in(work)?;
    let stdout = temp.path().join("stdout");
    let stderr = temp.path().join("stderr");
    let result = execute(command, &stderr, &stdout, Instant::now() + timeout).and_then(|status| {
        if status.success() {
            Ok(Output {
                stdout: read(&stdout, OUTPUT_LIMIT)?,
                stderr: read(&stderr, OUTPUT_LIMIT)?,
            })
        } else {
            Err(format!("{status}").into())
        }
    });
    result.map_err(|error| {
        let stdout = read(&stdout, 64 * 1024).unwrap_or_default();
        let stderr = read(&stderr, 64 * 1024).unwrap_or_default();
        format!(
            "{} failed: {error}\n{stdout}{stderr}",
            command.get_program().to_string_lossy()
        )
        .into()
    })
}

fn read(path: &Path, limit: u64) -> Result<String> {
    let mut output = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut output)?;
    if output.len() as u64 > limit {
        return Err("command output exceeded its limit".into());
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}
