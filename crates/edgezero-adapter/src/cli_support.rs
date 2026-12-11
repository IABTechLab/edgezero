#![allow(
    dead_code,
    reason = "helpers consumed conditionally via the `cli` feature in adapter crates"
)]

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(test)]
use edgezero_core::manifest::ManifestLoader;
use edgezero_core::manifest::{Manifest, canonicalize_outbound_host, canonicalize_outbound_hosts};

/// Walks up the directory tree looking for `manifest_name` alongside a `Cargo.toml`.
#[inline]
#[must_use]
pub fn find_manifest_upwards(start: &Path, manifest_name: &str) -> Option<PathBuf> {
    let mut current = Some(start);
    while let Some(dir) = current {
        let candidate = dir.join(manifest_name);
        if candidate.exists() && dir.join("Cargo.toml").exists() {
            return Some(candidate);
        }
        current = dir.parent();
    }
    None
}

/// Returns the workspace root for `dir` by walking upward and stopping at the
/// first `Cargo.toml` that contains a `[workspace]` table.  If no workspace
/// table is found, falls back to the highest ancestor containing a `Cargo.toml`,
/// and finally to `dir` itself.
#[inline]
#[must_use]
pub fn find_workspace_root(dir: &Path) -> PathBuf {
    let mut current: Option<&Path> = Some(dir);
    let mut candidate: Option<PathBuf> = None;

    while let Some(path) = current {
        let cargo = path.join("Cargo.toml");
        if cargo.exists() {
            candidate = Some(path.to_path_buf());
            if fs::read_to_string(&cargo).is_ok_and(|contents| contents.contains("[workspace]")) {
                break;
            }
        }
        current = path.parent();
    }

    candidate.unwrap_or_else(|| dir.to_path_buf())
}

/// Calculates the path distance between two directories based on shared leading components.
#[inline]
#[must_use]
pub fn path_distance(left: &Path, right: &Path) -> usize {
    let left_components: Vec<_> = left.components().collect();
    let right_components: Vec<_> = right.components().collect();

    let common = left_components
        .iter()
        .zip(&right_components)
        .take_while(|&(lhs, rhs)| lhs == rhs)
        .count();

    left_components
        .len()
        .saturating_sub(common)
        .saturating_add(right_components.len().saturating_sub(common))
}

/// Spawn `program args…` inheriting parent stdio, returning a
/// human-readable error message.
///
/// Used by every adapter's auth dispatch (`wrangler login`,
/// `fastly profile create`, `spin cloud login`, …). The
/// `install_hint` is appended to the not-found message so the
/// adapter can point operators at the right install instructions
/// (`npm install -g wrangler`, the Fastly CLI download page, etc.).
///
/// # Errors
/// Returns an error string if the binary is missing from `PATH`,
/// the child fails to spawn, or it exits non-zero.
#[inline]
pub fn run_native_cli(program: &str, args: &[&str], install_hint: &str) -> Result<(), String> {
    let status = Command::new(program).args(args).status().map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            format!("`{program}` not found on PATH; {install_hint}")
        } else {
            format!("failed to spawn `{program}`: {err}")
        }
    })?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "`{program} {}` exited with status {status}",
            args.join(" ")
        ))
    }
}

/// Reads the crate name from a `Cargo.toml`, supporting both the inline and `[package]` forms.
///
/// # Errors
/// Returns an error if the manifest cannot be read or its `[package].name` field is missing.
#[inline]
pub fn read_package_name(manifest: &Path) -> Result<String, String> {
    let contents = fs::read_to_string(manifest)
        .map_err(|err| format!("failed to read {}: {err}", manifest.display()))?;
    let table: toml::Value = toml::from_str(&contents)
        .map_err(|err| format!("failed to parse {}: {err}", manifest.display()))?;

    if let Some(name) = table
        .get("package")
        .and_then(|pkg| pkg.get("name"))
        .and_then(|value| value.as_str())
    {
        return Ok(name.to_owned());
    }

    if let Some(name) = table.get("name").and_then(|value| value.as_str()) {
        return Ok(name.to_owned());
    }

    Err(format!(
        "package.name or name missing from {}",
        manifest.display()
    ))
}

/// Verifies the selected Spin component's outbound host set against the application contract.
///
/// # Errors
/// Returns an operator-facing error when the Spin manifest/component is invalid or its canonical
/// `allowed_outbound_hosts` set differs from `[capabilities.outbound].hosts`.
#[inline]
pub fn validate_spin_outbound_host_contract(
    manifest: &Manifest,
    manifest_path: &Path,
    spin_manifest_path: &Path,
    component_selector: Option<&str>,
) -> Result<(), String> {
    let raw = fs::read_to_string(spin_manifest_path).map_err(|error| {
        format!(
            "failed to read Spin manifest at {}: {error}",
            spin_manifest_path.display()
        )
    })?;
    let parsed: toml::Value = toml::from_str(&raw).map_err(|error| {
        format!(
            "failed to parse {} as TOML: {error}",
            spin_manifest_path.display()
        )
    })?;
    let components = parsed
        .get("component")
        .and_then(toml::Value::as_table)
        .ok_or_else(|| {
            format!(
                "{}: no [component.*] declarations found",
                spin_manifest_path.display()
            )
        })?;
    let component = match component_selector {
        Some(selected) if components.contains_key(selected) => selected.to_owned(),
        Some(selected) => {
            return Err(format!(
                "Spin component {selected:?} is not declared in {}",
                spin_manifest_path.display()
            ));
        }
        None if components.len() == 1 => components
            .keys()
            .next()
            .cloned()
            .ok_or_else(|| "Spin component selection failed".to_owned())?,
        None => {
            return Err(format!(
                "{} declares {} components but no Spin component was selected",
                spin_manifest_path.display(),
                components.len()
            ));
        }
    };
    let component_table = components
        .get(&component)
        .and_then(toml::Value::as_table)
        .ok_or_else(|| {
            format!(
                "[component.{component}] in {} must be a table",
                spin_manifest_path.display()
            )
        })?;
    let platform_values = component_table
        .get("allowed_outbound_hosts")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| {
            format!(
                "[component.{component}].allowed_outbound_hosts is missing or not an array in {}",
                spin_manifest_path.display()
            )
        })?;
    let platform_hosts = platform_values
        .iter()
        .map(|value| {
            value.as_str().map(str::to_owned).ok_or_else(|| {
                format!(
                    "[component.{component}].allowed_outbound_hosts in {} must contain only strings",
                    spin_manifest_path.display()
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let http_hosts = platform_hosts
        .into_iter()
        .filter(|entry| !names_non_http_scheme(entry))
        .collect::<Vec<_>>();
    let expected = canonicalize_outbound_hosts(manifest.capabilities.outbound.hosts.as_deref())
        .map_err(|error| {
            format!(
                "invalid outbound host contract in {}: {error}",
                manifest_path.display()
            )
        })?;
    let actual = canonicalize_outbound_hosts(Some(&http_hosts)).map_err(|error| {
        let entry = http_hosts
            .iter()
            .find(|entry| canonicalize_outbound_host(entry).is_err())
            .map_or("", String::as_str);
        format!(
            "invalid [component.{component}].allowed_outbound_hosts entry {entry:?} in {}: {error}; EdgeZero cannot verify it against [capabilities.outbound].hosts",
            spin_manifest_path.display()
        )
    })?;
    if actual == expected {
        return Ok(());
    }
    Err(format!(
        "Spin outbound host drift: {} selects component `{component}` in {}; expected canonical allowed_outbound_hosts {expected:?}, found {actual:?}. Update that component field and rerun.",
        manifest_path.display(),
        spin_manifest_path.display()
    ))
}

/// Whether `entry` names a literal URL scheme other than `http` or `https`.
///
/// Such entries serve Spin's non-HTTP outbound APIs (Redis, PostgreSQL, MySQL, MQTT, TCP); Spin's
/// outbound HTTP never consults them. Wildcard (`*://`) and templated schemes are not literal and
/// stay subject to the HTTP host check.
fn names_non_http_scheme(entry: &str) -> bool {
    entry.split_once("://").is_some_and(|(scheme, _authority)| {
        scheme.starts_with(|first: char| first.is_ascii_alphabetic())
            && scheme.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
            })
            && !scheme.eq_ignore_ascii_case("http")
            && !scheme.eq_ignore_ascii_case("https")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn workspace_root_selects_the_nearest_manifest_or_input() {
        let dir = tempdir().unwrap();
        let outer = dir.path();
        let inner = outer.join("examples/app-demo");
        let crate_dir = inner.join("crates/my-adapter");
        fs::create_dir_all(&crate_dir).unwrap();
        assert_eq!(
            find_workspace_root(&crate_dir),
            crate_dir,
            "no Cargo manifest"
        );
        fs::write(
            outer.join("Cargo.toml"),
            "[workspace]\nmembers = [\"examples/*\"]",
        )
        .unwrap();
        assert_eq!(
            find_workspace_root(&crate_dir),
            outer,
            "one ancestor manifest"
        );
        fs::write(
            inner.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]",
        )
        .unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"my-adapter\"",
        )
        .unwrap();
        assert_eq!(
            find_workspace_root(&crate_dir),
            inner,
            "innermost workspace, not the package or outer workspace"
        );
    }

    #[test]
    fn path_distance_counts_divergence() {
        let left = Path::new("/a/b/c");
        let right = Path::new("/a/b/d/e");
        assert_eq!(path_distance(left, right), 3);
    }

    #[test]
    fn read_package_prefers_package_table() {
        let dir = tempdir().unwrap();
        let manifest = dir.path().join("Cargo.toml");
        for (case, contents) in [
            (
                "package wins",
                "name = \"wrong\"\n[package]\nname = \"demo\"\n",
            ),
            ("legacy root", "name = \"demo\"\n"),
        ] {
            fs::write(&manifest, contents).expect(case);
            assert_eq!(
                read_package_name(&manifest).expect(case),
                "demo",
                "{case}: name"
            );
        }
    }

    #[test]
    fn find_manifest_upwards_matches_manifest_name() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let child = root.join("nested/level");
        fs::create_dir_all(&child).unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]").unwrap();
        fs::write(root.join("demo.toml"), "[cfg]\n").unwrap();

        let found = find_manifest_upwards(&child, "demo.toml").expect("manifest");
        assert_eq!(found, root.join("demo.toml"));
    }

    #[test]
    fn run_native_cli_distinguishes_missing_commands_and_failed_exit() {
        for (command, hint, expected) in [
            (
                "edgezero-no-such-program-xyz",
                "install the thing",
                "install the thing",
            ),
            ("false", "hint", "exited with status"),
        ] {
            let error = run_native_cli(command, &[], hint).expect_err(command);
            assert!(error.contains(expected), "{command}: {error}");
        }
    }

    #[test]
    fn spin_outbound_host_contract_cases() {
        let dir = tempdir().expect("temp dir");
        let manifest_path = dir.path().join("edgezero.toml");
        let spin_path = dir.path().join("spin.toml");
        let selected = "[component.first]\nallowed_outbound_hosts = [\"https://*:*\"]\n[component.second]\nallowed_outbound_hosts = [\"https://api.example.com\"]\n";
        for (case, app, spin, component, diagnostics) in [
            (
                "canonical order",
                "[capabilities.outbound]\nhosts = [\"*\", \"api.example.com\"]\n",
                "[component.app]\nallowed_outbound_hosts = [\"https://api.example.com\", \"https://*:*\", \"http://*:*\"]\n",
                None,
                &[][..],
            ),
            (
                "selected component drift",
                "",
                selected,
                Some("second"),
                &[
                    "component `second`",
                    "https://*:*",
                    "https://api.example.com",
                ][..],
            ),
            (
                "default HTTPS only",
                "",
                "[component.app]\nallowed_outbound_hosts = [\"https://*:*\"]\n",
                None,
                &[][..],
            ),
            (
                "malformed port range",
                "",
                "[component.app]\nallowed_outbound_hosts = [\"https://*:1..5\"]\n",
                None,
                &["invalid [component.app]"][..],
            ),
            (
                "non-HTTP only drifts",
                "",
                "[component.app]\nallowed_outbound_hosts = [\"ftp://example.com\"]\n",
                None,
                &["Spin outbound host drift"][..],
            ),
            (
                "non-HTTP ignored alongside HTTPS",
                "",
                "[component.app]\nallowed_outbound_hosts = [\"https://*:*\", \"redis://cache:6379\", \"postgres://db.internal:5432\", \"mysql://db.internal\", \"mqtt://broker:1883\"]\n",
                None,
                &[][..],
            ),
            (
                "ambiguous selection",
                "",
                "[component.first]\nallowed_outbound_hosts = [\"https://*:*\"]\n[component.second]\nallowed_outbound_hosts = [\"https://*:*\"]\n",
                None,
                &["2 components"][..],
            ),
        ] {
            fs::write(&manifest_path, app).expect(case);
            fs::write(&spin_path, spin).expect(case);
            let loader = ManifestLoader::from_path(&manifest_path).expect(case);
            let result = validate_spin_outbound_host_contract(
                loader.manifest(),
                &manifest_path,
                &spin_path,
                component,
            );
            if diagnostics.is_empty() {
                result.expect(case);
            } else {
                let error = result.expect_err(case);
                for diagnostic in diagnostics {
                    assert!(error.contains(diagnostic), "{case}: {error}");
                }
            }
        }

        fs::write(&manifest_path, "").expect("write default app manifest");
        let loader = ManifestLoader::from_path(&manifest_path).expect("load default app manifest");
        for entry in [
            "*://example.com",
            "{{ scheme }}://example.com",
            "https://{{ api_host }}",
            "https://10.0.0.0/8",
        ] {
            fs::write(
                &spin_path,
                format!("[component.app]\nallowed_outbound_hosts = [\"https://*:*\", {entry:?}]\n"),
            )
            .expect(entry);
            let error = validate_spin_outbound_host_contract(
                loader.manifest(),
                &manifest_path,
                &spin_path,
                None,
            )
            .expect_err(entry);
            assert!(error.contains(&format!("{entry:?}")), "{entry}: {error}");
            assert!(error.contains("EdgeZero cannot verify"), "{entry}: {error}");
        }
    }
}
