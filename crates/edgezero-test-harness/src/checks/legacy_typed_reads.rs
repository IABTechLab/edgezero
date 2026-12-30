use crate::Result;
use regex::Regex;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};

const NESTED_GATE: &str = "check_no_nested_app_config.rs";

static CONFIG_READ: LazyLock<Regex> = LazyLock::new(|| {
    // GNU grep in a UTF-8 locale treats these four Unicode spaces differently.
    let space = r"[\s--[\u{85}\u{a0}\u{2007}\u{202f}]]";
    Regex::new(&format!(
        r"config_store_default\(\)\?{space}*\.{space}*get\("
    ))
    .unwrap()
});
static NESTED_CONFIG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(concat!("AppConfig<[^>]*App", "Config<")).unwrap());
const SECRET_READ: &str = concat!("secret_store.require_str(", "&cfg.");
const OLD_SERDE: &str = concat!("config_out_of_date", "_from_serde");

// Both source guards use the working tree, including untracked and generated Rust sources.
pub(super) fn source_paths(
    root: &Path,
    keep: impl Fn(&str) -> bool,
    follow_file_links: bool,
) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let mut directories = vec![root.join("crates"), root.join("examples")];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(&directory)
            .map_err(|error| format!("cannot scan {}: {error}", directory.display()))?
        {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                directories.push(path);
            } else if keep(&entry.file_name().to_string_lossy())
                && (kind.is_file() || (follow_file_links && kind.is_symlink() && path.is_file()))
            {
                paths.push(path);
            }
        }
    }
    paths.sort_unstable();
    Ok(paths)
}

pub(super) fn read_source(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()).into())
}

fn is_rust(name: &str) -> bool {
    name.ends_with(".rs") || name.ends_with(".rs.hbs")
}

fn violations(path: &Path, text: &str) -> Vec<String> {
    let outside_target = !path
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .any(|part| part.as_os_str() == "target");
    let scan_nested = outside_target && path.file_name().is_some_and(|name| name != NESTED_GATE);
    let scan_serde = outside_target && path.extension().is_some_and(|ext| ext == "rs");
    let mut violations = Vec::new();
    for (index, line) in text.lines().enumerate() {
        for (matched, message) in [
            (
                CONFIG_READ.is_match(line),
                "legacy per-leaf config read — use AppConfig<C> extractor instead",
            ),
            (
                line.contains(SECRET_READ),
                "legacy per-leaf secret read — use AppConfig<C> extractor instead",
            ),
            (
                scan_nested && NESTED_CONFIG.is_match(line),
                "nested AppConfig extractor is illegal per spec 3.3",
            ),
            (
                scan_serde && line.contains(OLD_SERDE),
                "superseded config serde constructor — use store_deserialization_from_serde",
            ),
        ] {
            if matched {
                violations.push(format!(
                    "{}:{}:{line}: violation: {message}",
                    path.display(),
                    index + 1
                ));
            }
        }
    }
    violations
}

pub(super) fn run(root: &Path) -> Result<()> {
    let paths = source_paths(root, is_rust, false)?;
    if paths.is_empty() {
        return Err("no Rust sources found under crates/ and examples/".into());
    }
    let mut hits = Vec::new();
    for path in &paths {
        let text = read_source(path)?;
        hits.extend(violations(
            path.strip_prefix(root)?,
            &String::from_utf8_lossy(&text),
        ));
    }
    if !hits.is_empty() {
        return Err(format!(
            "{} violation(s) found. Migrate to the AppConfig<C> blob-model extractor.\n{}",
            hits.len(),
            hits.join("\n")
        )
        .into());
    }
    println!("legacy typed reads: {} Rust files clean", paths.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NESTED: &str = concat!("AppConfig<Option<App", "Config<T>>>");
    const CONFIG: &str = concat!("config_store_default()", "?.get(\"x\")");
    const SECRET: &str = concat!("secret_store.require_str(", "&cfg.api_key)");

    #[test]
    fn source_patterns_preserve_matching_and_near_misses() {
        let path = Path::new("crates/a/src/lib.rs");
        for (line, diagnostic) in [
            (CONFIG, "legacy per-leaf config read"),
            (
                concat!("config_store_default()", "? . get(\"x\")"),
                "legacy per-leaf config read",
            ),
            (
                concat!("config_store_default()", "?\t.\tget(\"x\")"),
                "legacy per-leaf config read",
            ),
            (
                concat!("config_store_default()", "?\u{2003}.get(\"x\")"),
                "legacy per-leaf config read",
            ),
            (SECRET, "legacy per-leaf secret read"),
            (NESTED, "nested AppConfig extractor"),
            (OLD_SERDE, "superseded config serde constructor"),
        ] {
            let hits = violations(path, &format!("// line one\n{line}\n"));
            assert_eq!(hits.len(), 1, "{line:?}");
            assert!(hits[0].starts_with(&format!(
                "crates/a/src/lib.rs:2:{line}: violation: {diagnostic}"
            )));
        }
        for line in [
            "config_store_default().get(\"x\")",
            "config_store_default()?.get_all(\"x\")",
            concat!("config_store_default()", "?\u{a0}.get(\"x\")"),
            "secret_store.require_str( &cfg.api_key)",
            "secret_store.require_str(&config.api_key)",
            "AppConfig<T>, AppConfig<U>",
            concat!("AppConfig<Option<\nApp", "Config<T>>>"),
        ] {
            assert!(violations(path, line).is_empty(), "{line}");
        }
    }

    #[test]
    fn scoped_exemptions_apply_to_only_the_intended_rules() {
        for (path, expected_count) in [
            ("crates/a/src/lib.rs", 4),
            ("crates/a/target/out/lib.rs", 2),
            ("examples/a/src/lib.rs.hbs", 3),
            ("examples/a/target/lib.rs.hbs", 2),
            ("crates/a/check_no_nested_app_config.rs", 3),
            ("crates/a/not-target/lib.rs", 4),
        ] {
            let hits = violations(
                Path::new(path),
                &[CONFIG, SECRET, NESTED, OLD_SERDE].join("\n"),
            );
            assert_eq!(hits.len(), expected_count, "{path}: {hits:?}");
        }
    }

    #[test]
    fn scan_checks_both_roots_and_templates_but_not_other_files_or_links() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        fs::create_dir(root.join("crates")).unwrap();
        assert!(run(root).unwrap_err().to_string().contains("examples"));
        fs::create_dir(root.join("examples")).unwrap();
        fs::write(root.join("crates/example.md"), SECRET).unwrap();
        fs::write(root.join("ignored.rs"), SECRET).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("ignored.rs"), root.join("crates/link.rs")).unwrap();
        assert!(
            run(root)
                .unwrap_err()
                .to_string()
                .contains("no Rust sources")
        );
        fs::write(
            root.join("crates/lib.rs"),
            b"// clean with invalid UTF-8: \xff",
        )
        .unwrap();
        run(root).unwrap();
        fs::write(root.join("examples/lib.rs.hbs"), SECRET).unwrap();
        let error = run(root).unwrap_err().to_string();
        assert!(error.contains("1 violation(s)"), "{error}");
        assert!(error.contains("examples/lib.rs.hbs:1:"), "{error}");
    }

    #[test]
    fn module_source_passes_its_own_scan() {
        assert!(
            violations(
                Path::new("legacy_typed_reads.rs"),
                include_str!("legacy_typed_reads.rs")
            )
            .is_empty()
        );
    }
}
