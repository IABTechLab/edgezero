use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Command;

use ctor::ctor;
use edgezero_adapter::cli_support::{
    find_manifest_upwards, find_workspace_root, path_distance, read_package_name,
};
use edgezero_adapter::registry::{
    Adapter, AdapterAction, AdapterExecutionTarget, AdapterPushContext, ProvisionStores,
    ReadConfigEntry, ResolvedStoreId, TypedSecretEntry, register_adapter,
};
use edgezero_adapter::scaffold::{
    AdapterBlueprint, AdapterFileSpec, CommandTemplates, DependencySpec, LoggingDefaults,
    ManifestSpec, ReadmeInfo, TemplateRegistration, register_adapter_blueprint,
};
use edgezero_core::addr;
use edgezero_core::manifest::ManifestLoader;
use edgezero_core::{Capability, CapabilitySupport, PlatformMetadata};
use toml::Value;
use walkdir::WalkDir;

use crate::native_build::NativeCargoSelection;
use crate::secret_env::secret_env_var;

static AXUM_TEMPLATE_REGISTRATIONS: &[TemplateRegistration] = &[
    TemplateRegistration {
        name: "axum_Cargo_toml",
        contents: include_str!("templates/Cargo.toml.hbs"),
    },
    TemplateRegistration {
        name: "axum_src_main_rs",
        contents: include_str!("templates/src/main.rs.hbs"),
    },
    TemplateRegistration {
        name: "axum_axum_toml",
        contents: include_str!("templates/axum.toml.hbs"),
    },
];

static AXUM_FILE_SPECS: &[AdapterFileSpec] = &[
    AdapterFileSpec {
        template: "axum_Cargo_toml",
        output: "Cargo.toml",
    },
    AdapterFileSpec {
        template: "axum_src_main_rs",
        output: "src/main.rs",
    },
    AdapterFileSpec {
        template: "axum_axum_toml",
        output: "axum.toml",
    },
];

static AXUM_DEPENDENCIES: &[DependencySpec] = &[
    DependencySpec {
        key: "dep_edgezero_core_axum",
        repo_crate: "crates/edgezero-core",
        fallback: "edgezero-core = { git = \"https://github.com/IABTechLab/edgezero.git\", package = \"edgezero-core\" }",
        features: &[],
    },
    DependencySpec {
        key: "dep_edgezero_adapter_axum",
        repo_crate: "crates/edgezero-adapter-axum",
        fallback: "edgezero-adapter-axum = { git = \"https://github.com/IABTechLab/edgezero.git\", package = \"edgezero-adapter-axum\", default-features = false }",
        features: &["axum"],
    },
];

static AXUM_BLUEPRINT: AdapterBlueprint = AdapterBlueprint {
    id: "axum",
    display_name: "Axum",
    crate_suffix: "adapter-axum",
    dependency_crate: "edgezero-adapter-axum",
    dependency_repo_path: "crates/edgezero-adapter-axum",
    template_registrations: AXUM_TEMPLATE_REGISTRATIONS,
    files: AXUM_FILE_SPECS,
    extra_dirs: &["src"],
    dependencies: AXUM_DEPENDENCIES,
    manifest: ManifestSpec {
        manifest_filename: "axum.toml",
        build_target: "native",
        build_profile: "dev",
        build_features: &[],
    },
    commands: CommandTemplates {
        build: "cargo build -p {crate}",
        serve: "cargo run -p {crate}",
        deploy: "# configure deployment for Axum",
    },
    logging: LoggingDefaults {
        endpoint: None,
        level: "info",
        echo_stdout: Some(true),
    },
    readme: ReadmeInfo {
        description: "{display} adapter entrypoint.",
        dev_heading: "{display} (local)",
        dev_steps: &[
            "`cd {crate_dir}`",
            "`cargo run` or `edgezero serve --adapter axum`",
        ],
    },
    run_module: "edgezero_adapter_axum",
};

static AXUM_ADAPTER: AxumCliAdapter = AxumCliAdapter;

struct AxumCliAdapter;

#[derive(Debug)]
struct AxumProject {
    addr: SocketAddr,
    axum_host: Option<String>,
    axum_manifest: PathBuf,
    axum_port: Option<u16>,
    build_features: Vec<String>,
    cargo_manifest: PathBuf,
    crate_dir: PathBuf,
    crate_name: String,
    env_host: Option<String>,
    env_port: Option<String>,
}

#[derive(Debug, Default)]
struct EdgezeroAxumConfig {
    host: Option<String>,
    port: Option<u16>,
}

#[expect(
    clippy::missing_trait_methods,
    reason = "axum has no validate_app_config_keys / validate_adapter_manifest requirements; those two trait defaults are intentionally inherited. `validate_typed_secrets` IS overridden below (each `#[secret]` value must map to one `EDGEZERO__SECRETS__<KEY>` env var). `read_config_entry` delegates to `read_config_entry_local` (axum is local-only). `single_store_kinds` explicitly supports multiple IDs for all kinds."
)]
impl Adapter for AxumCliAdapter {
    fn capability(&self, capability: Capability) -> CapabilitySupport {
        match capability {
            Capability::AfterResponseTasks => CapabilitySupport::BoundedCooperative,
            Capability::ConfigReadDeadlines
            | Capability::OutboundConnectTimeout
            | Capability::OutboundFailureDiagnostics
            | Capability::ResponseEgressAbort
            | Capability::ResponseEgressBackpressure
            | Capability::ResponseEgressCompletion
            | Capability::ResponseWriteDeadlines => CapabilitySupport::BestEffort,
            Capability::BufferedResponseContentLength
            | Capability::InboundReadDeadlines
            | Capability::IngressAdmission
            | Capability::IngressAdmissionAbort
            | Capability::OutboundAuthorityOverride
            | Capability::OutboundBatchCancellation
            | Capability::OutboundBatchCompletionOrder
            | Capability::OutboundBatchSlotIsolation
            | Capability::OutboundCacheBypass
            | Capability::OutboundDeadlines
            | Capability::OutboundFlexiblePhaseBudget
            | Capability::OutboundHeaderFidelity
            | Capability::OutboundHttp
            | Capability::OutboundRedirectFollowing
            | Capability::LazyStreamedResponsePassthrough
            | Capability::StreamedUploadDeadlines => CapabilitySupport::Native,
            Capability::ConfigReadAllocationBounds
            | Capability::OutboundCompleteResourceAccounting
            | Capability::RawIngressFramingValidation
            | Capability::RawIngressHeadLimits
            | _ => CapabilitySupport::Unsupported,
        }
    }

    fn execute(&self, action: AdapterAction, args: &[String]) -> Result<(), String> {
        match action {
            // The axum adapter is the in-process native dev server —
            // there is no remote auth provider to sign in/out of.
            // This is an explicit no-op.
            AdapterAction::AuthLogin | AdapterAction::AuthLogout | AdapterAction::AuthStatus => {
                log::info!(
                    "[edgezero] axum has no remote auth surface; `auth` is a no-op for this adapter"
                );
                Ok(())
            }
            AdapterAction::Build => build(args),
            AdapterAction::Deploy => deploy(args),
            AdapterAction::Serve => serve(args),
            // The Fastly staging lifecycle is Fastly-only.
            AdapterAction::DeployStaging
            | AdapterAction::EmitVersion
            | AdapterAction::Healthcheck
            | AdapterAction::Rollback => Err(format!(
                "axum adapter does not support the Fastly staging lifecycle action {action:?}"
            )),
            other => Err(format!("axum adapter does not support {other:?}")),
        }
    }

    fn execute_target(
        &self,
        action: AdapterAction,
        target: &AdapterExecutionTarget,
        args: &[String],
    ) -> Result<(), String> {
        match action {
            AdapterAction::Build => build_target(target, args),
            AdapterAction::Deploy => deploy(args),
            AdapterAction::Serve => serve_target(target, args),
            AdapterAction::AuthLogin
            | AdapterAction::AuthLogout
            | AdapterAction::AuthStatus
            | AdapterAction::DeployStaging
            | AdapterAction::EmitVersion
            | AdapterAction::Healthcheck
            | AdapterAction::Rollback
            | _ => Err(format!(
                "axum adapter does not support pinned target action {action:?}"
            )),
        }
    }

    fn name(&self) -> &'static str {
        "axum"
    }

    fn platform_metadata(&self) -> PlatformMetadata {
        crate::AXUM_PLATFORM
    }

    fn provision(
        &self,
        _manifest_root: &Path,
        _adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        stores: &ProvisionStores<'_>,
        _dry_run: bool,
    ) -> Result<Vec<String>, String> {
        //: axum has no remote resources. Print one note per
        // declared store id so the operator sees the CLI heard
        // them — same shape `dry_run` would have, since there is
        // nothing to actually perform.
        let mut out = Vec::with_capacity(
            stores
                .kv
                .len()
                .saturating_add(stores.config.len())
                .saturating_add(stores.secrets.len()),
        );
        for store in stores.kv {
            let logical = store.logical.as_str();
            out.push(format!(
                "axum KV store `{logical}` persists in `.edgezero/kv-<slug>-<hash>.redb`; nothing to provision"
            ));
        }
        for store in stores.config {
            // Axum reads `.edgezero/local-config-<logical>.json`.
            // The platform name is informational here -- the env
            // overlay isn't used for local file paths because the
            // path encoding is the canonical form.
            let logical = store.logical.as_str();
            out.push(format!(
                "axum config store `{logical}` reads `.edgezero/local-config-{logical}.json`; nothing to provision"
            ));
        }
        for store in stores.secrets {
            let logical = store.logical.as_str();
            out.push(format!(
                "axum secret store `{logical}` reads env vars; nothing to provision"
            ));
        }
        if out.is_empty() {
            out.push("axum has no declared stores to provision".to_owned());
        }
        Ok(out)
    }

    fn push_config_entries(
        &self,
        manifest_root: &Path,
        _adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        store: &ResolvedStoreId,
        entries: &[(String, String)],
        _push_ctx: &AdapterPushContext<'_>,
        dry_run: bool,
    ) -> Result<Vec<String>, String> {
        //: axum is local-only. Push writes the same flat
        // `string -> string` JSON object `AxumConfigStore` reads
        // back from `.edgezero/local-config-<id>.json`. The path
        // is keyed on the LOGICAL id, not the env-resolved
        // platform name -- the local file flow is the
        // canonical form and isn't subject to the per-store env
        // overlay (which targets platform store names, not local
        // file paths).
        let logical = store.logical.as_str();
        let local_dir = manifest_root.join(".edgezero");
        let target = local_dir.join(format!("local-config-{logical}.json"));
        if dry_run {
            return Ok(vec![format!(
                "would write {} entries to {}",
                entries.len(),
                target.display()
            )]);
        }
        fs::create_dir_all(&local_dir)
            .map_err(|err| format!("failed to create {}: {err}", local_dir.display()))?;
        // Upsert into any existing map so a `config push --key
        // app_config_staging` doesn't wipe a previously-pushed
        // `app_config` blob (default + staging must coexist
        // for the `EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY`
        // override to switch between them). The map is owned (rather
        // than borrowed) so we can merge old + new without lifetime
        // surgery on the slice.
        let mut map: BTreeMap<String, String> = match fs::read_to_string(&target) {
            Ok(text) if !text.trim().is_empty() => serde_json::from_str(&text).map_err(|err| {
                format!(
                    "failed to parse existing {}: {err} (expected a JSON object of key->envelope)",
                    target.display()
                )
            })?,
            _ => BTreeMap::new(),
        };
        for (key, value) in entries {
            map.insert(key.clone(), value.clone());
        }
        let json = serde_json::to_string_pretty(&map)
            .map_err(|err| format!("failed to serialize config to JSON: {err}"))?;
        fs::write(&target, json)
            .map_err(|err| format!("failed to write {}: {err}", target.display()))?;
        Ok(vec![format!(
            "wrote {} entries to {} ({} total keys after upsert)",
            entries.len(),
            target.display(),
            map.len(),
        )])
    }

    fn push_config_entries_local(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        component_selector: Option<&str>,
        store: &ResolvedStoreId,
        entries: &[(String, String)],
        push_ctx: &AdapterPushContext<'_>,
        dry_run: bool,
    ) -> Result<Vec<String>, String> {
        // Axum is local-only: the default push already writes
        // `.edgezero/local-config-<id>.json`, which is what the
        // running dev server reads. `--local` is therefore the
        // same as the default; we delegate and prepend a notice
        // so the operator who typed `--local` for parity with
        // fastly/cloudflare knows there was nothing extra to do.
        let mut lines = self.push_config_entries(
            manifest_root,
            adapter_manifest_path,
            component_selector,
            store,
            entries,
            push_ctx,
            dry_run,
        )?;
        let notice =
            "axum push is always local: `--local` has no separate effect (writes the same `.edgezero/local-config-<id>.json` either way)".to_owned();
        lines.insert(0, notice);
        Ok(lines)
    }

    fn read_config_entry(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        component_selector: Option<&str>,
        store: &ResolvedStoreId,
        key: &str,
        push_ctx: &AdapterPushContext<'_>,
    ) -> Result<ReadConfigEntry, String> {
        // Axum has no "remote" — delegate to the local impl.
        // The local JSON file IS the live state for the running dev server.
        self.read_config_entry_local(
            manifest_root,
            adapter_manifest_path,
            component_selector,
            store,
            key,
            push_ctx,
        )
    }

    fn read_config_entry_local(
        &self,
        manifest_root: &Path,
        _adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        store: &ResolvedStoreId,
        key: &str,
        _push_ctx: &AdapterPushContext<'_>,
    ) -> Result<ReadConfigEntry, String> {
        // Axum reads `.edgezero/local-config-<logical>.json`.
        // The path is keyed on the LOGICAL id (matching
        // `push_config_entries`), not the env-resolved platform name.
        let path = manifest_root
            .join(".edgezero")
            .join(format!("local-config-{}.json", store.logical));
        match fs::read_to_string(&path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(ReadConfigEntry::MissingStore),
            Err(err) => Err(format!("failed to read {}: {err}", path.display())),
            Ok(raw) => {
                let map: BTreeMap<String, String> = serde_json::from_str(&raw)
                    .map_err(|err| format!("failed to parse {}: {err}", path.display()))?;
                match map.get(key) {
                    Some(value) => Ok(ReadConfigEntry::Present(value.clone())),
                    None => Ok(ReadConfigEntry::MissingKey),
                }
            }
        }
    }

    fn single_store_kinds(&self) -> &'static [&'static str] {
        // Every kind supports multiple logical IDs. Local secret bindings may
        // share the environment backend; that does not restrict their ID count.
        &[]
    }

    fn validate_typed_secrets(&self, entries: &[TypedSecretEntry<'_>]) -> Result<(), String> {
        let mut claimed: BTreeMap<String, &TypedSecretEntry<'_>> = BTreeMap::new();
        for entry in entries {
            let var = if let Some(native_name) = &entry.native_name {
                if !native_name
                    .bytes()
                    .next()
                    .is_some_and(|byte| byte.is_ascii_uppercase() || byte == b'_')
                    || !native_name.bytes().all(|byte| {
                        byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_'
                    })
                {
                    return Err(format!(
                        "invalid native environment name for `{}`",
                        entry.field_name
                    ));
                }
                native_name.clone()
            } else {
                secret_env_var(entry.key_value)
                    .map_err(|err| format!("`#[secret]` field `{}`: {err}", entry.field_name))?
            };
            if let Some(prev) = claimed.get(&var) {
                if prev.key_value != entry.key_value {
                    return Err(format!(
                        "`#[secret]` field `{prev_field}` (`{prev_value}`) and `#[secret]` field `{this_field}` (`{this_value}`) both read Axum env var `{var}`, which cannot tell them apart. Pick `#[secret]` values whose uppercased forms differ.",
                        prev_field = prev.field_name,
                        prev_value = prev.key_value,
                        this_field = entry.field_name,
                        this_value = entry.key_value,
                    ));
                }
                continue;
            }
            claimed.insert(var, entry);
        }
        Ok(())
    }
}

#[inline]
pub fn register() {
    register_adapter(&AXUM_ADAPTER);
    register_adapter_blueprint(&AXUM_BLUEPRINT);
}

#[ctor(unsafe)]
fn register_ctor() {
    register();
}

fn build(extra_args: &[String]) -> Result<(), String> {
    let project = locate_project()?;
    run_cargo(&project, "build", extra_args, &[])
}

fn build_target(target: &AdapterExecutionTarget, extra_args: &[String]) -> Result<(), String> {
    let project = read_axum_project(&target_manifest(target, "axum.toml")?)?;
    run_cargo(&project, "build", extra_args, target.environment_defaults())
}

fn serve(extra_args: &[String]) -> Result<(), String> {
    let project = locate_project()?;
    run_cargo(&project, "run", extra_args, &[])
}

fn serve_target(target: &AdapterExecutionTarget, extra_args: &[String]) -> Result<(), String> {
    let project = read_axum_project(&target_manifest(target, "axum.toml")?)?;
    run_cargo(&project, "run", extra_args, target.environment_defaults())
}

fn target_manifest(target: &AdapterExecutionTarget, name: &str) -> Result<PathBuf, String> {
    let manifest = target
        .platform_manifest()
        .map_or_else(|| target.app_root().join(name), Path::to_path_buf);
    if !manifest.is_file() {
        return Err(format!(
            "pinned axum manifest {} is not a regular file",
            manifest.display()
        ));
    }
    Ok(manifest)
}

fn deploy(_extra_args: &[String]) -> Result<(), String> {
    Err("Axum adapter does not define a deploy command. Extend your workspace manifest with one if needed.".into())
}

fn locate_project() -> Result<AxumProject, String> {
    let cwd = env::current_dir().map_err(|err| err.to_string())?;
    let manifest = find_axum_manifest(&cwd)?;
    let mut project = read_axum_project(&manifest)?;
    if let Some(edgezero_manifest) = find_manifest_upwards(&cwd, "edgezero.toml") {
        let loader = ManifestLoader::from_path(&edgezero_manifest)
            .map_err(|err| format!("failed to load {}: {err}", edgezero_manifest.display()))?;
        if let Some((_name, adapter)) = loader.manifest().adapter_entry("axum") {
            project.build_features.clone_from(&adapter.build.features);
        }
    }
    Ok(project)
}

fn cargo_command(
    project: &AxumProject,
    subcommand: &str,
    extra_args: &[String],
    defaults: &[(String, String)],
) -> Result<Command, String> {
    let resolution = resolve_subprocess_addr(project)?;
    for warning in &resolution.warnings {
        log::warn!("[edgezero] {warning}");
    }

    let bind_addr = resolution.addr;
    let display = project.crate_dir.display();
    log::info!(
        "[edgezero] Axum {subcommand} ({}) in {display} ({bind_addr})",
        project.crate_name
    );
    let mut command = Command::new("cargo");
    command.arg(subcommand);
    command.arg("--manifest-path");
    command.arg(
        project
            .cargo_manifest
            .to_str()
            .ok_or_else(|| format!("invalid manifest path {}", project.cargo_manifest.display()))?,
    );
    let selection = NativeCargoSelection::normalize_args(&project.build_features, extra_args)?;
    command.args(selection.cargo_args());
    match subcommand {
        "run" if !selection.run_args.is_empty() => {
            command.arg("--").args(&selection.run_args);
        }
        "build" if !selection.run_args.is_empty() => {
            return Err("`cargo build` does not accept runtime arguments after `--`".to_owned());
        }
        _ => {}
    }
    command.current_dir(&project.crate_dir);
    // Canonical env vars. The runtime's `EnvConfig` reads only the
    // `EDGEZERO__*` form (see `crates/edgezero-core/src/env_config.rs`);
    // setting the legacy `EDGEZERO_HOST` / `EDGEZERO_PORT` here would be a
    // no-op for the child process.
    command.env("EDGEZERO__ADAPTER__HOST", bind_addr.ip().to_string());
    command.env("EDGEZERO__ADAPTER__PORT", bind_addr.port().to_string());
    command.envs(defaults.iter().map(|(key, value)| (key, value)));
    Ok(command)
}

fn run_cargo(
    project: &AxumProject,
    subcommand: &str,
    extra_args: &[String],
    defaults: &[(String, String)],
) -> Result<(), String> {
    let mut command = cargo_command(project, subcommand, extra_args, defaults)?;
    let status = command
        .status()
        .map_err(|err| format!("failed to run cargo {subcommand}: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("cargo {subcommand} failed with status {status}"))
    }
}

fn resolve_subprocess_addr(project: &AxumProject) -> Result<addr::BindAddrResolution, String> {
    let axum_only = resolve_subprocess_addr_from_parts(
        project.env_host.as_deref(),
        project.env_port.as_deref(),
        None,
        None,
        project.axum_host.as_deref(),
        project.axum_port,
    );
    debug_assert_eq!(
        project.addr, axum_only.addr,
        "cached AxumProject.addr must match a fresh axum-only resolution"
    );

    let edgezero = load_edgezero_axum_config(&project.axum_manifest)?;
    Ok(resolve_subprocess_addr_from_parts(
        project.env_host.as_deref(),
        project.env_port.as_deref(),
        edgezero.as_ref().and_then(|cfg| cfg.host.as_deref()),
        edgezero.as_ref().and_then(|cfg| cfg.port),
        project.axum_host.as_deref(),
        project.axum_port,
    ))
}

fn resolve_subprocess_addr_from_parts(
    env_host: Option<&str>,
    env_port: Option<&str>,
    edgezero_host: Option<&str>,
    edgezero_port: Option<u16>,
    axum_host: Option<&str>,
    axum_port: Option<u16>,
) -> addr::BindAddrResolution {
    let mut warnings = Vec::new();
    let host = resolve_subprocess_host(env_host, edgezero_host, axum_host, &mut warnings);
    let port = resolve_subprocess_port(env_port, edgezero_port, axum_port, &mut warnings);

    addr::BindAddrResolution {
        addr: SocketAddr::from((host, port)),
        warnings,
    }
}

fn resolve_subprocess_host(
    env_host: Option<&str>,
    edgezero_host: Option<&str>,
    axum_host: Option<&str>,
    warnings: &mut Vec<String>,
) -> IpAddr {
    if let Some(value) = env_host {
        match value.parse() {
            Ok(host) => return host,
            Err(_) => warnings.push(format!(
                "EDGEZERO__ADAPTER__HOST={value:?} is not a valid IP address (hostnames like \"localhost\" are not supported); falling back"
            )),
        }
    }

    if let Some(value) = edgezero_host {
        match value.parse() {
            Ok(host) => return host,
            Err(_) => warnings.push(format!(
                "configured host={value:?} in edgezero.toml is not a valid IP address (hostnames like \"localhost\" are not supported); falling back"
            )),
        }
    }

    if let Some(value) = axum_host {
        match value.parse() {
            Ok(host) => return host,
            Err(_) => warnings.push(format!(
                "configured host={value:?} in axum.toml is not a valid IP address (hostnames like \"localhost\" are not supported); falling back"
            )),
        }
    }

    addr::DEFAULT_HOST
}

fn resolve_subprocess_port(
    env_port: Option<&str>,
    edgezero_port: Option<u16>,
    axum_port: Option<u16>,
    warnings: &mut Vec<String>,
) -> u16 {
    if let Some(value) = env_port {
        match value.parse::<u16>() {
            Ok(0) => warnings.push(
                "EDGEZERO__ADAPTER__PORT=\"0\" is not supported (would bind to a random OS port); falling back".to_owned(),
            ),
            Ok(port) => return port,
            Err(_) => warnings.push(format!(
                "EDGEZERO__ADAPTER__PORT={value:?} is not a valid port number; falling back"
            )),
        }
    }

    match edgezero_port {
        Some(0) => warnings.push(
            "configured port=0 in edgezero.toml is not supported (would bind to a random OS port); falling back".to_owned(),
        ),
        Some(port) => return port,
        None => {}
    }

    match axum_port {
        Some(0) => warnings.push(
            "configured port=0 in axum.toml is not supported (would bind to a random OS port); falling back".to_owned(),
        ),
        Some(port) => return port,
        None => {}
    }

    addr::DEFAULT_PORT
}

fn load_edgezero_axum_config(axum_manifest: &Path) -> Result<Option<EdgezeroAxumConfig>, String> {
    let Some(start_dir) = axum_manifest.parent() else {
        return Ok(None);
    };

    let Some(manifest_path) = find_manifest_upwards(start_dir, "edgezero.toml") else {
        return Ok(None);
    };

    let manifest = ManifestLoader::from_path(&manifest_path)
        .map_err(|err| format!("failed to load {}: {err}", manifest_path.display()))?;
    let Some(adapter) = manifest.manifest().adapters.get("axum") else {
        return Ok(None);
    };

    Ok(Some(EdgezeroAxumConfig {
        host: adapter.adapter.host.clone(),
        port: adapter.adapter.port,
    }))
}

fn find_axum_manifest(start: &Path) -> Result<PathBuf, String> {
    if let Some(found) = find_manifest_upwards(start, "axum.toml") {
        return Ok(found);
    }

    let root = find_workspace_root(start);
    let mut candidates: Vec<PathBuf> = WalkDir::new(&root)
        .follow_links(true)
        .max_depth(8)
        .into_iter()
        .filter_map(Result::ok)
        .map(walkdir::DirEntry::into_path)
        .filter(|path| {
            path.file_name().is_some_and(|name| name == "axum.toml")
                && path
                    .parent()
                    .is_some_and(|dir| dir.join("Cargo.toml").exists())
        })
        .collect();

    if candidates.is_empty() {
        return Err("could not locate axum.toml".into());
    }

    candidates.sort_by_key(|path| {
        let parent = path.parent().unwrap_or(Path::new(""));
        path_distance(start, parent)
    });

    Ok(candidates.remove(0))
}

fn read_axum_project(manifest: &Path) -> Result<AxumProject, String> {
    // Per the hard-cutoff: only the canonical
    // `EDGEZERO__ADAPTER__HOST` / `EDGEZERO__ADAPTER__PORT` env
    // vars are honoured. The pre-rewrite `EDGEZERO_HOST` /
    // `EDGEZERO_PORT` shim is gone -- the core runtime stopped
    // reading those names, and keeping the axum wrapper compatible
    // with them silently revived a precedence path the rest of
    // the codebase had cut. Operators with legacy CI scripts must
    // rename to the canonical form.
    let env_host = env::var("EDGEZERO__ADAPTER__HOST").ok();
    let env_port = env::var("EDGEZERO__ADAPTER__PORT").ok();
    read_axum_project_with_env(manifest, env_host.as_deref(), env_port.as_deref())
}

fn read_axum_project_with_env(
    manifest: &Path,
    env_host: Option<&str>,
    env_port: Option<&str>,
) -> Result<AxumProject, String> {
    let contents = fs::read_to_string(manifest)
        .map_err(|err| format!("failed to read {}: {err}", manifest.display()))?;
    let value: Value = toml::from_str(&contents)
        .map_err(|err| format!("failed to parse {}: {err}", manifest.display()))?;

    let adapter = value
        .get("adapter")
        .and_then(Value::as_table)
        .ok_or_else(|| format!("adapter table missing in {}", manifest.display()))?;

    let crate_dir_rel = adapter
        .get("crate_dir")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("adapter.crate_dir missing in {}", manifest.display()))?;

    let manifest_dir = manifest.parent().unwrap_or_else(|| Path::new("."));
    let crate_dir = manifest_dir.join(crate_dir_rel);
    let cargo_manifest = crate_dir.join("Cargo.toml");
    if !cargo_manifest.exists() {
        return Err(format!(
            "Cargo.toml missing at {} referenced by {}",
            cargo_manifest.display(),
            manifest.display()
        ));
    }

    let crate_name = adapter.get("crate").and_then(Value::as_str).map_or_else(
        || {
            read_package_name(&cargo_manifest).unwrap_or_else(|_| {
                crate_dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("axum-adapter")
                    .to_owned()
            })
        },
        ToOwned::to_owned,
    );

    let config_host = adapter
        .get("host")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let config_port = match adapter.get("port").and_then(Value::as_integer) {
        Some(port_value) => Some(u16::try_from(port_value).map_err(|err| {
            format!(
                "adapter.port in {} must be between 0 and 65535 ({err})",
                manifest.display()
            )
        })?),
        None => None,
    };

    let resolution =
        addr::resolve_bind_addr(env_host, env_port, config_host.as_deref(), config_port);
    for warning in &resolution.warnings {
        log::warn!("[edgezero] {warning} (in {})", manifest.display());
    }

    Ok(AxumProject {
        addr: resolution.addr,
        axum_host: config_host,
        axum_manifest: manifest.to_path_buf(),
        axum_port: config_port,
        // Pinned targets use only the feature inputs selected by the caller;
        // the CLI dispatcher has already forwarded manifest build features.
        build_features: Vec::new(),
        cargo_manifest,
        crate_dir,
        crate_name,
        env_host: env_host.map(str::to_owned),
        env_port: env_port.map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use edgezero_adapter::cli_support::find_manifest_upwards;
    use std::net::Ipv6Addr;
    use tempfile::tempdir;

    #[test]
    fn provision_notes_describe_persistent_kv_without_creating_files() {
        let directory = tempdir().unwrap();
        let kv = [ResolvedStoreId::new("session", "remote-session")];
        let config = [ResolvedStoreId::from_logical("app_config")];
        let secrets = [ResolvedStoreId::from_logical("default")];
        let stores = ProvisionStores {
            kv: &kv,
            config: &config,
            secrets: &secrets,
        };
        let notes = AXUM_ADAPTER
            .provision(directory.path(), None, None, &stores, false)
            .unwrap();
        assert_eq!(
            notes,
            AXUM_ADAPTER
                .provision(directory.path(), None, None, &stores, true)
                .unwrap()
        );
        assert_eq!(notes.len(), 3);
        assert_eq!(
            notes[0],
            "axum KV store `session` persists in `.edgezero/kv-<slug>-<hash>.redb`; nothing to provision"
        );
        assert!(notes[1].contains("app_config"));
        assert!(notes[2].contains("default"));
        assert!(
            notes
                .iter()
                .all(|note| !note.contains("in-memory") && !note.contains("remote-session"))
        );
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn all_store_kinds_accept_multiple_logical_ids() {
        assert!(AXUM_ADAPTER.single_store_kinds().is_empty());
    }

    #[test]
    fn cargo_commands_preserve_ingress_defaults_and_bind_precedence() {
        let dir = tempdir().unwrap();
        let project = AxumProject {
            addr: SocketAddr::from(([127, 0, 0, 1], 8787)),
            axum_host: None,
            axum_manifest: dir.path().join("axum.toml"),
            axum_port: None,
            build_features: Vec::new(),
            cargo_manifest: dir.path().join("Cargo.toml"),
            crate_dir: dir.path().to_path_buf(),
            crate_name: "fixture".to_owned(),
            env_host: None,
            env_port: None,
        };
        let defaults = vec![
            (
                "EDGEZERO__ADAPTER__INGRESS__MAX_CONNECTIONS".to_owned(),
                "3".to_owned(),
            ),
            ("EDGEZERO__ADAPTER__PORT".to_owned(), "9090".to_owned()),
        ];
        for subcommand in ["build", "run"] {
            let command = cargo_command(&project, subcommand, &[], &defaults).unwrap();
            assert!(command.get_envs().any(|(key, value)| key
                == "EDGEZERO__ADAPTER__INGRESS__MAX_CONNECTIONS"
                && value.is_some_and(|configured| configured == "3")));
            assert!(
                command
                    .get_envs()
                    .any(|(key, value)| key == "EDGEZERO__ADAPTER__PORT"
                        && value.is_some_and(|configured| configured == "9090"))
            );
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "keep the complete capability data table together"
    )]
    fn adapter_capability_matrix_matches_contracts() {
        let connect = AXUM_ADAPTER.capability(Capability::OutboundConnectTimeout);
        assert_eq!(connect, CapabilitySupport::BestEffort);
        for (capability, support) in [
            (
                Capability::AfterResponseTasks,
                CapabilitySupport::BoundedCooperative,
            ),
            (
                Capability::ConfigReadAllocationBounds,
                CapabilitySupport::Unsupported,
            ),
            (
                Capability::ConfigReadDeadlines,
                CapabilitySupport::BestEffort,
            ),
            (Capability::InboundReadDeadlines, CapabilitySupport::Native),
            (Capability::IngressAdmission, CapabilitySupport::Native),
            (Capability::IngressAdmissionAbort, CapabilitySupport::Native),
            (
                Capability::RawIngressFramingValidation,
                CapabilitySupport::Unsupported,
            ),
            (
                Capability::RawIngressHeadLimits,
                CapabilitySupport::Unsupported,
            ),
            (
                Capability::ResponseEgressAbort,
                CapabilitySupport::BestEffort,
            ),
            (
                Capability::ResponseEgressBackpressure,
                CapabilitySupport::BestEffort,
            ),
            (
                Capability::ResponseEgressCompletion,
                CapabilitySupport::BestEffort,
            ),
            (
                Capability::ResponseWriteDeadlines,
                CapabilitySupport::BestEffort,
            ),
            (
                Capability::BufferedResponseContentLength,
                CapabilitySupport::Native,
            ),
            (Capability::OutboundHttp, CapabilitySupport::Native),
            (
                Capability::OutboundRedirectFollowing,
                CapabilitySupport::Native,
            ),
            (
                Capability::OutboundCompleteResourceAccounting,
                CapabilitySupport::Unsupported,
            ),
            (
                Capability::OutboundHeaderFidelity,
                CapabilitySupport::Native,
            ),
            (Capability::OutboundDeadlines, CapabilitySupport::Native),
            (
                Capability::OutboundFailureDiagnostics,
                CapabilitySupport::BestEffort,
            ),
            (
                Capability::OutboundFlexiblePhaseBudget,
                CapabilitySupport::Native,
            ),
            (
                Capability::OutboundAuthorityOverride,
                CapabilitySupport::Native,
            ),
            (
                Capability::OutboundBatchCancellation,
                CapabilitySupport::Native,
            ),
            (
                Capability::OutboundBatchCompletionOrder,
                CapabilitySupport::Native,
            ),
            (
                Capability::OutboundBatchSlotIsolation,
                CapabilitySupport::Native,
            ),
            (Capability::OutboundCacheBypass, CapabilitySupport::Native),
            (
                Capability::OutboundImageOptimizer,
                CapabilitySupport::Unsupported,
            ),
            (
                Capability::StreamedUploadDeadlines,
                CapabilitySupport::Native,
            ),
            (
                Capability::LazyStreamedResponsePassthrough,
                CapabilitySupport::Native,
            ),
        ] {
            assert_eq!(
                AXUM_ADAPTER.capability(capability),
                support,
                "{capability:?}"
            );
        }
    }

    #[test]
    fn client_identities_are_unsupported() {
        assert_eq!(
            AXUM_ADAPTER.capability(Capability::OutboundClientIdentity),
            CapabilitySupport::Unsupported
        );
    }

    #[test]
    fn adapter_platform_metadata_matches_runtime_metadata() {
        let metadata = AXUM_ADAPTER.platform_metadata();

        assert_eq!(metadata, crate::AXUM_PLATFORM);
        assert_eq!(
            metadata.memory_ceiling(),
            edgezero_core::PlatformFact::unknown(
                edgezero_core::PlatformUnknownReason::OperatorConfigured
            )
        );
        assert_eq!(
            metadata.inbound_request_population_bound(),
            edgezero_core::PlatformFact::unknown(
                edgezero_core::PlatformUnknownReason::OperatorConfigured
            )
        );
        assert_eq!(
            metadata.host_ingress_memory_accounting(),
            edgezero_core::PlatformFact::unknown(
                edgezero_core::PlatformUnknownReason::OperatorConfigured
            )
        );
    }

    #[test]
    fn read_axum_project_loads_defaults() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let project =
            read_axum_project_with_env(&root.join("axum.toml"), None, None).expect("project");
        assert_eq!(project.crate_name, "demo");
        assert_eq!(project.crate_dir, root);
        assert_eq!(project.cargo_manifest, root.join("Cargo.toml"));
        assert_eq!(project.addr.port(), addr::DEFAULT_PORT);
        assert_eq!(project.addr.ip(), addr::DEFAULT_HOST);
    }

    #[test]
    fn find_manifest_upwards_locates_parent() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let nested = root.join("nested/level");
        fs::create_dir_all(&nested).unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]").unwrap();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\n",
        )
        .unwrap();

        let found = find_manifest_upwards(&nested, "axum.toml").expect("manifest");
        assert_eq!(found, root.join("axum.toml"));
    }

    #[test]
    fn read_axum_project_uses_custom_port() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\nport = 4001\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let project =
            read_axum_project_with_env(&root.join("axum.toml"), None, None).expect("project");
        assert_eq!(project.addr.port(), 4001);
    }

    #[test]
    fn read_axum_project_rejects_invalid_port() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\nport = 70000\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let result = read_axum_project_with_env(&root.join("axum.toml"), None, None);
        match result {
            Ok(_) => panic!("expected error"),
            Err(err) => assert!(err.contains("must be between 0 and 65535")),
        }
    }

    #[test]
    fn read_axum_project_zero_port_falls_back_to_default() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\nport = 0\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let project =
            read_axum_project_with_env(&root.join("axum.toml"), None, None).expect("project");
        assert_eq!(project.addr.port(), addr::DEFAULT_PORT);
    }

    #[test]
    fn read_axum_project_rejects_negative_port() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\nport = -1\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let result = read_axum_project_with_env(&root.join("axum.toml"), None, None);
        result.unwrap_err();
    }

    #[test]
    fn read_axum_project_rejects_missing_adapter_table() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("axum.toml"), "[other]\nkey = \"value\"\n").unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let result = read_axum_project_with_env(&root.join("axum.toml"), None, None);
        match result {
            Ok(_) => panic!("expected error"),
            Err(err) => assert!(err.contains("adapter table missing")),
        }
    }

    #[test]
    fn read_axum_project_rejects_missing_crate_dir() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("axum.toml"), "[adapter]\ncrate = \"demo\"\n").unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let result = read_axum_project_with_env(&root.join("axum.toml"), None, None);
        match result {
            Ok(_) => panic!("expected error"),
            Err(err) => assert!(err.contains("crate_dir missing")),
        }
    }

    #[test]
    fn read_axum_project_rejects_missing_cargo_toml() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let subdir = root.join("subdir");
        fs::create_dir_all(&subdir).unwrap();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \"subdir\"\n",
        )
        .unwrap();
        // No Cargo.toml in subdir

        let result = read_axum_project_with_env(&root.join("axum.toml"), None, None);
        match result {
            Ok(_) => panic!("expected error"),
            Err(err) => assert!(err.contains("Cargo.toml missing")),
        }
    }

    #[test]
    fn read_axum_project_falls_back_to_package_name() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        // No crate key in adapter table
        fs::write(root.join("axum.toml"), "[adapter]\ncrate_dir = \".\"\n").unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"my-package\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let project =
            read_axum_project_with_env(&root.join("axum.toml"), None, None).expect("project");
        assert_eq!(project.crate_name, "my-package");
    }

    #[test]
    fn read_axum_project_with_relative_crate_dir() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let adapter_dir = root.join("crates/my-adapter");
        fs::create_dir_all(&adapter_dir).unwrap();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"my-adapter\"\ncrate_dir = \"crates/my-adapter\"\n",
        )
        .unwrap();
        fs::write(
            adapter_dir.join("Cargo.toml"),
            "[package]\nname = \"my-adapter\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let project =
            read_axum_project_with_env(&root.join("axum.toml"), None, None).expect("project");
        assert_eq!(project.crate_name, "my-adapter");
        assert_eq!(project.crate_dir, adapter_dir);
    }

    #[test]
    fn read_axum_project_accepts_max_valid_port() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\nport = 65535\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let project =
            read_axum_project_with_env(&root.join("axum.toml"), None, None).expect("project");
        assert_eq!(project.addr.port(), u16::MAX);
    }

    #[test]
    fn read_axum_project_accepts_min_valid_port() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\nport = 1\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let project =
            read_axum_project_with_env(&root.join("axum.toml"), None, None).expect("project");
        assert_eq!(project.addr.port(), 1);
    }

    #[test]
    fn read_axum_project_defaults_host_to_localhost() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let project =
            read_axum_project_with_env(&root.join("axum.toml"), None, None).expect("project");
        assert_eq!(project.addr.ip(), addr::DEFAULT_HOST);
    }

    #[test]
    fn read_axum_project_uses_custom_host() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\nhost = \"0.0.0.0\"\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let project =
            read_axum_project_with_env(&root.join("axum.toml"), None, None).expect("project");
        assert_eq!(project.addr.ip(), IpAddr::from([0, 0, 0, 0]));
    }

    #[test]
    fn read_axum_project_invalid_host_falls_back_to_default() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\nhost = \"not-an-ip\"\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let project =
            read_axum_project_with_env(&root.join("axum.toml"), None, None).expect("project");
        assert_eq!(project.addr.ip(), addr::DEFAULT_HOST);
    }

    #[test]
    fn find_axum_manifest_returns_error_when_not_found() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        // Create an empty directory with a Cargo.toml but no axum.toml
        fs::write(root.join("Cargo.toml"), "[workspace]").unwrap();

        let result = find_axum_manifest(root);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("could not locate axum.toml"));
    }

    #[test]
    fn find_axum_manifest_finds_in_current_dir() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("Cargo.toml"), "[workspace]").unwrap();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\n",
        )
        .unwrap();

        let found = find_axum_manifest(root).expect("manifest");
        assert_eq!(found, root.join("axum.toml"));
    }

    #[test]
    fn find_axum_manifest_finds_closest() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let nested = root.join("level1/level2");
        fs::create_dir_all(&nested).unwrap();

        // Create axum.toml at root
        fs::write(root.join("Cargo.toml"), "[workspace]").unwrap();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"root\"\ncrate_dir = \".\"\n",
        )
        .unwrap();

        // Create axum.toml at level1
        fs::write(
            root.join("level1/Cargo.toml"),
            "[package]\nname = \"level1\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            root.join("level1/axum.toml"),
            "[adapter]\ncrate = \"level1\"\ncrate_dir = \".\"\n",
        )
        .unwrap();

        // Search from level2, should find level1's axum.toml (closer)
        let found = find_axum_manifest(&nested).expect("manifest");
        assert_eq!(found, root.join("level1/axum.toml"));
    }

    #[test]
    fn deploy_returns_error() {
        let result = deploy(&[]);
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .contains("does not define a deploy command")
        );
    }

    #[test]
    fn adapter_name_is_axum() {
        assert_eq!(AXUM_ADAPTER.name(), "axum");
    }

    #[test]
    fn read_axum_project_env_overrides_config() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("axum.toml"),
            "[adapter]\ncrate = \"demo\"\ncrate_dir = \".\"\nhost = \"127.0.0.1\"\nport = 3000\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let result =
            read_axum_project_with_env(&root.join("axum.toml"), Some("0.0.0.0"), Some("9999"));

        let project = result.expect("project");
        assert_eq!(project.addr.ip(), IpAddr::from([0, 0, 0, 0]));
        assert_eq!(project.addr.port(), 9999);
    }

    #[test]
    fn resolve_subprocess_addr_prefers_edgezero_manifest_over_axum_manifest() {
        let resolution = resolve_subprocess_addr_from_parts(
            None,
            None,
            Some("0.0.0.0"),
            Some(4000),
            Some("127.0.0.1"),
            Some(3000),
        );

        assert_eq!(resolution.addr, SocketAddr::from(([0, 0, 0, 0], 4000)));
        assert!(resolution.warnings.is_empty());
    }

    #[test]
    fn resolve_subprocess_addr_falls_back_to_axum_manifest_when_edgezero_missing() {
        let resolution =
            resolve_subprocess_addr_from_parts(None, None, None, None, Some("0.0.0.0"), Some(3000));

        assert_eq!(resolution.addr, SocketAddr::from(([0, 0, 0, 0], 3000)));
        assert!(resolution.warnings.is_empty());
    }

    #[test]
    fn resolve_subprocess_addr_env_overrides_both_manifests() {
        let resolution = resolve_subprocess_addr_from_parts(
            Some("::1"),
            Some("9000"),
            Some("0.0.0.0"),
            Some(4000),
            Some("127.0.0.1"),
            Some(3000),
        );

        assert_eq!(
            resolution.addr,
            SocketAddr::from((Ipv6Addr::LOCALHOST, 9000))
        );
        assert!(resolution.warnings.is_empty());
    }

    #[test]
    fn resolve_subprocess_addr_invalid_edgezero_host_falls_back_to_axum_host() {
        let resolution = resolve_subprocess_addr_from_parts(
            None,
            None,
            Some("invalid-host"),
            Some(4000),
            Some("0.0.0.0"),
            Some(3000),
        );

        assert_eq!(resolution.addr, SocketAddr::from(([0, 0, 0, 0], 4000)));
        assert_eq!(resolution.warnings.len(), 1);
    }

    #[test]
    fn resolve_subprocess_addr_edgezero_zero_port_falls_back_to_axum_port() {
        let resolution = resolve_subprocess_addr_from_parts(
            None,
            None,
            Some("127.0.0.1"),
            Some(0),
            Some("0.0.0.0"),
            Some(3000),
        );

        assert_eq!(resolution.addr, SocketAddr::from(([127, 0, 0, 1], 3000)));
        assert_eq!(resolution.warnings.len(), 1);
    }

    #[test]
    fn blueprint_has_correct_id() {
        assert_eq!(AXUM_BLUEPRINT.id, "axum");
        assert_eq!(AXUM_BLUEPRINT.display_name, "Axum");
    }

    // ---------- push_config_entries ----------

    #[test]
    fn push_writes_flat_json_to_local_config_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let entries = vec![
            ("greeting".to_owned(), "hello".to_owned()),
            ("service.timeout_ms".to_owned(), "1500".to_owned()),
        ];
        let lines = AxumCliAdapter
            .push_config_entries(
                dir.path(),
                None,
                None,
                &ResolvedStoreId::from_logical("app_config"),
                &entries,
                &AdapterPushContext::new(),
                false,
            )
            .expect("push succeeds");
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].contains("wrote 2 entries"),
            "status line names count: {lines:?}"
        );
        let json_path = dir.path().join(".edgezero/local-config-app_config.json");
        let raw = fs::read_to_string(&json_path).expect("read written file");
        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
        assert_eq!(parsed["greeting"], "hello");
        assert_eq!(parsed["service.timeout_ms"], "1500");
    }

    #[test]
    fn push_dry_run_does_not_create_local_dir_or_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let entries = vec![("greeting".to_owned(), "hello".to_owned())];
        let lines = AxumCliAdapter
            .push_config_entries(
                dir.path(),
                None,
                None,
                &ResolvedStoreId::from_logical("app_config"),
                &entries,
                &AdapterPushContext::new(),
                true,
            )
            .expect("dry-run succeeds");
        assert!(
            lines[0].contains("would write 1 entries"),
            "dry-run line: {lines:?}"
        );
        assert!(
            !dir.path().join(".edgezero").exists(),
            ".edgezero must not exist after dry-run"
        );
    }

    #[test]
    fn push_creates_dot_edgezero_directory_when_missing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let entries = vec![("key".to_owned(), "value".to_owned())];
        AxumCliAdapter
            .push_config_entries(
                dir.path(),
                None,
                None,
                &ResolvedStoreId::from_logical("x"),
                &entries,
                &AdapterPushContext::new(),
                false,
            )
            .expect("push succeeds");
        assert!(dir.path().join(".edgezero").is_dir(), ".edgezero created");
    }

    #[test]
    fn push_with_empty_entries_writes_empty_json_object() {
        let dir = tempfile::tempdir().expect("tempdir");
        AxumCliAdapter
            .push_config_entries(
                dir.path(),
                None,
                None,
                &ResolvedStoreId::from_logical("empty"),
                &[],
                &AdapterPushContext::new(),
                false,
            )
            .expect("push succeeds even with no entries");
        let raw = fs::read_to_string(dir.path().join(".edgezero/local-config-empty.json"))
            .expect("read written file");
        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
        assert_eq!(parsed, serde_json::json!({}));
    }

    // ---------- read_config_entry / read_config_entry_local ----------

    #[test]
    fn read_config_entry_local_returns_missing_store_when_file_absent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let result = AxumCliAdapter
            .read_config_entry_local(
                dir.path(),
                None,
                None,
                &ResolvedStoreId::from_logical("app_config"),
                "greeting",
                &AdapterPushContext::new(),
            )
            .expect("infallible on missing file");
        assert!(
            matches!(result, ReadConfigEntry::MissingStore),
            "missing file => MissingStore"
        );
    }

    #[test]
    fn read_config_entry_local_returns_missing_key_when_key_absent() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Write a JSON file with one key so the store exists, but the
        // requested key is not in it.
        let local_dir = dir.path().join(".edgezero");
        fs::create_dir_all(&local_dir).expect("create dir");
        fs::write(
            local_dir.join("local-config-app_config.json"),
            serde_json::json!({"other_key": "value"}).to_string(),
        )
        .expect("write");
        let result = AxumCliAdapter
            .read_config_entry_local(
                dir.path(),
                None,
                None,
                &ResolvedStoreId::from_logical("app_config"),
                "greeting",
                &AdapterPushContext::new(),
            )
            .expect("infallible on missing key");
        assert!(
            matches!(result, ReadConfigEntry::MissingKey),
            "key absent => MissingKey"
        );
    }

    #[test]
    fn read_config_entry_local_returns_present_when_key_exists() {
        let dir = tempfile::tempdir().expect("tempdir");
        let local_dir = dir.path().join(".edgezero");
        fs::create_dir_all(&local_dir).expect("create dir");
        fs::write(
            local_dir.join("local-config-app_config.json"),
            serde_json::json!({"greeting": "hello-axum"}).to_string(),
        )
        .expect("write");
        let result = AxumCliAdapter
            .read_config_entry_local(
                dir.path(),
                None,
                None,
                &ResolvedStoreId::from_logical("app_config"),
                "greeting",
                &AdapterPushContext::new(),
            )
            .expect("key present");
        let ReadConfigEntry::Present(value) = result else {
            panic!("expected Present variant");
        };
        assert_eq!(value, "hello-axum", "value matches");
    }

    #[test]
    fn read_config_entry_delegates_to_local() {
        // Axum has no remote: read_config_entry and read_config_entry_local
        // must return the same result for the same inputs.
        let dir = tempfile::tempdir().expect("tempdir");
        let local_dir = dir.path().join(".edgezero");
        fs::create_dir_all(&local_dir).expect("create dir");
        fs::write(
            local_dir.join("local-config-app_config.json"),
            serde_json::json!({"greeting": "hello-axum"}).to_string(),
        )
        .expect("write");
        let store = ResolvedStoreId::from_logical("app_config");
        let ctx = AdapterPushContext::new();
        let via_local = AxumCliAdapter
            .read_config_entry_local(dir.path(), None, None, &store, "greeting", &ctx)
            .expect("local ok");
        let via_remote = AxumCliAdapter
            .read_config_entry(dir.path(), None, None, &store, "greeting", &ctx)
            .expect("remote ok");
        let ReadConfigEntry::Present(local_val) = via_local else {
            panic!("expected Present from local");
        };
        let ReadConfigEntry::Present(remote_val) = via_remote else {
            panic!("expected Present from remote");
        };
        assert_eq!(local_val, remote_val, "local and remote agree");
    }

    #[test]
    fn read_config_entry_local_errors_on_malformed_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let local_dir = dir.path().join(".edgezero");
        fs::create_dir_all(&local_dir).expect("create dir");
        fs::write(
            local_dir.join("local-config-app_config.json"),
            "not valid json {{{",
        )
        .expect("write");
        let result = AxumCliAdapter.read_config_entry_local(
            dir.path(),
            None,
            None,
            &ResolvedStoreId::from_logical("app_config"),
            "greeting",
            &AdapterPushContext::new(),
        );
        match result {
            Err(err) => assert!(
                err.contains("failed to parse"),
                "error names the failure: {err}"
            ),
            Ok(_) => panic!("expected Err for malformed JSON"),
        }
    }

    /// Pushing two blobs under different keys (e.g.
    /// `app_config` + `app_config_staging`) must leave both keys
    /// readable so the runtime
    /// `EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY` override can
    /// switch between them. Prior to the upsert fix the second push
    /// wiped the first by wholesale-rewriting the JSON map.
    #[test]
    fn push_config_entries_preserves_sibling_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = ResolvedStoreId::from_logical("app_config");
        let ctx = AdapterPushContext::new();

        AxumCliAdapter
            .push_config_entries(
                dir.path(),
                None,
                None,
                &store,
                &[("app_config".to_owned(), "{\"envelope\":\"A\"}".to_owned())],
                &ctx,
                false,
            )
            .expect("first push");
        AxumCliAdapter
            .push_config_entries(
                dir.path(),
                None,
                None,
                &store,
                &[(
                    "app_config_staging".to_owned(),
                    "{\"envelope\":\"B\"}".to_owned(),
                )],
                &ctx,
                false,
            )
            .expect("second push (sibling key)");

        let raw = fs::read_to_string(dir.path().join(".edgezero/local-config-app_config.json"))
            .expect("read");
        let map: BTreeMap<String, String> = serde_json::from_str(&raw).expect("parse map");
        assert_eq!(
            map.get("app_config").map(String::as_str),
            Some("{\"envelope\":\"A\"}"),
            "default key must survive sibling push: {raw}"
        );
        assert_eq!(
            map.get("app_config_staging").map(String::as_str),
            Some("{\"envelope\":\"B\"}"),
            "staging key must be present: {raw}"
        );
    }

    #[test]
    fn validate_typed_secrets_accepts_keys_that_map_to_env_vars() {
        let entries = [
            TypedSecretEntry::new("default", "api_token", "demo_api_token"),
            TypedSecretEntry::new("default", "partners[0].key", "Partner_Key_2"),
        ];
        assert_eq!(AXUM_ADAPTER.validate_typed_secrets(&entries), Ok(()));
    }

    #[test]
    fn validate_typed_secrets_rejects_key_outside_charset_naming_field() {
        let entries = [
            TypedSecretEntry::new("default", "api_token", "demo_api_token"),
            TypedSecretEntry::new("default", "partners[0].key", "partner-key"),
        ];
        let err = AXUM_ADAPTER.validate_typed_secrets(&entries).unwrap_err();
        assert!(err.contains("`partners[0].key`"), "{err}");
        assert!(err.contains("partner-key"), "{err}");
        assert!(err.contains("ASCII letters, digits, or `_`"), "{err}");
    }

    #[test]
    fn validate_typed_secrets_rejects_distinct_keys_that_share_an_env_var() {
        let entries = [
            TypedSecretEntry::new("default", "api_token", "upstream_token"),
            TypedSecretEntry::new("vault", "backup_token", "UPSTREAM_TOKEN"),
        ];
        let err = AXUM_ADAPTER.validate_typed_secrets(&entries).unwrap_err();
        assert!(err.contains("`api_token`"), "{err}");
        assert!(err.contains("`backup_token`"), "{err}");
        assert!(err.contains("`EDGEZERO__SECRETS__UPSTREAM_TOKEN`"), "{err}");
    }

    #[test]
    fn validate_typed_secrets_checks_exact_native_environment_names() {
        for name in ["A", "A1", "_TOKEN", "_"] {
            let entries = [TypedSecretEntry::new("default", "owner", "obsolete/key")
                .with_native_name(name.to_owned())];
            AXUM_ADAPTER
                .validate_typed_secrets(&entries)
                .expect("portable native name");
        }
        for name in [
            "",
            "1TOKEN",
            "lowercase",
            "WITH-HYPHEN",
            "WITH SPACE",
            "CAF\u{c9}",
        ] {
            let entries = [TypedSecretEntry::new("default", "owner", "obsolete/key")
                .with_native_name(name.to_owned())];
            let error = AXUM_ADAPTER
                .validate_typed_secrets(&entries)
                .expect_err("invalid native environment name");
            assert_eq!(error, "invalid native environment name for `owner`");
        }
    }

    #[test]
    fn validate_typed_secrets_accepts_same_key_in_two_fields() {
        let entries = [
            TypedSecretEntry::new("default", "api_token", "shared_token"),
            TypedSecretEntry::new("vault", "backup_token", "shared_token"),
        ];
        assert_eq!(AXUM_ADAPTER.validate_typed_secrets(&entries), Ok(()));
    }
}
