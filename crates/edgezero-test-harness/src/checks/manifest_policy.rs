use crate::Result;
use std::{path::Path, process::Command};

const MANIFESTS: &[&str] = &[
    "axum.toml",
    "wrangler.toml",
    "fastly.toml",
    "spin.toml",
    "runtime-config.toml",
];
const RUNTIME_INPUTS: &[&str] = &[
    "crates/edgezero-test-harness/fixtures/request-fidelity/fastly.toml",
    "crates/edgezero-test-harness/fixtures/request-fidelity/spin.toml",
    "crates/edgezero-test-harness/fixtures/request-fidelity/wrangler.toml",
];
const SECRET_NAMES: &[&str] = &[
    ".dev.vars",
    ".dev.vars.production",
    ".dev.vars.local",
    ".env",
    ".env.production",
    ".env.local",
    ".edgezero-write-probe",
];
const MUST_NOT_IGNORE: &[&str] = &[
    ".env.example",
    "crates/demo/.env.example",
    "crates/demo/src/bin/main.rs",
];

fn forbidden(path: &str) -> bool {
    let basename = path.rsplit('/').next().unwrap_or(path);
    if RUNTIME_INPUTS.contains(&path) || basename == ".env.example" {
        return false;
    }
    MANIFESTS.contains(&basename)
        || [".env", ".dev.vars"].iter().any(|prefix| {
            basename
                .strip_prefix(prefix)
                .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('.'))
        })
        || path
            .split('/')
            .any(|part| part.starts_with(".edgezero-write-"))
}

fn ignored(root: &Path, path: &str) -> Result<bool> {
    let output = Command::new("git")
        .args(["check-ignore", "-q", "--", path])
        .current_dir(root)
        .output()?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(format!(
            "git check-ignore failed for {path:?} ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim(),
        )
        .into()),
    }
}

pub(super) fn run(root: &Path) -> Result<()> {
    let tracked = super::output(
        Command::new("git")
            .args(["ls-files", "-z"])
            .current_dir(root),
        16 * 1024 * 1024,
    )?;
    let bad: Vec<_> = tracked
        .split_terminator('\0')
        .filter(|path| forbidden(path))
        .collect();
    if !bad.is_empty() {
        return Err(format!(
            "adapter manifests and secret-bearing env files must not be tracked: {bad:?}"
        )
        .into());
    }
    let must_ignore = MANIFESTS
        .iter()
        .chain(SECRET_NAMES)
        .map(|name| format!("crates/demo/{name}"))
        .chain(std::iter::once(".edgezero/.env".to_owned()));
    for path in must_ignore {
        if !ignored(root, &path)? {
            return Err(
                format!("{path:?} is NOT gitignored; add the pattern to .gitignore").into(),
            );
        }
    }
    for path in MUST_NOT_IGNORE {
        if ignored(root, path)? {
            return Err(format!("{path:?} must remain available for source control").into());
        }
    }
    println!("manifest policy: tracked and ignored paths match the repository policy");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const IGNORE: &str = "axum.toml\nfastly.toml\nspin.toml\nwrangler.toml\nruntime-config.toml\n.dev.vars\n.dev.vars.*\n.env\n.env.*\n!.env.example\n.edgezero-write-*\n";

    fn git(root: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-c")
            .arg("core.excludesFile=/dev/null")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        git(root.path(), &["init", "-q", "--template="]);
        git(
            root.path(),
            &["config", "--local", "core.excludesFile", "/dev/null"],
        );
        fs::write(root.path().join(".gitignore"), IGNORE).unwrap();
        root
    }

    fn track(root: &Path, path: &str) {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "fixture").unwrap();
        git(root, &["add", "-f", "--", path]);
    }

    #[test]
    fn exactly_the_documented_runtime_inputs_and_env_examples_are_exempt() {
        let root = fixture();
        for path in RUNTIME_INPUTS.iter().chain(&[
            ".env.example",
            "crates/demo/.env.example",
            "crates/demo/myspin.toml",
            "crates/demo/.envrc",
        ]) {
            track(root.path(), path);
        }
        run(root.path()).unwrap();
        for name in MANIFESTS.iter().chain(SECRET_NAMES) {
            assert!(forbidden(&format!("crates/demo/{name}")), "{name}");
        }
        for path in [
            "crates/edgezero-test-harness/fixtures/request-fidelity/subdir/fastly.toml",
            "crates/edgezero-test-harness/fixtures/request-fidelity/axum.toml",
            "crates/edgezero-test-harness/fixtures/request-fidelity/.dev.vars.example",
            "crates/edgezero-test-harness/fixtures/request-fidelity/.env.example.local",
            "crates/demo/.edgezero-write-stage/file",
        ] {
            assert!(forbidden(path), "{path}");
        }
    }

    #[test]
    fn reads_real_index_even_for_quoted_git_paths_and_missing_worktree_files() {
        let root = fixture();
        let path = "crates/demo with space\tand newline\n/.edgezero/.env.production";
        track(root.path(), path);
        fs::remove_file(root.path().join(path)).unwrap();
        let error = run(root.path()).unwrap_err().to_string();
        assert!(
            error.contains("must not be tracked") && error.contains(".env.production"),
            "{error}"
        );
    }

    #[test]
    fn requires_every_positive_probe_ignored_and_negative_probes_trackable() {
        let root = fixture();
        for path in MANIFESTS
            .iter()
            .chain(SECRET_NAMES)
            .map(|name| format!("crates/demo/{name}"))
            .chain(std::iter::once(".edgezero/.env".to_owned()))
        {
            fs::write(
                root.path().join(".gitignore"),
                format!("{IGNORE}!/{path}\n"),
            )
            .unwrap();
            let error = run(root.path()).unwrap_err().to_string();
            assert!(
                error.contains(&format!("{path:?} is NOT gitignored")),
                "{error}"
            );
        }
        for path in MUST_NOT_IGNORE {
            fs::write(root.path().join(".gitignore"), format!("{IGNORE}/{path}\n")).unwrap();
            let error = run(root.path()).unwrap_err().to_string();
            assert!(
                error.contains(&format!("{path:?} must remain available")),
                "{error}"
            );
        }
    }

    #[test]
    fn git_errors_are_not_no_match() {
        let root = tempfile::tempdir().unwrap();
        assert!(run(root.path()).is_err());
        assert!(
            ignored(root.path(), ".env.example")
                .unwrap_err()
                .to_string()
                .contains("git check-ignore failed")
        );
    }
}
