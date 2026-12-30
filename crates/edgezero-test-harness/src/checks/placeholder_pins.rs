use super::legacy_typed_reads::{read_source, source_paths};
use crate::Result;
use std::path::Path;

// Keep each needle split in source; this module is itself in the scan scope.
const NEEDLES: [(&str, &str); 7] = [
    (concat!("..", "."), "ASCII ellipsis"),
    ("\u{2026}", "Unicode ellipsis"),
    (concat!("fixed-hex-", "value"), "fixed hex stand-in"),
    (concat!("FIXME_", "SHA"), "unfinished SHA"),
    (concat!("dead", "beef"), "dummy hex"),
    (concat!("<he", "x>"), "angle-bracket hex"),
    (concat!("00000000", "00000000"), "all-zero placeholder"),
];

fn is_pin_file(name: &str) -> bool {
    name.strip_suffix(".rs")
        .is_some_and(|stem| stem.contains("pin"))
}

fn violations(path: &Path, text: &str) -> Vec<String> {
    let mut hits = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.split_once("//").is_some_and(|(_, comment)| {
            ["refuses", "placeholder", "Phase A", "spec section"]
                .iter()
                .any(|marker| comment.contains(marker))
        }) {
            continue;
        }
        for (needle, label) in NEEDLES {
            if line.contains(needle) {
                hits.push(format!(
                    "{}:{}:{line}: violation: placeholder pin — {label}",
                    path.display(),
                    index + 1
                ));
            }
        }
    }
    hits
}

pub(super) fn run(root: &Path) -> Result<()> {
    let paths = source_paths(root, is_pin_file, true)?;
    if paths.is_empty() {
        return Err("no pin files found under crates/ and examples/".into());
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
            "{} placeholder pin(s) found. Replace with the real computed SHA.\n{}",
            hits.len(),
            hits.join("\n")
        )
        .into());
    }
    println!("placeholder pins: {} pin files clean", paths.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn rejects_every_form_and_counts_matching_forms_not_occurrences() {
        let path = Path::new("crates/a/tests/pins.rs");
        for (needle, label) in NEEDLES {
            let line = format!("const SHA: &str = \"{needle} {needle}\";");
            assert_eq!(
                violations(path, &format!("// line one\n{line}\n")),
                [format!(
                    "{}:2:{line}: violation: placeholder pin — {label}",
                    path.display()
                )]
            );
        }
        let line = [concat!("dead", "beef"), &"0".repeat(20)].concat();
        assert_eq!(violations(path, &line).len(), 2);
    }

    #[test]
    fn allowed_contexts_and_near_misses() {
        let path = Path::new("pins.rs");
        let dummy = concat!("dead", "beef");
        for line in [
            format!("\"{dummy}\"; // placeholder until computed"),
            format!("// refuses {dummy}"),
            format!("// Phase A: {dummy}"),
            format!("// spec section 13.1 {dummy}"),
            "0".repeat(15),
            "DEADBEEF".into(),
            "let r = 0..=9;".into(),
        ] {
            assert!(violations(path, &line).is_empty(), "{line}");
        }
        for line in [
            format!("/* placeholder */ \"{dummy}\""),
            format!("placeholder: \"{dummy}\""),
            format!("\"{dummy}\"; // TODO"),
        ] {
            assert_eq!(violations(path, &line).len(), 1, "{line}");
        }
    }

    #[test]
    fn scan_matches_case_sensitive_basenames_in_both_roots_including_target() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        fs::create_dir_all(root.join("crates/pin")).unwrap();
        assert!(run(root).unwrap_err().to_string().contains("examples"));
        fs::create_dir_all(root.join("examples/target/out")).unwrap();
        for path in [
            "crates/pin/lib.rs",
            "crates/PIN.rs",
            "crates/pin.rs.hbs",
            "outside_pin.rs",
        ] {
            fs::write(root.join(path), concat!("dead", "beef")).unwrap();
        }
        assert!(run(root).unwrap_err().to_string().contains("no pin files"));
        fs::write(root.join("crates/.pin.rs"), "// clean").unwrap();
        run(root).unwrap();
        fs::write(
            root.join("examples/target/out/spin.rs"),
            concat!("dead", "beef"),
        )
        .unwrap();
        let error = run(root).unwrap_err().to_string();
        assert!(error.contains("1 placeholder pin(s)"), "{error}");
        assert!(error.contains("examples/target/out/spin.rs:1:"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn scans_file_symlinks_but_not_directory_symlinks() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        for path in ["crates", "examples", "outside"] {
            fs::create_dir(root.join(path)).unwrap();
        }
        let outside = root.join("outside/pin.rs");
        fs::write(&outside, concat!("dead", "beef")).unwrap();
        std::os::unix::fs::symlink(root.join("outside"), root.join("crates/linked")).unwrap();
        assert!(run(root).unwrap_err().to_string().contains("no pin files"));
        std::os::unix::fs::symlink(outside, root.join("crates/link_pin.rs")).unwrap();
        assert!(
            run(root)
                .unwrap_err()
                .to_string()
                .contains("crates/link_pin.rs:1:")
        );
    }

    #[test]
    fn module_source_passes_its_own_scan() {
        assert!(
            violations(
                Path::new("placeholder_pins.rs"),
                include_str!("placeholder_pins.rs")
            )
            .is_empty()
        );
    }
}
