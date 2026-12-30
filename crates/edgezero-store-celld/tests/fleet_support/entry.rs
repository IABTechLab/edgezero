#![allow(
    clippy::arbitrary_source_item_ordering,
    reason = "group proof entry point, ownership and regressions by purpose"
)]
#![allow(
    clippy::disallowed_methods,
    clippy::print_stderr,
    clippy::print_stdout,
    reason = "explicit provider proof prints local diagnostics"
)]
#![allow(
    clippy::arithmetic_side_effects,
    reason = "local bounded time and buffer arithmetic in test fixtures"
)]

mod fault;
mod process;
mod proof;

use process::Resources;
use std::{
    env,
    error::Error,
    io,
    os::unix::process::CommandExt as _,
    path::PathBuf,
    process::{Child, Command, Stdio},
    result::Result as StdResult,
    thread,
};
use tokio::{runtime::Builder, sync::oneshot};

const MODE: &str = "EDGEZERO_CELLD_FLEET_TEST_MODE";

type Result<T> = StdResult<T, Box<dyn Error + Send + Sync>>;

fn require(assertion: bool, message: &str) -> Result<()> {
    if assertion {
        Ok(())
    } else {
        Err(message.to_owned().into())
    }
}

#[test]
#[ignore = "requires official CELLD_BIN, Docker with a local RustFS image, Node.js and curl"]
fn fleet_proof() {
    let result = match env::var(MODE).as_deref() {
        Ok("live-worker") => live_worker(),
        Ok("regression-owner") => wait_for_worker("regression-worker"),
        Ok("regression-worker") => regressions::worker(),
        _ => proof::selected_from_env().and_then(|_| wait_for_worker("live-worker")),
    };
    result.expect("official two-node fleet proof");
}

// The inner test process survives the outer test's SIGINT/SIGTERM/SIGKILL.
// It owns all fixtures and observes the owner's inherited stdin pipe closing,
// so it can cancel the proof and clean up without relying on the owner's Drop.
fn spawn_worker(mode: &str) -> io::Result<Child> {
    worker_command(mode)?.spawn()
}

fn worker_command(mode: &str) -> io::Result<Command> {
    let mut worker = Command::new(env::current_exe()?);
    worker
        .args(["--ignored", "--exact", "tests::fleet_proof", "--nocapture"])
        .env(MODE, mode)
        .stdin(Stdio::piped())
        .process_group(0);
    Ok(worker)
}

fn wait_for_worker(mode: &str) -> Result<()> {
    let mut worker = spawn_worker(mode)?;
    // `Child::wait` would close its own stdin handle before waiting; retain it
    // locally until the worker has finished normally.
    let ownership = worker.stdin.take().ok_or("worker ownership pipe")?;
    let status = worker.wait()?;
    drop(ownership);
    require(status.success(), &format!("fleet worker exited: {status}"))
}

async fn supervise(
    docker: PathBuf,
    run: impl AsyncFnOnce(&mut Resources) -> Result<()>,
) -> Result<()> {
    let (closed, owner_lost) = oneshot::channel();
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        let _drained = io::copy(&mut input, &mut io::sink());
        let _closed = closed.send(());
    });
    let mut resources = Resources::new(docker)?;
    let result = tokio::select! {
        biased;
        _ = owner_lost => Err("fleet proof interrupted: owner closed".into()),
        done = run(&mut resources) => done,
    };
    if result.is_err() {
        resources.diagnostics();
    }
    let cleanup = resources.finish();
    match (result, cleanup) {
        (Err(proof_error), Err(cleanup_error)) => {
            Err(format!("{proof_error}; cleanup: {cleanup_error}").into())
        }
        (outcome, release) => outcome.and(release),
    }
}

fn live_worker() -> Result<()> {
    let binary = proof::selected_from_env()?;
    let source = proof::service_module();
    Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(supervise(PathBuf::from("docker"), async |resources| {
            proof::run(&binary, &source, resources).await
        }))
}

#[cfg(test)]
mod regressions;
