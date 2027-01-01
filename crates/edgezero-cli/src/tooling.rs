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
use crate::workflow_pins::unpinned_tools;
use clap::{Parser, Subcommand, ValueEnum};
use edgezero_adapter::process;
use edgezero_adapter::{scaffold, tool_versions};
use edgezero_core::manifest::ManifestLoader;
use semver::Version;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::env;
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
    /// List the manifest's adapters, each with the path of its own manifest.
    Adapters(AdaptersArgs),
    /// Compare the app's tools with the versions this `EdgeZero` was tested with.
    Check(CheckArgs),
    /// Write `EdgeZero`'s tool versions into the app's `.tool-versions`.
    Sync(SyncArgs),
    /// Print the highest `SemVer` tag from a list or a git remote.
    Latest(LatestArgs),
    /// Move the app's `EdgeZero` dependencies to a newer tag.
    Upgrade(UpgradeArgs),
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
pub struct AdaptersArgs {
    /// Path to the manifest.
    #[arg(long, default_value = "edgezero.toml")]
    pub manifest: PathBuf,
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
    /// Instead, check that GitHub workflow jobs pin each tool before using it.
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
pub struct UpgradeArgs {
    /// Target tag (default: the highest `SemVer` tag).
    pub tag: Option<String>,
    #[arg(long, default_value = ".")]
    pub dir: PathBuf,
    /// Consider pre-releases.
    #[arg(long)]
    pub pre: bool,
    /// Print what would change without writing.
    #[arg(long)]
    pub dry_run: bool,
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
        ToolingCmd::Tools(ToolsCmd::Adapters(args)) => run_adapters(&args),
        ToolingCmd::Tools(ToolsCmd::Check(args)) if args.ci => run_check_ci(&args),
        ToolingCmd::Tools(ToolsCmd::Check(args)) => run_check(&args),
        ToolingCmd::Tools(ToolsCmd::Sync(args)) => run_sync(&args),
        ToolingCmd::Tools(ToolsCmd::Latest(args)) => run_latest(&args),
        ToolingCmd::Tools(ToolsCmd::Upgrade(args)) => run_upgrade(&args),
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

// --- adapters --------------------------------------------------------------

fn run_adapters(args: &AdaptersArgs) -> Result<(), String> {
    let lines = adapter_lines(&args.manifest)?;
    // Not `print`, which would trim the tab before an empty path.
    stdout_line(lines.trim_end_matches('\n')).map_err(|err| err.to_string())
}

/// One line per adapter: its id, a tab, and the path of its own manifest, which
/// is empty when the app's `manifest` names none and need not exist.
fn adapter_lines(manifest: &Path) -> Result<String, String> {
    let loader = ManifestLoader::from_path(manifest)
        .map_err(|err| format!("{}: {err}", manifest.display()))?;
    let root = manifest.parent().unwrap_or_else(|| Path::new(""));
    let mut out = String::new();
    for (id, config) in &loader.manifest().adapters {
        let own = config.adapter.manifest.as_deref();
        let path = own.map_or_default(|relative| root.join(relative));
        let _infallible = writeln!(out, "{id}\t{}", path.display());
    }
    Ok(out)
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

/// `.tool-versions` text as `tool → version` (the first version on each line).
pub(crate) fn parse_tool_versions(text: &str) -> BTreeMap<String, String> {
    text.lines()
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
    let tool_versions = fs::read_to_string(dir.join(".tool-versions")).unwrap_or_default();
    parse_tool_versions(&tool_versions)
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

/// A TOML file in the app, or `None` when it is missing or invalid.
fn read_toml(path: &Path) -> Option<DocumentMut> {
    fs::read_to_string(path).ok()?.parse().ok()
}

/// The text of `doc`, parsed from `original`. `toml_edit` ends every document
/// with a newline, even when the original doesn't.
fn edited_text(doc: &DocumentMut, original: &str) -> String {
    let mut text = doc.to_string();
    if !original.ends_with('\n') {
        text.truncate(text.trim_end_matches('\n').len());
    }
    text
}

/// The app's `edgezero-cli` entry, where the include template reads it.
fn edgezero_dependency(dir: &Path) -> Option<Item> {
    read_toml(&dir.join("Cargo.toml"))?
        .get("workspace")?
        .get("dependencies")?
        .get("edgezero-cli")
        .cloned()
}

/// The git URL of the `edgezero-cli` dependency; `None` for a path dependency.
pub(crate) fn edgezero_remote(dir: &Path) -> Option<String> {
    let dep = edgezero_dependency(dir)?;
    dep.get("git").and_then(Item::as_str).map(str::to_owned)
}

/// Whether two git URLs name the same repository, with or without `.git`.
fn same_remote(left: &str, right: &str) -> bool {
    let base = |url: &str| {
        let trimmed = url.trim_end_matches('/');
        trimmed.strip_suffix(".git").unwrap_or(trimmed).to_owned()
    };
    base(left) == base(right)
}

/// The `edgezero-cli` dependency's git ref, as the include template reads it.
fn edgezero_ref(dir: &Path) -> Option<(&'static str, String)> {
    let dep = edgezero_dependency(dir)?;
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
    if let Some((actual, expected)) = other_cli_remote(&args.dir) {
        rows.push(json!({"tool": "edgezero-cli", "status": "other remote",
            "actual": actual, "expected": expected}));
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

pub(crate) fn rust_toolchain_channel(dir: &Path) -> Option<String> {
    read_toml(&dir.join("rust-toolchain.toml"))?
        .get("toolchain")?
        .get("channel")?
        .as_str()
        .map(str::to_owned)
}

// --- check --ci --------------------------------------------------------------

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
        for found in unpinned_tools(&args.dir, &text).map_err(|err| format!("{file}: {err}"))? {
            rows.push(
                json!({"workflow": file, "job": found.job, "command": found.command,
                "tool": found.tool.name()}),
            );
        }
    }
    match args.format {
        Format::Json => print(&Value::Array(rows.clone()).to_string())?,
        Format::Text => {
            let mut out = String::new();
            for row in &rows {
                let _infallible = writeln!(
                    out,
                    "{}: job `{}` runs {} before a step pins {}",
                    row["workflow"].as_str().unwrap_or_default(),
                    row["job"].as_str().unwrap_or_default(),
                    row["command"].as_str().unwrap_or_default(),
                    row["tool"].as_str().unwrap_or_default(),
                );
            }
            if rows.is_empty() {
                out.push_str("every workflow job pins its tools before using them\n");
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

const EDGEZERO_REMOTE: &str = "https://github.com/IABTechLab/edgezero";
const CARGO_BACKEND: &str = "cargo:";

/// The `[tools]` key that installs the bundled CLI, from any repository.
fn bundled_cli_key(tools: &Item) -> Option<String> {
    tools
        .as_table_like()?
        .iter()
        .find(|(key, spec)| {
            key.starts_with(CARGO_BACKEND)
                && spec.get("crate").and_then(Item::as_str) == Some("edgezero-cli")
        })
        .map(|(key, _)| key.to_owned())
}

/// The repository `mise.toml` installs the bundled CLI from and the one the
/// app depends on, when they differ.
fn other_cli_remote(dir: &Path) -> Option<(String, String)> {
    let expected = edgezero_remote(dir)?;
    let key = bundled_cli_key(read_toml(&dir.join("mise.toml"))?.get("tools")?)?;
    let actual = key.strip_prefix(CARGO_BACKEND)?.to_owned();
    (!same_remote(&actual, &expected)).then_some((actual, expected))
}

/// Add what `--with-mise` manages to `mise.toml`, keeping anything already
/// there. `remote` is the app's `EdgeZero` git URL, which also provides the
/// bundled CLI. Returns the new text and the keys it left alone.
pub(crate) fn merged_mise_toml(
    current: &str,
    remote: Option<&str>,
) -> Result<(String, Vec<String>), String> {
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
    let cli_key = format!("{CARGO_BACKEND}{}", remote.unwrap_or(EDGEZERO_REMOTE));
    if let Some(own_key) = bundled_cli_key(tools) {
        kept.push(format!("tools.\"{own_key}\""));
    } else if tools.get(&cli_key).is_some() {
        // The app's own entry for that repository, such as a plain version.
        kept.push(format!("tools.\"{cli_key}\""));
    } else {
        let mut spec = toml_edit::InlineTable::new();
        spec.insert("version", cli_tool_version().into());
        spec.insert("crate", "edgezero-cli".into());
        spec.insert("locked", true.into());
        tools[cli_key.as_str()] = value(spec);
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
            "the EdgeZero manifest is valid",
            r#"edgezero config validate --manifest "${EDGEZERO_MANIFEST:-edgezero.toml}""#,
            "mise run edgezero:check",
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

/// The adapters in the manifest `EDGEZERO_MANIFEST` names, which must load, or
/// in the app's `edgezero.toml`, which may be missing.
fn manifest_adapters(dir: &Path) -> Result<Vec<String>, String> {
    let selected = env::var_os("EDGEZERO_MANIFEST").map(PathBuf::from);
    let explicit = selected.is_some();
    let path = selected.unwrap_or_else(|| dir.join("edgezero.toml"));
    match ManifestLoader::from_path(&path) {
        Ok(loader) => Ok(loader.manifest().adapters.keys().cloned().collect()),
        Err(err) if explicit => Err(format!("{}: {err}", path.display())),
        Err(_) => Ok(Vec::new()),
    }
}

fn run_sync(args: &SyncArgs) -> Result<(), String> {
    let versions_path = args.dir.join(".tool-versions");
    let current = read_text_or_empty(&versions_path)?;
    let synced = synced_tool_versions(&current, &manifest_adapters(&args.dir)?);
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
        let (new, kept) = merged_mise_toml(&old, edgezero_remote(&args.dir).as_deref())?;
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

fn remote_tags(remote: &str) -> Result<Vec<String>, String> {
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
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.split("refs/tags/").nth(1).map(str::to_owned))
        .collect())
}

fn run_latest(args: &LatestArgs) -> Result<(), String> {
    let tags = match &args.remote {
        Some(remote) => remote_tags(remote)?,
        None => args.tags.clone(),
    };
    let latest =
        latest_tag(tags.iter().map(String::as_str), args.pre).ok_or("no SemVer tag found")?;
    print(latest)
}

// --- upgrade -----------------------------------------------------------------

const DEPENDENCY_TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

fn uses_remote(dep: &Item, remote: &str) -> bool {
    dep.get("git")
        .and_then(Item::as_str)
        .is_some_and(|git| same_remote(git, remote))
}

/// Dependencies on `remote` that the packages in `dir`'s workspace declare
/// themselves, as `name in manifest`. Changing `[workspace.dependencies]` would
/// leave them behind, and the app would build two versions of `EdgeZero`.
fn own_pins(dir: &Path, remote: &str) -> Result<Vec<String>, String> {
    let out = Process::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(dir)
        .output()
        .map_err(|err| format!("cargo metadata: {err}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let metadata: Value =
        serde_json::from_slice(&out.stdout).map_err(|err| format!("cargo metadata: {err}"))?;
    let manifests = metadata
        .get("packages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|package| package.get("manifest_path")?.as_str());
    let mut found = Vec::new();
    for manifest in manifests {
        let doc = fs::read_to_string(manifest)
            .map_err(|err| format!("{manifest}: {err}"))?
            .parse::<DocumentMut>()
            .map_err(|err| format!("{manifest}: {err}"))?;
        let targets = doc
            .get("target")
            .and_then(Item::as_table_like)
            .into_iter()
            .flat_map(|table| table.iter().map(|(_, target)| target));
        for section in [doc.as_item()].into_iter().chain(targets) {
            for name in DEPENDENCY_TABLES {
                let deps = section.get(name).and_then(Item::as_table_like);
                for (dep, item) in deps.into_iter().flat_map(|table| table.iter()) {
                    if uses_remote(item, remote) {
                        found.push(format!("{dep} in {manifest}"));
                    }
                }
            }
        }
    }
    Ok(found)
}

/// What `tools upgrade` read from `[workspace.dependencies]`.
struct Pins {
    /// The git URL of `edgezero-cli`.
    remote: String,
    /// The tags of every dependency from `remote`.
    tags: Vec<String>,
    /// `edgezero-*` dependencies that come from somewhere else.
    others: Vec<String>,
}

fn workspace_pins(cargo: &DocumentMut) -> Result<Pins, String> {
    let deps = cargo
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(Item::as_table_like)
        .ok_or("Cargo.toml has no [workspace.dependencies]")?;
    let remote = deps
        .get("edgezero-cli")
        .and_then(|dep| dep.get("git"))
        .and_then(Item::as_str)
        .ok_or("Cargo.toml has no git edgezero-cli dependency in [workspace.dependencies]")?;
    let mut tags = Vec::new();
    let mut untagged = Vec::new();
    let mut others = Vec::new();
    for (name, dep) in deps.iter() {
        if uses_remote(dep, remote) {
            match dep.get("tag").and_then(Item::as_str) {
                Some(tag) => tags.push(tag.to_owned()),
                None => untagged.push(name),
            }
        } else if name.starts_with("edgezero-") {
            others.push(name.to_owned());
        } else {
            // Not an EdgeZero dependency.
        }
    }
    if !untagged.is_empty() {
        return Err(format!(
            "not pinned by tag: {}; upgrade moves tags only",
            untagged.join(", ")
        ));
    }
    Ok(Pins {
        remote: remote.to_owned(),
        tags,
        others,
    })
}

/// Point every `[workspace.dependencies]` entry from `remote` at `target`,
/// leaving all other text as it is.
fn move_pins(cargo: &mut DocumentMut, remote: &str, target: &str) {
    let deps = cargo
        .get_mut("workspace")
        .and_then(|workspace| workspace.get_mut("dependencies"))
        .and_then(Item::as_table_like_mut);
    for (_, dep) in deps.into_iter().flat_map(|table| table.iter_mut()) {
        if !uses_remote(dep, remote) {
            continue;
        }
        if let Some(tag) = dep.get_mut("tag").and_then(Item::as_value_mut) {
            let decor = tag.decor().clone();
            *tag = target.into();
            *tag.decor_mut() = decor;
        }
    }
}

fn run_upgrade(args: &UpgradeArgs) -> Result<(), String> {
    let path = args.dir.join("Cargo.toml");
    let current = fs::read_to_string(&path).map_err(|err| format!("Cargo.toml: {err}"))?;
    let mut cargo = current
        .parse::<DocumentMut>()
        .map_err(|err| format!("Cargo.toml: {err}"))?;
    let pins = workspace_pins(&cargo)?;
    let own = own_pins(&args.dir, &pins.remote)?;
    if !own.is_empty() {
        return Err(format!(
            "these would stay on their version: {}; use `workspace = true` for them",
            own.join(", ")
        ));
    }
    let target = if let Some(tag) = &args.tag {
        tag.clone()
    } else {
        let tags = remote_tags(&pins.remote)?;
        let latest =
            latest_tag(tags.iter().map(String::as_str), args.pre).ok_or("no SemVer tag found")?;
        // Never move backwards, such as from a pre-release to an older stable tag.
        let in_use = pins.tags.iter().map(String::as_str);
        latest_tag(in_use.chain([latest]), true)
            .unwrap_or(latest)
            .to_owned()
    };
    if !pins.others.is_empty() {
        print(&format!(
            "edgezero: from another source, left as they are: {}",
            pins.others.join(", ")
        ))?;
    }
    if pins.tags.iter().all(|tag| *tag == target) {
        return print(&format!("edgezero: already at {target}"));
    }
    let mut from = pins.tags;
    from.sort();
    from.dedup();
    print(&format!(
        "edgezero: {} -> {target} ({})",
        from.join(", "),
        pins.remote
    ))?;
    move_pins(&mut cargo, &pins.remote, &target);
    let new = edited_text(&cargo, &current);
    write_or_show(&path, &current, &new, args.dry_run)?;
    let web = pins.remote.strip_suffix(".git").unwrap_or(&pins.remote);
    print(&format!(
        "edgezero: changelog: {web}/blob/{target}/CHANGELOG.md"
    ))
}

// --- link / unlink -------------------------------------------------------------

const LINK_MARK: &str = "# edgezero:link was ";
const BACKUP_DIR: &str = ".edgezero/link-backup";
/// Inside `BACKUP_DIR`: the tool files as `link` left them, so `unlink` can tell
/// whether they were edited since.
const LINKED_DIR: &str = "linked";
/// Inside `BACKUP_DIR`: `Cargo.toml` as `link` wrote it, for the same reason.
const LINKED_CARGO: &str = "linked-Cargo.toml";
/// The files `tools sync --rust-toolchain` writes.
const TOOL_FILES: [&str; 2] = [".tool-versions", "rust-toolchain.toml"];

fn git_is_dirty(dir: &Path) -> bool {
    Process::new("git")
        .args(["status", "--porcelain", "--untracked-files=no"])
        .current_dir(dir)
        .output()
        .is_ok_and(|out| out.status.success() && !out.stdout.is_empty())
}

/// Rewrite every `edgezero-*` git dependency of the workspace to a path into
/// `checkout`, keeping the old value in a trailing comment so `unlink` can
/// restore it. That takes a one-line value, so any other form is an error.
fn linked_cargo_toml(current: &str, checkout: &Path) -> Result<(String, Vec<String>), String> {
    let mut doc = current
        .parse::<DocumentMut>()
        .map_err(|err| format!("Cargo.toml: {err}"))?;
    let deps = doc
        .get_mut("workspace")
        .and_then(|ws| ws.get_mut("dependencies"))
        .and_then(Item::as_table_mut)
        .ok_or("Cargo.toml has no [workspace.dependencies] table")?;
    let mut linked = Vec::new();
    let mut unsupported = Vec::new();
    for (key, item) in deps.iter_mut() {
        let name = key.get().to_owned();
        let package = item
            .get("package")
            .and_then(Item::as_str)
            .map_or_else(|| name.clone(), str::to_owned);
        if !package.starts_with("edgezero-") || item.get("git").is_none() {
            continue;
        }
        let old = item.to_string();
        let Some(table) = item
            .as_inline_table_mut()
            .filter(|_| !old.trim().contains('\n'))
        else {
            unsupported.push(name);
            continue;
        };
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
    if !unsupported.is_empty() {
        return Err(format!(
            "nothing was linked: in [workspace.dependencies], write each of these on one line, as `name = {{ git = ... }}`: {}",
            unsupported.join(", ")
        ));
    }
    if linked.is_empty() {
        return Err(
            "no git edgezero-* dependencies to link in [workspace.dependencies]".to_owned(),
        );
    }
    Ok((edited_text(&doc, current), linked))
}

/// A dependency line `linked_cargo_toml` rewrote.
struct LinkedLine<'text> {
    name: &'text str,
    linked: &'text str,
    original: String,
}

fn linked_lines(cargo: &str) -> Vec<LinkedLine<'_>> {
    cargo
        .lines()
        .filter_map(|linked| {
            let (head, old) = linked.split_once(LINK_MARK)?;
            // Everything before the linked table is the original text.
            let start = head.split('{').next().unwrap_or_default();
            Some(LinkedLine {
                name: start.split('=').next().unwrap_or_default().trim(),
                linked,
                original: format!("{start}{old}"),
            })
        })
        .collect()
}

/// Restore the dependencies in `lines` and keep every other line of `current`.
/// An entry that is neither as linked nor as it was before is an edit: that is
/// an error, unless `force` discards it.
fn unlinked_cargo_toml(
    current: &str,
    lines: &[LinkedLine<'_>],
    force: bool,
) -> Result<String, String> {
    let edited: Vec<&LinkedLine<'_>> = lines
        .iter()
        .filter(|entry| {
            !current
                .lines()
                .any(|line| line == entry.linked || line == entry.original)
        })
        .collect();
    if !edited.is_empty() && !force {
        let names: Vec<&str> = edited.iter().map(|entry| entry.name).collect();
        return Err(format!(
            "{} in Cargo.toml changed since linking; keep a copy of your edits, then pass --force to restore the original",
            names.join(", ")
        ));
    }
    let mut out = String::new();
    for line in current.split_inclusive('\n') {
        let text = line.trim_end_matches(['\r', '\n']);
        match lines.iter().find(|entry| entry.linked == text) {
            Some(entry) => {
                out.push_str(&entry.original);
                out.push_str(line.strip_prefix(text).unwrap_or_default());
            }
            None => out.push_str(line),
        }
    }
    let mut doc = out
        .parse::<DocumentMut>()
        .map_err(|err| format!("Cargo.toml: {err}"))?;
    if edited.is_empty() {
        return Ok(out);
    }
    let deps = doc
        .get_mut("workspace")
        .and_then(|workspace| workspace.get_mut("dependencies"))
        .and_then(Item::as_table_like_mut)
        .ok_or("Cargo.toml has no [workspace.dependencies]")?;
    for entry in edited {
        let original = entry
            .original
            .parse::<DocumentMut>()
            .map_err(|err| format!("the linked {} entry: {err}", entry.name))?;
        for (name, item) in original.iter() {
            match deps.get_mut(name) {
                Some(slot) => *slot = item.clone(),
                None => {
                    deps.insert(name, item.clone());
                }
            }
        }
    }
    Ok(edited_text(&doc, current))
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
    let own = match edgezero_remote(&args.dir) {
        Some(remote) => own_pins(&args.dir, &remote)?,
        None => Vec::new(),
    };
    if !own.is_empty() {
        return Err(format!(
            "nothing was linked: these would still use git: {}; use `workspace = true` for them",
            own.join(", ")
        ));
    }
    // The backup directory marks an active link, so it appears only once complete.
    let staging = args.dir.join(format!("{BACKUP_DIR}.tmp"));
    copy_tool_files(&args.dir, &staging)?;
    fs::write(staging.join(LINKED_CARGO), &new_cargo)
        .map_err(|err| format!("{}: {err}", staging.display()))?;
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
    let record = read_text_or_empty(&backup.join(LINKED_CARGO))?;
    // Without the backup, `--force` goes by the comments in Cargo.toml itself.
    let lines = linked_lines(if record.is_empty() { &cargo } else { &record });
    if !lines.is_empty() {
        let unlinked = unlinked_cargo_toml(&cargo, &lines, args.force)?;
        fs::write(&cargo_path, unlinked).map_err(|err| format!("Cargo.toml: {err}"))?;
        print(&format!("restored {} edgezero dependencies", lines.len()))?;
    } else if args.force {
        print("skipping Cargo.toml: it has no edgezero:link markers")?;
    } else {
        return Err("Cargo.toml has no edgezero:link markers".to_owned());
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
    use crate::test_support::{EnvOverride, manifest_guard};
    use std::sync::PoisonError;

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
    fn adapters_are_read_as_toml_with_their_own_manifests() {
        let app = tempfile::tempdir().unwrap();
        let manifest = app.path().join("edgezero.toml");
        fs::write(
            &manifest,
            r#"app.name = "demo"

[adapters."cloudflare".adapter]
crate = 'worker'
manifest = 'worker/wrangler.toml' # quoted either way

[adapters]
fastly = { adapter = { crate = "fastly", manifest = "fastly/fastly.toml" } }

[ adapters . axum . build ]
features = ["axum"]
"#,
        )
        .unwrap();
        let own = |path: &str| app.path().join(path).display().to_string();
        assert_eq!(
            adapter_lines(&manifest).unwrap(),
            format!(
                "axum\t\ncloudflare\t{}\nfastly\t{}\n",
                own("worker/wrangler.toml"),
                own("fastly/fastly.toml")
            )
        );
        fs::write(&manifest, "[adapters").unwrap();
        let err = adapter_lines(&manifest).unwrap_err();
        assert!(err.contains("edgezero.toml"), "{err}");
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
        let (out, kept) = merged_mise_toml("[tools]\nterraform = \"1.9.0\"\n", None).unwrap();
        assert_eq!(kept, Vec::<String>::new());
        assert!(out.contains("include = ["), "{out}");
        assert!(out.contains("//mise/tasks?ref="), "{out}");
        assert!(out.contains("[settings]\nexperimental = true"), "{out}");
        assert!(out.contains("terraform = \"1.9.0\""), "{out}");
        assert!(out.contains("[doctor.checks.edgezero-tools]"), "{out}");
        assert!(
            out.contains("\"cargo:https://github.com/IABTechLab/edgezero\" ="),
            "{out}"
        );
        let (again, kept_again) = merged_mise_toml(&out, None).unwrap();
        assert_eq!(again, out, "idempotent");
        assert_eq!(kept_again.len(), 7, "{kept_again:?}");
    }

    #[test]
    fn with_mise_keeps_the_apps_own_entry_for_the_cli_repository() {
        let fork = "https://example.invalid/fork/edgezero";
        for (remote, url) in [(None, EDGEZERO_REMOTE), (Some(fork), fork)] {
            for spec in [
                "\"tag:v1.0.0\"",
                "{ version = \"tag:v1.0.0\", bin = \"edgezero\" }",
            ] {
                let entry = format!("\"cargo:{url}\" = {spec} # mine\n");
                let (out, kept) = merged_mise_toml(&format!("[tools]\n{entry}"), remote).unwrap();
                assert!(out.contains(&entry), "{out}");
                assert_eq!(out.matches("cargo:").count(), 1, "{out}");
                assert_eq!(kept, [format!("tools.\"cargo:{url}\"")]);
            }
        }
    }

    #[test]
    fn the_bundled_cli_comes_from_the_dependencys_repository() {
        let app = tempfile::tempdir().unwrap();
        let depend_on = |git: &str| {
            fs::write(
                app.path().join("Cargo.toml"),
                format!("[workspace.dependencies]\nedgezero-cli = {{ git = \"{git}\", tag = \"v1.0.0\" }}\n"),
            )
            .unwrap();
        };
        depend_on("https://example.invalid/fork/edgezero.git");
        let _env_lock = manifest_guard()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        run_sync(&SyncArgs {
            dir: app.path().to_path_buf(),
            rust_toolchain: false,
            with_mise: true,
            dry_run: false,
        })
        .unwrap();
        let mise = fs::read_to_string(app.path().join("mise.toml")).unwrap();
        assert!(
            mise.contains("\"cargo:https://example.invalid/fork/edgezero.git\" ="),
            "{mise}"
        );
        assert_eq!(other_cli_remote(app.path()), None);
        depend_on("https://example.invalid/fork/edgezero");
        assert_eq!(other_cli_remote(app.path()), None, "`.git` is optional");
        depend_on(EDGEZERO_REMOTE);
        assert_eq!(
            other_cli_remote(app.path()),
            Some((
                "https://example.invalid/fork/edgezero.git".to_owned(),
                EDGEZERO_REMOTE.to_owned()
            ))
        );
    }

    #[test]
    fn upgrade_moves_every_dependency_from_the_same_remote() {
        let original = r#"[workspace]
members = []

[workspace.dependencies]
  edgezero-core = { default-features = false, tag = "v1.0.1", git = "https://x/edgezero.git" } # keep
edgezero-cli={git="https://x/edgezero",tag="v1.2.3"}
edgezero-fork = { git = "https://fork/edgezero", tag = "v1.0.1" }
edgezero-local = { path = "../local" }
other = { git = "https://x/other", tag = "v1.0.1" }

[workspace.dependencies.renamed]
package = "edgezero-adapter"
git = "https://x/edgezero"
tag = "v1.0.1"

[workspace.metadata.example]
edgezero-core = { git = "https://x/edgezero", tag = "v1.0.1" }"#;
        let mut cargo = original.parse::<DocumentMut>().unwrap();
        let pins = workspace_pins(&cargo).unwrap();
        assert_eq!(pins.remote, "https://x/edgezero");
        assert_eq!(pins.tags, ["v1.0.1", "v1.2.3", "v1.0.1"]);
        assert_eq!(pins.others, ["edgezero-fork", "edgezero-local"]);
        move_pins(&mut cargo, &pins.remote, "v1.3.0");
        let expected = original
            .replace(
                r#"tag = "v1.0.1", git = "https://x/edgezero.git""#,
                r#"tag = "v1.3.0", git = "https://x/edgezero.git""#,
            )
            .replace(r#"tag="v1.2.3""#, r#"tag="v1.3.0""#)
            .replace(
                "git = \"https://x/edgezero\"\ntag = \"v1.0.1\"",
                "git = \"https://x/edgezero\"\ntag = \"v1.3.0\"",
            );
        assert_eq!(edited_text(&cargo, original), expected);
    }

    /// An app with one member crate, whose `edgezero-core` line is `member_dep`.
    fn app_with_member(workspace_deps: &str, member_dep: &str) -> tempfile::TempDir {
        let app = tempfile::tempdir().unwrap();
        let member = app.path().join("member");
        fs::create_dir_all(member.join("src")).unwrap();
        fs::write(member.join("src/lib.rs"), "").unwrap();
        fs::write(
            member.join("Cargo.toml"),
            format!(
                "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[target.'cfg(unix)'.dependencies]\nedgezero-core = {member_dep}\n"
            ),
        )
        .unwrap();
        fs::write(
            app.path().join("Cargo.toml"),
            format!("[workspace]\nmembers = [\"member\"]\nresolver = \"3\"\n\n[workspace.dependencies]\n{workspace_deps}"),
        )
        .unwrap();
        app
    }

    /// Runs `cargo metadata`, so it waits for tests that change `$PATH`.
    fn upgrade_to(app: &tempfile::TempDir, tag: &str, dry_run: bool) -> Result<(), String> {
        let _env_lock = manifest_guard()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        run_upgrade(&UpgradeArgs {
            tag: Some(tag.to_owned()),
            dir: app.path().to_path_buf(),
            pre: false,
            dry_run,
        })
    }

    fn cargo_toml(app: &tempfile::TempDir) -> String {
        fs::read_to_string(app.path().join("Cargo.toml")).unwrap()
    }

    #[test]
    fn upgrade_finishes_a_partial_one_and_a_dry_run_writes_nothing() {
        let deps = |core: &str, cli: &str| {
            format!(
                "edgezero-core = {{ git = \"https://x/edgezero\", tag = \"{core}\" }}\nedgezero-cli = {{ git = \"https://x/edgezero\", tag = \"{cli}\" }}\n"
            )
        };
        let app = app_with_member(&deps("v1.0.1", "v1.2.3"), "{ workspace = true }");
        upgrade_to(&app, "v1.2.3", true).unwrap();
        let dry = cargo_toml(&app);
        assert!(dry.ends_with(&deps("v1.0.1", "v1.2.3")), "{dry}");
        upgrade_to(&app, "v1.2.3", false).unwrap();
        let moved = cargo_toml(&app);
        assert!(moved.ends_with(&deps("v1.2.3", "v1.2.3")), "{moved}");
    }

    #[test]
    fn upgrade_stops_when_a_dependency_would_stay_behind() {
        let cli = "edgezero-cli = { git = \"https://x/edgezero\", tag = \"v1.0.1\" }\n";
        let own = app_with_member(cli, "{ git = \"https://x/edgezero\", tag = \"v1.0.1\" }");
        let err = upgrade_to(&own, "v1.2.3", false).unwrap_err();
        assert!(err.contains("edgezero-core in "), "{err}");
        let rev =
            format!("{cli}edgezero-core = {{ git = \"https://x/edgezero\", rev = \"abc\" }}\n");
        let untagged = app_with_member(&rev, "{ workspace = true }");
        let rev_err = upgrade_to(&untagged, "v1.2.3", false).unwrap_err();
        assert_eq!(
            rev_err,
            "not pinned by tag: edgezero-core; upgrade moves tags only"
        );
        for app in [own, untagged] {
            let cargo = cargo_toml(&app);
            assert!(cargo.contains(cli), "nothing was written: {cargo}");
        }
    }

    #[test]
    fn link_round_trips_cargo_toml() {
        let original = r#"[workspace]
members = []

[workspace.dependencies]
edgezero-core    = { git = "https://github.com/IABTechLab/edgezero", tag = "v1.0.0", default-features = false } # keep
edgezero-cli ={ git = "https://github.com/IABTechLab/edgezero", tag = "v1.0.0" }
renamed = { package = "edgezero-adapter", git = "https://github.com/IABTechLab/edgezero", tag = "v1.0.0" }
edgezero-local = { path = "../local" }
edgezero-published = { version = "1", default-features = false }
serde = "1""#;
        let (linked, names) = linked_cargo_toml(original, Path::new("/src/edgezero")).unwrap();
        assert_eq!(names, ["edgezero-core", "edgezero-cli", "renamed"]);
        for (at, line) in original.lines().enumerate().skip(7) {
            assert_eq!(linked.lines().nth(at), Some(line), "not from git");
        }
        assert!(
            linked.contains("path = \"/src/edgezero/crates/edgezero-adapter\""),
            "{linked}"
        );
        assert!(linked.contains(r#"edgezero-core    = { default-features = false, path = "/src/edgezero/crates/edgezero-core" }"#), "{linked}");
        assert!(linked.contains(LINK_MARK), "{linked}");
        assert!(linked.contains("serde = \"1\""));
        let lines = linked_lines(&linked);
        let restored = unlinked_cargo_toml(&linked, &lines, false).unwrap();
        assert_eq!(restored, original);
        assert_eq!(
            unlinked_cargo_toml(original, &lines, false).unwrap(),
            original,
            "already restored by hand"
        );
    }

    #[test]
    fn unlink_keeps_edits_to_linked_dependencies_unless_forced() {
        let original = "[workspace.dependencies]
edgezero-core    = { git = \"https://x/edgezero\", tag = \"v1.0.0\" } # keep
edgezero-cli = { git = \"https://x/edgezero\", tag = \"v1.0.0\" }
serde = \"1\"
";
        let (linked, _) = linked_cargo_toml(original, Path::new("/e")).unwrap();
        let lines = linked_lines(&linked);
        let core = lines.first().unwrap().linked;
        let unrelated = linked.replace("serde = \"1\"", "serde = \"1\"\nlog = \"0.4\"");
        assert_eq!(
            unlinked_cargo_toml(&unrelated, &lines, false).unwrap(),
            original.replace("serde = \"1\"", "serde = \"1\"\nlog = \"0.4\"")
        );
        for (edit, kept) in [
            (core.replace("{ ", "{ default-features = false, "), original),
            ("edgezero-core    = { path = \"/e\" }".to_owned(), original),
        ] {
            let edited = linked.replace(core, &edit);
            let err = unlinked_cargo_toml(&edited, &lines, false).unwrap_err();
            assert!(
                err.starts_with("edgezero-core in Cargo.toml changed since linking"),
                "{err}"
            );
            assert_eq!(unlinked_cargo_toml(&edited, &lines, true).unwrap(), kept);
        }
        let removed = linked.replace(&format!("{core}\n"), "");
        unlinked_cargo_toml(&removed, &lines, false).unwrap_err();
        let forced = unlinked_cargo_toml(&removed, &lines, true).unwrap();
        assert!(
            forced.contains(
                "edgezero-core = { git = \"https://x/edgezero\", tag = \"v1.0.0\" } # keep"
            ),
            "{forced}"
        );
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

    /// Runs `cargo metadata`, so it waits for tests that change `$PATH`.
    fn link_error(app: &tempfile::TempDir) -> String {
        let _env_lock = manifest_guard()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        run_link(&LinkArgs {
            path: Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
            dir: app.path().to_path_buf(),
            allow_dirty: true,
        })
        .unwrap_err()
    }

    #[test]
    fn link_changes_nothing_when_a_git_dependency_would_stay_remote() {
        let git = "git = \"https://x/edgezero\", tag = \"v1.0.0\"";
        let core = format!("edgezero-core = {{ {git} }}\n");
        let table = "git = \"https://x/edgezero\"\ntag = \"v1.0.0\"\n";
        for (deps, member, stays) in [
            (
                format!("{core}edgezero-cli = {{ {git}, features = [\n  \"cli\",\n] }}\n"),
                "{ workspace = true }",
                "`name = { git = ... }`: edgezero-cli",
            ),
            (
                format!("{core}\n[workspace.dependencies.edgezero-cli]\n{table}"),
                "{ workspace = true }",
                "`name = { git = ... }`: edgezero-cli",
            ),
            (
                format!(
                    "{core}\n[workspace.dependencies.renamed]\npackage = \"edgezero-cli\"\n{table}"
                ),
                "{ workspace = true }",
                "`name = { git = ... }`: renamed",
            ),
            (
                format!("edgezero-cli = {{ {git} }}\n"),
                &*format!("{{ {git} }}"),
                "still use git: edgezero-core in ",
            ),
        ] {
            let app = app_with_member(&deps, member);
            let before = cargo_toml(&app);
            let err = link_error(&app);
            assert!(err.starts_with("nothing was linked: "), "{err}");
            assert!(err.contains(stays), "{err}");
            assert_eq!(cargo_toml(&app), before);
            assert!(!app.path().join(".edgezero").exists(), "{err}");
        }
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
        fs::copy(file("Cargo.toml"), file(BACKUP_DIR).join(LINKED_CARGO)).unwrap();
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
    fn an_edited_dependency_stops_unlink_before_it_writes() {
        let app = linked_app();
        let cargo_path = app.path().join("Cargo.toml");
        let edited = fs::read_to_string(&cargo_path)
            .unwrap()
            .replace("{ path", "{ default-features = false, path");
        fs::write(&cargo_path, &edited).unwrap();
        let err = unlink(&app, false).unwrap_err();
        assert!(err.contains("edgezero-cli in Cargo.toml changed"), "{err}");
        assert_eq!(fs::read_to_string(&cargo_path).unwrap(), edited);
        assert_eq!(
            fs::read_to_string(app.path().join(".tool-versions")).unwrap(),
            "rust 1.100.1\n"
        );
        assert!(app.path().join(BACKUP_DIR).is_dir(), "still linked");
        unlink(&app, true).unwrap();
        assert_eq!(
            fs::read_to_string(&cargo_path).unwrap(),
            "[workspace.dependencies]\nedgezero-cli = { git = \"https://x/edgezero\", tag = \"v1.0.0\" }\n"
        );
    }

    #[test]
    fn sync_adds_the_tools_of_the_selected_manifests_adapters() {
        let _env_lock = manifest_guard()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let app = tempfile::tempdir().unwrap();
        let manifest = |adapter: &str| {
            format!(
                "[app]\nname = \"demo\"\n\n[adapters.{adapter}.adapter]\nmanifest = \"{adapter}.toml\"\n"
            )
        };
        fs::write(app.path().join("edgezero.toml"), manifest("fastly")).unwrap();
        let chosen = app.path().join("chosen.toml");
        fs::write(&chosen, manifest("spin")).unwrap();
        let versions = app.path().join(".tool-versions");
        let sync = |selected: Option<&Path>| {
            let _manifest = selected.map_or_else(
                || EnvOverride::remove("EDGEZERO_MANIFEST"),
                |path| EnvOverride::set("EDGEZERO_MANIFEST", path),
            );
            run_sync(&SyncArgs {
                dir: app.path().to_path_buf(),
                rust_toolchain: false,
                with_mise: false,
                dry_run: false,
            })
        };
        let tools = || {
            let synced: Vec<String> = parse_tool_versions(&fs::read_to_string(&versions).unwrap())
                .into_keys()
                .collect();
            fs::remove_file(&versions).unwrap();
            synced
        };
        sync(None).unwrap();
        assert_eq!(tools(), ["fastly", "rust", "viceroy"]);
        sync(Some(&chosen)).unwrap();
        assert_eq!(tools(), ["rust", "spin"]);
        let error = sync(Some(&app.path().join("typo.toml"))).unwrap_err();
        assert!(error.contains("typo.toml"), "{error}");
        assert!(!versions.exists(), "nothing is written");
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
