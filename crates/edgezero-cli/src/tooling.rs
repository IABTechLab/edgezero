//! Tooling commands: `edgezero env` and `edgezero tools …`.
//!
//! These are parsed by [`crate::tooling::ToolingCli`] before the normal [`crate::args::Args`]
//! parser, so [`crate::args::Command`] stays unchanged and downstream CLIs
//! that match on it exhaustively keep compiling. See
//! `docs/guide/mise-apps.md` for how mise tasks and plugins call them.
#![expect(
    clippy::arbitrary_source_item_ordering,
    reason = "items are grouped by command, each with its constants and helpers"
)]

use crate::stream::stdout_line;
use clap::{Parser, Subcommand, ValueEnum};
use edgezero_adapter::process;
use edgezero_adapter::{scaffold, tool_versions};
use edgezero_core::manifest::ManifestLoader;
use semver::Version;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use toml_edit::{DocumentMut, Item, value};

/// Arguments for the tooling commands.
#[derive(Debug, Parser)]
#[command(name = "edgezero", about = "EdgeZero tooling commands")]
pub struct ToolingCli {
    #[command(subcommand)]
    pub cmd: ToolingCmd,
}

/// The tooling subcommands.
#[derive(Debug, Subcommand)]
pub enum ToolingCmd {
    /// Print the manifest's literal `[[environment.variables]]` values.
    Env(EnvArgs),
    /// Compare, sync and look up tool versions.
    #[command(subcommand)]
    Tools(ToolsCmd),
}

/// `edgezero tools` subcommands.
#[derive(Debug, Subcommand)]
pub enum ToolsCmd {
    /// Compare the app's tools with the versions this `EdgeZero` was tested with.
    Check(CheckArgs),
    /// Write `EdgeZero`'s tool versions into the app's `.tool-versions`.
    Sync(SyncArgs),
    /// Print the highest `SemVer` tag from a list or a git remote.
    Latest(LatestArgs),
    /// Point the app's `edgezero-*` dependencies at a local `EdgeZero` checkout.
    Link(LinkArgs),
    /// Undo `tools link`.
    Unlink(UnlinkArgs),
}

/// Output format.
#[derive(Clone, Copy, Debug, Default, ValueEnum, PartialEq, Eq)]
pub enum Format {
    #[default]
    Text,
    Json,
}

#[derive(Debug, clap::Args)]
pub struct EnvArgs {
    /// Path to the manifest.
    #[arg(long, default_value = "edgezero.toml")]
    pub manifest: PathBuf,
    /// Include variables scoped to this adapter.
    #[arg(long)]
    pub adapter: Option<String>,
    #[arg(long, value_enum, default_value_t)]
    pub format: Format,
}

#[derive(Debug, clap::Args)]
pub struct CheckArgs {
    /// The app's root directory.
    #[arg(long, default_value = ".")]
    pub dir: PathBuf,
    #[arg(long, value_enum, default_value_t)]
    pub format: Format,
    /// Exit 1 when any tool is not `ok` or `override`.
    #[arg(long)]
    pub strict: bool,
    /// Instead, check GitHub workflows set up pinned tools before using them.
    #[arg(long)]
    pub ci: bool,
}

#[derive(Debug, clap::Args)]
pub struct SyncArgs {
    #[arg(long, default_value = ".")]
    pub dir: PathBuf,
    /// Also set `rust-toolchain.toml`'s channel.
    #[arg(long)]
    pub rust_toolchain: bool,
    /// Also add the `EdgeZero` include, task includes and doctor checks to `mise.toml`.
    #[arg(long)]
    pub with_mise: bool,
    /// Print what would change without writing.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, clap::Args)]
pub struct LatestArgs {
    /// Read tags from this git remote (`git ls-remote --tags`).
    #[arg(long, conflicts_with = "tags")]
    pub remote: Option<String>,
    /// Consider pre-releases.
    #[arg(long)]
    pub pre: bool,
    /// Tags to choose from.
    pub tags: Vec<String>,
}

#[derive(Debug, clap::Args)]
pub struct LinkArgs {
    /// The local `EdgeZero` checkout.
    pub path: PathBuf,
    #[arg(long, default_value = ".")]
    pub dir: PathBuf,
    /// Link even with uncommitted changes.
    #[arg(long)]
    pub allow_dirty: bool,
}

#[derive(Debug, clap::Args)]
pub struct UnlinkArgs {
    #[arg(long, default_value = ".")]
    pub dir: PathBuf,
    /// Restore even when the files changed since linking.
    #[arg(long)]
    pub force: bool,
}

/// Whether `argv` names a tooling command, so `main` parses it with
/// [`ToolingCli`] instead of the normal parser.
#[must_use]
#[inline]
pub fn is_tooling_command<I>(argv: I) -> bool
where
    I: IntoIterator<Item = String>,
{
    matches!(argv.into_iter().nth(1).as_deref(), Some("env" | "tools"))
}

/// Run a tooling command.
///
/// # Errors
/// Returns a human-readable error, or the report itself when `--strict`
/// finds a problem.
#[inline]
pub fn run(cli: ToolingCli) -> Result<(), String> {
    match cli.cmd {
        ToolingCmd::Env(args) => run_env(&args),
        ToolingCmd::Tools(ToolsCmd::Check(args)) if args.ci => run_check_ci(&args),
        ToolingCmd::Tools(ToolsCmd::Check(args)) => run_check(&args),
        ToolingCmd::Tools(ToolsCmd::Sync(args)) => run_sync(&args),
        ToolingCmd::Tools(ToolsCmd::Latest(args)) => run_latest(&args),
        ToolingCmd::Tools(ToolsCmd::Link(args)) => run_link(&args),
        ToolingCmd::Tools(ToolsCmd::Unlink(args)) => run_unlink(&args),
    }
}

fn print(text: &str) -> Result<(), String> {
    stdout_line(text.trim_end()).map_err(|err| err.to_string())
}

/// The file's bytes, or `None` when it does not exist. Every other failure is
/// an error, so callers never replace a file they could not read.
fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{}: {err}", path.display())),
    }
}

/// [`read_optional`] as text; a missing file is empty.
fn read_text_or_empty(path: &Path) -> Result<String, String> {
    String::from_utf8(read_optional(path)?.unwrap_or_default())
        .map_err(|err| format!("{}: {err}", path.display()))
}

// --- env -------------------------------------------------------------------

fn run_env(args: &EnvArgs) -> Result<(), String> {
    let loader = ManifestLoader::from_path(&args.manifest)
        .map_err(|err| format!("{}: {err}", args.manifest.display()))?;
    let vars = env_values(&loader, args.adapter.as_deref());
    match args.format {
        Format::Json => print(&Value::Object(vars).to_string()),
        Format::Text => {
            let mut out = String::new();
            for (key, val) in &vars {
                let _infallible = writeln!(out, "{key}={}", val.as_str().unwrap_or_default());
            }
            print(&out)
        }
    }
}

/// Literal variable values only: never `env =` references or secrets.
fn env_values(loader: &ManifestLoader, adapter: Option<&str>) -> Map<String, Value> {
    let manifest = loader.manifest();
    let mut out = Map::new();
    match adapter {
        Some(id) => {
            for binding in manifest.environment_for(id).variables {
                if let Some(val) = binding.value {
                    out.insert(binding.env, Value::String(val));
                }
            }
        }
        None => {
            for binding in &manifest.environment().variables {
                if let (Some(val), true) = (&binding.value, binding.adapters.is_empty()) {
                    let key = binding.env.clone().unwrap_or_else(|| binding.name.clone());
                    out.insert(key, Value::String(val.clone()));
                }
            }
        }
    }
    out
}

// --- versions --------------------------------------------------------------

/// `.tool-versions` name → mise name, for the tools `EdgeZero` pins.
const TRACKED: [(&str, &str); 6] = [
    ("rust", "rust"),
    ("nodejs", "node"),
    ("fastly", "fastly"),
    ("viceroy", "viceroy"),
    ("spin", "spin"),
    ("wasmtime", "wasmtime"),
];

/// Parse a version with an optional leading `v`; `None` when it isn't `SemVer`.
fn parse_version(raw: &str) -> Option<Version> {
    let trimmed = raw.trim();
    Version::parse(trimmed.strip_prefix('v').unwrap_or(trimmed)).ok()
}

/// `older`, `newer`, `ok` or `unknown` for `actual` against `expected`.
fn compare(actual: &str, expected: &str) -> &'static str {
    if actual == expected {
        return "ok";
    }
    match (parse_version(actual), parse_version(expected)) {
        (Some(have), Some(want)) if have == want => "ok",
        (Some(have), Some(want)) if have < want => "older",
        (Some(_), Some(_)) => "newer",
        _ => "unknown",
    }
}

/// `.tool-versions` as `tool → version` (the first version on each line).
fn read_tool_versions(path: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let tool = fields.next().filter(|tool| !tool.starts_with('#'))?;
            Some((tool.to_owned(), fields.next()?.to_owned()))
        })
        .collect()
}

/// One resolved tool: its version and the config file that chose it.
struct Resolved {
    version: String,
    source: Option<String>,
}

/// Tools as mise resolves them in `dir`, or `.tool-versions` without mise.
fn resolved_tools(dir: &Path) -> BTreeMap<String, Resolved> {
    let from_mise = Process::new("mise")
        .args(["ls", "--current", "--json"])
        .current_dir(dir)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| serde_json::from_slice::<Value>(&out.stdout).ok());
    if let Some(Value::Object(tools)) = from_mise {
        return tools
            .into_iter()
            .filter_map(|(name, entries)| {
                let entry = entries.as_array()?.first()?;
                let version = entry.get("version")?.as_str()?.to_owned();
                let source = entry
                    .get("source")
                    .and_then(|src| src.get("path"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                Some((name, Resolved { version, source }))
            })
            .collect();
    }
    read_tool_versions(&dir.join(".tool-versions"))
        .into_iter()
        .map(|(tool, version)| {
            let name = TRACKED
                .iter()
                .find(|(file_name, _)| *file_name == tool)
                .map_or(tool, |(_, mise_name)| (*mise_name).to_owned());
            (
                name,
                Resolved {
                    version,
                    source: None,
                },
            )
        })
        .collect()
}

/// The `edgezero-cli` dependency's git ref, as the include template reads it.
fn edgezero_ref(dir: &Path) -> Option<(&'static str, String)> {
    let doc = fs::read_to_string(dir.join("Cargo.toml"))
        .ok()?
        .parse::<DocumentMut>()
        .ok()?;
    let dep = doc
        .get("workspace")?
        .get("dependencies")?
        .get("edgezero-cli")?;
    for kind in ["path", "tag", "rev", "branch"] {
        if let Some(found) = dep.get(kind).and_then(Item::as_str) {
            return Some((kind, found.to_owned()));
        }
    }
    dep.get("git").map(|_| ("none", "main".to_owned()))
}

/// Whether the app in `dir` pins `tool` on purpose. `.tool-versions` does not
/// count: `tools sync` writes it, so another version there is only out of date.
fn is_override(tool: &Resolved, dir: &Path) -> bool {
    tool.source.as_deref().is_some_and(|source| {
        let path = Path::new(source);
        path.starts_with(dir) && !path.ends_with(".tool-versions")
    })
}

fn run_check(args: &CheckArgs) -> Result<(), String> {
    let resolved = resolved_tools(&args.dir);
    let dir = fs::canonicalize(&args.dir).unwrap_or_else(|_| args.dir.clone());
    let mut rows = Vec::new();
    for (file_name, mise_name) in TRACKED {
        let Some(expected) = tool_versions::pin(file_name) else {
            continue;
        };
        let (status, actual) = match resolved.get(mise_name) {
            None => ("missing", String::new()),
            Some(tool) => {
                let direction = compare(&tool.version, expected);
                let status = if direction != "ok" && is_override(tool, &dir) {
                    "override"
                } else {
                    direction
                };
                (status, tool.version.clone())
            }
        };
        rows.push(
            json!({"tool": mise_name, "status": status, "actual": actual, "expected": expected}),
        );
    }
    if let Some(channel) = rust_toolchain_channel(&args.dir) {
        let rust = resolved.get("rust").map(|tool| tool.version.as_str());
        if rust.is_some_and(|version| version != channel) {
            rows.push(
                json!({"tool": "rust-toolchain.toml", "status": "toolchain-conflict",
                "actual": channel, "expected": rust.unwrap_or_default()}),
            );
        }
    }
    if let Some((kind, git_ref)) = edgezero_ref(&args.dir)
        && (kind == "branch" || kind == "none")
    {
        rows.push(json!({"tool": "edgezero", "status": "floating ref",
            "actual": git_ref, "expected": "a tag or rev"}));
    }
    let failed = rows
        .iter()
        .any(|row| !matches!(row["status"].as_str(), Some("ok" | "override")));
    match args.format {
        Format::Json => print(&Value::Array(rows).to_string())?,
        Format::Text => {
            let mut out = String::new();
            for row in &rows {
                let _infallible = writeln!(
                    out,
                    "{:<22} {:<18} have {:<12} want {}",
                    row["tool"].as_str().unwrap_or_default(),
                    row["status"].as_str().unwrap_or_default(),
                    row["actual"].as_str().unwrap_or("-"),
                    row["expected"].as_str().unwrap_or_default(),
                );
            }
            print(&out)?;
        }
    }
    if args.strict && failed {
        return Err("tools check: some tools differ from EdgeZero's pins".to_owned());
    }
    Ok(())
}

fn rust_toolchain_channel(dir: &Path) -> Option<String> {
    let doc = fs::read_to_string(dir.join("rust-toolchain.toml"))
        .ok()?
        .parse::<DocumentMut>()
        .ok()?;
    doc.get("toolchain")?
        .get("channel")?
        .as_str()
        .map(str::to_owned)
}

// --- check --ci --------------------------------------------------------------

/// Commands that need pinned tools, and the steps that pin them.
const NEEDS_TOOLS: [&str; 7] = [
    "cargo ",
    "rustup ",
    "npm ",
    "npx ",
    "fastly ",
    "spin ",
    "wrangler ",
];
const SETS_UP_TOOLS: [&str; 4] = [
    "jdx/mise-action",
    "actions-rust-lang/setup-rust-toolchain",
    "dtolnay/rust-toolchain",
    "actions/setup-node",
];

/// Jobs whose steps run a tool before any step sets up pinned tools.
///
/// A line-based scan of the workflow YAML: job keys share the indentation of
/// the first line under `jobs:`, and each step's `uses:` and `run:` text is
/// read in order. Reusable-workflow jobs and composite actions are not followed.
fn unpinned_jobs(workflow: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut in_jobs = false;
    let mut job_indent: Option<usize> = None;
    let mut job: Option<String> = None;
    let mut pinned = false;
    let mut reported = false;
    for line in workflow.lines() {
        if line.starts_with("jobs:") {
            in_jobs = true;
            continue;
        }
        if !in_jobs {
            continue;
        }
        let indent = line.len().saturating_sub(line.trim_start().len());
        let text = line.trim();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        if indent == 0 {
            in_jobs = false;
            continue;
        }
        let key = text.split(" #").next().unwrap_or_default().trim_end();
        if indent == *job_indent.get_or_insert(indent) && key.ends_with(':') {
            job = Some(key.trim_end_matches(':').to_owned());
            pinned = false;
            reported = false;
            continue;
        }
        let Some(name) = job.as_ref() else { continue };
        if SETS_UP_TOOLS.iter().any(|action| text.contains(action)) {
            pinned = true;
            continue;
        }
        if pinned || reported {
            continue;
        }
        let body = text
            .trim_start_matches("- ")
            .trim_start_matches("run:")
            .trim();
        if let Some(tool) = NEEDS_TOOLS.iter().find(|tool| {
            body.starts_with(**tool) || body.contains(&format!("&& {}", tool.trim_end()))
        }) {
            found.push((name.clone(), tool.trim_end().to_owned()));
            reported = true;
        }
    }
    found
}

fn run_check_ci(args: &CheckArgs) -> Result<(), String> {
    let workflows = args.dir.join(".github").join("workflows");
    let mut rows = Vec::new();
    let mut entries: Vec<PathBuf> = fs::read_dir(&workflows).map_or_default(|dir| {
        dir.filter_map(|entry| entry.ok().map(|found| found.path()))
            .collect()
    });
    entries.sort();
    for path in entries {
        let is_yaml = path
            .extension()
            .is_some_and(|ext| ext == "yml" || ext == "yaml");
        if !is_yaml {
            continue;
        }
        let text = fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        let file = path
            .file_name()
            .map_or_default(|name| name.to_string_lossy().into_owned());
        for (job, tool) in unpinned_jobs(&text) {
            rows.push(json!({"workflow": file, "job": job, "tool": tool}));
        }
    }
    match args.format {
        Format::Json => print(&Value::Array(rows.clone()).to_string())?,
        Format::Text => {
            let mut out = String::new();
            for row in &rows {
                let _infallible = writeln!(
                    out,
                    "{}: job `{}` runs {} before setting up pinned tools",
                    row["workflow"].as_str().unwrap_or_default(),
                    row["job"].as_str().unwrap_or_default(),
                    row["tool"].as_str().unwrap_or_default(),
                );
            }
            if rows.is_empty() {
                out.push_str("every workflow job sets up pinned tools before using them\n");
            }
            print(&out)?;
        }
    }
    if args.strict && !rows.is_empty() {
        return Err("tools check --ci: jobs use tools before pinning them".to_owned());
    }
    Ok(())
}

// --- sync --------------------------------------------------------------------

/// The new `.tool-versions` text: `EdgeZero`-pinned tools updated in place,
/// missing ones for the manifest's adapters appended, everything else kept.
fn synced_tool_versions(current: &str, adapters: &[String]) -> String {
    let mut wanted: Vec<String> = tool_versions::resolve("rust").into_iter().collect();
    for blueprint in scaffold::registered_blueprints() {
        if adapters.iter().any(|id| id == blueprint.id) {
            wanted.extend(
                blueprint
                    .tool_pins
                    .iter()
                    .filter_map(|pin| tool_versions::resolve(pin)),
            );
        }
    }
    let mut out = String::new();
    let mut seen = Vec::new();
    for line in current.lines() {
        let tool = line.split_whitespace().next().unwrap_or_default();
        let replacement = TRACKED
            .iter()
            .any(|(name, _)| *name == tool)
            .then(|| tool_versions::resolve(tool))
            .flatten();
        if let Some(new_line) = replacement {
            out.push_str(&new_line);
            seen.push(tool.to_owned());
        } else {
            out.push_str(line);
            if !tool.is_empty() {
                seen.push(tool.to_owned());
            }
        }
        out.push('\n');
    }
    for line in wanted {
        let tool = line
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned();
        if !seen.contains(&tool) {
            out.push_str(&line);
            out.push('\n');
            seen.push(tool);
        }
    }
    out
}

/// The include line every app's `mise.toml` carries; see the app guide.
pub const INCLUDE_TEMPLATE: &str = "{% set c = read_toml(path='Cargo.toml') %}{% set d = c.workspace.dependencies['edgezero-cli'] %}{% if d.path is defined %}{{ d.path }}/../../mise/edgezero.toml{% else %}{% if d.tag is defined %}{% set r = d.tag %}{% elif d.rev is defined %}{% set r = d.rev %}{% elif d.branch is defined %}{% set r = d.branch %}{% else %}{% set r = 'main' %}{% endif %}git::{{ d.git | trim_end(pat='.git') }}.git//mise/edgezero.toml?ref={{ r }}{% endif %}";

/// The same template, for the shared task directory.
fn task_include() -> String {
    INCLUDE_TEMPLATE
        .replace("}}/../../mise/edgezero.toml", "}}/../../mise/tasks")
        .replace("//mise/edgezero.toml?ref=", "//mise/tasks?ref=")
}

/// The bundled CLI at the include's ref, as a mise `cargo:` tool.
fn cli_tool_version() -> String {
    "{% set c = read_toml(path='Cargo.toml') %}{% set d = c.workspace.dependencies['edgezero-cli'] %}{% if d.tag is defined %}tag:{{ d.tag }}{% elif d.rev is defined %}rev:{{ d.rev }}{% elif d.branch is defined %}branch:{{ d.branch }}{% else %}branch:main{% endif %}".to_owned()
}

/// Add what `--with-mise` manages to `mise.toml`, keeping anything already
/// there. Returns the new text and the keys it left alone.
pub(crate) fn merged_mise_toml(current: &str) -> Result<(String, Vec<String>), String> {
    let mut doc = current
        .parse::<DocumentMut>()
        .map_err(|err| format!("mise.toml: {err}"))?;
    let mut kept = Vec::new();
    if doc.contains_key("include") {
        kept.push("include".to_owned());
    } else {
        let mut includes = toml_edit::Array::new();
        includes.push(INCLUDE_TEMPLATE);
        doc.insert("include", value(includes));
    }
    let task_config = doc
        .entry("task_config")
        .or_insert_with(|| Item::Table(toml_edit::Table::new()));
    if task_config.get("includes").is_some() {
        kept.push("task_config.includes".to_owned());
    } else {
        let mut includes = toml_edit::Array::new();
        includes.push(task_include());
        task_config["includes"] = value(includes);
    }
    // mise loads tasks from a `git::` include only with this setting.
    let settings = doc
        .entry("settings")
        .or_insert_with(|| Item::Table(toml_edit::Table::new()));
    if settings.get("experimental").is_some() {
        kept.push("settings.experimental".to_owned());
    } else {
        settings["experimental"] = value(true);
    }
    let tools = doc
        .entry("tools")
        .or_insert_with(|| Item::Table(toml_edit::Table::new()));
    let cli_key = "cargo:https://github.com/IABTechLab/edgezero";
    if tools.get(cli_key).is_some() {
        kept.push(format!("tools.\"{cli_key}\""));
    } else {
        let mut spec = toml_edit::InlineTable::new();
        spec.insert("version", cli_tool_version().into());
        spec.insert("crate", "edgezero-cli".into());
        spec.insert("locked", true.into());
        tools[cli_key] = value(spec);
    }
    for (name, description, run, hint) in [
        (
            "edgezero-tools",
            "tools match EdgeZero's pins",
            "edgezero tools check --strict",
            "edgezero tools sync",
        ),
        (
            "edgezero-manifest",
            "edgezero.toml is valid",
            "edgezero config validate",
            "edgezero config validate",
        ),
        (
            "edgezero-linked",
            "no edgezero:link is active",
            "test ! -d .edgezero/link-backup",
            "mise run edgezero:unlink",
        ),
    ] {
        let checks = doc
            .entry("doctor")
            .or_insert_with(|| Item::Table(toml_edit::Table::new()))
            .as_table_mut()
            .ok_or("mise.toml: [doctor] is not a table")?
            .entry("checks")
            .or_insert_with(|| Item::Table(toml_edit::Table::new()));
        if checks.get(name).is_some() {
            kept.push(format!("doctor.checks.{name}"));
            continue;
        }
        let mut check = toml_edit::Table::new();
        check.insert("description", value(description));
        check.insert("run", value(run));
        check.insert("hint", value(hint));
        checks[name] = Item::Table(check);
    }
    Ok((doc.to_string(), kept))
}

fn write_or_show(path: &Path, old: &str, new: &str, dry_run: bool) -> Result<(), String> {
    if old == new {
        return Ok(());
    }
    if dry_run {
        let diff = similar::TextDiff::from_lines(old, new)
            .unified_diff()
            .header(&path.display().to_string(), &path.display().to_string())
            .to_string();
        return print(&diff);
    }
    fs::write(path, new).map_err(|err| format!("{}: {err}", path.display()))?;
    print(&format!("updated {}", path.display()))
}

fn manifest_adapters(dir: &Path) -> Vec<String> {
    ManifestLoader::from_path(&dir.join("edgezero.toml"))
        .map_or_default(|loader| loader.manifest().adapters.keys().cloned().collect())
}

fn run_sync(args: &SyncArgs) -> Result<(), String> {
    let versions_path = args.dir.join(".tool-versions");
    let current = read_text_or_empty(&versions_path)?;
    let synced = synced_tool_versions(&current, &manifest_adapters(&args.dir));
    write_or_show(&versions_path, &current, &synced, args.dry_run)?;
    if args.rust_toolchain {
        let path = args.dir.join("rust-toolchain.toml");
        let rust = tool_versions::pin("rust").ok_or("EdgeZero pins no rust version")?;
        let old = read_text_or_empty(&path)?;
        let mut doc = old
            .parse::<DocumentMut>()
            .map_err(|err| format!("{}: {err}", path.display()))?;
        doc.entry("toolchain")
            .or_insert_with(|| Item::Table(toml_edit::Table::new()))["channel"] = value(rust);
        write_or_show(&path, &old, &doc.to_string(), args.dry_run)?;
    }
    if args.with_mise {
        let path = args.dir.join("mise.toml");
        let old = read_text_or_empty(&path)?;
        let (new, kept) = merged_mise_toml(&old)?;
        write_or_show(&path, &old, &new, args.dry_run)?;
        for key in kept {
            print(&format!("mise.toml already sets `{key}`; left as it is"))?;
        }
    }
    Ok(())
}

// --- latest ------------------------------------------------------------------

/// The highest `SemVer` tag, ignoring pre-releases unless `pre`.
fn latest_tag<'tag>(tags: impl IntoIterator<Item = &'tag str>, pre: bool) -> Option<&'tag str> {
    tags.into_iter()
        .filter_map(|tag| parse_version(tag).map(|version| (version, tag)))
        .filter(|(version, _)| pre || version.pre.is_empty())
        .max_by(|left, right| left.0.cmp(&right.0))
        .map(|(_, tag)| tag)
}

fn run_latest(args: &LatestArgs) -> Result<(), String> {
    let tags: Vec<String> = match &args.remote {
        Some(remote) => {
            let out = Process::new("git")
                .args(["ls-remote", "--tags", "--refs", remote])
                .output()
                .map_err(|err| format!("git ls-remote: {err}"))?;
            if !out.status.success() {
                return Err(format!(
                    "git ls-remote {remote}: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|line| line.split("refs/tags/").nth(1).map(str::to_owned))
                .collect()
        }
        None => args.tags.clone(),
    };
    let latest =
        latest_tag(tags.iter().map(String::as_str), args.pre).ok_or("no SemVer tag found")?;
    print(latest)
}

// --- link / unlink -------------------------------------------------------------

const LINK_MARK: &str = "# edgezero:link was ";
const BACKUP_DIR: &str = ".edgezero/link-backup";
/// Inside `BACKUP_DIR`: the tool files as `link` left them, so `unlink` can tell
/// whether they were edited since.
const LINKED_DIR: &str = "linked";
/// The files `tools sync --rust-toolchain` writes.
const TOOL_FILES: [&str; 2] = [".tool-versions", "rust-toolchain.toml"];

fn git_is_dirty(dir: &Path) -> bool {
    Process::new("git")
        .args(["status", "--porcelain", "--untracked-files=no"])
        .current_dir(dir)
        .output()
        .is_ok_and(|out| out.status.success() && !out.stdout.is_empty())
}

/// Rewrite every `edgezero-*` workspace dependency to a path into `checkout`,
/// keeping the old value in a trailing comment so `unlink` can restore it.
fn linked_cargo_toml(current: &str, checkout: &Path) -> Result<(String, Vec<String>), String> {
    let mut doc = current
        .parse::<DocumentMut>()
        .map_err(|err| format!("Cargo.toml: {err}"))?;
    let deps = doc
        .get_mut("workspace")
        .and_then(|ws| ws.get_mut("dependencies"))
        .and_then(Item::as_table_like_mut)
        .ok_or("Cargo.toml has no [workspace.dependencies]")?;
    let mut linked = Vec::new();
    for (key, item) in deps.iter_mut() {
        let name = key.get().to_owned();
        if !name.starts_with("edgezero-") {
            continue;
        }
        let Some(table) = item.as_inline_table_mut() else {
            continue;
        };
        if table.get("path").is_some() {
            continue;
        }
        let old = table.to_string();
        let package = table
            .get("package")
            .and_then(|pkg| pkg.as_str())
            .map_or_else(|| name.clone(), str::to_owned);
        let crate_dir = checkout.join("crates").join(&package);
        for git_key in ["git", "tag", "rev", "branch", "version"] {
            table.remove(git_key);
        }
        table.insert("path", crate_dir.display().to_string().into());
        let prefix = table.decor().prefix().cloned().unwrap_or_default();
        table.fmt();
        table.decor_mut().set_prefix(prefix);
        table
            .decor_mut()
            .set_suffix(format!(" {LINK_MARK}{}", old.trim()));
        linked.push(name);
    }
    if linked.is_empty() {
        return Err(
            "no git edgezero-* dependencies to link in [workspace.dependencies]".to_owned(),
        );
    }
    let mut out = doc.to_string();
    if !current.ends_with('\n') {
        // toml_edit ends every document with a newline.
        out.truncate(out.trim_end_matches('\n').len());
    }
    Ok((out, linked))
}

/// Restore every dependency `linked_cargo_toml` rewrote.
fn unlinked_cargo_toml(current: &str) -> Result<(String, usize), String> {
    let mut restored = 0_usize;
    let mut out = String::new();
    for line in current.split_inclusive('\n') {
        match line.split_once(LINK_MARK) {
            // Everything before the linked table is the original text.
            Some((head, old)) => {
                out.push_str(head.split('{').next().unwrap_or_default());
                out.push_str(old);
                restored = restored.saturating_add(1);
            }
            None => out.push_str(line),
        }
    }
    if restored == 0 {
        return Err("Cargo.toml has no edgezero:link markers".to_owned());
    }
    out.parse::<DocumentMut>()
        .map_err(|err| format!("restored Cargo.toml does not parse: {err}"))?;
    Ok((out, restored))
}

/// Copy the tool files that exist in `from` into the new directory `to`,
/// replacing an incomplete copy.
fn copy_tool_files(from: &Path, to: &Path) -> Result<(), String> {
    let fail = |err| format!("{}: {err}", to.display());
    if to.is_dir() {
        fs::remove_dir_all(to).map_err(fail)?;
    }
    fs::create_dir_all(to).map_err(fail)?;
    for name in TOOL_FILES {
        if let Some(bytes) = read_optional(&from.join(name))? {
            fs::write(to.join(name), bytes).map_err(fail)?;
        }
    }
    Ok(())
}

fn run_link(args: &LinkArgs) -> Result<(), String> {
    let checkout =
        fs::canonicalize(&args.path).map_err(|err| format!("{}: {err}", args.path.display()))?;
    if !checkout.join("crates/edgezero-cli/Cargo.toml").is_file() {
        return Err(format!(
            "{} is not an EdgeZero checkout",
            checkout.display()
        ));
    }
    if !args.allow_dirty && git_is_dirty(&args.dir) {
        return Err(
            "the working tree has uncommitted changes; commit them or pass --allow-dirty"
                .to_owned(),
        );
    }
    let backup = args.dir.join(BACKUP_DIR);
    if backup.exists() {
        return Err("edgezero:link is already active; run unlink first".to_owned());
    }
    let cargo_path = args.dir.join("Cargo.toml");
    let cargo = fs::read_to_string(&cargo_path).map_err(|err| format!("Cargo.toml: {err}"))?;
    let (new_cargo, linked) = linked_cargo_toml(&cargo, &checkout)?;
    // The backup directory marks an active link, so it appears only once complete.
    let staging = args.dir.join(format!("{BACKUP_DIR}.tmp"));
    copy_tool_files(&args.dir, &staging)?;
    fs::rename(&staging, &backup).map_err(|err| format!("{}: {err}", backup.display()))?;
    if let Err(err) = fs::write(&cargo_path, new_cargo) {
        fs::remove_dir_all(&backup)
            .map_err(|cleanup| format!("Cargo.toml: {err}; {}: {cleanup}", backup.display()))?;
        return Err(format!("Cargo.toml: {err}"));
    }
    print(&format!(
        "linked {} to {}",
        linked.join(", "),
        checkout.display()
    ))?;
    // Tool versions follow the linked checkout: its `edgezero tools sync`.
    let mut command = Process::new("cargo");
    command
        .args(["run", "--quiet", "--manifest-path"])
        .arg(checkout.join("Cargo.toml"))
        .args([
            "-p",
            "edgezero-cli",
            "--bin",
            "edgezero",
            "--",
            "tools",
            "sync",
            "--rust-toolchain",
            "--dir",
        ])
        .arg(fs::canonicalize(&args.dir).unwrap_or_else(|_| args.dir.clone()));
    let synced = process::status(&mut command);
    // Recorded even when the sync failed, so `unlink` still recognizes the files.
    copy_tool_files(&args.dir, &backup.join(LINKED_DIR))?;
    let status = synced.map_err(|err| format!("running the linked CLI: {err}"))?;
    if !status.success() {
        return Err("the linked CLI's `tools sync` failed; run unlink to restore".to_owned());
    }
    Ok(())
}

fn run_unlink(args: &UnlinkArgs) -> Result<(), String> {
    let backup = args.dir.join(BACKUP_DIR);
    if !backup.is_dir() && !args.force {
        return Err("edgezero:link is not active (no .edgezero/link-backup)".to_owned());
    }
    let mut restores = Vec::new();
    if backup.is_dir() {
        for name in TOOL_FILES {
            let path = args.dir.join(name);
            let current = read_optional(&path)?;
            let saved = read_optional(&backup.join(name))?;
            let linked = read_optional(&backup.join(LINKED_DIR).join(name))?;
            if current == saved {
                continue;
            }
            if current != linked && !args.force {
                return Err(format!(
                    "{name} changed since linking; keep a copy of your edits, then pass --force to restore the original"
                ));
            }
            restores.push((path, saved));
        }
    }
    let cargo_path = args.dir.join("Cargo.toml");
    let cargo = fs::read_to_string(&cargo_path).map_err(|err| format!("Cargo.toml: {err}"))?;
    match unlinked_cargo_toml(&cargo) {
        Ok((restored_text, count)) => {
            fs::write(&cargo_path, restored_text).map_err(|err| format!("Cargo.toml: {err}"))?;
            print(&format!("restored {count} edgezero dependencies"))?;
        }
        Err(err) if args.force => print(&format!("skipping Cargo.toml: {err}"))?,
        Err(err) => return Err(err),
    }
    for (path, saved) in restores {
        match saved {
            Some(bytes) => fs::write(&path, bytes),
            // `link` created this file.
            None => fs::remove_file(&path),
        }
        .map_err(|err| format!("{}: {err}", path.display()))?;
    }
    if backup.is_dir() {
        fs::remove_dir_all(&backup).map_err(|err| format!("{}: {err}", backup.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooling_commands_are_detected_by_their_first_argument() {
        let argv = |items: &[&str]| {
            items
                .iter()
                .map(|item| (*item).to_owned())
                .collect::<Vec<_>>()
        };
        assert!(is_tooling_command(argv(&["edgezero", "env"])));
        assert!(is_tooling_command(argv(&["edgezero", "tools", "check"])));
        assert!(!is_tooling_command(argv(&["edgezero", "build"])));
        assert!(!is_tooling_command(argv(&["edgezero"])));
    }

    #[test]
    fn versions_compare_by_semver_precedence() {
        assert_eq!(compare("1.0.0", "1.0.0"), "ok");
        assert_eq!(compare("v1.0.0", "1.0.0"), "ok");
        assert_eq!(compare("1.0.0-rc.1", "1.0.0"), "older");
        assert_eq!(compare("1.10.0", "1.9.0"), "newer");
        assert_eq!(compare("lts", "1.0.0"), "unknown");
    }

    #[test]
    fn latest_skips_prereleases_and_non_semver_tags() {
        let tags = [
            "v1.0.0",
            "v1.0.1",
            "v1.1.0-rc.1",
            "v0.0.12-rc-records.202611.2",
            "nightly",
        ];
        assert_eq!(latest_tag(tags, false), Some("v1.0.1"));
        assert_eq!(latest_tag(tags, true), Some("v1.1.0-rc.1"));
        assert_eq!(latest_tag(["nightly"], false), None);
    }

    #[test]
    fn env_prints_only_literal_values_for_the_adapter() {
        let loader = ManifestLoader::load_from_str(
            r#"
[app]
name = "demo"

[[environment.variables]]
name = "PLAIN"
value = "1"

[[environment.variables]]
name = "FROM_ENV"
env = "UPSTREAM"

[[environment.variables]]
name = "AXUM_ONLY"
value = "2"
adapters = ["axum"]

[[environment.secrets]]
name = "TOKEN"
env = "TOKEN"
"#,
        );
        let all = env_values(&loader, None);
        assert_eq!(Value::Object(all), json!({"PLAIN": "1"}));
        let axum = env_values(&loader, Some("axum"));
        assert_eq!(Value::Object(axum), json!({"PLAIN": "1", "AXUM_ONLY": "2"}));
        let fastly = env_values(&loader, Some("fastly"));
        assert_eq!(Value::Object(fastly), json!({"PLAIN": "1"}));
    }

    #[test]
    fn sync_updates_tracked_tools_and_keeps_the_rest() {
        let rust = tool_versions::pin("rust").unwrap();
        let fastly = tool_versions::pin("fastly").unwrap();
        let out = synced_tool_versions("rust 1.0.0\nterraform 1.9.0\n", &["fastly".to_owned()]);
        assert!(out.contains(&format!("rust {rust}\n")), "{out}");
        assert!(out.contains("terraform 1.9.0\n"), "{out}");
        assert!(out.contains(&format!("fastly {fastly}\n")), "{out}");
        assert!(out.contains("viceroy "), "{out}");
        assert!(!out.contains("spin "), "{out}");
        assert_eq!(
            synced_tool_versions(&out, &["fastly".to_owned()]),
            out,
            "idempotent"
        );
    }

    #[test]
    fn with_mise_adds_missing_keys_and_keeps_existing_ones() {
        let (out, kept) = merged_mise_toml("[tools]\nterraform = \"1.9.0\"\n").unwrap();
        assert_eq!(kept, Vec::<String>::new());
        assert!(out.contains("include = ["), "{out}");
        assert!(out.contains("//mise/tasks?ref="), "{out}");
        assert!(out.contains("[settings]\nexperimental = true"), "{out}");
        assert!(out.contains("terraform = \"1.9.0\""), "{out}");
        assert!(out.contains("[doctor.checks.edgezero-tools]"), "{out}");
        let (again, kept_again) = merged_mise_toml(&out).unwrap();
        assert_eq!(again, out, "idempotent");
        assert_eq!(kept_again.len(), 7, "{kept_again:?}");
    }

    #[test]
    fn link_round_trips_cargo_toml() {
        let original = r#"[workspace]
members = []

[workspace.dependencies]
edgezero-core    = { git = "https://github.com/IABTechLab/edgezero", tag = "v1.0.0", default-features = false } # keep
edgezero-cli ={ git = "https://github.com/IABTechLab/edgezero", tag = "v1.0.0" }
serde = "1""#;
        let (linked, names) = linked_cargo_toml(original, Path::new("/src/edgezero")).unwrap();
        assert_eq!(names, ["edgezero-core", "edgezero-cli"]);
        assert!(linked.contains(r#"edgezero-core    = { default-features = false, path = "/src/edgezero/crates/edgezero-core" }"#), "{linked}");
        assert!(linked.contains(LINK_MARK), "{linked}");
        assert!(linked.contains("serde = \"1\""));
        let (restored, count) = unlinked_cargo_toml(&linked).unwrap();
        assert_eq!(count, 2);
        assert_eq!(restored, original);
    }

    #[test]
    fn a_failed_link_does_not_leave_an_active_link() {
        let app = tempfile::tempdir().unwrap();
        fs::write(
            app.path().join("Cargo.toml"),
            "[workspace.dependencies]\nserde = \"1\"\n",
        )
        .unwrap();
        let err = run_link(&LinkArgs {
            path: Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
            dir: app.path().to_path_buf(),
            allow_dirty: true,
        })
        .unwrap_err();
        assert!(err.contains("no git edgezero-* dependencies"), "{err}");
        assert!(!app.path().join(BACKUP_DIR).exists());
    }

    /// An app linked by hand: `.tool-versions` existed before, and
    /// `rust-toolchain.toml` was created by the link.
    fn linked_app() -> tempfile::TempDir {
        let app = tempfile::tempdir().unwrap();
        let file = |name: &str| app.path().join(name);
        fs::write(
            file("Cargo.toml"),
            format!(
                "[workspace.dependencies]\nedgezero-cli = {{ path = \"/e\" }} {LINK_MARK}{{ git = \"https://x/edgezero\", tag = \"v1.0.0\" }}\n"
            ),
        )
        .unwrap();
        fs::write(file(".tool-versions"), "rust 1.90.0\n").unwrap();
        copy_tool_files(app.path(), &file(BACKUP_DIR)).unwrap();
        fs::write(file(".tool-versions"), "rust 1.100.1\n").unwrap();
        fs::write(file("rust-toolchain.toml"), "[toolchain]\n").unwrap();
        copy_tool_files(app.path(), &file(BACKUP_DIR).join(LINKED_DIR)).unwrap();
        app
    }

    fn unlink(app: &tempfile::TempDir, force: bool) -> Result<(), String> {
        run_unlink(&UnlinkArgs {
            dir: app.path().to_path_buf(),
            force,
        })
    }

    #[test]
    fn unlink_restores_tool_files_and_removes_the_ones_link_created() {
        let app = linked_app();
        unlink(&app, false).unwrap();
        let versions = fs::read_to_string(app.path().join(".tool-versions")).unwrap();
        assert_eq!(versions, "rust 1.90.0\n");
        assert!(!app.path().join("rust-toolchain.toml").exists());
        assert!(!app.path().join(BACKUP_DIR).exists());
    }

    #[test]
    fn unlink_keeps_tool_files_edited_while_linked_unless_forced() {
        let app = linked_app();
        let versions = app.path().join(".tool-versions");
        let cargo = fs::read_to_string(app.path().join("Cargo.toml")).unwrap();
        fs::write(&versions, "rust 1.100.1\nterraform 1.9.0\n").unwrap();
        let err = unlink(&app, false).unwrap_err();
        assert!(
            err.contains(".tool-versions changed since linking"),
            "{err}"
        );
        assert_eq!(
            fs::read_to_string(&versions).unwrap(),
            "rust 1.100.1\nterraform 1.9.0\n"
        );
        assert_eq!(
            fs::read_to_string(app.path().join("Cargo.toml")).unwrap(),
            cargo,
            "a refused unlink changes nothing"
        );
        unlink(&app, true).unwrap();
        assert_eq!(fs::read_to_string(&versions).unwrap(), "rust 1.90.0\n");
    }

    #[test]
    fn sync_refuses_a_file_it_cannot_read() {
        let app = tempfile::tempdir().unwrap();
        let versions = app.path().join(".tool-versions");
        let original = b"# caf\xe9\nterraform 1.9.0\n";
        fs::write(&versions, original).unwrap();
        run_sync(&SyncArgs {
            dir: app.path().to_path_buf(),
            rust_toolchain: false,
            with_mise: false,
            dry_run: false,
        })
        .unwrap_err();
        assert_eq!(fs::read(&versions).unwrap(), original);
    }

    #[test]
    fn only_mise_config_in_the_app_counts_as_an_override() {
        let pinned_in = |source: Option<&str>| {
            let tool = Resolved {
                version: "40.0.0".to_owned(),
                source: source.map(str::to_owned),
            };
            is_override(&tool, Path::new("/app"))
        };
        assert!(pinned_in(Some("/app/mise.toml")));
        assert!(!pinned_in(Some("/app/.tool-versions")));
        assert!(!pinned_in(Some("/home/me/.config/mise/config.toml")));
        assert!(!pinned_in(None));
    }

    #[test]
    fn ci_check_reads_any_job_indentation_and_ignores_comments() {
        let workflow = "jobs:
    # uses: jdx/mise-action@v5
    good: # pinned
        steps:
            - uses: jdx/mise-action@v5
            - run: cargo test
    bad: # not pinned
        steps:
            # uses: jdx/mise-action@v5
            - run: cargo build
";
        assert_eq!(
            unpinned_jobs(workflow),
            [("bad".to_owned(), "cargo".to_owned())]
        );
    }

    #[test]
    fn ci_check_flags_jobs_that_use_tools_before_pinning_them() {
        let workflow = "name: ci
on: [push]
jobs:
  good:
    steps:
      - uses: jdx/mise-action@v5
      - run: cargo test
  bad:
    steps:
      - uses: actions/checkout@v6
      - run: cargo build
      - uses: actions/setup-node@v6
  also-bad:
    steps:
      - name: build
        run: |
          npm ci
";
        let found = unpinned_jobs(workflow);
        assert_eq!(
            found,
            [
                ("bad".to_owned(), "cargo".to_owned()),
                ("also-bad".to_owned(), "npm".to_owned())
            ]
        );
    }

    #[test]
    fn edgezero_ref_reads_each_dependency_form() {
        let dir = tempfile::tempdir().unwrap();
        let write = |dep: &str| {
            fs::write(
                dir.path().join("Cargo.toml"),
                format!("[workspace.dependencies]\nedgezero-cli = {dep}\n"),
            )
            .unwrap();
        };
        write(r#"{ git = "https://x/edgezero", tag = "v1.0.0" }"#);
        assert_eq!(edgezero_ref(dir.path()), Some(("tag", "v1.0.0".to_owned())));
        write(r#"{ git = "https://x/edgezero", branch = "dev" }"#);
        assert_eq!(edgezero_ref(dir.path()), Some(("branch", "dev".to_owned())));
        write(r#"{ git = "https://x/edgezero" }"#);
        assert_eq!(edgezero_ref(dir.path()), Some(("none", "main".to_owned())));
        write(r#"{ path = "../edgezero/crates/edgezero-cli" }"#);
        assert_eq!(edgezero_ref(dir.path()).map(|found| found.0), Some("path"));
    }
}
