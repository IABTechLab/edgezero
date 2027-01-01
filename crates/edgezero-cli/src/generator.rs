use crate::args::{NewArgs, ProvisionArgs};
use crate::provision::run_provision;
use crate::scaffold::{
    ResolvedDependency, ScaffoldError, register_templates, resolve_dep_line, sanitize_crate_name,
    write_tmpl,
};
use crate::tooling::{edgezero_remote, merged_mise_toml};
use edgezero_adapter::process;
use edgezero_adapter::scaffold;
use edgezero_adapter::scaffold::AdapterBlueprint;
use edgezero_adapter::tool_versions;
use handlebars::Handlebars;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::env;
use std::fmt::{self, Write as _};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use thiserror::Error;

/// Header for a generated app's `mise.toml`.
const MISE_HEADER: &str = "\
# mise config for this app; see EdgeZero's docs/guide/mise-apps.md.
# The include and task include follow the edgezero-cli ref in Cargo.toml, so
# moving that ref moves the tool versions, the edgezero CLI and the shared
# edgezero:* tasks with it. Pin a tool here to override EdgeZero's version.
# Add your own languages' gates as tasks such as `lint:js` or `test:sh`.
";

// Update the reviewed compiler release and multi-architecture builder digest together.
const GENERATED_RUST_BUILDER: (&str, &str) = (
    "1.100.1",
    "sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d",
);
const GENERATED_RUST_VERSION: &str = GENERATED_RUST_BUILDER.0;

/// Errors produced by `edgezero new`.
#[derive(Debug, Error)]
pub enum GeneratorError {
    /// An adapter context was constructed with no terminal path component.
    /// Should be unreachable given the layout we build, but propagated rather
    /// than panicking on the request path.
    #[error("adapter context directory has no file name: {}", .0.display())]
    AdapterDirMissingFileName(PathBuf),
    /// `write!`/`writeln!` to an in-memory `String` buffer failed. In
    /// practice the only way this can fire is a malformed `Display` impl in
    /// one of the rendered values; surfaced as a typed error rather than a
    /// silent unwrap.
    #[error("failed to format generator output: {0}")]
    Format(#[from] fmt::Error),
    /// A filesystem read/write/metadata operation failed while preparing the
    /// project skeleton.
    #[error("io error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// The target output directory already exists; refusing to overwrite.
    #[error("directory '{}' already exists", .0.display())]
    OutputDirExists(PathBuf),
    /// The scaffold's per-adapter local-provision step failed. Emitted
    /// when [`generate_new`] calls [`crate::run_provision`] for each
    /// adapter declared in the newly generated `edgezero.toml` and one
    /// of those calls returns an error. Carries the failing adapter's
    /// id so operators can tell WHICH adapter's synthesise / line
    /// writer blew up without having to re-run the loop by hand.
    ///
    /// The wrapped payload is a `String` (matching `run_provision`'s
    /// error type) rather than a `Box<dyn Error>`; that lets us name
    /// it as a distinct field (`reason`, not `source`) so thiserror
    /// doesn't try to treat it as a nested `std::error::Error`.
    #[error("scaffold provision failed for adapter `{adapter}`: {reason}")]
    ProvisionFailed { adapter: String, reason: String },
    /// A template under the workspace scaffold could not be rendered or
    /// written. Wraps [`ScaffoldError`] for context.
    #[error(transparent)]
    Scaffold(#[from] ScaffoldError),
}

impl GeneratorError {
    fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        GeneratorError::Io {
            path: path.into(),
            source,
        }
    }
}

struct AdapterContext<'blueprint> {
    blueprint: &'blueprint AdapterBlueprint,
    data_entries: Vec<(String, String)>,
    dir: PathBuf,
}

struct ProjectLayout {
    cli_dir: PathBuf,
    cli_name: String,
    core_dir: PathBuf,
    core_mod: String,
    core_name: String,
    crates_dir: PathBuf,
    /// `EnvPrefix` Handlebars key -- the project name normalised to
    /// the env-var prefix the runtime actually reads (uppercase,
    /// `-`→`_`). Mirrors `edgezero_core::app_config::app_name_prefix`
    /// EXACTLY so the scaffold's documentation comments name the
    /// real overlay key (e.g. `MY_APP__SERVICE__TIMEOUT_MS=...`),
    /// not the source-form lowercase (`my-app__...` would be
    /// silently ignored at runtime).
    env_prefix: String,
    name: String,
    out_dir: PathBuf,
    project_mod: String,
    /// `NameUpperCamel` Handlebars key — the project name converted to
    /// upper-camel-case (`my-app` → `MyApp`) and guaranteed to be a
    /// valid Rust type identifier. Used by the `<Name>Config`
    /// struct in the generated `config.rs` and reused by the stage-8
    /// `*-cli` template.
    upper_camel: String,
}

impl ProjectLayout {
    fn new(args: &NewArgs) -> Result<Self, GeneratorError> {
        let name = sanitize_crate_name(&args.name);
        let base_dir = match args.dir.as_deref() {
            Some(dir) => PathBuf::from(dir),
            None => env::current_dir().map_err(|err| GeneratorError::io(".", err))?,
        };
        let out_dir = base_dir.join(&name);
        if out_dir.exists() {
            return Err(GeneratorError::OutputDirExists(out_dir));
        }

        log::info!("[edgezero] creating project at {}", out_dir.display());

        let crates_dir = out_dir.join("crates");
        let core_name = format!("{name}-core");
        let core_dir = crates_dir.join(&core_name);
        let core_src = core_dir.join("src");
        fs::create_dir_all(&core_src).map_err(|err| GeneratorError::io(&core_src, err))?;

        let cli_name = format!("{name}-cli");
        let cli_dir = crates_dir.join(&cli_name);
        let cli_src = cli_dir.join("src");
        fs::create_dir_all(&cli_src).map_err(|err| GeneratorError::io(&cli_src, err))?;

        let project_mod = name.replace('-', "_");
        let core_mod = core_name.replace('-', "_");
        let upper_camel = upper_camel_from_sanitized(&name);
        let env_prefix = env_prefix_from_name(&name);
        Ok(ProjectLayout {
            cli_dir,
            cli_name,
            core_dir,
            core_mod,
            core_name,
            crates_dir,
            env_prefix,
            name,
            out_dir,
            project_mod,
            upper_camel,
        })
    }
}

struct AdapterArtifacts {
    adapter_ids: Vec<String>,
    contexts: Vec<AdapterContext<'static>>,
    manifest_sections: String,
    readme_adapter_crates: String,
    readme_adapter_dev: String,
    workspace_members: Vec<String>,
}

/// Convert a sanitised crate name to upper-camel-case, guaranteed to be
/// a valid Rust type identifier.
///
/// Splits on `-` and `_`, drops empty segments (this naturally absorbs
/// a leading `_` that `sanitize_crate_name` may have inserted), then
/// upper-cases the first character of each segment. If the result
/// would be empty or start with a non-letter, it is prefixed with
/// `App` so the output is always a valid `struct` name.
fn upper_camel_from_sanitized(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for segment in name.split(['-', '_']).filter(|seg| !seg.is_empty()) {
        let mut chars = segment.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            for ch in chars {
                out.extend(ch.to_lowercase());
            }
        }
    }
    if out.is_empty() || !out.starts_with(|ch: char| ch.is_ascii_alphabetic()) {
        let mut prefixed = String::with_capacity(out.len().saturating_add(3));
        prefixed.push_str("App");
        prefixed.push_str(&out);
        prefixed
    } else {
        out
    }
}

/// Derive the env-overlay prefix the runtime reads for this project.
///
/// MUST mirror `edgezero_core::app_config::app_name_prefix`
/// EXACTLY -- otherwise the scaffold's documentation comments
/// would advertise an env-var spelling the runtime ignores. The
/// runtime rule is `to_ascii_uppercase().replace('-', "_")`, so
/// `my-app` -> `MY_APP` and `app-demo` -> `APP_DEMO`.
fn env_prefix_from_name(name: &str) -> String {
    name.to_ascii_uppercase().replace('-', "_")
}

/// Locate the edgezero checkout that built this binary.
///
/// `CARGO_MANIFEST_DIR` is baked in at compile time and points at
/// `crates/edgezero-cli`; its grandparent is the workspace root. Returns
/// `None` when that path no longer holds a checkout (e.g. an installed
/// binary whose source tree was moved or removed), in which case
/// dependency resolution falls back to Git.
fn edgezero_repo_root() -> Option<PathBuf> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent()?.parent()?;
    let is_checkout = root.join("crates/edgezero-cli/src/lib.rs").is_file()
        && root.join("crates/edgezero-core/src/lib.rs").is_file();
    is_checkout.then(|| root.to_path_buf())
}

/// # Errors
/// Returns [`GeneratorError`] if any filesystem operation, template render,
/// or layout invariant fails.
pub fn generate_new(args: &NewArgs) -> Result<(), GeneratorError> {
    let layout = ProjectLayout::new(args)?;

    let mut workspace_dependencies = seed_workspace_dependencies();
    // Resolve edgezero dependencies against the checkout that built this
    // binary so generated projects use path dependencies wherever they are
    // created. Only an installed binary detached from its source tree falls
    // back to the current directory (and then, typically, to Git).
    let repo_root = match edgezero_repo_root() {
        Some(root) => root,
        None => env::current_dir().map_err(|err| GeneratorError::io(".", err))?,
    };
    let core_crate_line = resolve_core_dependency(&layout, &repo_root, &mut workspace_dependencies);
    let cli_crate_line = resolve_cli_dependency(&layout, &repo_root, &mut workspace_dependencies);

    let adapter_artifacts = collect_adapter_data(&layout, &repo_root, &mut workspace_dependencies)?;

    let mut data_value = build_base_data(
        &layout,
        &core_crate_line,
        &cli_crate_line,
        &adapter_artifacts,
        &workspace_dependencies,
    );

    if let Some(data_map) = data_value.as_object_mut() {
        for context in &adapter_artifacts.contexts {
            for (key, value) in &context.data_entries {
                data_map.insert(key.clone(), json!(value));
            }
        }
    }

    render_templates(&layout, &adapter_artifacts.contexts, &data_value)?;
    if args.mise {
        write_mise_config(&layout.out_dir)?;
    }
    provision_all_selected_adapters(&layout.out_dir, &adapter_artifacts.adapter_ids)?;
    initialize_git_repo(&layout.out_dir);

    log::info!(
        "[edgezero] created new multi-crate app at {}",
        layout.out_dir.display()
    );

    Ok(())
}

/// Write `mise.toml` for `edgezero new --mise`.
fn write_mise_config(out_dir: &Path) -> Result<(), GeneratorError> {
    let path = out_dir.join("mise.toml");
    let (body, _kept) =
        merged_mise_toml("", edgezero_remote(out_dir).as_deref()).map_err(|err| {
            GeneratorError::io(&path, io::Error::new(io::ErrorKind::InvalidData, err))
        })?;
    fs::write(&path, format!("{MISE_HEADER}\n{body}")).map_err(|err| GeneratorError::io(&path, err))
}

fn seed_workspace_dependencies() -> BTreeMap<String, String> {
    let mut deps = BTreeMap::new();
    deps.insert("bytes".to_owned(), "bytes = \"=1.12.2\"".to_owned());
    deps.insert("anyhow".to_owned(), "anyhow = \"1\"".to_owned());
    deps.insert(
        "futures".to_owned(),
        "futures = { version = \"0.3\", default-features = false, features = [\"std\", \"executor\"] }"
            .to_owned(),
    );
    deps.insert("axum".to_owned(), "axum = \"0.8\"".to_owned());
    deps.insert(
        "clap".to_owned(),
        "clap = { version = \"4\", features = [\"derive\"] }".to_owned(),
    );
    deps.insert(
        "serde".to_owned(),
        "serde = { version = \"1\", features = [\"derive\"] }".to_owned(),
    );
    deps.insert("log".to_owned(), "log = \"0.4\"".to_owned());
    deps.insert(
        "simple_logger".to_owned(),
        "simple_logger = \"5\"".to_owned(),
    );
    deps.insert(
        "worker".to_owned(),
        "worker = { version = \"=0.9.0\", default-features = false, features = [\"http\"] }"
            .to_owned(),
    );
    deps.insert("fastly".to_owned(), "fastly = \"=0.13.3\"".to_owned());
    deps.insert(
        "tokio".to_owned(),
        "tokio = { version = \"1\", features = [\"macros\", \"rt-multi-thread\"] }".to_owned(),
    );
    deps.insert("tracing".to_owned(), "tracing = \"0.1\"".to_owned());
    deps.insert(
        "spin-sdk".to_owned(),
        "spin-sdk = { version = \"=8.0.0\", default-features = false }".to_owned(),
    );
    // Core depends on `validator` for `#[derive(Validate)]` on the
    // generated `<Name>Config` struct. Pinned to the same
    // major as the edgezero workspace so a `workspace = true` dep in
    // the generated core crate resolves cleanly.
    deps.insert(
        "validator".to_owned(),
        "validator = { version = \"0.21\", features = [\"derive\"] }".to_owned(),
    );
    deps
}

fn resolve_cli_dependency(
    layout: &ProjectLayout,
    repo_root: &Path,
    workspace_dependencies: &mut BTreeMap<String, String>,
) -> String {
    const CLI_GIT_FALLBACK: &str = "edgezero-cli = { git = \"https://github.com/IABTechLab/edgezero.git\", package = \"edgezero-cli\" }";

    let ResolvedDependency {
        name,
        workspace_line,
        crate_line,
    } = resolve_dep_line(
        &layout.out_dir,
        repo_root,
        "crates/edgezero-cli",
        CLI_GIT_FALLBACK,
        &[],
    );

    if workspace_line == CLI_GIT_FALLBACK {
        log::warn!(
            "[edgezero] the generated CLI crate depends on `edgezero-cli` via a Git fallback; it will not build until `edgezero-cli` is available as a library on the referenced remote. Run `edgezero new` from inside an edgezero checkout to use a path dependency instead."
        );
    }

    workspace_dependencies.entry(name).or_insert(workspace_line);
    crate_line
}

fn resolve_core_dependency(
    layout: &ProjectLayout,
    repo_root: &Path,
    workspace_dependencies: &mut BTreeMap<String, String>,
) -> String {
    let ResolvedDependency {
        name,
        workspace_line,
        crate_line,
    } = resolve_dep_line(
        &layout.out_dir,
        repo_root,
        "crates/edgezero-core",
        "edgezero-core = { git = \"https://github.com/IABTechLab/edgezero.git\", package = \"edgezero-core\", default-features = false }",
        &[],
    );

    workspace_dependencies.entry(name).or_insert(workspace_line);
    crate_line
}

fn collect_adapter_data(
    layout: &ProjectLayout,
    repo_root: &Path,
    workspace_dependencies: &mut BTreeMap<String, String>,
) -> Result<AdapterArtifacts, GeneratorError> {
    let mut contexts = Vec::new();
    let mut adapter_ids = Vec::new();
    let mut workspace_members = Vec::new();
    let mut manifest_sections = String::new();
    let mut readme_adapter_crates = String::new();
    let mut readme_adapter_dev = String::new();

    for blueprint in scaffold::registered_blueprints().iter().copied() {
        let crate_name = format!("{}-{}", layout.name, blueprint.crate_suffix);
        let adapter_dir = layout.crates_dir.join(&crate_name);
        fs::create_dir_all(&adapter_dir).map_err(|err| GeneratorError::io(&adapter_dir, err))?;
        for dir_name in blueprint.extra_dirs {
            let extra = adapter_dir.join(dir_name);
            fs::create_dir_all(&extra).map_err(|err| GeneratorError::io(&extra, err))?;
        }

        let crate_dir_rel = format!("crates/{crate_name}");
        let data_entries = blueprint_data_entries(
            layout,
            repo_root,
            blueprint,
            &crate_name,
            &crate_dir_rel,
            workspace_dependencies,
        );

        manifest_sections.push_str(&render_manifest_section(
            layout,
            blueprint,
            &crate_name,
            &crate_dir_rel,
        )?);
        append_readme_entries(
            blueprint,
            &crate_name,
            &crate_dir_rel,
            &mut readme_adapter_crates,
            &mut readme_adapter_dev,
        )?;

        workspace_members.push(format!("  \"crates/{crate_name}\","));
        adapter_ids.push(blueprint.id.to_owned());

        contexts.push(AdapterContext {
            blueprint,
            data_entries,
            dir: adapter_dir,
        });
    }

    Ok(AdapterArtifacts {
        adapter_ids,
        contexts,
        manifest_sections,
        readme_adapter_crates,
        readme_adapter_dev,
        workspace_members,
    })
}

/// Build the `(key, value)` template-data entries for a single adapter blueprint,
/// resolving its dependencies and recording them in `workspace_dependencies`.
fn blueprint_data_entries(
    layout: &ProjectLayout,
    repo_root: &Path,
    blueprint: &'static AdapterBlueprint,
    crate_name: &str,
    crate_dir_rel: &str,
    workspace_dependencies: &mut BTreeMap<String, String>,
) -> Vec<(String, String)> {
    let mut data_entries: Vec<(String, String)> = Vec::new();
    data_entries.push((format!("proj_{}", blueprint.id), crate_name.to_owned()));
    data_entries.push((
        format!("proj_{}_underscored", blueprint.id),
        crate_name.replace('-', "_"),
    ));

    for dep in blueprint.dependencies {
        let ResolvedDependency {
            name,
            workspace_line,
            crate_line,
        } = resolve_dep_line(
            &layout.out_dir,
            repo_root,
            dep.repo_crate,
            dep.fallback,
            dep.features,
        );
        workspace_dependencies.entry(name).or_insert(workspace_line);
        data_entries.push((dep.key.to_owned(), crate_line));
    }

    // Compute the relative path from the adapter crate to the workspace
    // target directory so templates can reference build artifacts.
    let depth = crate_dir_rel.matches('/').count().saturating_add(1);
    data_entries.push((
        format!("target_dir_{}", blueprint.id),
        format!("{}target", "../".repeat(depth)),
    ));

    data_entries
}

/// Render the `[adapters.<id>.*]` TOML stanza for a single blueprint.
fn render_manifest_section(
    layout: &ProjectLayout,
    blueprint: &'static AdapterBlueprint,
    crate_name: &str,
    crate_dir_rel: &str,
) -> Result<String, fmt::Error> {
    // The declared adapter manifest path and its parent directory. For the
    // flat generated layout `{manifest_dir}` equals `{crate_dir}`, but the
    // Spin commands reference `{manifest}` / `{manifest_dir}` so they stay
    // correct if the manifest is ever nested below the crate root.
    let manifest_rel = format!("{crate_dir_rel}/{}", blueprint.manifest.manifest_filename);
    let expand = |template: &str| {
        template
            .replace("{crate}", crate_name)
            .replace("{manifest_dir}", crate_dir_rel)
            .replace("{manifest}", &manifest_rel)
            .replace("{crate_dir}", crate_dir_rel)
    };
    let build_cmd = expand(blueprint.commands.build);
    let serve_cmd = expand(blueprint.commands.serve);
    let deploy_cmd = expand(blueprint.commands.deploy);

    let mut out = String::new();
    writeln!(
        out,
        "[adapters.{}.adapter]\ncrate = \"crates/{}\"\nmanifest = \"crates/{}/{}\"\n{}",
        blueprint.id,
        crate_name,
        crate_name,
        blueprint.manifest.manifest_filename,
        blueprint.manifest.adapter_defaults,
    )?;
    writeln!(
        out,
        "[adapters.{}.build]\ntarget = \"{}\"\nprofile = \"{}\"",
        blueprint.id, blueprint.manifest.build_target, blueprint.manifest.build_profile,
    )?;
    if !blueprint.manifest.build_features.is_empty() {
        let joined = blueprint
            .manifest
            .build_features
            .iter()
            .map(|feat| format!("\"{feat}\""))
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(out, "features = [{joined}]")?;
    }
    // Adapters whose build/serve must honour their own manifest (Axum reads
    // `axum.toml`) opt out of the shell `commands` block, which would
    // otherwise take precedence over the manifest-aware registry dispatch.
    if blueprint.commands.emit_commands {
        out.push('\n');
        writeln!(
            out,
            "[adapters.{}.commands]\nbuild = \"{}\"\ndeploy = \"{}\"\nserve = \"{}\"\n",
            blueprint.id, build_cmd, deploy_cmd, serve_cmd,
        )?;
    }

    out.push('\n');
    writeln!(out, "[adapters.{}.logging]", blueprint.id)?;
    let endpoint_value = if blueprint.id == "fastly" {
        Some(format!("{}_log", layout.project_mod))
    } else {
        blueprint
            .logging
            .endpoint
            .map(|endpoint| expand(endpoint).replace("{project_mod}", &layout.project_mod))
    };
    if let Some(endpoint) = endpoint_value {
        writeln!(out, "endpoint = \"{endpoint}\"")?;
    }
    writeln!(out, "level = \"{}\"", blueprint.logging.level)?;
    if let Some(echo_stdout) = blueprint.logging.echo_stdout {
        writeln!(
            out,
            "echo_stdout = {}",
            if echo_stdout { "true" } else { "false" },
        )?;
    }
    out.push('\n');
    Ok(out)
}

/// Append the per-adapter README entries for crates list and dev-step list.
fn append_readme_entries(
    blueprint: &'static AdapterBlueprint,
    crate_name: &str,
    crate_dir_rel: &str,
    readme_adapter_crates: &mut String,
    readme_adapter_dev: &mut String,
) -> Result<(), fmt::Error> {
    let description = blueprint
        .readme
        .description
        .replace("{display}", blueprint.display_name);
    writeln!(
        readme_adapter_crates,
        "- `crates/{crate_name}`: {description}"
    )?;

    let heading = blueprint
        .readme
        .dev_heading
        .replace("{display}", blueprint.display_name);
    writeln!(readme_adapter_dev, "- {heading}:")?;
    for step in blueprint.readme.dev_steps {
        let formatted = step
            .replace("{crate}", crate_name)
            .replace("{crate_dir}", crate_dir_rel);
        writeln!(readme_adapter_dev, "  - {formatted}")?;
    }
    readme_adapter_dev.push('\n');
    Ok(())
}

fn build_base_data(
    layout: &ProjectLayout,
    core_crate_line: &str,
    cli_crate_line: &str,
    artifacts: &AdapterArtifacts,
    workspace_dependencies: &BTreeMap<String, String>,
) -> Value {
    let mut data = Map::new();
    data.insert(
        "has_axum".into(),
        Value::Bool(artifacts.adapter_ids.iter().any(|id| id == "axum")),
    );
    data.insert(
        "rust_version".into(),
        Value::String(GENERATED_RUST_VERSION.to_owned()),
    );
    data.insert(
        "rust_builder_digest".into(),
        Value::String(GENERATED_RUST_BUILDER.1.to_owned()),
    );
    data.insert("name".into(), Value::String(layout.name.clone()));
    data.insert("proj_core".into(), Value::String(layout.core_name.clone()));
    data.insert("proj_cli".into(), Value::String(layout.cli_name.clone()));
    data.insert(
        "proj_core_mod".into(),
        Value::String(layout.core_mod.clone()),
    );
    data.insert("proj_mod".into(), Value::String(layout.project_mod.clone()));
    data.insert(
        "NameUpperCamel".into(),
        Value::String(layout.upper_camel.clone()),
    );
    data.insert("EnvPrefix".into(), Value::String(layout.env_prefix.clone()));
    data.insert(
        "dep_edgezero_core".into(),
        Value::String(core_crate_line.to_owned()),
    );
    data.insert(
        "dep_edgezero_cli".into(),
        Value::String(cli_crate_line.to_owned()),
    );

    let adapter_list_str = artifacts
        .adapter_ids
        .iter()
        .map(|id| format!("\"{id}\""))
        .collect::<Vec<_>>()
        .join(", ");
    data.insert("adapter_list".into(), Value::String(adapter_list_str));
    data.insert(
        "workspace_members".into(),
        Value::String(artifacts.workspace_members.join("\n")),
    );
    data.insert(
        "adapter_manifest_sections".into(),
        Value::String(artifacts.manifest_sections.clone()),
    );
    data.insert(
        "readme_adapter_crates".into(),
        Value::String(artifacts.readme_adapter_crates.clone()),
    );
    data.insert(
        "readme_adapter_dev".into(),
        Value::String(artifacts.readme_adapter_dev.clone()),
    );

    let workspace_dep_lines = workspace_dependencies
        .values()
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    data.insert(
        "workspace_dependencies".into(),
        Value::String(workspace_dep_lines),
    );

    let mut ignore_patterns: Vec<&str> = scaffold::registered_blueprints()
        .into_iter()
        .filter(|blueprint| {
            artifacts
                .adapter_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(blueprint.id))
        })
        .flat_map(|blueprint| blueprint.local_ignore_patterns.iter().copied())
        .collect();
    ignore_patterns.sort_unstable();
    ignore_patterns.dedup();
    data.insert(
        "adapter_docker_ignore_patterns".into(),
        Value::String(docker_ignore_patterns(&ignore_patterns)),
    );
    data.insert(
        "adapter_local_ignore_patterns".into(),
        Value::String(ignore_patterns.join("\n")),
    );

    data.insert(
        "tool_versions_contents".into(),
        Value::String(build_tool_versions(&artifacts.adapter_ids)),
    );

    data.insert(
        "native_image_example".into(),
        Value::Bool(artifacts.adapter_ids.iter().any(|id| id == "fastly")),
    );
    Value::Object(data)
}

/// Translate adapter-owned gitignore patterns into `.dockerignore` lines.
///
/// A gitignore pattern without an inner slash matches at any depth, while a
/// `.dockerignore` pattern is anchored to the context root. The same
/// machine-local files must stay out of local build contexts, matching the
/// `git archive` contexts used for release builds.
fn docker_ignore_patterns(patterns: &[&str]) -> String {
    patterns
        .iter()
        .map(|pattern| format!("**/{}", pattern.trim_end_matches('/')))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Render the `.tool-versions` body for a scaffolded project,
/// adapter-aware.
///
/// `asdf install` reads this file to pin per-tool versions. Every
/// generated project gets `rust` pinned (it's a Rust workspace).
/// Per-adapter pins come from the blueprints of adapters registered in this
/// CLI build, meaning compiled into it: `edgezero new` has no per-project
/// adapter selection, and `has_axum` reads the same `adapter_ids`.
/// The Rust pin is the same release the generated Dockerfile builds with.
fn build_tool_versions(adapter_ids: &[String]) -> String {
    let mut lines: Vec<String> = tool_versions::resolve("rust").into_iter().collect();
    let mut notes = Vec::new();
    for blueprint in scaffold::registered_blueprints() {
        if adapter_ids
            .iter()
            .any(|id| id.eq_ignore_ascii_case(blueprint.id))
        {
            // A bare name takes EdgeZero's pinned version; a "name version"
            // entry is kept as written. A test guards that every in-repo name
            // has a pin, so `None` only drops an unknown third-party name.
            lines.extend(
                blueprint
                    .tool_pins
                    .iter()
                    .filter_map(|pin| tool_versions::resolve(pin)),
            );
            notes.extend(
                blueprint
                    .install_notes
                    .iter()
                    .map(|note| format!("# {note}\n")),
            );
        }
    }
    lines.sort();
    lines.dedup();
    let mut body = lines.join("\n");
    body.push('\n');
    if !notes.is_empty() {
        body.push('\n');
        body.extend(notes);
    }
    body
}

/// Render shared workspace-root files and the optional Axum container recipe.
///
/// Split out of `render_templates` so the parent stays under the
/// project's `too_many_lines` clippy cap; the order of writes is
/// not load-bearing — each template is independent.
fn write_root_files(
    hbs: &Handlebars,
    layout: &ProjectLayout,
    data_value: &Value,
) -> Result<(), GeneratorError> {
    for (template, rel) in [
        ("root_Cargo_toml", "Cargo.toml"),
        ("root_edgezero_toml", "edgezero.toml"),
        ("root_README_md", "README.md"),
        ("root_gitignore", ".gitignore"),
        ("root_clippy_toml", "clippy.toml"),
        ("root_tool_versions", ".tool-versions"),
    ] {
        write_tmpl(hbs, template, data_value, &layout.out_dir.join(rel))?;
    }
    if data_value["has_axum"].as_bool().unwrap_or(false) {
        for (template, rel) in [
            ("root_Dockerfile", "Dockerfile"),
            ("root_dockerignore", ".dockerignore"),
        ] {
            write_tmpl(hbs, template, data_value, &layout.out_dir.join(rel))?;
        }
    }
    Ok(())
}

fn render_templates(
    layout: &ProjectLayout,
    adapter_contexts: &[AdapterContext],
    data_value: &Value,
) -> Result<(), GeneratorError> {
    let mut hbs = Handlebars::new();
    register_templates(&mut hbs).map_err(ScaffoldError::from)?;

    log::info!("[edgezero] writing workspace files");
    write_root_files(&hbs, layout, data_value)?;

    log::info!("[edgezero] writing core crate {}", layout.core_name);
    write_tmpl(
        &hbs,
        "core_Cargo_toml",
        data_value,
        &layout.core_dir.join("Cargo.toml"),
    )?;
    write_tmpl(
        &hbs,
        "core_src_lib_rs",
        data_value,
        &layout.core_dir.join("src/lib.rs"),
    )?;
    write_tmpl(
        &hbs,
        "core_src_handlers_rs",
        data_value,
        &layout.core_dir.join("src/handlers.rs"),
    )?;
    write_tmpl(
        &hbs,
        "core_src_config_rs",
        data_value,
        &layout.core_dir.join("src/config.rs"),
    )?;
    write_tmpl(
        &hbs,
        "app_name_toml",
        data_value,
        &layout.out_dir.join(format!("{}.toml", layout.name)),
    )?;

    log::info!("[edgezero] writing cli crate {}", layout.cli_name);
    write_tmpl(
        &hbs,
        "cli_Cargo_toml",
        data_value,
        &layout.cli_dir.join("Cargo.toml"),
    )?;
    write_tmpl(
        &hbs,
        "cli_src_main_rs",
        data_value,
        &layout.cli_dir.join("src/main.rs"),
    )?;

    for context in adapter_contexts {
        let crate_dir_name = context
            .dir
            .file_name()
            .ok_or_else(|| GeneratorError::AdapterDirMissingFileName(context.dir.clone()))?;
        log::info!(
            "[edgezero] writing adapter crate {}",
            crate_dir_name.to_string_lossy(),
        );
        for file in context.blueprint.files {
            write_tmpl(
                &hbs,
                file.template,
                data_value,
                &context.dir.join(file.output),
            )?;
        }
    }

    Ok(())
}

/// Run `run_provision --local` once per adapter declared in the
/// newly generated project's manifest.
///
/// This is the scaffold-time counterpart of the operator running
/// `edgezero provision --adapter <id> --local` after the fact: it
/// drives each adapter's `synthesise_baseline_manifest` +
/// local-provision writers so a fresh `edgezero new` output has its
/// per-adapter local files populated (wrangler.toml, .dev.vars,
/// spin.toml, runtime-config.toml, spin's `.env`, axum's
/// `.edgezero/.env`, fastly's `[local_server.*]` entries) without a
/// second command.
///
/// Uses the UNTYPED [`run_provision`] on purpose. The generator has
/// no downstream `C` type in scope — typed-secret placeholders
/// (`SPIN_VARIABLE_*` etc.) land later, when the operator first runs
/// the generated downstream CLI's `provision` (which routes through
/// `run_provision_typed`).
///
/// `ProvisionArgs` is `#[non_exhaustive]`. We build it via
/// `Default::default()` + per-field assignment (using `clone_from`
/// where the source is a reference, per `assigning_clones`) rather
/// than struct-update syntax so a future field addition doesn't
/// silently regress the default-value contract.
fn provision_all_selected_adapters(
    project_root: &Path,
    adapter_ids: &[String],
) -> Result<(), GeneratorError> {
    let manifest_path = project_root.join("edgezero.toml");
    for adapter_id in adapter_ids {
        let mut prov_args = ProvisionArgs::default();
        prov_args.adapter.clone_from(adapter_id);
        prov_args.local = true;
        prov_args.dry_run = false;
        prov_args.manifest.clone_from(&manifest_path);
        run_provision(&prov_args).map_err(|reason| GeneratorError::ProvisionFailed {
            adapter: adapter_id.clone(),
            reason,
        })?;
    }
    Ok(())
}

fn initialize_git_repo(out_dir: &Path) {
    log::info!("[edgezero] initializing git repository");
    match process::status(
        Command::new("git")
            .arg("init")
            .arg("--quiet")
            .current_dir(out_dir),
    ) {
        Ok(status) if status.success() => {
            log::info!(
                "[edgezero] initialized empty Git repository in {}/.git/",
                out_dir.display()
            );
        }
        Ok(status) => {
            log::warn!("[edgezero] warning: git init exited with status {status}");
        }
        Err(err) => {
            log::warn!("[edgezero] warning: failed to initialize git repository: {err}");
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "keep test fixture types together with the cases that exercise them"
)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::shared_test_guards::path_mutation_guard;
    use edgezero_adapter::cli_support::validate_spin_outbound_host_contract;
    use edgezero_core::Capability;
    use edgezero_core::app_config::{AppConfigMeta, SecretField, app_name_prefix};
    use edgezero_core::manifest::ManifestLoader;
    use edgezero_core::test_env::{PathPrepend as PathOverride, env_lock};
    use std::path::{Path, PathBuf};
    #[cfg(unix)]
    use std::process::Output;
    use tempfile::TempDir;

    // `super::*` re-exports `env` and `fs` from outer `use` lines, so they're
    // already in scope here.

    #[test]
    fn custom_blueprint_owns_tool_pins_notes_and_logging_templates() {
        const CHILD: &str = "EDGEZERO_CUSTOM_BLUEPRINT_TEST";
        if env::var_os(CHILD).is_none() {
            let test = format!(
                "{}::custom_blueprint_owns_tool_pins_notes_and_logging_templates",
                module_path!().split_once("::").unwrap().1
            );
            let output = Command::new(env::current_exe().unwrap())
                .args(["--exact", &test, "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success(),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                stdout.contains("test result: ok. 1 passed; 0 failed;"),
                "selected test did not execute: {stdout}"
            );
            return;
        }
        let base = scaffold::registered_blueprints()
            .into_iter()
            .next()
            .unwrap();
        let custom = Box::leak(Box::new(AdapterBlueprint {
            local_ignore_patterns: &["*.custom-state"],
            id: "custom-blueprint",
            tool_pins: &["custom-tool 8.9.0"],
            install_notes: &["Install custom tooling here"],
            logging: scaffold::LoggingDefaults {
                endpoint: Some("{project_mod}/{crate}/{crate_dir}/{manifest}/{manifest_dir}"),
                level: "info",
                echo_stdout: None,
            },
            commands: base.commands,
            crate_suffix: base.crate_suffix,
            dependencies: base.dependencies,
            dependency_crate: base.dependency_crate,
            dependency_repo_path: base.dependency_repo_path,
            display_name: base.display_name,
            extra_dirs: base.extra_dirs,
            files: base.files,
            manifest: scaffold::ManifestSpec {
                adapter_defaults: "component = \"custom-component\"\n",
                ..base.manifest
            },
            readme: base.readme,
            run_module: base.run_module,
            template_registrations: base.template_registrations,
        }));
        scaffold::register_adapter_blueprint(custom);
        let tools = build_tool_versions(&[custom.id.to_owned()]);
        assert!(
            tools.contains("custom-tool 8.9.0") && tools.contains("# Install custom tooling here"),
            "{tools}"
        );
        let dir = TempDir::new().unwrap();
        let layout = ProjectLayout::new(&NewArgs {
            mise: false,
            name: "custom-app".to_owned(),
            dir: Some(dir.path().to_string_lossy().into_owned()),
        })
        .unwrap();
        let section =
            render_manifest_section(&layout, custom, "custom-crate", "crates/custom").unwrap();
        let manifest: toml::Value = toml::from_str(&section).unwrap();
        assert_eq!(
            manifest["adapters"][custom.id]["adapter"]["component"].as_str(),
            Some("custom-component")
        );
        assert!(
            section.contains("custom_app/custom-crate/crates/custom/crates/custom/"),
            "{section}"
        );
        assert!(
            !section.contains('{'),
            "unexpanded logging template: {section}"
        );
    }

    #[test]
    fn upper_camel_from_sanitized_covers_derivation_rules() {
        // Hyphen and underscore both split into PascalCase segments.
        assert_eq!(upper_camel_from_sanitized("my-app"), "MyApp");
        // Single segment is just capitalised.
        assert_eq!(upper_camel_from_sanitized("foo"), "Foo");
        // Mixed separators: each non-empty segment contributes one capital.
        assert_eq!(upper_camel_from_sanitized("a_b-c"), "ABC");
        // `sanitize_crate_name` may emit a leading `_` for digit-leading
        // input; the empty leading segment from the split is dropped.
        assert_eq!(upper_camel_from_sanitized("_foo"), "Foo");
        // Digit-leading produces a digit-leading PascalCase result, which
        // would be an invalid Rust ident, so we prefix `App`.
        assert_eq!(upper_camel_from_sanitized("123-app"), "App123App");
    }

    #[test]
    fn env_prefix_from_name_matches_runtime_app_name_prefix_exactly() {
        for (name, expected) in [
            ("my-app", "MY_APP"),
            ("app-demo", "APP_DEMO"),
            ("foo", "FOO"),
            ("a_b-c", "A_B_C"),
            ("_123app", "_123APP"),
            ("a-b-c", "A_B_C"),
            ("x", "X"),
        ] {
            let prefix = env_prefix_from_name(name);
            assert_eq!(prefix, expected, "{name}: expected prefix");
            assert_eq!(prefix, app_name_prefix(name), "{name}: runtime agreement");
        }
    }

    // ---------- build_tool_versions ----------

    fn dependency_requirement<'manifest>(
        dependencies: &'manifest toml::Value,
        name: &str,
    ) -> Option<&'manifest str> {
        let dependency = dependencies.get(name)?;
        dependency
            .as_str()
            .or_else(|| dependency.get("version")?.as_str())
    }

    fn dependency_git_source<'manifest>(
        dependencies: &'manifest toml::Value,
        name: &str,
    ) -> (
        Option<&'manifest toml::Value>,
        Option<&'manifest toml::Value>,
    ) {
        let dependency = dependencies.get(name);
        (
            dependency.and_then(|value| value.get("git")),
            dependency.and_then(|value| value.get("rev")),
        )
    }

    fn workspace_dependencies(manifest: &str) -> toml::Value {
        let parsed: toml::Value = toml::from_str(manifest).expect("valid Cargo manifest");
        parsed["workspace"]["dependencies"].clone()
    }

    #[test]
    fn seeded_dependencies_track_the_edgezero_workspace() {
        let root = workspace_dependencies(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../Cargo.toml"
        )));
        for name in [
            "bytes",
            "validator",
            "axum",
            "fastly",
            "worker",
            "simple_logger",
            "spin-sdk",
        ] {
            let seeds = seed_workspace_dependencies();
            let seed: toml::Value = toml::from_str(&seeds[name]).expect("valid dependency seed");
            let want = dependency_requirement(&root, name).expect("root dependency version");
            assert_eq!(
                dependency_requirement(&seed, name),
                Some(want),
                "{name} seed drifted"
            );
            if name == "spin-sdk" {
                assert_eq!(
                    dependency_git_source(&seed, name),
                    dependency_git_source(&root, name),
                    "{name} seed source drifted"
                );
            }
        }
    }

    #[test]
    fn spin_seed_uses_the_published_executor_repair() {
        let seeds = seed_workspace_dependencies();
        let seed: toml::Value = toml::from_str(&seeds["spin-sdk"]).unwrap();
        assert_eq!(dependency_requirement(&seed, "spin-sdk"), Some("=8.0.0"));
        assert_eq!(dependency_git_source(&seed, "spin-sdk"), (None, None));
    }

    #[test]
    fn independent_dependencies_track_the_edgezero_workspace() {
        let root = workspace_dependencies(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../Cargo.toml"
        )));
        for (manifest, needs_validator) in [
            (
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../examples/app-demo/Cargo.toml"
                )),
                true,
            ),
            (
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml"
                )),
                false,
            ),
        ] {
            let dependencies = workspace_dependencies(manifest);
            for name in ["validator", "fastly", "worker", "spin-sdk"] {
                if name == "validator" && !needs_validator {
                    continue; // The reusable fixture does not derive app configuration.
                }
                assert_eq!(
                    dependency_requirement(&dependencies, name),
                    dependency_requirement(&root, name),
                    "{name} differs in an independent workspace"
                );
                if name == "spin-sdk" {
                    assert_eq!(
                        dependency_git_source(&dependencies, name),
                        dependency_git_source(&root, name),
                        "{name} source differs in an independent workspace"
                    );
                }
            }
        }
        let smoke = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../.github/actions/deploy-fastly/tests/make-smoke-fixture.sh"
        ));
        let marker = "cat >crates/fixture-app-cli/Cargo.toml <<'TOML'\n";
        let manifest = smoke
            .split_once(marker)
            .expect("fixture manifest heredoc")
            .1
            .split_once("\nTOML")
            .expect("fixture manifest end")
            .0;
        let parsed: toml::Value = toml::from_str(manifest).expect("valid fixture Cargo manifest");
        assert_eq!(
            dependency_requirement(&parsed["dependencies"], "validator"),
            dependency_requirement(&root, "validator"),
            "deploy fixture validator differs"
        );
        let spin: toml::Value = toml::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/edgezero-test-harness/fixtures/reusable-app/crates/fixture-spin/Cargo.toml"
        )))
        .expect("valid fixture member manifest");
        assert_eq!(
            spin["dependencies"]["spin-sdk"]["workspace"].as_bool(),
            Some(true)
        );
    }

    #[test]
    fn dependency_requirement_preserves_exact_pins_and_table_order() {
        let parsed: toml::Value = toml::from_str(
            r#"
# validator = "wrong"
validator = { features = ["derive"], version = "0.21" } # 99.0
spin-sdk = "=7.0.0"
unpinned = { path = "somewhere" }
"#,
        )
        .expect("valid dependency fixture");
        assert_eq!(dependency_requirement(&parsed, "validator"), Some("0.21"));
        assert_eq!(dependency_requirement(&parsed, "spin-sdk"), Some("=7.0.0"));
        assert_ne!(dependency_requirement(&parsed, "spin-sdk"), Some("7"));
        assert_eq!(dependency_requirement(&parsed, "unpinned"), None);
        assert_eq!(dependency_requirement(&parsed, "absent"), None);
    }

    fn locked_package<'value>(
        lock: &'value toml::Value,
        name: &str,
    ) -> Result<&'value toml::Value, String> {
        let entries = lock
            .get("package")
            .and_then(toml::Value::as_array)
            .ok_or_else(|| "missing lock packages".to_owned())?;
        let mut matches = entries
            .iter()
            .filter(|entry| entry["name"].as_str() == Some(name));
        let entry = matches
            .next()
            .ok_or_else(|| format!("missing {name} lock entry"))?;
        if matches.next().is_some() {
            return Err(format!("duplicate {name} lock entry"));
        }
        if entry.get("version").and_then(toml::Value::as_str).is_none() {
            return Err(format!("missing {name} lock version"));
        }
        Ok(entry)
    }

    fn fidelity_dependency_contract(
        root: &toml::Value,
        root_lock: &toml::Value,
        fixture: &toml::Value,
        fixture_lock: &toml::Value,
    ) -> Result<(), String> {
        let dependencies = fixture
            .get("dependencies")
            .ok_or_else(|| "missing fixture dependencies".to_owned())?;
        for name in ["fastly", "worker", "wasm-bindgen", "spin-sdk"] {
            let expected = locked_package(root_lock, name)?;
            let actual = locked_package(fixture_lock, name)?;
            let requirement = dependency_requirement(dependencies, name)
                .and_then(|value| value.strip_prefix('='))
                .map(str::trim);
            if requirement != expected["version"].as_str() {
                return Err(format!(
                    "{name} requires the exact workspace-locked version"
                ));
            }
            for field in ["version", "source", "checksum"] {
                if actual.get(field) != expected.get(field) {
                    return Err(format!("{name} lock {field} differs"));
                }
            }
        }
        if dependency_git_source(dependencies, "spin-sdk")
            != dependency_git_source(root, "spin-sdk")
        {
            return Err("Spin SDK Git source or revision differs".to_owned());
        }
        let builder = fixture
            .get("package")
            .and_then(|package| package.get("metadata"))
            .and_then(|metadata| metadata.get("request-fidelity"))
            .and_then(|metadata| metadata.get("worker-build"))
            .and_then(toml::Value::as_str);
        if builder != locked_package(root_lock, "worker")?["version"].as_str() {
            return Err("worker-build metadata differs".to_owned());
        }
        Ok(())
    }

    fn fidelity_contract_inputs() -> (toml::Value, toml::Value, toml::Value, toml::Value) {
        (
            workspace_dependencies(include_str!("../../../Cargo.toml")),
            toml::from_str(include_str!("../../../Cargo.lock")).expect("workspace lock"),
            toml::from_str(include_str!(
                "../../../crates/edgezero-test-harness/fixtures/request-fidelity/Cargo.toml"
            ))
            .expect("fidelity manifest"),
            toml::from_str(include_str!(
                "../../../crates/edgezero-test-harness/fixtures/request-fidelity/Cargo.lock"
            ))
            .expect("fidelity lock"),
        )
    }

    #[test]
    fn request_fidelity_dependencies_track_the_edgezero_workspace() {
        let (root, root_lock, fixture, fixture_lock) = fidelity_contract_inputs();
        fidelity_dependency_contract(&root, &root_lock, &fixture, &fixture_lock)
            .expect("fidelity dependency identities");
    }

    #[test]
    fn request_fidelity_dependency_contract_rejects_missing_duplicate_and_drifted_pins() {
        let (root, root_lock, fixture, fixture_lock) = fidelity_contract_inputs();
        for name in ["fastly", "worker", "wasm-bindgen", "spin-sdk"] {
            for requirement in [None, Some("^99.0.0"), Some("=99.0.0"), Some("^0.13.1")] {
                let mut changed = fixture.clone();
                if let Some(value) = requirement {
                    changed["dependencies"][name]["version"] =
                        toml::Value::String(value.to_owned());
                    changed["dependencies"][name]
                        .as_table_mut()
                        .unwrap()
                        .insert(
                            "test_version".to_owned(),
                            toml::Value::String(format!(
                                "={}",
                                locked_package(&root_lock, name).unwrap()["version"]
                                    .as_str()
                                    .unwrap()
                            )),
                        );
                } else {
                    changed["dependencies"].as_table_mut().unwrap().remove(name);
                }
                assert!(
                    fidelity_dependency_contract(&root, &root_lock, &changed, &fixture_lock)
                        .is_err(),
                    "{name}: {requirement:?}"
                );
            }
            for change_root in [false, true] {
                for field in ["version", "source", "checksum", "missing", "duplicate"] {
                    let mut root_changed = root_lock.clone();
                    let mut fixture_changed = fixture_lock.clone();
                    let lock = if change_root {
                        &mut root_changed
                    } else {
                        &mut fixture_changed
                    };
                    let entries = lock["package"].as_array_mut().unwrap();
                    let index = entries
                        .iter()
                        .position(|entry| entry["name"].as_str() == Some(name))
                        .unwrap();
                    match field {
                        "missing" => {
                            entries.remove(index);
                        }
                        "duplicate" => {
                            entries.push(entries[index].clone());
                        }
                        _ => {
                            entries[index]
                                .as_table_mut()
                                .unwrap()
                                .insert(field.to_owned(), toml::Value::String("drift".to_owned()));
                        }
                    }
                    assert!(
                        fidelity_dependency_contract(
                            &root,
                            &root_changed,
                            &fixture,
                            &fixture_changed
                        )
                        .is_err(),
                        "{name}: root={change_root}, {field}"
                    );
                }
            }
        }
    }

    #[test]
    fn request_fidelity_dependency_contract_rejects_missing_metadata_and_foreign_sources() {
        let (root, root_lock, fixture, fixture_lock) = fidelity_contract_inputs();
        for key in ["git", "rev"] {
            let mut changed = fixture.clone();
            changed["dependencies"]["spin-sdk"]
                .as_table_mut()
                .unwrap()
                .insert(
                    key.to_owned(),
                    toml::Value::String("foreign-source".to_owned()),
                );
            assert!(
                fidelity_dependency_contract(&root, &root_lock, &changed, &fixture_lock).is_err()
            );
        }
        for key in ["worker-build", "request-fidelity"] {
            let mut changed = fixture.clone();
            if key == "worker-build" {
                changed["package"]["metadata"]["request-fidelity"]
                    .as_table_mut()
                    .unwrap()
                    .remove(key);
            } else {
                changed["package"]["metadata"]
                    .as_table_mut()
                    .unwrap()
                    .remove(key);
            }
            assert!(
                fidelity_dependency_contract(&root, &root_lock, &changed, &fixture_lock).is_err()
            );
        }
        for text in [
            "[dependencies]\nworker = \"=0.8.5\"\nworker = \"^0.8.5\"",
            "[package.metadata.request-fidelity]\nworker-build = \"0.8.5\"\nworker-build = \"0.8.5\"",
        ] {
            toml::from_str::<toml::Value>(text).expect_err("duplicate dependency or tool pin");
        }
    }

    #[test]
    fn dependency_git_source_detects_drift_without_changing_version_checks() {
        let pinned: toml::Value = toml::from_str(
            r#"
spin-sdk = { version = "=8.0.0", git = "https://example.invalid/spin-sdk-test", rev = "0123456789abcdef0123456789abcdef01234567" }
"#,
        )
        .expect("valid pinned dependency");
        let source = dependency_git_source(&pinned, "spin-sdk");
        assert_eq!(
            source,
            (pinned["spin-sdk"].get("git"), pinned["spin-sdk"].get("rev"))
        );
        let reordered: toml::Value = toml::from_str(
            r#"
[spin-sdk]
rev = "0123456789abcdef0123456789abcdef01234567"
version = "=8.0.0"
git = "https://example.invalid/spin-sdk-test"
"#,
        )
        .expect("valid reordered dependency");
        assert_eq!(dependency_git_source(&reordered, "spin-sdk"), source);
        for (field, replacement) in [
            (
                "git",
                Some("https://github.com/spinframework/spin-rust-sdk"),
            ),
            ("rev", Some("89abcdef0123456789abcdef0123456789abcdef01")),
            ("git", None),
            ("rev", None),
        ] {
            let mut drifted = pinned.clone();
            let dependency = drifted["spin-sdk"]
                .as_table_mut()
                .expect("dependency table");
            if let Some(value) = replacement {
                dependency.insert(field.to_owned(), toml::Value::String(value.to_owned()));
            } else {
                dependency.remove(field);
            }
            assert_eq!(
                dependency_requirement(&drifted, "spin-sdk"),
                dependency_requirement(&pinned, "spin-sdk"),
                "source drift must not change the version fixture"
            );
            assert_ne!(
                dependency_git_source(&drifted, "spin-sdk"),
                source,
                "{field}"
            );
        }
        let registry: toml::Value = toml::from_str("spin-sdk = \"=8.0.0\"").unwrap();
        assert_eq!(
            dependency_requirement(&registry, "spin-sdk"),
            dependency_requirement(&pinned, "spin-sdk")
        );
        assert_eq!(dependency_git_source(&registry, "spin-sdk"), (None, None));
        assert_ne!(dependency_git_source(&registry, "spin-sdk"), source);
        assert_eq!(dependency_git_source(&registry, "absent"), (None, None));
    }

    #[test]
    fn build_tool_versions_pins_track_repo_tool_versions() {
        // Every version `build_tool_versions` emits is hardcoded above, and a
        // scaffolded app is expected to build and deploy on the same tools this
        // repo uses. Without this check they drift silently: the repo bumps
        // `.tool-versions` and newly generated apps keep pinning superseded
        // releases. Checks the adapter-gated pins too, so a bump to any of them
        // has to touch both files.
        let repo_tool_versions =
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.tool-versions"));
        let got = build_tool_versions(&[
            "cloudflare".to_owned(),
            "fastly".to_owned(),
            "spin".to_owned(),
        ]);
        for tool in ["rust", "nodejs", "fastly", "viceroy", "spin"] {
            let want = repo_tool_versions
                .lines()
                .find(|line| line.starts_with(&format!("{tool} ")))
                .unwrap_or_else(|| panic!("repo .tool-versions must pin {tool}"));
            assert!(
                got.contains(want),
                "scaffold pins a different {tool} than the repo: scaffold={got:?} repo={want:?}"
            );
        }
    }

    #[test]
    fn every_registered_adapter_tool_has_a_pin() {
        // Bare `tool_pins` names take EdgeZero's version; one without a pin
        // would be silently dropped from generated apps.
        for blueprint in scaffold::registered_blueprints() {
            for entry in blueprint.tool_pins {
                assert!(
                    tool_versions::resolve(entry).is_some(),
                    "{} names `{entry}`, which .tool-versions does not pin",
                    blueprint.id
                );
            }
        }
    }

    #[test]
    fn build_tool_versions_adapter_pin_cases() {
        let cases: &[(&str, &[&str], &str)] = &[
            ("no adapters", &[], "rust 1.100.1\n"),
            (
                "Cloudflare",
                &["cloudflare"],
                "nodejs 26.15.0\nrust 1.100.1\n",
            ),
            (
                "Fastly",
                &["fastly"],
                "fastly 17.3.0\nrust 1.100.1\nviceroy 0.23.0\n",
            ),
            ("Axum only", &["axum"], "rust 1.100.1\n"),
            ("Spin", &["spin"], "rust 1.100.1\nspin 4.3.1\n"),
            (
                "all four adapters",
                &["cloudflare", "fastly", "spin", "axum"],
                // Every pin appears once, in sorted order.
                "fastly 17.3.0\nnodejs 26.15.0\nrust 1.100.1\nspin 4.3.1\nviceroy 0.23.0\n",
            ),
        ];
        for &(label, ids, expected) in cases {
            let adapters: Vec<_> = ids.iter().copied().map(str::to_owned).collect();
            let out = build_tool_versions(&adapters);
            // Install notes follow the pins after a blank line.
            let pins = out
                .split_once("\n\n")
                .map_or_else(|| out.clone(), |(pins, _notes)| format!("{pins}\n"));
            assert_eq!(pins, expected, "{label}");
        }
    }

    #[test]
    fn root_container_files_are_conditional_on_axum() {
        let temp = TempDir::new().expect("temporary directory");
        let mut hbs = Handlebars::new();
        register_templates(&mut hbs).expect("registered templates");
        for has_axum in [false, true] {
            let layout = ProjectLayout::new(&NewArgs {
                dir: Some(temp.path().to_string_lossy().into_owned()),
                mise: false,
                name: if has_axum { "My App" } else { "no-axum" }.to_owned(),
            })
            .expect("project layout");
            let data = serde_json::json!({
                "has_axum": has_axum,
                "name": layout.name,
                "proj_axum": format!("{}-adapter-axum", layout.name),
                "rust_version": GENERATED_RUST_BUILDER.0,
                "rust_builder_digest": GENERATED_RUST_BUILDER.1,
            });
            write_root_files(&hbs, &layout, &data).expect("root files");
            for file in ["Dockerfile", ".dockerignore"] {
                assert_eq!(layout.out_dir.join(file).is_file(), has_axum, "{file}");
            }
            if has_axum {
                let dockerfile =
                    fs::read_to_string(layout.out_dir.join("Dockerfile")).expect("Dockerfile");
                assert!(dockerfile.contains(&format!("ARG RUST_VERSION={GENERATED_RUST_VERSION}")));
                assert!(dockerfile.contains(&format!(
                    "FROM rust:${{RUST_VERSION}}-bookworm@{} AS builder",
                    GENERATED_RUST_BUILDER.1
                )));
                assert!(dockerfile.starts_with("# syntax=docker/dockerfile:1.19.0@sha256:"));
                assert!(dockerfile.contains("-p my-app-adapter-axum --bin my-app-adapter-axum"));
                assert!(dockerfile.contains("--release --locked"));
                let runtime = dockerfile
                    .split(" AS runtime\n")
                    .nth(1)
                    .expect("runtime stage");
                assert!(
                    dockerfile.contains("FROM gcr.io/distroless/cc-debian13:nonroot AS runtime")
                );
                assert!(!runtime.contains("apt-get"));
                assert!(
                    dockerfile
                        .find("--no-install-recommends cmake")
                        .expect("builder tools")
                        < dockerfile.find("COPY . .").expect("source copy")
                );
                assert!(runtime.contains("STOPSIGNAL SIGINT\nENTRYPOINT [\"/usr/local/bin/app\"]"));
                assert!(dockerfile.contains("USER 10001:10001"));
                assert!(dockerfile.contains("ENTRYPOINT [\"/usr/local/bin/app\"]"));
                assert!(dockerfile.contains("EDGEZERO__ADAPTER__HOST=0.0.0.0"));
                assert!(dockerfile.contains("EDGEZERO__ADAPTER__PORT=8787"));
                assert!(!dockerfile.contains("{{"));
                let ignore =
                    fs::read_to_string(layout.out_dir.join(".dockerignore")).expect("dockerignore");
                assert!(ignore.lines().any(|line| line == "my-app.toml"));
                assert!(
                    !ignore
                        .lines()
                        .any(|line| matches!(line, "*.toml" | "*.json" | "crates"))
                );
                assert!(!layout.out_dir.join("Cargo.lock").exists());
            }
        }
    }

    #[test]
    fn container_build_caches_downloads_but_not_compiled_output() {
        let template = include_str!("templates/root/Dockerfile.hbs");
        for target in ["/usr/local/cargo/registry", "/usr/local/cargo/git"] {
            assert!(template.contains(&format!("--mount=type=cache,target={target}")));
        }
        assert!(!template.contains("target=/build/target"));
    }

    /// Runs the real build heredoc under `root` with stub tools and `manifest`
    /// as `edgezero.toml`. The stub `cargo` records its arguments in `cargo-args`.
    #[cfg(unix)]
    fn run_container_build(root: &Path, manifest: &str) -> Output {
        use std::os::unix::fs::PermissionsExt as _;

        let (bin, work, scratch) = (root.join("bin"), root.join("work"), root.join("tmp"));
        for directory in [&bin, &work, &scratch] {
            fs::create_dir_all(directory).expect("directory");
        }
        fs::write(work.join("edgezero.toml"), manifest).expect("manifest");
        for (name, body) in [
            ("rustc", "printf 'host: x86_64-test-linux\\n'\n"),
            ("strip", "test \"$1\" = --strip-debug && test -f \"$2\"\n"),
            (
                "cargo",
                r#"printf '%s\n' "$*" > "$CARGO_ARGS"
dir=${CARGO_TARGET_DIR:-target}; triple=; name=
while [ $# -gt 0 ]; do
  case $1 in
    --target-dir) dir=$2; shift ;;
    --target) triple=$2; shift ;;
    --bin) name=$2; shift ;;
  esac
  shift
done
test ! -e "$dir/$triple/release/$name" || { echo 'reused target directory' >&2; exit 1; }
mkdir -p "$dir/$triple/release"
printf 'fresh\n' > "$dir/$triple/release/$name"
"#,
            ),
        ] {
            let tool = bin.join(name);
            fs::write(&tool, format!("#!/bin/sh\nset -eu\n{body}")).expect("stub tool");
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).expect("executable stub");
        }
        let heredoc = include_str!("templates/root/Dockerfile.hbs")
            .split("target=/usr/local/cargo/git <<'SH'\n")
            .nth(1)
            .expect("build heredoc")
            .split("\nSH")
            .next()
            .expect("build heredoc end");
        let (make_out, shipped) = ("mkdir /out\n", "/out/app");
        assert!(
            !heredoc
                .replace(make_out, "")
                .replace(shipped, "")
                .contains("/out"),
            "unexpected /out path: {heredoc}"
        );
        let out = root.join("out");
        let build = heredoc
            .replace("{{proj_axum}}", "demo-adapter-axum")
            .replace(make_out, &format!("mkdir {}\n", out.display()))
            .replace(shipped, &out.join("app").to_string_lossy());
        let path = format!("{}:{}", bin.display(), env::var("PATH").expect("PATH"));
        Command::new("sh")
            .args(["-c", &build])
            .current_dir(&work)
            .env("PATH", &path)
            .env("TMPDIR", &scratch)
            .env("CARGO_TARGET_DIR", root.join("configured-target"))
            .env("CARGO_ARGS", root.join("cargo-args"))
            .output()
            .expect("run container build")
    }

    /// A stale executable sits in `target/`, and `CARGO_TARGET_DIR` points
    /// elsewhere; only the executable this build produced may ship.
    #[cfg(unix)]
    #[test]
    fn container_build_ships_the_executable_it_just_built() {
        let temp = TempDir::new().expect("temporary directory");
        let stale = temp
            .path()
            .join("work/target/x86_64-test-linux/release/demo-adapter-axum");
        fs::create_dir_all(stale.parent().expect("stale parent")).expect("stale directory");
        fs::write(&stale, "stale\n").expect("stale executable");
        let output = run_container_build(temp.path(), "[adapters.axum.build]\n");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("out/app")).expect("shipped executable"),
            "fresh\n"
        );
        let args = fs::read_to_string(temp.path().join("cargo-args")).expect("cargo args");
        for flag in [
            "--release",
            "--locked",
            "--target x86_64-test-linux",
            "--target-dir ",
        ] {
            assert!(args.contains(flag), "{flag}: {args}");
        }
        assert!(
            !temp.path().join("configured-target").exists(),
            "configured target directory was used"
        );
        assert_eq!(
            fs::read_dir(temp.path().join("tmp"))
                .expect("scratch")
                .count(),
            0,
            "temporary target directory was not removed"
        );
    }

    /// The image must compile the features `edgezero build` would, or stop.
    #[cfg(unix)]
    #[test]
    fn container_build_passes_the_manifest_axum_features() {
        for (name, manifest, expected) in [
            (
                "no list",
                "[adapters.axum.build]\ntarget = \"native\"\n",
                Some(""),
            ),
            (
                "empty list",
                "[adapters.axum.build]\nfeatures = []\n",
                Some(""),
            ),
            (
                "inline list",
                "[adapters.axum.build]\nfeatures = [\"aws-stores\", \"aws-dynamodb\"]\n",
                Some("aws-stores,aws-dynamodb"),
            ),
            (
                "multi-line list with comments",
                "[adapters.axum.build] # native\nfeatures = [\n  \"a\", # one\n  # \"skipped\",\n  \"b\",\n]\nprofile = \"dev\"\n",
                Some("a,b"),
            ),
            (
                "CRLF line endings",
                "[adapters.axum.build]\r\nfeatures = [\r\n  \"a\",\r\n  \"b\"\r\n]\r\n",
                Some("a,b"),
            ),
            (
                "other adapters' lists",
                "[adapters.fastly.build]\nfeatures = [\"fastly\"]\n[adapters.axum.build]\nprofile = \"dev\"\n[adapters.spin.build]\nfeatures = [\"spin\"]\n",
                Some(""),
            ),
            (
                "missing table",
                "[adapters.axum]\nbuild = { features = [\"a\"] }\n",
                None,
            ),
            (
                "not a list",
                "[adapters.axum.build]\nfeatures = \"a\"\n",
                None,
            ),
            (
                "missing comma",
                "[adapters.axum.build]\nfeatures = [\"a\" \"b\"]\n",
                None,
            ),
            (
                "unterminated list",
                "[adapters.axum.build]\nfeatures = [\"a\",\n",
                None,
            ),
        ] {
            let temp = TempDir::new().expect("temporary directory");
            let output = run_container_build(temp.path(), manifest);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                output.status.success(),
                expected.is_some(),
                "{name}: {stderr}"
            );
            let recorded = temp.path().join("cargo-args");
            if let Some(features) = expected {
                let args = fs::read_to_string(&recorded).expect("cargo args");
                let passed = args
                    .split_whitespace()
                    .skip_while(|arg| *arg != "--features")
                    .nth(1)
                    .unwrap_or_default();
                assert_eq!(passed, features, "{name}: {args}");
            } else {
                assert!(
                    stderr.contains("[adapters.axum.build].features"),
                    "{name}: {stderr}"
                );
                assert!(!recorded.exists(), "{name}: cargo ran");
            }
        }
    }

    #[test]
    fn container_readme_uses_valid_image_name_for_digit_leading_app() {
        let mut hbs = Handlebars::new();
        register_templates(&mut hbs).expect("registered templates");
        let name = sanitize_crate_name("123app");
        let readme = hbs
            .render(
                "root_README_md",
                &serde_json::json!({
                    "has_axum": true,
                    "name": name,
                    "proj_axum": format!("{name}-adapter-axum"),
                }),
            )
            .expect("render README");
        assert!(readme.contains("docker build -t app:local ."));
        assert!(readme.contains("https://iabtechlab.github.io/edgezero/guide/adapters/axum"));
        assert!(!readme.contains("stackpop"));
        assert!(readme.contains("-p 127.0.0.1:8787:8787 app:local"));
        assert!(readme.contains("`_123app-adapter-axum`"));
    }

    #[cfg(unix)]
    #[test]
    fn container_toolchain_check_validates_declared_and_installed_versions() {
        use std::os::unix::fs::PermissionsExt as _;

        let temp = TempDir::new().expect("temporary directory");
        let bin = temp.path().join("bin");
        fs::create_dir_all(&bin).expect("bin directory");
        let rustup = bin.join("rustup");
        fs::write(
            &rustup,
            "#!/bin/sh\nprintf 'rustc %s (fixture)\\n' \"$MOCK_RUST_VERSION\"\n",
        )
        .expect("mock rustup");
        fs::set_permissions(&rustup, fs::Permissions::from_mode(0o755)).expect("executable mock");
        fs::write(temp.path().join("Cargo.lock"), "").expect("application lockfile");
        let template = include_str!("templates/root/Dockerfile.hbs");
        let check = template
            .split("RUN <<'SH'\n")
            .nth(1)
            .expect("toolchain check")
            .split("\nSH")
            .next()
            .expect("heredoc end");
        let path = format!("{}:{}", bin.display(), env::var("PATH").expect("PATH"));
        for (versions, toolchain, installed, expected_error) in [
            ("rust 1.95.0\n", None, "1.95.0", ""),
            ("rust 1.95.0\r\nnodejs 24.20.0\r\n", None, "1.95.0", ""),
            (
                "rust 1.95.0\r\n",
                Some("[toolchain]\r\nchannel = \"1.95.0\"\r\ntargets = []\r\n"),
                "1.95.0",
                "",
            ),
            (
                "rust 1.95.0\n",
                Some("[toolchain]\nchannel = \"1.95.0\" # pin\ntargets = []\n"),
                "1.95.0",
                "",
            ),
            ("rust stable\n", None, "1.95.0", "exact X.Y.Z"),
            ("rust stable\r\n", None, "1.95.0", "exact X.Y.Z"),
            ("rust 1.95.0\r\nrust 1.95.0\r\n", None, "1.95.0", "one rust"),
            (
                "rust 1.95.0\r\n",
                Some("[toolchain]\r\nchannel = \"1.94.0\"\r\n"),
                "1.95.0",
                "conflicts",
            ),
            ("rust 1.94.0\n", None, "1.95.0", "Docker Rust pin"),
            ("rust 1.95.0\nrust 1.95.0\n", None, "1.95.0", "one rust"),
            ("nodejs 24.12.0\n", None, "1.95.0", "one rust"),
            (
                "rust 1.95.0\n",
                Some("[toolchain]\nchannel = \"1.94.0\"\n"),
                "1.95.0",
                "conflicts",
            ),
            (
                "rust 1.95.0\n",
                Some("[toolchain]\nchannel = \"stable\"\n"),
                "1.95.0",
                "one quoted",
            ),
            (
                "rust 1.95.0\n",
                Some("[other]\nchannel = \"1.95.0\"\n"),
                "1.95.0",
                "one quoted",
            ),
            (
                "rust 1.95.0\n",
                None,
                "1.94.0",
                "installed builder compiler",
            ),
        ] {
            fs::write(temp.path().join(".tool-versions"), versions).expect("tool versions");
            let file = temp.path().join("rust-toolchain.toml");
            match toolchain {
                Some(contents) => fs::write(&file, contents).expect("toolchain file"),
                None if file.exists() => fs::remove_file(&file).expect("remove toolchain file"),
                None => {}
            }
            let output = Command::new("sh")
                .args(["-c", check])
                .current_dir(temp.path())
                .env("PATH", &path)
                .env("RUST_VERSION", "1.95.0") // Synthetic pin used by the cases above.
                .env("MOCK_RUST_VERSION", installed)
                .output()
                .expect("run container check");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                output.status.success(),
                expected_error.is_empty(),
                "{stderr}"
            );
            assert!(stderr.contains(expected_error), "{stderr}");
        }
    }

    #[test]
    fn generator_error_format_displays_underlying_fmt_error() {
        // `writeln!`-to-`String` cannot actually fail in production, but the
        // variant is part of the public error surface and `From<fmt::Error>`
        // wiring must keep working. Construct one and verify the Display
        // string carries the underlying error.
        let err: GeneratorError = fmt::Error.into();
        assert!(matches!(err, GeneratorError::Format(_)));
        assert!(
            err.to_string()
                .contains("failed to format generator output")
        );
    }

    fn write_git_stub(bin_dir: &Path) {
        fs::create_dir_all(bin_dir).expect("bin dir");
        let git_path = if cfg!(windows) {
            bin_dir.join("git.cmd")
        } else {
            bin_dir.join("git")
        };
        if cfg!(windows) {
            fs::write(&git_path, b"@echo off\r\nexit /b 0\r\n").expect("write git stub");
        } else {
            fs::write(&git_path, b"#!/bin/sh\nexit 0\n").expect("write git stub");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mut perms = fs::metadata(&git_path).expect("metadata").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&git_path, perms).expect("chmod");
        }
    }

    fn with_generated_demo_app(assertions: impl FnOnce(&Path)) {
        let _process_lock = path_mutation_guard().lock().expect("process env lock");
        let _lock = env_lock().lock().expect("env lock");
        let temp = TempDir::new().expect("temp dir");
        let bin_dir = temp.path().join("bin");
        write_git_stub(&bin_dir);
        let _path_guard = PathOverride::new(&bin_dir);

        let args = NewArgs {
            mise: false,
            name: "demo-app".into(),
            dir: Some(temp.path().to_string_lossy().into_owned()),
        };
        generate_new(&args).expect("scaffold succeeds");
        assertions(&temp.path().join("demo-app"));
    }

    #[cfg(feature = "edgezero-adapter-fastly")]
    #[test]
    fn generated_fastly_manifest_preserves_project_log_endpoint() {
        with_generated_demo_app(|project| {
            let document: toml::Value =
                toml::from_str(&fs::read_to_string(project.join("edgezero.toml")).unwrap())
                    .unwrap();
            let endpoint = document
                .get("adapters")
                .and_then(|value| value.get("fastly"))
                .and_then(|value| value.get("logging"))
                .and_then(|value| value.get("endpoint"))
                .and_then(toml::Value::as_str);
            assert_eq!(endpoint, Some("demo_app_log"));
        });
    }

    #[test]
    fn generated_readme_links_canonical_documentation() {
        with_generated_demo_app(|project_dir| {
            let readme = fs::read_to_string(project_dir.join("README.md")).expect("read README.md");
            for page in ["capabilities", "blob-app-config-migration"] {
                assert!(
                    readme.contains(&format!(
                        "https://iabtechlab.github.io/edgezero/guide/{page}"
                    )),
                    "generated README must link to the canonical {page} guide"
                );
            }
        });
    }

    #[test]
    fn generated_manifest_declares_outbound_http_optional() {
        with_generated_demo_app(|project_dir| {
            let source =
                fs::read_to_string(project_dir.join("edgezero.toml")).expect("read manifest");
            let manifest = ManifestLoader::load_from_str(&source);
            assert_eq!(
                manifest.manifest().capabilities.optional,
                [Capability::OutboundHttp, Capability::OutboundImageOptimizer]
            );
            let hosts = manifest
                .manifest()
                .capabilities
                .outbound
                .hosts
                .as_deref()
                .expect("generated outbound hosts");
            assert_eq!(hosts, ["https://*:*"]);
            let image = manifest
                .manifest()
                .triggers
                .http
                .iter()
                .find(|route| route.id.as_deref() == Some("image-demo"))
                .expect("Fastly image route");
            assert_eq!(image.adapters, ["fastly"]);

            let readme = fs::read_to_string(project_dir.join("README.md")).expect("read README.md");
            assert!(
                readme.contains("may fail at runtime"),
                "generated README must explain optional capability behavior"
            );
            assert!(
                readme.contains("promote `outbound-http` to `required`"),
                "generated README must explain how to require outbound success"
            );
        });
    }

    #[test]
    fn generated_image_example_matches_fastly_adapter_selection() {
        let temp = TempDir::new().expect("temp dir");
        let layout = ProjectLayout::new(&NewArgs {
            mise: false,
            name: "demo-app".into(),
            dir: Some(temp.path().to_string_lossy().into_owned()),
        })
        .expect("project layout");
        let mut hbs = Handlebars::new();
        register_templates(&mut hbs).expect("registered templates");

        for (adapter_ids, image_expected) in [
            (vec!["axum"], false),
            (vec!["fastly"], true),
            (vec!["axum", "cloudflare", "fastly", "spin"], true),
        ] {
            let artifacts = AdapterArtifacts {
                adapter_ids: adapter_ids.into_iter().map(str::to_owned).collect(),
                contexts: Vec::new(),
                manifest_sections: String::new(),
                readme_adapter_crates: String::new(),
                readme_adapter_dev: String::new(),
                workspace_members: Vec::new(),
            };
            let data = build_base_data(&layout, "", "", &artifacts, &BTreeMap::new());
            let handlers = hbs
                .render("core_src_handlers_rs", &data)
                .expect("render handlers");
            for image_code in [
                "OutboundImageFormat",
                "OutboundImageOptimizerOptions",
                "OutboundImageOptimizerRegion",
                "pub async fn image_demo(",
                "fn image_demo_request(",
                "fn image_demo_uses_default_cache_and_preserves_outbound_limits(",
            ] {
                assert_eq!(
                    handlers.contains(image_code),
                    image_expected,
                    "image code `{image_code}` must match adapters {:?}",
                    artifacts.adapter_ids
                );
            }
            let source = hbs
                .render("root_edgezero_toml", &data)
                .expect("render manifest");
            let manifest: toml::Value = toml::from_str(&source).expect("parse manifest");
            let image_route = manifest["triggers"]["http"]
                .as_array()
                .expect("HTTP routes")
                .iter()
                .find(|route| route["id"].as_str() == Some("image-demo"));
            assert_eq!(image_route.is_some(), image_expected);
            if let Some(route) = image_route {
                assert_eq!(route["path"].as_str(), Some("/image-demo"));
                assert_eq!(
                    route["handler"].as_str(),
                    Some("demo_app_core::handlers::image_demo")
                );
                assert_eq!(route["adapters"][0].as_str(), Some("fastly"));
                assert_eq!(
                    route["adapters"].as_array().expect("route adapters").len(),
                    1
                );
            }
        }
    }

    #[test]
    fn generated_spin_hosts_default_to_https_only() {
        with_generated_demo_app(|project_dir| {
            let app_manifest_path = project_dir.join("edgezero.toml");
            let spin_manifest_path = project_dir.join("crates/demo-app-adapter-spin/spin.toml");
            let source = fs::read_to_string(&spin_manifest_path).expect("read spin.toml");
            let manifest: toml::Value = toml::from_str(&source).expect("parse spin.toml");
            let hosts = manifest
                .get("component")
                .and_then(|components| components.get("demo-app-adapter-spin"))
                .and_then(|component| component.get("allowed_outbound_hosts"))
                .and_then(toml::Value::as_array)
                .expect("allowed outbound hosts");
            assert_eq!(hosts.len(), 1);
            assert_eq!(hosts[0].as_str(), Some("https://*:*"));
            assert!(
                hosts.iter().all(|host| {
                    host.as_str()
                        .is_some_and(|value| !value.starts_with("http://"))
                }),
                "generated Spin manifest must not grant cleartext implicitly"
            );
            let app_manifest = ManifestLoader::from_path(&app_manifest_path)
                .expect("parse generated edgezero.toml");
            validate_spin_outbound_host_contract(
                app_manifest.manifest(),
                &app_manifest_path,
                &spin_manifest_path,
                None,
            )
            .expect("generated application and selected Spin component must remain aligned");
        });
    }

    fn assert_scaffold_files(project_dir: &Path) {
        assert!(project_dir.is_dir(), "project directory created");
        assert!(project_dir.join("Cargo.toml").exists());
        assert!(project_dir.join("edgezero.toml").exists());
        assert!(project_dir.join(".gitignore").exists());
        assert!(project_dir.join(".tool-versions").exists());
        assert!(project_dir.join("README.md").exists());
        assert!(project_dir.join("Dockerfile").exists());
        assert!(project_dir.join(".dockerignore").exists());
        let dockerfile = fs::read_to_string(project_dir.join("Dockerfile")).expect("Dockerfile");
        assert!(dockerfile.contains(&format!(
            "FROM rust:${{RUST_VERSION}}-bookworm@{} AS builder",
            GENERATED_RUST_BUILDER.1
        )));
        let tools = fs::read_to_string(project_dir.join(".tool-versions")).expect("tool versions");
        let rust = tools
            .lines()
            .find_map(|line| line.strip_prefix("rust "))
            .expect("generated Rust pin");
        assert_eq!(rust, GENERATED_RUST_VERSION);
        assert!(dockerfile.contains(&format!("ARG RUST_VERSION={rust}\n")));
        let readme = fs::read_to_string(project_dir.join("README.md")).expect("read README");
        assert!(
            readme.contains("Fastly uses the logical key")
                && readme.contains("`app_config` for production, staging, and local Viceroy"),
            "generated README must document the one Fastly logical config key"
        );
        assert!(
            !readme.contains("app_config_staging"),
            "generated README must not advertise the removed staging key"
        );
        assert!(project_dir.join("crates/demo-app-core/src/lib.rs").exists());
        assert!(
            project_dir.join("crates/demo-app-cli/Cargo.toml").exists(),
            "<name>-cli crate Cargo.toml should be scaffolded"
        );
        assert!(
            project_dir.join("crates/demo-app-cli/src/main.rs").exists(),
            "<name>-cli crate main.rs should be scaffolded"
        );
        assert!(
            project_dir
                .join("crates/demo-app-adapter-spin/spin.toml")
                .exists(),
            "spin.toml should be scaffolded"
        );
    }

    fn assert_scaffold_app_config(project_dir: &Path) {
        // `<name>.toml` and `<name>-core/src/config.rs` must be produced,
        // with the `<NameUpperCamel>Config` struct named after the project
        // (`demo-app` → `DemoAppConfig`).
        let app_toml_path = project_dir.join("demo-app.toml");
        assert!(
            app_toml_path.exists(),
            "<name>.toml should be scaffolded at the project root"
        );
        let app_toml = fs::read_to_string(&app_toml_path).expect("read demo-app.toml");
        // Parse the file rather than substring-matching on a comment.
        // The shape contract is "the root table IS the typed struct; no
        // `[config]` wrapper". A regression that re-introduces `[config
        // = ...]` or `[config.service]` would otherwise pass a
        // comment-only check.
        let parsed: toml::Value = toml::from_str(&app_toml).expect("parse demo-app.toml");
        let root = parsed.as_table().expect("root is a TOML table");
        assert!(
            root.get("config").is_none(),
            "<name>.toml must not have a top-level `config` key: the file is the typed struct"
        );
        assert!(
            root.get("service").is_some_and(toml::Value::is_table),
            "<name>.toml must declare `[service]` at the root, not nested under `[config]`"
        );

        let config_rs_path = project_dir.join("crates/demo-app-core/src/config.rs");
        assert!(
            config_rs_path.exists(),
            "<name>-core/src/config.rs should be scaffolded"
        );
        let config_rs = fs::read_to_string(&config_rs_path).expect("read config.rs");
        assert!(
            config_rs.contains("pub struct DemoAppConfig"),
            "config.rs must declare the DemoAppConfig struct"
        );
        assert!(
            config_rs.contains("edgezero_core::AppConfig"),
            "config.rs must derive edgezero_core::AppConfig"
        );

        // The scaffold's env-overlay documentation must name the
        // ACTUAL prefix the runtime reads -- `DEMO_APP__SERVICE__TIMEOUT_MS`
        // for project `demo-app`. A regression that reintroduced
        // `{{name}}__...` in the templates would render as
        // `demo-app__...` here and teach operators an env-var
        // spelling the runtime silently ignores. Both the typed
        // struct's rustdoc AND `<name>.toml`'s comment block must
        // pass this check.
        assert!(
            config_rs.contains("DEMO_APP__SERVICE__TIMEOUT_MS"),
            "config.rs rustdoc must advertise the DEMO_APP__-prefixed env override: {config_rs}"
        );
        assert!(
            !config_rs.contains("demo-app__") && !config_rs.contains("demo_app__SERVICE"),
            "config.rs must NOT show source-form lowercase env prefixes: {config_rs}"
        );
        assert!(
            app_toml.contains("DEMO_APP__"),
            "<name>.toml env-overlay comment must use the DEMO_APP__ prefix: {app_toml}"
        );
        assert!(
            !app_toml.contains("demo-app__") && !app_toml.contains("demo_app__SERVICE"),
            "<name>.toml must NOT show source-form lowercase env prefixes: {app_toml}"
        );

        let core_cargo = fs::read_to_string(project_dir.join("crates/demo-app-core/Cargo.toml"))
            .expect("read core Cargo.toml");
        assert!(
            core_cargo.contains("validator = { workspace = true }"),
            "<name>-core Cargo.toml must pull validator from the workspace"
        );

        let core_lib = fs::read_to_string(project_dir.join("crates/demo-app-core/src/lib.rs"))
            .expect("read core lib.rs");
        assert!(
            core_lib.contains("pub mod config"),
            "<name>-core lib.rs must expose the config module so consumers can reach DemoAppConfig"
        );

        let workspace_cargo =
            fs::read_to_string(project_dir.join("Cargo.toml")).expect("read workspace Cargo.toml");
        assert!(
            workspace_cargo.contains("validator = { version ="),
            "workspace Cargo.toml must seed the validator dependency"
        );
    }

    /// The generated `clippy.toml` exempts tests, and carries the `--format
    /// json` stdout guard.
    fn assert_clippy_toml(project_dir: &Path) {
        let clippy = fs::read_to_string(project_dir.join("clippy.toml")).expect("read clippy.toml");
        assert!(clippy.contains("allow-expect-in-tests = true"));
        for path in [
            "std::process::Command::status",
            "std::process::Command::spawn",
            "std::io::stdout",
            "std::os::unix::process::CommandExt::exec",
        ] {
            assert!(
                clippy.contains(&format!("{{ path = \"{path}\"")),
                "generated clippy.toml disallows `{path}`"
            );
        }
    }

    fn assert_scaffold_workspace(project_dir: &Path, real_git: Option<&Path>) {
        let cargo_toml =
            fs::read_to_string(project_dir.join("Cargo.toml")).expect("read Cargo.toml");
        for member in [
            "crates/demo-app-core",
            "crates/demo-app-cli",
            "crates/demo-app-adapter-cloudflare",
            "crates/demo-app-adapter-fastly",
            "crates/demo-app-adapter-spin",
        ] {
            assert!(
                cargo_toml.contains(member),
                "workspace Cargo.toml should include {member}"
            );
        }
        assert!(cargo_toml.contains("[workspace.lints.clippy]"));
        assert!(cargo_toml.contains("blanket_clippy_restriction_lints = \"allow\""));
        assert_scaffold_sdk_dependencies(&cargo_toml);

        // Generated from a checkout: edgezero crates must resolve to local
        // path dependencies, not the Git fallback (whose `edgezero-cli` has
        // no library target until this work is published).
        assert!(
            cargo_toml.contains("edgezero-cli = { path ="),
            "edgezero-cli must resolve to a local path dependency"
        );
        assert!(
            cargo_toml.contains("edgezero-core = { path ="),
            "edgezero-core must resolve to a local path dependency"
        );

        let manifest =
            fs::read_to_string(project_dir.join("edgezero.toml")).expect("read edgezero.toml");
        let manifest_value: toml::Value = toml::from_str(&manifest).expect("parse edgezero.toml");
        assert_eq!(
            manifest_value
                .get("capabilities")
                .and_then(|capabilities| capabilities.get("optional"))
                .and_then(toml::Value::as_array)
                .and_then(|values| values.first())
                .and_then(toml::Value::as_str),
            Some("outbound-http"),
            "generated manifest must explicitly opt into portable outbound HTTP"
        );
        assert_eq!(
            manifest_value
                .get("capabilities")
                .and_then(|capabilities| capabilities.get("outbound"))
                .and_then(|outbound| outbound.get("hosts"))
                .and_then(toml::Value::as_array)
                .and_then(|values| values.first())
                .and_then(toml::Value::as_str),
            Some("https://*:*")
        );
        assert!(manifest.contains("[adapters.cloudflare.adapter]"));
        assert!(manifest.contains("[adapters.fastly.adapter]"));
        assert!(
            manifest.contains("[adapters.spin"),
            "edgezero.toml should include spin adapter section"
        );

        // Axum and Spin omit the shell `commands` block so build/serve/deploy
        // route through the registry adapter, which reads the declared
        // manifest dynamically (Axum's axum.toml, Spin's declared spin.toml)
        // instead of a static shell override that bakes the path or bypasses
        // the manifest.
        assert!(
            !manifest.contains("[adapters.axum.commands]"),
            "axum must not emit a shell commands block: {manifest}"
        );
        assert!(
            !manifest.contains("[adapters.spin.commands]"),
            "spin must not emit a shell commands block: {manifest}"
        );

        let gitignore =
            fs::read_to_string(project_dir.join(".gitignore")).expect("read .gitignore");
        assert!(gitignore.contains("target/"));

        // Provision-owned manifests are regenerated by `provision
        // --local`, so teammates must not commit somebody else's
        // per-machine ids / operator-set defaults. All five adapter
        // manifests are provision-generated; `axum.toml` joined the
        // list when Axum's `synthesise_baseline_manifest` was wired
        // up.
        for entry in [
            "axum.toml",
            "fastly.toml",
            "spin.toml",
            "wrangler.toml",
            "runtime-config.toml",
            ".edgezero/",
            ".wrangler/",
            ".spin/",
            ".dev.vars",
            ".env",
        ] {
            assert!(
                gitignore.contains(entry),
                ".gitignore missing provision-owned entry `{entry}`: {gitignore}"
            );
        }

        // Regression: the scaffold's `bin/` pattern is broad enough
        // to also match Cargo's `src/bin/` directories, which are
        // LEGITIMATE Rust source (one file per binary target). The
        // repo-root `.gitignore` re-includes them via
        // `!**/src/bin/`; the scaffold-emitted `.gitignore` MUST do
        // the same or a downstream project can't check in a
        // `crates/<name>/src/bin/tool.rs`. Verify with
        // `git check-ignore` against a real path so a future
        // refactor of the pattern still exercises git's semantics
        // (a substring check on the gitignore text is not enough —
        // ordering matters, `!**/src/bin/**` must FOLLOW `bin/`).
        assert!(
            gitignore.contains("!**/src/bin/"),
            ".gitignore must re-include Cargo `src/bin/` dirs \
             (broad `bin/` pattern above blocks them otherwise): {gitignore}"
        );
        assert_scaffold_src_bin_not_ignored(project_dir, real_git);

        assert_clippy_toml(project_dir);

        // Regression: the pre-fix `fastly.toml.hbs` template shipped a
        // literal `service_id = ""` line. `write_baseline_to_disk` skips
        // existing files, so the scaffold-then-provision flow left the
        // empty string in place — bypassing the synthesiser's "omit
        // service_id until deployed" invariant. Assert no
        // scaffolded/provisioned fastly.toml carries an empty
        // `service_id` after `edgezero new`.
        let fastly_toml_path = project_dir.join("crates/demo-app-adapter-fastly/fastly.toml");
        if fastly_toml_path.exists() {
            let fastly_toml = fs::read_to_string(&fastly_toml_path).expect("read fastly.toml");
            assert!(
                !fastly_toml.contains("service_id = \"\""),
                "fastly.toml must not carry an empty service_id placeholder \
                 (synthesise_fastly_toml omits it when None): {fastly_toml}"
            );
        }

        assert_scaffold_package_metadata(project_dir, &cargo_toml);
    }

    /// The generated manifests must keep the package-metadata contract: the
    /// root declares the five shared fields once, and EVERY member inherits
    /// all five rather than hardcoding them. Asserted structurally (not with
    /// `contains`) so template drift cannot silently reintroduce a crate that
    /// pins its own `version`/`edition` or drops `publish`.
    fn assert_scaffold_package_metadata(project_dir: &Path, cargo_toml: &str) {
        let root: toml::Value = toml::from_str(cargo_toml).expect("parse root Cargo.toml");
        let shared = root
            .get("workspace")
            .and_then(|ws| ws.get("package"))
            .expect("root [workspace.package]");
        assert_eq!(
            shared.get("edition").and_then(toml::Value::as_str),
            Some("2024"),
            "generated workspace must pin the Rust edition"
        );
        assert_eq!(
            shared.get("publish").and_then(toml::Value::as_bool),
            Some(false),
            "generated crates must not be publishable by default"
        );
        assert_eq!(
            shared.get("version").and_then(toml::Value::as_str),
            Some("0.1.0")
        );
        assert_eq!(
            shared.get("license").and_then(toml::Value::as_str),
            Some("Apache-2.0")
        );
        assert!(
            shared
                .get("authors")
                .and_then(toml::Value::as_array)
                .is_some(),
            "root [workspace.package] must declare authors"
        );

        let members: Vec<PathBuf> = fs::read_dir(project_dir.join("crates"))
            .expect("read crates dir")
            .map(|entry| entry.expect("crate dir entry").path())
            .collect();
        assert!(
            members.len() >= 2,
            "expected at least the generated core and cli crates"
        );
        for dir in members {
            let raw = fs::read_to_string(dir.join("Cargo.toml")).expect("read member Cargo.toml");
            let parsed: toml::Value = toml::from_str(&raw).expect("parse member Cargo.toml");
            let package = parsed.get("package").expect("member [package]");
            let label = dir.display();

            for field in ["authors", "edition", "license", "publish", "version"] {
                let inherited = package
                    .get(field)
                    .and_then(|value| value.get("workspace"))
                    .and_then(toml::Value::as_bool);
                assert_eq!(
                    inherited,
                    Some(true),
                    "{label}: `{field}` must be inherited via {{ workspace = true }}"
                );
            }
            for field in ["name", "description"] {
                let value = package.get(field).and_then(toml::Value::as_str);
                assert!(
                    value.is_some_and(|found| !found.trim().is_empty()),
                    "{label}: `{field}` must be present and non-empty"
                );
            }
        }
    }

    /// Init a temporary git repo in `project_dir`, plant a
    /// `crates/demo-app-cli/src/bin/tool.rs` file, and check the git
    /// verdict on it (via `git check-ignore -v` output parsing —
    /// exit 0 means "matched a pattern" for BOTH ignores and
    /// re-includes, so we inspect the printed rule and require it
    /// to start with `!`, i.e. a negation / re-include). Passes
    /// only when the scaffold `.gitignore`'s broad `bin/` pattern is
    /// followed by an `!**/src/bin/` re-include that wins.
    fn assert_scaffold_src_bin_not_ignored(project_dir: &Path, real_git: Option<&Path>) {
        use std::process::Command;

        // Skip only when we couldn't resolve real git in the test's
        // pre-stub context. On CI runners git is always present, so
        // this fallback exists purely for defensive local behaviour
        // and is loudly noted via `eprintln!` so a silent skip
        // doesn't hide the regression the test guards against.
        let Some(git) = real_git else {
            // Fall back to the string-match assertion above when the
            // real git binary can't be resolved (defensive local
            // behaviour; CI runners always ship git). No stderr /
            // stdout emission here because the workspace-wide
            // print_stderr / print_stdout restrictions apply to test
            // code too, and the string-match already fires the
            // regression signal if the re-include line is missing.
            return;
        };

        let init = process::status(
            Command::new(git)
                .args(["init", "--quiet"])
                .current_dir(project_dir),
        )
        .expect("git init runs");
        assert!(init.success(), "git init failed with status {init}");

        // Plant the file so `git check-ignore` has a real path to
        // reason about (it doesn't require the file to exist, but
        // creating it makes the test scenario faithful).
        let bin_dir = project_dir.join("crates/demo-app-cli/src/bin");
        fs::create_dir_all(&bin_dir).expect("mkdir src/bin");
        fs::write(bin_dir.join("tool.rs"), "fn main() {}\n").expect("plant tool.rs");

        let probe = "crates/demo-app-cli/src/bin/tool.rs";
        let output = Command::new(git)
            .args(["check-ignore", "-v", probe])
            .current_dir(project_dir)
            .output()
            .expect("git check-ignore runs");
        let stdout = String::from_utf8_lossy(&output.stdout);

        // Two outcomes count as "not ignored":
        //   (a) exit=1 — no rule in .gitignore matched at all
        //   (b) exit=0 with a `!`-prefixed re-include rule that
        //       won. `git check-ignore -v` prints the matched rule
        //       inline: `.gitignore:LINE:PATTERN\tPATH` — a
        //       re-include's pattern begins with `!`.
        // Anything else means the ignore pattern won.
        let matched_line = stdout.lines().next().unwrap_or("");
        let is_reinclude = matched_line
            .split('\t')
            .next()
            .and_then(|prefix| prefix.rsplit(':').next())
            .is_some_and(|pattern| pattern.starts_with('!'));

        assert!(
            !output.status.success() || is_reinclude,
            "`git check-ignore {probe}` reports the path AS ignored by a non-negation \
             rule — the scaffold .gitignore's `bin/` pattern is swallowing Cargo's \
             `src/bin/` directories. Matched rule: {matched_line:?}"
        );
    }

    fn assert_scaffold_sdk_dependencies(cargo_toml: &str) {
        assert!(
            cargo_toml.contains("fastly = \"=0.13.3\""),
            "generated Fastly adapter must use the current SDK release line"
        );
        assert!(
            cargo_toml.contains(concat!(
                "worker = { version = \"=0.9.0\", default-features = false, ",
                "features = [\"http\"] }",
            )),
            "generated Cloudflare adapter must use the current SDK release"
        );
        let generated = workspace_dependencies(cargo_toml);
        let root = workspace_dependencies(include_str!("../../../Cargo.toml"));
        assert_eq!(
            dependency_requirement(&generated, "spin-sdk"),
            dependency_requirement(&root, "spin-sdk"),
            "generated Spin adapter must use the current SDK version"
        );
        assert_eq!(
            dependency_git_source(&generated, "spin-sdk"),
            dependency_git_source(&root, "spin-sdk"),
            "generated Spin adapter must use the exact SDK source and revision"
        );
        assert_eq!(
            generated["spin-sdk"]["default-features"].as_bool(),
            Some(false),
            "generated Spin adapter must keep SDK default features disabled"
        );
    }

    fn assert_scaffold_crate_lints(project_dir: &Path) {
        for crate_dir in [
            "crates/demo-app-core",
            "crates/demo-app-cli",
            "crates/demo-app-adapter-axum",
            "crates/demo-app-adapter-cloudflare",
            "crates/demo-app-adapter-fastly",
            "crates/demo-app-adapter-spin",
        ] {
            let path = project_dir.join(crate_dir).join("Cargo.toml");
            let body =
                fs::read_to_string(&path).unwrap_or_else(|_| panic!("read {}", path.display()));
            assert!(
                body.contains("[lints]\nworkspace = true"),
                "{crate_dir} must inherit workspace lints",
            );
        }

        assert_generated_sources_are_lint_clean(project_dir);
    }

    /// Regression guard for the generated sources: a freshly scaffolded
    /// project must pass its own `restriction`-deny clippy gate. The pre-fix
    /// templates shipped a production `.expect(...)` in the `stream` handler,
    /// infallible `IntoResponse` test usage, and adapter host stubs that
    /// tripped `print_stderr` / `exit`.
    fn fallback_initializer_block(core_lib: &str) -> &str {
        const VARIANT: &str = "AdmissionDecision::ReadBodyBeforeFallback";
        let variant_start = core_lib
            .find(VARIANT)
            .expect("fallback decision initializer");
        let after_variant = core_lib
            .get(variant_start..)
            .expect("fallback decision start boundary");
        let open_brace = after_variant
            .find('{')
            .and_then(|offset| variant_start.checked_add(offset))
            .expect("fallback decision opening brace");
        let mut depth = 0_usize;

        let after_open_brace = core_lib
            .get(open_brace..)
            .expect("fallback opening brace boundary");
        for (offset, character) in after_open_brace.char_indices() {
            match character {
                '{' => depth = depth.checked_add(1).expect("fallback brace depth"),
                '}' => {
                    depth = depth.checked_sub(1).expect("balanced fallback braces");
                    if depth == 0 {
                        let block_end = open_brace
                            .checked_add(offset)
                            .and_then(|end| end.checked_add(character.len_utf8()))
                            .expect("fallback initializer end");
                        return core_lib
                            .get(variant_start..block_end)
                            .expect("fallback initializer boundaries");
                    }
                }
                _ => {}
            }
        }

        panic!("fallback decision closing brace");
    }

    fn normalize_source_whitespace(source: &str) -> String {
        source.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn assert_generated_fallback_policy(core_lib: &str) {
        let fallback = normalize_source_whitespace(fallback_initializer_block(core_lib));
        assert!(
            core_lib.contains("FALLBACK_INGRESS_BODY_BYTES: usize = 4 * 1024")
                && fallback.contains("completion: ResponseEgressCompletion::empty()")
                && fallback.contains("grant: IngressGrant::empty()")
                && fallback.contains("max_body_bytes: FALLBACK_INGRESS_BODY_BYTES")
                && fallback.contains(concat!(
                    "on_exceeded: BufferedIngressResponse::text( ",
                    "StatusCode::PAYLOAD_TOO_LARGE, ",
                    "\"request body too large\\n\", ),",
                ))
                && fallback.contains(concat!(
                    "on_timeout: BufferedIngressResponse::text( ",
                    "StatusCode::REQUEST_TIMEOUT, ",
                    "\"request timeout\\n\", ),",
                )),
            "generated admission policy must bound fallback reads with exact terminal responses",
        );
    }

    #[test]
    #[should_panic(
        expected = "generated admission policy must bound fallback reads with exact terminal responses"
    )]
    fn generated_fallback_policy_rejects_swapped_terminal_mappings() {
        assert_generated_fallback_policy(
            r#"AdmissionDecision::ReadBodyBeforeFallback {
                completion: ResponseEgressCompletion::empty(),
                grant: IngressGrant::empty(),
                max_body_bytes: FALLBACK_INGRESS_BODY_BYTES,
                on_exceeded: BufferedIngressResponse::text(
                    StatusCode::REQUEST_TIMEOUT,
                    "request timeout\n",
                ),
                on_timeout: BufferedIngressResponse::text(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "request body too large\n",
                ),
            }
            const FALLBACK_INGRESS_BODY_BYTES: usize = 4 * 1024;
            on_exceeded: BufferedIngressResponse::text(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "request body too large\n",
                ),
            on_timeout: BufferedIngressResponse::text(
                    StatusCode::REQUEST_TIMEOUT,
                    "request timeout\n",
                ),"#,
        );
    }

    fn assert_generated_axum_entrypoint(project_dir: &Path) {
        let axum_cargo =
            fs::read_to_string(project_dir.join("crates/demo-app-adapter-axum/Cargo.toml"))
                .expect("read generated axum Cargo.toml");
        let parsed: toml::Value =
            toml::from_str(&axum_cargo).expect("parse generated Axum Cargo.toml");
        let features = parsed
            .get("features")
            .and_then(toml::Value::as_table)
            .expect("generated native features");
        for feature in [
            "aws-appconfig-agent",
            "aws-secrets-manager",
            "aws-dynamodb",
            "aws-dynamodb-records",
            "celld-kv",
            "celld-records",
        ] {
            assert!(
                features.get("celld-config").is_none(),
                "the store service has no config provider"
            );
            assert_eq!(
                features.get(feature),
                Some(&toml::Value::Array(vec![toml::Value::String(format!(
                    "edgezero-adapter-axum/{feature}"
                ))])),
                "incorrect generated native forwarding for {feature}"
            );
        }
        assert_eq!(
            features.get("default"),
            Some(&toml::Value::Array(Vec::new())),
            "native providers must be opt-in"
        );
        assert_eq!(
            features.get("aws-stores"),
            Some(&toml::Value::Array(vec![
                toml::Value::String("aws-appconfig-agent".to_owned()),
                toml::Value::String("aws-secrets-manager".to_owned())
            ])),
            "AWS alias membership must not acquire other providers"
        );
        let axum_main =
            fs::read_to_string(project_dir.join("crates/demo-app-adapter-axum/src/main.rs"))
                .expect("read axum main.rs");
        assert!(
            !axum_main.contains("process::exit")
                && !axum_main.contains("EdgeZeroAxumService")
                && !axum_main.contains("into_axum_response")
                && axum_main.contains("run_generated_app::<demo_app_core::App>()"),
            "generated Axum entrypoint must use the connection-owning runner",
        );
    }

    fn assert_generated_cloudflare_entrypoint(project_dir: &Path) {
        let entrypoint =
            fs::read_to_string(project_dir.join("crates/demo-app-adapter-cloudflare/src/lib.rs"))
                .expect("read Cloudflare lib.rs");
        assert!(
            entrypoint.contains("run_app::<demo_app_core::App>(req, env, ctx).await")
                && !entrypoint.contains("from_core_response"),
            "generated Cloudflare entrypoint must use the context-owning runner",
        );
        let manifest = fs::read_to_string(
            project_dir.join("crates/demo-app-adapter-cloudflare/wrangler.toml"),
        )
        .expect("read Cloudflare wrangler.toml");
        let parsed: toml::Value = toml::from_str(&manifest).expect("parse Wrangler manifest");
        let date = parsed
            .get("compatibility_date")
            .and_then(toml::Value::as_str)
            .expect("Cloudflare compatibility date");
        let flags = parsed
            .get("compatibility_flags")
            .and_then(toml::Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        for (required, default_from) in [
            ("enable_request_signal", "2026-11-17"),
            ("enable_weak_ref", "2025-05-05"),
            ("cache_option_enabled", "2024-11-11"),
        ] {
            assert!(
                date >= default_from || flags.iter().any(|flag| flag.as_str() == Some(required)),
                "generated Cloudflare manifest must enable {required}"
            );
        }
    }

    fn assert_generated_fastly_entrypoint(project_dir: &Path) {
        let entrypoint =
            fs::read_to_string(project_dir.join("crates/demo-app-adapter-fastly/src/main.rs"))
                .expect("read fastly main.rs");
        assert!(
            entrypoint.contains("reason ="),
            "adapter attributes must carry a reason for allow_attributes_without_reason",
        );
        assert!(
            !entrypoint.contains("#[fastly::main]")
                && !entrypoint.contains("Request")
                && !entrypoint.contains("Response")
                && entrypoint.contains("pub fn main() -> Result<(), fastly::Error>")
                && entrypoint.contains("run_app::<demo_app_core::App>()"),
            "generated Fastly entrypoint must let EdgeZero own request receipt and response delivery",
        );
    }

    fn assert_generated_spin_entrypoint(project_dir: &Path) {
        let entrypoint =
            fs::read_to_string(project_dir.join("crates/demo-app-adapter-spin/src/lib.rs"))
                .expect("read Spin lib.rs");
        assert!(
            !entrypoint.contains("IntoResponse")
                && !entrypoint.contains("SpinFullResponse")
                && !entrypoint.contains("FullBody")
                && entrypoint.contains("anyhow::Result<edgezero_adapter_spin::SpinResponse>")
                && entrypoint.contains("run_app::<demo_app_core::App>(req)"),
            "generated Spin entrypoint must return EdgeZero's raw WASIp3 response type",
        );
    }

    fn assert_generated_core_lifecycle(project_dir: &Path) {
        let core_lib = fs::read_to_string(project_dir.join("crates/demo-app-core/src/lib.rs"))
            .expect("read core lib.rs");
        assert!(
            core_lib.contains("configure = crate::configure_app"),
            "generated app macro must install the lifecycle configuration callback",
        );
        assert!(
            core_lib.contains("fn configure_app(app: &mut EdgeZeroApp) -> Result<(), EdgeError>")
                && core_lib.contains("Ok(())"),
            "generated lifecycle configuration must propagate initialization failures",
        );
        assert!(
            core_lib.contains("set_ingress_admission_policy"),
            "generated app must configure ingress admission",
        );
        let memory_behavior_tests = [
            "platform_memory_startup_accepts_fit",
            "platform_memory_startup_preserves_primary_excess",
            "platform_memory_startup_preserves_stack_excess",
            "platform_memory_startup_keeps_indeterminate_distinct_from_fit",
            "platform_memory_startup_preserves_validation_error",
            "platform_memory_validation_accounts_for_both_stack_shapes",
        ];
        assert!(
            core_lib.contains("platform_memory_startup(app.platform())")
                && core_lib.contains("platform.validate_memory_envelope(envelope)")
                && core_lib.contains("MemoryEnvelopeValidation::Fits")
                && core_lib.contains("MemoryEnvelopeValidation::Exceeds")
                && core_lib.contains("MemoryEnvelopeValidation::Indeterminate")
                && core_lib.contains("PlatformMemoryStartupError::UnsupportedValidationOutcome")
                && memory_behavior_tests
                    .into_iter()
                    .all(|test_name| core_lib.contains(test_name))
                && !core_lib.contains("Semaphore")
                && !core_lib.contains("set_ingress_concurrency"),
            "generated app must carry typed memory startup behavior without adding a concurrency gate",
        );
        assert!(
            core_lib.contains("completion: ResponseEgressCompletion::empty()")
                && core_lib.contains("grant: IngressGrant::empty()")
                && !core_lib.contains("ResponsePermit")
                && !core_lib.contains("AdmissionLease")
                && !core_lib.contains("ResponseEgressCompletion::late_bound")
                && !core_lib.contains("set_detached_response_egress_decision_factory"),
            "generated apps must use the minimal core-owned lifecycle defaults",
        );
        assert!(
            core_lib.contains(
                "EdgeZeroApp::build::<super::App>(edgezero_core::PlatformMetadata::default())"
            ),
            "generated tests must handle fallible application assembly",
        );
        assert_generated_fallback_policy(&core_lib);
    }

    fn assert_generated_outbound_handler(project_dir: &Path) {
        let handlers = fs::read_to_string(project_dir.join("crates/demo-app-core/src/handlers.rs"))
            .expect("read handlers.rs");
        assert!(
            handlers.contains("ctx.take_ingress_grant().is_some()")
                && !handlers.contains("AdmissionLease")
                && !handlers.contains("install_response_permit"),
            "generated admission handler must demonstrate one-time grant consumption without a fake permit",
        );
        assert!(
            handlers.contains("pub async fn stream() -> Result<Response, EdgeError>"),
            "stream handler must be fallible, not panic via expect()",
        );
        assert!(
            !handlers.contains("static stream response"),
            "handler template must not ship a production expect()",
        );
        assert!(
            handlers.contains(".into_response()"),
            "handler tests must use the fallible IntoResponse pattern",
        );
        assert!(
            handlers.contains("HttpClient::with_client(TestOutboundClient::default())"),
            "generated tests must execute the portable outbound client",
        );
        assert!(
            handlers.contains("fn generated_outbound_http_smoke()"),
            "generated core must contain the outbound smoke sentinel",
        );
        for required in [
            ".response_decoding(ResponseDecoding::Original)",
            ".with_proxy_marker(false)",
            ".cache_policy(",
            ".max_request_body_bytes(",
            ".max_encoded_response_bytes(",
            ".max_decoded_response_bytes(",
            ".max_response_bytes(",
            ".max_response_header_bytes(",
            ".max_response_header_count(",
            ".max_chunk_bytes(",
            ".max_brotli_window_bits(",
            ".max_decoder_bytes(",
            ".timeout(",
            "send_all_until(",
            "map_err(|failure| failure.into_parts().0)",
            "OutboundBatchTermination::Completed",
            "OutboundBatchTermination::Cutoff",
            "OutboundBatch::from_driver",
            "OutboundBatchDriverEvent::Item {",
            "OutboundCollectedSlot::AlreadyDelivered",
            "OutboundCollectedSlot::Resolved",
            "OutboundCollectedSlot::Unresolved",
            "OutboundPreparedBatch",
            "BodyPayload::Stream",
            "let (payload, body_owner) = response.into_body().into_parts();",
            "fn progress(&self) -> Rc<dyn OutboundProgressRuntime>",
            "Rc::new(IndependentOutboundProgress)",
            "OutboundDispatchRequest",
            "OutboundHead::new",
            "request.into_parts()",
            "batch.into_slots()",
            "OutboundExchangeOwner::new",
            "let completed_at = self.time.clock().now();",
            "time: OutboundTime",
            "self.time.clone()",
            "generated_outbound_client_retains_its_clock_in_responses",
            "scripted_batch_preserves_receipts_through_mixed_collection",
            "scripted_batch_cutoff_retains_only_earlier_completions",
            "scripted_batch_expired_cutoff_keeps_preflight_outcomes",
            "OutboundBatchDriverEvent::Cutoff",
            "OutboundBatch::cutoff(context)",
            "FanoutSlotOutcome::Unresolved",
            "OutboundCachePolicy::Bypass",
            "slot.elapsed",
        ] {
            assert!(
                handlers.contains(required),
                "generated outbound example must contain `{required}`",
            );
        }
        assert!(
            !handlers.contains(".send_all("),
            "generated outbound example must not retain the removed send_all API",
        );
        assert!(
            !handlers.contains("max_brotli_decoder_bytes")
                && !handlers.contains("MAX_BROTLI_DECODER_BYTES"),
            "generated outbound example must use the generalized decoder budget",
        );
        assert!(
            handlers.contains("ResponseEgressDeadline::after(RESPONSE_EGRESS_BUDGET)")
                && !handlers.contains(concat!("ResponseEgressDeadline::", "new(")),
            "generated responses must use an egress-start-relative deadline",
        );
        assert!(
            handlers.contains(".variable(\"API_BASE_URL\")"),
            "generated handlers must read runtime variables through the request context",
        );
    }

    fn assert_generated_route_and_provider_manifests(project_dir: &Path) {
        let manifest =
            fs::read_to_string(project_dir.join("edgezero.toml")).expect("read edgezero.toml");
        assert!(
            manifest.contains("[[environment.variables]]\nname = \"API_BASE_URL\""),
            "generated manifest must declare the upstream runtime variable",
        );
        assert!(
            manifest.contains("path = \"/admission\"")
                && manifest.contains("class = \"diagnostic\""),
            "generated manifest must wire the admission diagnostic class",
        );
        assert!(
            manifest.contains("path = \"/fanout\"") && manifest.contains("class = \"outbound\""),
            "generated manifest must wire the outbound fanout class",
        );

        let spin_manifest =
            fs::read_to_string(project_dir.join("crates/demo-app-adapter-spin/spin.toml"))
                .expect("read spin.toml");
        assert!(
            spin_manifest.contains("allowed_outbound_hosts = [\"https://*:*\"]"),
            "generated Spin hosts must default to HTTPS only",
        );
    }

    /// Walker regression guarding the class of bug that shipped
    /// `service_id = ""` in `fastly.toml.hbs` for months undetected.
    ///
    /// Every `*.toml.hbs` scaffold template that goes through
    /// `provision --local` is checked for empty-string placeholders on
    /// keys that provision would upsert. A `key = ""` line at the top
    /// of the template gets past `write_baseline_to_disk` (skips
    /// existing files) and reaches the emitted project's manifest
    /// unchanged -- the synthesiser's "omit key until real" invariant
    /// is silently bypassed. Any template that intentionally ships a
    /// blank value must comment the line (`# key = ""`) or add an
    /// exception below with an explicit reason.
    ///
    /// Rule: for every non-comment, non-blank line of the form
    /// `<key> = ""` (double or single quotes, optional whitespace),
    /// flag it. `authors = [""]` (empty-string-in-array, standard Cargo
    /// idiom) is allowed because `[...]` is the containing token, not
    /// `""`.
    #[test]
    fn adapter_hbs_templates_have_no_empty_string_placeholders() {
        // Resolve the workspace root from CARGO_MANIFEST_DIR
        // (crates/edgezero-cli) -> ../..
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .to_path_buf();

        let mut offenders: Vec<String> = Vec::new();
        let crates_dir = workspace_root.join("crates");
        walk_toml_templates(&crates_dir, &mut |path, body| {
            for (idx, raw_line) in body.lines().enumerate() {
                let trimmed = raw_line.trim_start();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                // `key = ""` or `key = ''` (permit optional spaces
                // around the =). Bail on any array / table forms.
                let empty_double = trimmed.contains("= \"\"") || trimmed.ends_with("=\"\"");
                let empty_single = trimmed.contains("= ''") || trimmed.ends_with("=''");
                if empty_double || empty_single {
                    offenders.push(format!(
                        "{}:{} — `{}`",
                        path.display(),
                        idx + 1,
                        raw_line.trim_end()
                    ));
                }
            }
        });

        assert!(
            offenders.is_empty(),
            "Template hygiene violation: `key = \"\"` lines below would ship as empty placeholders through `provision --local` because write_baseline_to_disk skips existing files. Comment the line, remove it, or fill in a real default:\n{}",
            offenders.join("\n")
        );
    }

    /// Depth-first walk of every `*.toml.hbs` file under `root`. Skips
    /// `target/` and `.git/` on principle even though they shouldn't
    /// contain templates. Reads each hit into memory and invokes
    /// `visit(path, body)`. Non-toml `.hbs` files are ignored -- only
    /// TOML has the "root scalar becomes nested under a header on
    /// re-emit" class of bug and only TOML has empty-placeholder
    /// semantics we care about.
    fn walk_toml_templates(root: &Path, visit: &mut dyn FnMut(&Path, &str)) {
        let Ok(entries) = fs::read_dir(root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if path.is_dir() {
                if name_str == "target" || name_str == ".git" {
                    continue;
                }
                walk_toml_templates(&path, visit);
                continue;
            }
            if name_str.ends_with(".toml.hbs")
                && let Ok(body) = fs::read_to_string(&path)
            {
                visit(&path, &body);
            }
        }
    }

    /// Hard-cutoff guard: NO scaffold template may reclaim a
    /// provision-owned adapter manifest. The synthesiser is the single
    /// writer for `axum.toml` / `wrangler.toml` / `fastly.toml` /
    /// `spin.toml` / `runtime-config.toml`; a `*.toml.hbs` reintroducing
    /// one would resurrect the templated-manifest path the cutoff removed
    /// (and could ship stale/placeholder values the synthesiser omits).
    #[test]
    fn no_template_reclaims_a_provision_owned_manifest() {
        const FORBIDDEN: &[&str] = &[
            "axum.toml.hbs",
            "wrangler.toml.hbs",
            "fastly.toml.hbs",
            "spin.toml.hbs",
            "runtime-config.toml.hbs",
        ];
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .to_path_buf();

        let mut offenders: Vec<String> = Vec::new();
        walk_toml_templates(&workspace_root.join("crates"), &mut |path, _body| {
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && FORBIDDEN.contains(&name)
            {
                offenders.push(path.display().to_string());
            }
        });
        assert!(
            offenders.is_empty(),
            "scaffold templates must not reclaim a provision-owned manifest (the synthesiser is \
             the single writer); offenders: {offenders:?}"
        );
    }

    fn assert_generated_sources_are_lint_clean(project_dir: &Path) {
        assert_generated_core_lifecycle(project_dir);
        assert_generated_outbound_handler(project_dir);
        assert_generated_route_and_provider_manifests(project_dir);
        assert_generated_axum_entrypoint(project_dir);
        assert_generated_cloudflare_entrypoint(project_dir);
        assert_generated_fastly_entrypoint(project_dir);
        assert_generated_spin_entrypoint(project_dir);
    }

    #[test]
    fn mise_config_includes_edgezero_at_the_cli_ref() {
        let temp = TempDir::new().expect("temp dir");
        write_mise_config(temp.path()).expect("write mise.toml");
        let text = fs::read_to_string(temp.path().join("mise.toml")).expect("read mise.toml");
        assert!(text.starts_with("# mise config for this app"), "{text}");
        assert!(text.contains("read_toml(path='Cargo.toml')"), "{text}");
        assert!(text.contains("//mise/tasks?ref="), "{text}");
        assert!(text.contains("[doctor.checks.edgezero-tools]"), "{text}");
    }

    #[test]
    fn generate_new_scaffolds_workspace_layout() {
        // Serialise PATH mutation against config.rs's push-shim tests
        // (both run in the same edgezero-cli test binary and mutate
        // `$PATH`). The shared `PathPrepend` guard does its own
        // `unsafe env::set_var`; holding this crate-wide mutex for the
        // override's lifetime keeps the two callsites from interleaving
        // their PATH restores.
        #[cfg(unix)]
        let _path_lock = path_mutation_guard()
            .lock()
            .expect("PATH mutation guard poisoned");

        let temp = TempDir::new().expect("temp dir");
        // Resolve the REAL git binary BEFORE the PATH stub goes in
        // so `assert_scaffold_workspace`'s git-check-ignore probe
        // can bypass the stub script that swallows all git calls.
        let real_git = resolve_real_git_path();

        let bin_dir = temp.path().join("bin");
        write_git_stub(&bin_dir);
        let _path_guard = PathOverride::new(&bin_dir);

        let args = NewArgs {
            mise: false,
            name: "demo-app".into(),
            dir: Some(temp.path().to_string_lossy().into_owned()),
        };

        generate_new(&args).expect("scaffold succeeds");

        let project_dir = temp.path().join("demo-app");
        assert_scaffold_files(&project_dir);
        assert_scaffold_workspace(&project_dir, real_git.as_deref());
        assert_scaffold_app_config(&project_dir);
        assert_scaffold_crate_lints(&project_dir);
        assert_scaffold_cli_full_command_set(&project_dir);
    }

    /// Look up the current-PATH `git` binary and return an absolute
    /// path. Returns None on platforms where `which` isn't available
    /// or the lookup fails - the caller then skips the git-based
    /// probe so the surrounding test still runs.
    fn resolve_real_git_path() -> Option<PathBuf> {
        use std::process::Command;
        let output = Command::new("which").arg("git").output().ok()?;
        if !output.status.success() {
            return None;
        }
        let path = String::from_utf8(output.stdout).ok()?;
        let trimmed = path.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    }

    /// The scaffolded `<name>-cli` must
    /// expose the full seven-command surface (`Build`, `Deploy`,
    /// `New`, `Serve`, `Auth`, `Provision`, `Config(Validate|Push)`)
    /// and wire the `Config` arm to the **typed** entry points
    /// parameterised over `<NameUpperCamel>Config` from the
    /// project's core crate. Without these, a freshly-scaffolded
    /// project would silently lose access to commands that landed
    /// in Stages 4–7.
    fn assert_scaffold_cli_full_command_set(project_dir: &Path) {
        let cargo_path = project_dir.join("crates/demo-app-cli/Cargo.toml");
        let cargo = fs::read_to_string(&cargo_path).expect("read cli Cargo.toml");
        assert!(
            cargo.contains("demo-app-core = { path = \"../demo-app-core\" }"),
            "<name>-cli/Cargo.toml must depend on <name>-core (typed config lives there): {cargo}"
        );

        let main_path = project_dir.join("crates/demo-app-cli/src/main.rs");
        let main = fs::read_to_string(&main_path).expect("read cli main.rs");

        // Imports — every args type the Cmd enum references must be in scope,
        // including the Fastly lifecycle commands (active-version / healthcheck /
        // rollback) a deployment workflow drives.
        for import in [
            "ActiveVersionArgs",
            "AuthArgs",
            "BuildArgs",
            "ConfigGcArgs",
            "ConfigPushArgs",
            "ConfigValidateArgs",
            "DeployArgs",
            "HealthcheckArgs",
            "NewArgs",
            "ProvisionArgs",
            "RollbackArgs",
            "ServeArgs",
        ] {
            assert!(
                main.contains(import),
                "<name>-cli/src/main.rs must import `{import}`: {main}"
            );
        }

        // Use `{{proj_core_mod}}` for the core crate's *Rust module*
        // name, not the package name with a `_core` suffix —
        // `demo-app_core` (mixing `-` and `_`) is invalid Rust.
        assert!(
            main.contains("use demo_app_core::config::DemoAppConfig;"),
            "<name>-cli must import the typed config via the underscored core module name: {main}"
        );

        // Cmd variants — plus the nested ConfigCmd. The Fastly lifecycle
        // commands must be present so a generated app can be driven by the
        // deploy actions (capture/healthcheck/rollback).
        for variant in [
            "ActiveVersion(ActiveVersionArgs)",
            "Auth(AuthArgs)",
            "Build(BuildArgs)",
            "Config(DemoAppConfigCmd)",
            "Deploy(DeployArgs)",
            "Healthcheck(HealthcheckArgs)",
            "New(NewArgs)",
            "Provision(ProvisionArgs)",
            "Rollback(RollbackArgs)",
            "Serve(ServeArgs)",
        ] {
            assert!(
                main.contains(variant),
                "<name>-cli Cmd must include `{variant}`: {main}"
            );
        }

        // `config gc` reclaims leaked chunk entries. It is UNTYPED on purpose:
        // it inspects the store's physical entries, not the app-config struct,
        // so it takes `ConfigGcArgs` and dispatches to the untyped runner. A
        // generated CLI that omits it leaves operators no way to reclaim.
        assert!(
            main.contains("Gc(ConfigGcArgs)"),
            "<name>-cli ConfigCmd must include the untyped `Gc(ConfigGcArgs)` variant: {main}"
        );

        // Typed dispatch — the whole reason a downstream CLI
        // exists. Raw push/validate would defeat the point. Provision
        // routes through the typed variant so #[secret] fields on the
        // downstream config reach adapter provision_typed impls.
        for call in [
            "run_config_push_typed::<DemoAppConfig>",
            "run_config_validate_typed::<DemoAppConfig>",
            "run_provision_typed::<DemoAppConfig>",
            "edgezero_cli::run_auth",
            "edgezero_cli::run_config_gc",
            "edgezero_cli::run_provision",
            // The rollback-target capture step invokes this on the app CLI; a
            // missing dispatch would fail every production deploy's capture.
            "edgezero_cli::run_active_version",
            "edgezero_cli::run_healthcheck",
            "edgezero_cli::run_rollback",
        ] {
            assert!(
                main.contains(call),
                "<name>-cli main.rs must dispatch via `{call}`: {main}"
            );
        }
        // Negative: the untyped variant must not survive template
        // regeneration — the whole point was to eliminate the
        // bypass where scaffolded CLIs would silently skip typed
        // secret writeback.
        assert!(
            !main.contains("edgezero_cli::run_provision(&args)"),
            "<name>-cli main.rs must NOT call untyped run_provision: {main}"
        );
    }

    /// after `generate_new` returns, every adapter declared
    /// in the generated `edgezero.toml` must have already run its
    /// local-mode `provision`, so the Cloudflare and Spin per-crate
    /// files (synthesised platform manifests + `.env`-style line
    /// writers) exist on disk without a second command.
    #[test]
    fn generate_new_provisions_cloudflare_and_spin_scaffold_artifacts() {
        let temp = TempDir::new().expect("temp dir");

        let args = NewArgs {
            mise: false,
            name: "demo-app".into(),
            dir: Some(temp.path().to_string_lossy().into_owned()),
        };

        generate_new(&args).expect("scaffold succeeds");

        let project_dir = temp.path().join("demo-app");
        let cf_crate = project_dir.join("crates/demo-app-adapter-cloudflare");
        let spin_crate = project_dir.join("crates/demo-app-adapter-spin");
        let axum_crate = project_dir.join("crates/demo-app-adapter-axum");

        let tracked: toml::Value =
            toml::from_str(&fs::read_to_string(project_dir.join("edgezero.toml")).unwrap())
                .unwrap();
        assert_eq!(
            tracked["adapters"]["spin"]["adapter"]["allowed_outbound_hosts"][0].as_str(),
            Some("https://*:*")
        );
        let spin: toml::Value =
            toml::from_str(&fs::read_to_string(spin_crate.join("spin.toml")).unwrap()).unwrap();
        assert!(
            spin["component"]
                .as_table()
                .unwrap()
                .values()
                .all(|component| component["allowed_outbound_hosts"][0].as_str()
                    == Some("https://*:*"))
        );

        assert!(
            cf_crate.join("wrangler.toml").exists(),
            "cloudflare wrangler.toml must be synthesised at scaffold time"
        );
        assert!(
            cf_crate.join(".dev.vars").exists(),
            "cloudflare .dev.vars must be created at scaffold time (line writer)"
        );
        assert!(
            spin_crate.join("spin.toml").exists(),
            "spin spin.toml must be synthesised at scaffold time"
        );
        assert!(
            spin_crate.join("runtime-config.toml").exists(),
            "spin runtime-config.toml must be synthesised at scaffold time"
        );
        assert!(
            spin_crate.join(".env").exists(),
            "spin per-crate .env must be created at scaffold time (line writer)"
        );

        // Regression: ALL FIVE adapter manifests are now generated
        // ONLY by scaffold-time provision — the scaffold templates
        // were removed to prevent divergence with the synthesisers
        // (`write_baseline_to_disk` skips existing files, so a
        // scaffold-written manifest would silently override the
        // synth output at `edgezero new` while the synth output
        // would win on a clean clone). Assert each manifest exists
        // AND carries the `# edgezero-provision: v1` header the
        // synthesiser emits (proving it came from provision and
        // not a scaffold template).
        for manifest in [
            axum_crate.join("axum.toml"),
            cf_crate.join("wrangler.toml"),
            fastly_crate_path(&project_dir).join("fastly.toml"),
            spin_crate.join("spin.toml"),
            spin_crate.join("runtime-config.toml"),
        ] {
            let body = fs::read_to_string(&manifest)
                .unwrap_or_else(|err| panic!("read {}: {err}", manifest.display()));
            assert!(
                body.starts_with("# edgezero-provision: v1\n"),
                "scaffolded {} must carry the synthesiser's `# edgezero-provision: v1` \
                 header, proving it came from provision and not a scaffold template: \
                 {body}",
                manifest.display()
            );
        }

        // Byte-equality regression: for every generated manifest,
        // deleting the scaffold artefact and re-running
        // `provision --local` must reproduce the ORIGINAL bytes.
        // That is exactly the "single source of truth" invariant:
        // `edgezero new`'s provision loop and a clean-clone
        // `provision --local` write identical output. The
        // scaffold/synthesis divergence — most severely on Spin, where
        // the scaffold template pointed at `<crate>_adapter_spin.wasm`
        // and the synth pointed at `<app>.wasm` (a non-existent
        // artefact) — is exactly what this asserts against.
        assert_regenerated_manifests_match_baseline(&project_dir);
    }

    fn fastly_crate_path(project_dir: &Path) -> PathBuf {
        project_dir.join("crates/demo-app-adapter-fastly")
    }

    /// Mirrors the scaffolded `<Name>Config` struct so the clean-clone
    /// regeneration below can drive the TYPED provision entry point --
    /// the one a generated `<app>-cli` actually calls. Fields match
    /// `templates/app/name.toml.hbs`; `#[secret] api_token` ships
    /// commented out in the scaffold, so there are no secret fields.
    #[derive(Debug, serde::Deserialize, serde::Serialize, validator::Validate)]
    #[serde(deny_unknown_fields)]
    struct ScaffoldConfig {
        #[validate(length(min = 1_u64))]
        greeting: String,
        service: ScaffoldServiceConfig,
    }

    #[derive(Debug, serde::Deserialize, serde::Serialize, validator::Validate)]
    #[serde(deny_unknown_fields)]
    struct ScaffoldServiceConfig {
        timeout_ms: u64,
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "the fixture uses the default-empty diagnostic metadata"
    )]
    impl AppConfigMeta for ScaffoldConfig {
        fn secret_fields() -> Vec<SecretField> {
            Vec::new()
        }
    }

    /// For each provision-generated adapter manifest, snapshot the
    /// scaffold-time bytes, delete the file, re-run
    /// `provision --adapter <id> --local`, and assert the bytes
    /// come back byte-identical.
    ///
    /// Drives the TYPED entry point (`run_provision_typed`), which is
    /// what a generated `<app>-cli` invokes -- the untyped path skips
    /// the app-config load, typed validation, and `provision_typed`
    /// dispatch, so using it here would leave the generated project's
    /// real provisioning flow untested from clean-clone state.
    fn assert_regenerated_manifests_match_baseline(project_dir: &Path) {
        let manifest_path = project_dir.join("edgezero.toml");

        for (adapter_id, files) in [
            ("axum", vec!["crates/demo-app-adapter-axum/axum.toml"]),
            (
                "cloudflare",
                vec!["crates/demo-app-adapter-cloudflare/wrangler.toml"],
            ),
            ("fastly", vec!["crates/demo-app-adapter-fastly/fastly.toml"]),
            (
                "spin",
                vec![
                    "crates/demo-app-adapter-spin/spin.toml",
                    "crates/demo-app-adapter-spin/runtime-config.toml",
                ],
            ),
        ] {
            let baselines: Vec<(PathBuf, String)> = files
                .iter()
                .map(|rel| {
                    let full = project_dir.join(rel);
                    let bytes = fs::read_to_string(&full)
                        .unwrap_or_else(|err| panic!("read {}: {err}", full.display()));
                    (full, bytes)
                })
                .collect();

            for (full, _) in &baselines {
                fs::remove_file(full)
                    .unwrap_or_else(|err| panic!("delete {}: {err}", full.display()));
            }

            let mut prov_args = ProvisionArgs::default();
            let owned_id = (*adapter_id).to_owned();
            prov_args.adapter.clone_from(&owned_id);
            prov_args.local = true;
            prov_args.dry_run = false;
            prov_args.manifest.clone_from(&manifest_path);
            crate::run_provision_typed::<ScaffoldConfig>(&prov_args).unwrap_or_else(|err| {
                panic!("typed regenerate provision for `{adapter_id}` failed: {err}")
            });

            for (full, baseline) in &baselines {
                let regenerated = fs::read_to_string(full)
                    .unwrap_or_else(|err| panic!("re-read {}: {err}", full.display()));
                assert_eq!(
                    &regenerated,
                    baseline,
                    "clean-clone regenerated {} must match scaffold-time bytes exactly \
                     (single-source invariant): scaffold={baseline:?} regenerated={regenerated:?}",
                    full.display()
                );
            }
        }
    }

    /// after `generate_new` returns, the axum adapter's
    /// local-state directory (`.edgezero/`) and its `.env`
    /// placeholder file must already exist at the project root,
    /// courtesy of the scaffold-time provision loop dispatching to
    /// the axum adapter's local writer.
    #[test]
    fn generate_new_provisions_axum_dot_edgezero_env() {
        let temp = TempDir::new().expect("temp dir");

        let args = NewArgs {
            mise: false,
            name: "demo-app".into(),
            dir: Some(temp.path().to_string_lossy().into_owned()),
        };

        generate_new(&args).expect("scaffold succeeds");

        let project_dir = temp.path().join("demo-app");
        assert!(
            project_dir.join(".edgezero").is_dir(),
            ".edgezero/ must exist post-scaffold when axum is in the adapter set"
        );
        assert!(
            project_dir.join(".edgezero/.env").exists(),
            ".edgezero/.env must be seeded by axum's local provision writer"
        );
    }

    /// when any adapter's provision call fails, the error
    /// bubbles out of the loop with the failing adapter's id, so
    /// operators can tell WHICH adapter blew up. Exercised via a
    /// direct call to the helper with a project root that has no
    /// `edgezero.toml` — `run_provision`'s manifest loader fails
    /// immediately and the loop wraps the error in
    /// `GeneratorError::ProvisionFailed { adapter, .. }`.
    #[test]
    fn provision_all_selected_adapters_surfaces_adapter_name_on_failure() {
        let temp = TempDir::new().expect("temp dir");
        let project_root = temp.path();
        // Deliberately do NOT create edgezero.toml — `run_provision`
        // will fail at `ManifestLoader::from_path`.
        let err = provision_all_selected_adapters(project_root, &["axum".to_owned()])
            .expect_err("provision must fail without a manifest");
        let GeneratorError::ProvisionFailed { adapter, reason } = &err else {
            panic!("expected ProvisionFailed, got {err:?}");
        };
        assert_eq!(adapter, "axum", "must name the failing adapter");
        assert!(
            !reason.is_empty(),
            "wrapped reason must carry the underlying error"
        );
        // Display string also carries the adapter name.
        let msg = err.to_string();
        assert!(
            msg.contains("axum"),
            "Display must surface failing adapter name: {msg}"
        );
    }
}
