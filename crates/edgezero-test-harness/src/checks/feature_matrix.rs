use crate::Result;
use std::{path::Path, process::Command};

const ADAPTERS: [&str; 4] = ["axum", "cloudflare", "fastly", "spin"];

pub(crate) fn commands(adapter: &str, target: &str) -> Result<Vec<(String, Command)>> {
    if !matches!(
        (adapter, target),
        ("axum" | "cloudflare" | "fastly" | "spin", "native")
            | ("fastly", "wasm32-wasip1")
            | ("cloudflare", "wasm32-unknown-unknown")
            | ("spin", "wasm32-wasip2")
    ) {
        return Err(format!("unsupported adapter/target pair: {adapter}:{target}").into());
    }
    let mut commands = Vec::new();
    for features in [
        String::new(),
        adapter.into(),
        "cli".into(),
        "test-utils".into(),
        format!("{adapter},cli"),
        format!("{adapter},test-utils"),
        "cli,test-utils".into(),
        format!("{adapter},cli,test-utils"),
    ] {
        let mut command = Command::new("cargo");
        command.args([
            "check",
            "--offline",
            "--locked",
            "--package",
            &format!("edgezero-adapter-{adapter}"),
            "--no-default-features",
            "--all-targets",
        ]);
        if target != "native" {
            command.args(["--target", target]);
        }
        let label = if features.is_empty() {
            "none".into()
        } else {
            command.args(["--features", &features]);
            features
        };
        commands.push((label, command));
    }
    Ok(commands)
}

pub(super) fn run(root: &Path, args: &[String]) -> Result<()> {
    let check = |adapter: &str, target: &str| -> Result<()> {
        for (label, mut cmd) in commands(adapter, target)? {
            eprintln!("==> edgezero-adapter-{adapter} {target} features=[{label}]");
            super::output_until(
                cmd.current_dir(root),
                16 * 1024 * 1024,
                std::time::Instant::now() + std::time::Duration::from_secs(3600),
            )?;
        }
        Ok(())
    };
    match args {
        [] => ADAPTERS
            .iter()
            .try_for_each(|adapter| check(adapter, "native")),
        [adapter, target] => check(adapter, target),
        _ => Err("use check feature-matrix [adapter target]".into()),
    }
}
