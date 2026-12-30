use crate::Result;
use std::{fs, ops::Range, path::Path, process::Command};

mod forms;
mod text;

const ACTIVE_SURFACES: &[&str] = &[
    "crates",
    "examples/app-demo",
    "crates/edgezero-test-harness/fixtures/reusable-app",
    ".github/actions",
    ".github/workflows",
    "docs/.vitepress",
    "docs/guide",
    "docs/index.md",
    "docs/superpowers/specs",
    "docs/superpowers/plans/2026-09-26-platform-memory-ceiling.md",
    "docs/superpowers/plans/2026-09-28-platform-resource-metadata.md",
    "scripts",
    "README.md",
    "CLAUDE.md",
    "TODO.md",
    "Cargo.toml",
    "CHANGELOG.md",
];

const PUBLIC_SURFACES: &[&str] = &["crates", "examples/app-demo", "docs/guide", "README.md"];
const GENERATOR_EXCLUSION: &str = ":(exclude)crates/edgezero-cli/src/generator.rs";

// Keep the exclusions specific to the rules whose historical negative assertions need them.
// The split patterns also keep the checker itself in scope without reporting its own rules.
const GREP_RULES: &[(&str, &[&str])] = &[
    (
        concat!(
            "Proxy(Client|Handle|Request|Response|Service)|proxy",
            "_handle|edgezero_core::pro",
            "xy|crate::pro",
            "xy|pub mod pro",
            "xy"
        ),
        &[
            "crates",
            "examples/app-demo",
            "docs/guide",
            "README.md",
            "CLAUDE.md",
            "TODO.md",
            "Cargo.toml",
            ".claude/agents/code-architect.md",
        ],
    ),
    (
        concat!(
            "Response",
            "Returned|begin",
            "_owned|[A-Z]+_RESPONSE_STREAM_BUFFER_BYTES|SpinFull",
            "Response|Captured(Cloudflare|Spin)Response|EdgeZeroAxum",
            "Service|dispatch_for",
            "_test|pub (async )?fn (from_core_response|into_axum_response)|buffered (fallback|passthrough)|16 MiB downstream conver",
            r"sion fallback|Response -> Workers Response \(buffered bodies\)"
        ),
        &[
            "crates",
            "examples/app-demo",
            "docs/guide",
            "README.md",
            "TODO.md",
            "Cargo.toml",
            GENERATOR_EXCLUSION,
        ],
    ),
    (
        r"#\[fastly::main\]",
        &[
            "crates/edgezero-adapter-fastly/src/templates",
            "examples/app-demo",
            "docs/guide",
            "README.md",
        ],
    ),
    (
        concat!(
            r"\.send_all\(|SendAll",
            "SlotIsolation|send-all-slot",
            "-isolation|(run|serve)_app_with_request_extensions"
        ),
        &[
            "crates",
            "examples/app-demo",
            "docs/guide",
            "README.md",
            "CLAUDE.md",
            "TODO.md",
            GENERATOR_EXCLUSION,
        ],
    ),
    (
        concat!(
            "OutboundBatch::from",
            r"_stream|while[[:space:]]+let[[:space:]]+Some\([^)]*\)[[:space:]]*=[[:space:]]*batch\.next\(\)\.await|send_all_until\(.*\)\.await\.slots|Result<OutboundBatchResults,[[:space:]]*EdgeError>"
        ),
        &[
            "crates",
            "examples/app-demo",
            "docs/guide",
            "README.md",
            "CLAUDE.md",
            "TODO.md",
        ],
    ),
    (
        "stream_to_client|send_to_client|send_with_registries",
        &[
            "crates/edgezero-adapter-fastly/src/templates",
            "examples/app-demo/crates/app-demo-adapter-fastly",
        ],
    ),
    (
        r"fn configure(_app)?\([^)]*&mut (EdgeZeroApp|edgezero_core::app::App|App)[^)]*\)[[:space:]]*\{",
        PUBLIC_SURFACES,
    ),
    (
        concat!(
            r"fn build_app\(\)[[:space:]]*->[[:space:]]*App|AdmissionDecision::Refuse[[:space:]]*\(|ResponseEgress",
            r"Envelope[^[:space:]]*\.into_response|envelope\.into_response\(\)"
        ),
        PUBLIC_SURFACES,
    ),
    (
        r"(extensions(_mut)?\(\)|extensions)\.insert\(ResponseEgressCompletion",
        &[
            "crates",
            "examples/app-demo",
            "docs/guide",
            "README.md",
            ":(exclude)crates/edgezero-core/src/response_egress.rs",
        ],
    ),
    (
        concat!(
            "DetachedResponseEgressCompletion",
            "Factory|set_detached_response_egress_completion",
            "_factory"
        ),
        &[
            "crates",
            "examples/app-demo",
            "docs/guide",
            "docs/superpowers/specs",
            "README.md",
            GENERATOR_EXCLUSION,
        ],
    ),
    (
        concat!(
            "ResponseEgressDeadline::ne",
            r"w[[:space:]]*\(|ResponseEgressDeadline::dead",
            "line|pub[[:space:]]+(const[[:space:]]+)?fn[[:space:]]+dead",
            r"line\(self\)"
        ),
        ACTIVE_SURFACES,
    ),
    (
        concat!(
            "DeploySta",
            "ged|deploy_sta",
            "ged|deploy-sta",
            "ged|--sta",
            "ged"
        ),
        ACTIVE_SURFACES,
    ),
];

fn grep_result(status: Option<i32>, stdout: &str, stderr: &str) -> Result<Option<String>> {
    match status {
        Some(0) => Ok(Some(stdout.trim_end_matches('\n').to_owned())),
        Some(1) => Ok(None),
        _ => Err(format!("git grep failed ({status:?}): {}", stderr.trim_end()).into()),
    }
}

fn grep(
    git: &impl Fn() -> Command,
    root: &Path,
    pattern: &str,
    paths: &[&str],
) -> Result<Option<String>> {
    let output = git()
        .current_dir(root)
        .args(["grep", "-nE", pattern, "--"])
        .args(paths)
        .output()
        .map_err(|error| format!("could not run git grep: {error}"))?;
    grep_result(
        output.status.code(),
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
    )
}

fn scan_files(
    git: &impl Fn() -> Command,
    root: &Path,
    flags: &[&str],
    skip: impl Fn(&str) -> bool,
    find: impl Fn(&str, &str) -> Vec<Range<usize>>,
) -> Result<Vec<String>> {
    let output = git()
        .current_dir(root)
        .arg("ls-files")
        .args(flags)
        .args(["-z", "--"])
        .args(ACTIVE_SURFACES)
        .output()
        .map_err(|error| format!("could not run git ls-files: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git ls-files failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim_end()
        )
        .into());
    }
    let mut violations = Vec::new();
    for path in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        let path = std::str::from_utf8(path)
            .map_err(|error| format!("git ls-files returned a non-UTF-8 path: {error}"))?;
        if skip(path) {
            continue;
        }
        let bytes =
            fs::read(root.join(path)).map_err(|error| format!("cannot read {path}: {error}"))?;
        let source = String::from_utf8_lossy(&bytes);
        let mut line = 1;
        let mut previous = 0;
        for span in find(path, &source) {
            line += source.as_bytes()[previous..span.start]
                .iter()
                .filter(|byte| **byte == b'\n')
                .count();
            previous = span.start;
            let spelling = text::collapse_space(&source[span]);
            violations.push(format!("{path}:{line}:{spelling}"));
        }
    }
    Ok(violations)
}

fn detached_send_tuples(source: &str) -> Vec<Range<usize>> {
    const DECISION: &str = "DetachedResponseEgressDecision";
    source
        .match_indices(DECISION)
        .filter_map(|(start, _)| {
            if start > 0 && text::is_word_byte(source.as_bytes()[start - 1]) {
                return None;
            }
            let following =
                text::skip_trivia(&source[start + DECISION.len()..])?.strip_prefix("::")?;
            let following = text::skip_trivia(following)?.strip_prefix("Send")?;
            let following = text::skip_trivia(following)?.strip_prefix('(')?;
            Some(start..source.len() - following.len())
        })
        .collect()
}

fn run_with_git(root: &Path, git: impl Fn() -> Command) -> Result<()> {
    let mut diagnostics = Vec::new();
    let run_grep = |rules: &[(&str, &[&str])], diagnostics: &mut Vec<String>| {
        for &(pattern, paths) in rules {
            match grep(&git, root, pattern, paths) {
                Ok(Some(matches)) => diagnostics.push(matches),
                Ok(None) => (),
                Err(error) => diagnostics.push(error.to_string()),
            }
        }
    };
    let (first, last) = GREP_RULES.split_at(10);
    run_grep(first, &mut diagnostics);
    for result in [
        scan_files(
            &git,
            root,
            &[],
            |_| false,
            |_, source| detached_send_tuples(source),
        ),
        scan_files(
            &git,
            root,
            &["--cached", "--others", "--exclude-standard"],
            forms::is_allowlisted,
            forms::for_path,
        ),
    ] {
        match result {
            Ok(matches) => diagnostics.extend(matches),
            Err(error) => diagnostics.push(error.to_string()),
        }
    }
    run_grep(last, &mut diagnostics);
    if diagnostics.is_empty() {
        return Ok(());
    }
    Err(format!(
        "legacy outbound API check failed:\n{}",
        diagnostics.join("\n")
    )
    .into())
}

pub(super) fn run(root: &Path) -> Result<()> {
    run_with_git(root, || Command::new("git"))
}

#[cfg(test)]
mod tests;
