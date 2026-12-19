#![expect(
    clippy::self_named_module_files,
    reason = "the workspace denies both contradictory module-file conventions; retain its self-named-file convention"
)]
#![expect(
    clippy::arbitrary_source_item_ordering,
    reason = "group adapter CLI lifecycle methods and their helpers by responsibility"
)]

use edgezero_core::{Capability, CapabilitySupport, PlatformMetadata};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use ctor::ctor;
use edgezero_adapter::cli_support;
use edgezero_adapter::cli_support::run_native_cli;
use edgezero_adapter::env_file::{EDGEZERO_PROVISION_HEADER, append_lines_dedup_with_header};
use edgezero_adapter::local::{AdapterLocalContext, AdapterLocalLayout, LocalArtifactKind};
use edgezero_adapter::registry::{
    ActionOutcome, Adapter, AdapterAction, AdapterDeployContext, AdapterDeployedState,
    AdapterExecContext, AdapterExecutionTarget, AdapterPushContext, AuthState, AuthStatusOutcome,
    BuildOutcome, DeployOwnership, GcReport, ProvisionMode, ProvisionOutcome, ProvisionStores,
    ReadConfigEntry, ResolvedStoreId, TypedSecretEntry, register_adapter,
};
use edgezero_adapter::scaffold::{
    AdapterBlueprint, AdapterFileSpec, CommandTemplates, DependencySpec, LoggingDefaults,
    ManifestSpec, ReadmeInfo, TemplateRegistration, register_adapter_blueprint,
};

mod provision_cloud;
mod provision_local;
mod push_cloud;
mod run;

static CLOUDFLARE_ADAPTER: CloudflareCliAdapter = CloudflareCliAdapter;

static CLOUDFLARE_BLUEPRINT: AdapterBlueprint = AdapterBlueprint {
    local_ignore_patterns: &["wrangler.toml", ".dev.vars", ".dev.vars.*", ".wrangler/"],
    tool_pins: &["nodejs 26.15.0"],
    install_notes: &[],
    id: "cloudflare",
    display_name: "Cloudflare Workers",
    crate_suffix: "adapter-cloudflare",
    dependency_crate: "edgezero-adapter-cloudflare",
    dependency_repo_path: "crates/edgezero-adapter-cloudflare",
    template_registrations: CLOUDFLARE_TEMPLATE_REGISTRATIONS,
    files: CLOUDFLARE_FILE_SPECS,
    extra_dirs: &["src", ".cargo"],
    dependencies: CLOUDFLARE_DEPENDENCIES,
    manifest: ManifestSpec {
        adapter_defaults: "",
        manifest_filename: "wrangler.toml",
        build_target: "wasm32-unknown-unknown",
        build_profile: "release",
        build_features: &["cloudflare"],
    },
    commands: CommandTemplates {
        // Omit the `[adapters.cloudflare.commands]` shell block. A static
        // shell override (a) bakes `--cwd <crate_dir>` at scaffold time, so a
        // custom `[adapters.cloudflare.adapter].manifest` like
        // `config/prod.toml` is ignored (wrangler loads the default
        // `wrangler.toml` instead); and (b) `wrangler build` is not a valid
        // Wrangler v4 command AND would need `build/worker/shim.mjs`, which
        // nothing generates. With no block, build/serve/deploy route through
        // the registry adapter, which passes `--config <manifest>` and lets
        // `wrangler deploy`/`dev` run the `[build]` `worker-build` command the
        // synthesised `wrangler.toml` declares (generating the shim). These
        // strings are unused while `emit_commands` is false; kept for parity.
        build: "wrangler deploy --dry-run --config {manifest}",
        deploy: "wrangler deploy --config {manifest}",
        serve: "wrangler dev --config {manifest}",
        emit_commands: false,
    },
    logging: LoggingDefaults {
        endpoint: None,
        level: "info",
        echo_stdout: None,
    },
    readme: ReadmeInfo {
        description: "{display} entrypoint.",
        dev_heading: "{display} (local)",
        dev_steps: &["`edgezero serve --adapter cloudflare`"],
    },
    run_module: "edgezero_adapter_cloudflare",
};

static CLOUDFLARE_DEPENDENCIES: &[DependencySpec] = &[
    DependencySpec {
        key: "dep_edgezero_core_cloudflare",
        repo_crate: "crates/edgezero-core",
        fallback: "edgezero-core = { git = \"https://github.com/IABTechLab/edgezero.git\", package = \"edgezero-core\", default-features = false }",
        features: &[],
    },
    DependencySpec {
        key: "dep_edgezero_adapter_cloudflare",
        repo_crate: "crates/edgezero-adapter-cloudflare",
        fallback: "edgezero-adapter-cloudflare = { git = \"https://github.com/IABTechLab/edgezero.git\", package = \"edgezero-adapter-cloudflare\", default-features = false }",
        features: &[],
    },
    DependencySpec {
        key: "dep_edgezero_adapter_cloudflare_wasm",
        repo_crate: "crates/edgezero-adapter-cloudflare",
        fallback: "edgezero-adapter-cloudflare = { git = \"https://github.com/IABTechLab/edgezero.git\", package = \"edgezero-adapter-cloudflare\", default-features = false, features = [\"cloudflare\"] }",
        features: &["cloudflare"],
    },
];

// `wrangler.toml` is intentionally absent from the scaffold
// registration — same rationale as Axum's `axum.toml` and Spin's
// `spin.toml` / `runtime-config.toml`. It is written by the
// scaffold-time provision loop (see
// `generator::provision_all_selected_adapters` ->
// `Adapter::synthesise_baseline_manifest` -> `run::synthesise_wrangler_toml`).
// Registering a scaffold template would make the file exist
// before provision runs; provision's `write_baseline_to_disk`
// skips files that already exist (spec § "Adapter manifests are
// gitignored"), so the two baselines would diverge — the
// scaffold template would win at `edgezero new`, but the
// synthesiser would win on a clean clone. Single-source: only
// the synthesiser writes `wrangler.toml`.
static CLOUDFLARE_FILE_SPECS: &[AdapterFileSpec] = &[
    AdapterFileSpec {
        template: "cf_Cargo_toml",
        output: "Cargo.toml",
    },
    AdapterFileSpec {
        template: "cf_src_lib_rs",
        output: "src/lib.rs",
    },
    AdapterFileSpec {
        template: "cf_src_main_rs",
        output: "src/main.rs",
    },
    AdapterFileSpec {
        template: "cf_cargo_config_toml",
        output: ".cargo/config.toml",
    },
];

static CLOUDFLARE_TEMPLATE_REGISTRATIONS: &[TemplateRegistration] = &[
    TemplateRegistration {
        name: "cf_Cargo_toml",
        contents: include_str!("templates/Cargo.toml.hbs"),
    },
    TemplateRegistration {
        name: "cf_src_lib_rs",
        contents: include_str!("templates/src/lib.rs.hbs"),
    },
    TemplateRegistration {
        name: "cf_src_main_rs",
        contents: include_str!("templates/src/main.rs.hbs"),
    },
    TemplateRegistration {
        name: "cf_cargo_config_toml",
        contents: include_str!("templates/.cargo/config.toml.hbs"),
    },
];

pub(super) const TARGET_TRIPLE: &str = "wasm32-unknown-unknown";

pub(super) const WRANGLER_INSTALL_HINT: &str =
    "install the Cloudflare CLI (`npm install -g wrangler`) and try again";

/// How much of each wrangler stream a failed `auth status` probe quotes.
const WHOAMI_EXCERPT_CHARS: usize = 400;

struct CloudflareCliAdapter;

#[expect(
    clippy::missing_trait_methods,
    reason = "inherit the pinned deployment default and unsupported client-identity validation default"
)]
impl Adapter for CloudflareCliAdapter {
    fn capability(&self, capability: Capability) -> CapabilitySupport {
        match capability {
            Capability::BufferedResponseContentLength
            | Capability::ConfigReadDeadlines
            | Capability::InboundReadDeadlines
            | Capability::IngressAdmissionAbort
            | Capability::OutboundAuthorityOverride
            | Capability::OutboundBatchCancellation
            | Capability::OutboundConnectTimeout
            | Capability::OutboundHeaderFidelity
            | Capability::OutboundDeadlines
            | Capability::OutboundFailureDiagnostics
            | Capability::ResponseEgressAbort
            | Capability::ResponseEgressBackpressure
            | Capability::ResponseEgressCompletion
            | Capability::ResponseWriteDeadlines
            | Capability::StreamedUploadDeadlines => CapabilitySupport::BestEffort,
            Capability::IngressAdmission
            | Capability::LazyStreamedResponsePassthrough
            | Capability::OutboundBatchCompletionOrder
            | Capability::OutboundBatchSlotIsolation
            | Capability::OutboundCacheBypass
            | Capability::OutboundFlexiblePhaseBudget
            | Capability::OutboundHttp
            | Capability::OutboundRedirectFollowing => CapabilitySupport::Native,
            Capability::AfterResponseTasks => CapabilitySupport::BoundedCooperative,
            Capability::ConfigReadAllocationBounds
            | Capability::OutboundCompleteResourceAccounting
            | Capability::RawIngressFramingValidation
            | Capability::RawIngressHeadLimits
            | _ => CapabilitySupport::Unsupported,
        }
    }

    fn platform_metadata(&self) -> PlatformMetadata {
        crate::CLOUDFLARE_PLATFORM
    }

    fn execute_target(
        &self,
        action: AdapterAction,
        target: &AdapterExecutionTarget,
        args: &[String],
    ) -> Result<ActionOutcome, String> {
        if !matches!(
            action,
            AdapterAction::Build | AdapterAction::Serve | AdapterAction::Deploy
        ) {
            return Err(format!(
                "cloudflare adapter does not support pinned target action {action:?}"
            ));
        }
        let manifest = target.platform_manifest().map_or_else(
            || target.app_root().join("wrangler.toml"),
            Path::to_path_buf,
        );
        if !manifest.is_file() {
            return Err(format!(
                "pinned cloudflare manifest {} is not a regular file",
                manifest.display()
            ));
        }
        let exec = AdapterExecContext::from_target(target).with_adapter_manifest(&manifest);
        self.execute(action, args, &exec)
    }

    fn manifest_option_fields(&self) -> &'static [&'static str] {
        &[]
    }

    fn preflight_deploy(
        &self,
        _context: &AdapterDeployContext,
        _args: &[String],
        _exec: &AdapterExecContext<'_>,
    ) -> Result<DeployOwnership, String> {
        Ok(DeployOwnership::ManifestCommand)
    }
    fn finalize_deploy(
        &self,
        _context: &AdapterDeployContext,
        _output: Option<&str>,
        _exec: &AdapterExecContext<'_>,
    ) -> Result<ActionOutcome, String> {
        Ok(ActionOutcome::Empty)
    }
    fn validate_config_key_for_target(
        &self,
        _logical: &str,
        _key: &str,
        _staging: bool,
        _local: bool,
    ) -> Result<(), String> {
        Ok(())
    }

    fn deployed_fields(&self) -> &'static [&'static str] {
        &["kv_namespaces", "preview_kv_namespaces"]
    }

    fn execute(
        &self,
        action: AdapterAction,
        args: &[String],
        ctx: &AdapterExecContext<'_>,
    ) -> Result<ActionOutcome, String> {
        match action {
            // `wrangler` is the native sign-in surface for Cloudflare
            // Workers. EdgeZero stores no credentials — this is a thin
            // shell-out.
            AdapterAction::AuthLogin => {
                run_native_cli("wrangler", &["login"], WRANGLER_INSTALL_HINT)
                    .map(|()| ActionOutcome::Empty)
            }
            AdapterAction::AuthLogout => {
                run_native_cli("wrangler", &["logout"], WRANGLER_INSTALL_HINT)
                    .map(|()| ActionOutcome::Empty)
            }
            AdapterAction::AuthStatus => auth_status().map(ActionOutcome::AuthStatus),
            AdapterAction::Build => run::build(args, ctx).map(|artifact| {
                log::info!(
                    "[edgezero] Cloudflare build artifact -> {}",
                    artifact.display()
                );
                ActionOutcome::Build(BuildOutcome {
                    artifact: Some(artifact),
                })
            }),
            AdapterAction::Deploy => run::deploy(args, ctx).map(|()| ActionOutcome::Empty),
            AdapterAction::Serve => run::serve(args, ctx).map(|()| ActionOutcome::Empty),
            // The Fastly staging lifecycle is Fastly-only.
            AdapterAction::DeployStaging
            | AdapterAction::EmitVersion
            | AdapterAction::Healthcheck
            | AdapterAction::Rollback => Err(format!(
                "cloudflare adapter does not support the Fastly staging lifecycle action {action:?}"
            )),
            other => Err(format!("cloudflare adapter does not support {other:?}")),
        }
    }

    fn merged_id_kinds(&self) -> &'static [&'static str] {
        // Both KV and Config back to Worker KV namespaces via the
        // same `[[kv_namespaces]] binding = <platform-name>`
        // wrangler.toml entry. Declaring the same logical id under
        // both kinds (e.g. `[stores.kv].ids = ["x"]` AND
        // `[stores.config].ids = ["x"]`) resolves to a SINGLE
        // underlying KV namespace at runtime — KV writes from the
        // app silently clobber config-shaped entries (and vice
        // versa). Provision compounds the hazard: the second
        // binding would already be present from the first kind's
        // `upsert_kv_namespace` and get reported as "already
        // provisioned" instead of failing the collision.
        //
        // CLI `config validate` rejects this collision before any
        // wrangler shell-out happens.
        &["kv", "config"]
    }

    fn local_layout(
        &self,
        context: &AdapterLocalContext<'_>,
    ) -> Result<AdapterLocalLayout, String> {
        let manifest = context.manifest().unwrap_or("wrangler.toml");
        let parent = Path::new(manifest)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        Ok(
            AdapterLocalLayout::new_with_kind(manifest, LocalArtifactKind::SensitiveToml)
                .with_artifact(parent.join(".dev.vars"), LocalArtifactKind::Env),
        )
    }

    fn name(&self) -> &'static str {
        "cloudflare"
    }

    // Cloudflare's per-adapter manifest is `wrangler.toml`; wrangler
    // itself validates its own schema at deploy time, and the CLI
    // has no adapter-specific shape check to layer on top. No-op
    // matches the trait default.
    #[inline]
    fn validate_adapter_manifest(
        &self,
        _manifest_root: &Path,
        _adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        _allow_component_refresh: bool,
    ) -> Result<(), String> {
        Ok(())
    }

    // Cloudflare has no adapter-specific key naming constraint on
    // app-config keys — wrangler-side KV keys accept anything the
    // runtime encodes. Trait default no-op.
    #[inline]
    fn validate_app_config_keys(&self, _keys: &[&str]) -> Result<(), String> {
        Ok(())
    }

    /// Cloudflare appends each typed secret as a `# <key>=""` hint into the
    /// SAME `.dev.vars` that `provision_local` seeds with generated
    /// `EDGEZERO__*` runtime-config lines (store `__NAME` / `__KEY` overlays,
    /// plus `EDGEZERO__ADAPTER__*` / `EDGEZERO__LOGGING__*`), and both batches
    /// share one `append_lines_dedup_with_header` pass. Reject any key that
    /// cannot round-trip through the `.dev.vars` `KEY=VALUE` format — an empty
    /// key, or one containing `=`, a newline/carriage-return, leading/trailing
    /// whitespace, or a leading `#` — because such a line would corrupt the
    /// file or parse back as a different key/value. Also reject keys anywhere
    /// in the reserved `EDGEZERO__` namespace: a secret there would collide
    /// with runtime config and resolve to configuration data instead of the
    /// credential. All checks run here, in preflight, before any write.
    fn validate_typed_secrets(&self, entries: &[TypedSecretEntry<'_>]) -> Result<(), String> {
        const RESERVED_PREFIX: &str = "EDGEZERO__";
        for entry in entries {
            let key = entry.key_value;
            let reason = if key.is_empty() {
                Some("is empty")
            } else if key.contains('=') {
                Some("contains `=`")
            } else if key.contains('\n') || key.contains('\r') {
                Some("contains a newline")
            } else if key.trim() != key {
                Some("has leading or trailing whitespace")
            } else if key.starts_with('#') {
                Some("starts with `#`, which `.dev.vars` readers treat as a comment")
            } else if !key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
            {
                Some("contains characters outside the dotenv key alphabet [A-Za-z0-9_.-]")
            } else if key.to_ascii_uppercase().starts_with(RESERVED_PREFIX) {
                Some(
                    "is in the reserved `EDGEZERO__` namespace used for runtime configuration \
                     (store overlays, `EDGEZERO__ADAPTER__*`, `EDGEZERO__LOGGING__*`, ...) in \
                     `.dev.vars`; a secret there would collide with config and resolve to \
                     configuration data instead of the credential",
                )
            } else {
                None
            };
            if let Some(rejection) = reason {
                return Err(format!(
                    "cloudflare: typed secret key `{key}` (field `{field}`) {rejection}; cloudflare \
                     writes typed secrets as `<key>=\"\"` lines in `.dev.vars`, and this key cannot \
                     round-trip through that format. Rename the key on the `#[secret]` field.",
                    field = entry.field_name,
                ));
            }
        }
        Ok(())
    }

    fn provision(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        stores: &ProvisionStores<'_>,
        deployed: Option<&AdapterDeployedState>,
        mode: ProvisionMode,
        dry_run: bool,
    ) -> Result<ProvisionOutcome, String> {
        match mode {
            ProvisionMode::Local => provision_local::provision(
                manifest_root,
                adapter_manifest_path,
                stores,
                deployed,
                dry_run,
            ),
            ProvisionMode::Cloud => provision_cloud::provision(
                manifest_root,
                adapter_manifest_path,
                stores,
                deployed,
                dry_run,
            ),
            // ProvisionMode is #[non_exhaustive]; a future mode variant
            // gets an explicit error so we don't accidentally dispatch
            // via one of the two known arms.
            other => Err(format!(
                "cloudflare adapter does not implement provision mode {other:?}"
            )),
        }
    }

    fn provision_typed(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        typed_secrets: &[TypedSecretEntry<'_>],
        mode: ProvisionMode,
        dry_run: bool,
    ) -> Result<ProvisionOutcome, String> {
        // Cloud is a no-op: `wrangler secret put` is the tool for
        // remote secret upload. `provision_typed` handles ONLY the
        // local preview writeback — an inactive `# <key_value>=""` hint
        // per typed field, appended to the SAME `.dev.vars` file
        // `provision_local` seeds with `EDGEZERO__STORES__…__NAME` /
        // `__KEY` overlays.
        if !matches!(mode, ProvisionMode::Local) {
            return Ok(ProvisionOutcome::default());
        }
        // Anchor `.dev.vars` on the RESOLVED wrangler.toml path so
        // nested layouts (e.g. `adapter_manifest_path =
        // "crates/app-demo-adapter-cloudflare/wrangler.toml"`) land
        // the file in the same crate dir wrangler dev reads from,
        // NOT at `manifest_root/.dev.vars`. Mirrors the placement
        // `provision_local` uses for the __NAME / __KEY lines.
        let wrangler_rel = adapter_manifest_path.unwrap_or("wrangler.toml");
        let wrangler_path = manifest_root.join(wrangler_rel);
        let dev_vars_path = wrangler_path
            .parent()
            .unwrap_or(manifest_root)
            .join(".dev.vars");
        let lines: Vec<String> = typed_secrets
            .iter()
            .map(|entry| format!(r#"# {}="""#, entry.key_value))
            .collect();
        append_lines_dedup_with_header(
            &dev_vars_path,
            Some(EDGEZERO_PROVISION_HEADER),
            &lines,
            dry_run,
        )
        .map_err(|err| format!("write {}: {err}", dev_vars_path.display()))?;
        let status_lines = vec![format!(
            "cloudflare: wrote {} secret placeholders to {}",
            typed_secrets.len(),
            dev_vars_path.display()
        )];
        Ok(ProvisionOutcome::from_status_lines(status_lines))
    }

    fn push_config_entries(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        store: &ResolvedStoreId,
        entries: &[(String, String)],
        _push_ctx: &AdapterPushContext<'_>,
        dry_run: bool,
    ) -> Result<Vec<String>, String> {
        push_cloud::write_entries(
            manifest_root,
            adapter_manifest_path,
            store,
            entries,
            dry_run,
        )
    }

    fn push_config_entries_local(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        store: &ResolvedStoreId,
        entries: &[(String, String)],
        _push_ctx: &AdapterPushContext<'_>,
        dry_run: bool,
    ) -> Result<Vec<String>, String> {
        push_cloud::write_entries_local(
            manifest_root,
            adapter_manifest_path,
            store,
            entries,
            dry_run,
        )
    }

    fn read_config_entry(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        store: &ResolvedStoreId,
        key: &str,
        _push_ctx: &AdapterPushContext<'_>,
    ) -> Result<ReadConfigEntry, String> {
        push_cloud::read_wrangler_kv_key(
            manifest_root,
            adapter_manifest_path,
            store,
            key,
            "--remote",
        )
    }

    fn read_config_entry_local(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        store: &ResolvedStoreId,
        key: &str,
        _push_ctx: &AdapterPushContext<'_>,
    ) -> Result<ReadConfigEntry, String> {
        push_cloud::read_wrangler_kv_key(
            manifest_root,
            adapter_manifest_path,
            store,
            key,
            "--local",
        )
    }

    // Cloudflare KV stores one envelope per key with no chunk fan-out, so
    // there are no orphaned chunk entries to reclaim -- inherit the trait's
    // "not implemented" default (spelled out for the `missing_trait_methods`
    // lint).
    fn gc_config_entries(
        &self,
        _manifest_root: &Path,
        _adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        _store: &ResolvedStoreId,
        _push_ctx: &AdapterPushContext<'_>,
        _older_than_secs: u64,
        _dry_run: bool,
    ) -> Result<GcReport, String> {
        Err(format!(
            "adapter `{}` does not implement `config gc`",
            self.name()
        ))
    }

    fn preflight_config_write(&self, _key: &str, _body: &str) -> Result<(), String> {
        Ok(())
    }

    fn single_store_kinds(&self) -> &'static [&'static str] {
        //: cloudflare is Multi for KV (KV namespaces) and
        // Config (KV namespaces), Single for Secrets (Worker
        // Secrets is a single flat bag).
        &["secrets"]
    }

    fn synthesise_baseline_manifest(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        adapter_crate_path: Option<&str>,
        _component_selector: Option<&str>,
        app_name: &str,
        _deployed: Option<&AdapterDeployedState>,
        _allowed_outbound_hosts: &[String],
    ) -> Result<Vec<(PathBuf, String)>, String> {
        let rel =
            adapter_manifest_path.map_or_else(|| PathBuf::from("wrangler.toml"), PathBuf::from);
        // Prefer the authoritative declared `.crate` for the crate name;
        // fall back to the ancestor `Cargo.toml` search, then the scaffold
        // convention `<app>-adapter-cloudflare`. (An ancestor search alone
        // could pick a nested package between the manifest and the crate.)
        let crate_name = match cli_support::read_crate_name_at(manifest_root, adapter_crate_path)? {
            Some(name) => name,
            None => cli_support::read_adapter_crate_name(manifest_root, adapter_manifest_path)
                .unwrap_or_else(|| {
                    if app_name.is_empty() {
                        "app-adapter-cloudflare".to_owned()
                    } else {
                        format!("{app_name}-adapter-cloudflare")
                    }
                }),
        };
        // Provision keeps an existing manifest, so only a new one needs a name
        // that Wrangler's config parser accepts.
        if !manifest_root.join(&rel).exists() && !is_wrangler_worker_name(&crate_name) {
            return Err(format!(
                "cannot generate {}: Worker name `{crate_name}` (from the adapter crate's package \
                 name) is not valid for Wrangler, which accepts lowercase letters, digits, `-` and \
                 `_`, not starting with `-`. Rename the package, or create {} with your Worker's \
                 `name`; provision keeps an existing manifest",
                rel.display(),
                rel.display()
            ));
        }
        // `main` must climb from the manifest dir back to the crate root's
        // `build/worker/shim.mjs` (see `run::wrangler_main_relpath`) so a
        // nested manifest still resolves the worker-build output.
        let main_rel = run::wrangler_main_relpath(&rel, adapter_crate_path);
        Ok(vec![(
            rel,
            run::synthesise_wrangler_toml(&crate_name, &main_rel),
        )])
    }
}

/// `auth status`. Plain `wrangler whoami` exits 0 even when logged out, so
/// this reads `loggedIn` from `wrangler whoami --json` instead of the exit
/// status. Output that is not that JSON is a probe failure, not a state, as is
/// `loggedIn: true` from a wrangler that exited non-zero.
fn auth_status() -> Result<AuthStatusOutcome, String> {
    let output = Command::new("wrangler")
        .args(["whoami", "--json"])
        // wrangler colours stderr even when piped; keep escapes out of errors.
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        // `WRANGLER_LOG=debug` would print debug lines to stdout after the JSON.
        .env("WRANGLER_LOG", "log")
        .output()
        .map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                format!("`wrangler` not found on PATH; {WRANGLER_INSTALL_HINT}")
            } else {
                format!("failed to spawn `wrangler`: {err}")
            }
        })?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    parse_whoami(&stdout, output.status.success()).ok_or_else(|| {
        let status = output
            .status
            .code()
            .map_or_else(|| "a signal".to_owned(), |code| format!("status {code}"));
        let mut lines = vec![format!(
            "`wrangler whoami --json` exited with {status} without a usable `loggedIn`"
        )];
        // Parsed whoami JSON carries the account email and ids; keep it out of
        // CI logs.
        let quoted_stdout = if whoami_json(&stdout).is_some() {
            "<whoami JSON omitted>"
        } else {
            stdout.trim()
        };
        for (stream, text) in [("stdout", quoted_stdout), ("stderr", stderr.trim())] {
            if !text.is_empty() {
                let excerpt: String = text.chars().take(WHOAMI_EXCERPT_CHARS).collect();
                let ellipsis = if excerpt.len() < text.len() {
                    "..."
                } else {
                    ""
                };
                lines.push(format!("{stream}: {excerpt}{ellipsis}"));
            }
        }
        lines.join("\n")
    })
}

/// The first JSON value in `wrangler whoami --json` output that has a boolean
/// `loggedIn`. Each line starting with `{` (wrangler indents nested objects) is
/// a candidate, and only its first JSON value is read, so a notice before the
/// JSON or a line after it does not hide it.
fn whoami_json(stdout: &str) -> Option<serde_json::Value> {
    stdout.lines().enumerate().find_map(|(index, line)| {
        if !line.starts_with('{') {
            return None;
        }
        let rest = stdout.lines().skip(index).collect::<Vec<_>>().join("\n");
        let value = serde_json::Deserializer::from_str(&rest)
            .into_iter::<serde_json::Value>()
            .next()?
            .ok()?;
        value.get("loggedIn")?.as_bool()?;
        Some(value)
    })
}

/// The session state in `wrangler whoami --json` output, if it reports one.
fn parse_whoami(stdout: &str, success: bool) -> Option<AuthStatusOutcome> {
    let whoami = whoami_json(stdout)?;
    let state = if whoami.get("loggedIn")?.as_bool()? {
        if !success {
            return None;
        }
        if let Some(email) = whoami.get("email").and_then(serde_json::Value::as_str) {
            log::info!("[edgezero] wrangler is logged in as {email}");
        }
        AuthState::Authenticated
    } else {
        AuthState::Unauthenticated {
            reason: "`wrangler whoami --json` reports loggedIn: false; run `wrangler login`"
                .to_owned(),
        }
    };
    Some(AuthStatusOutcome { state })
}

/// Wrangler's config parser accepts `[a-z0-9_][a-z0-9_-]*` as a Worker `name`.
fn is_wrangler_worker_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        })
}

#[inline]
pub fn register() {
    register_adapter(&CLOUDFLARE_ADAPTER);
    register_adapter_blueprint(&CLOUDFLARE_BLUEPRINT);
}

#[ctor(unsafe)]
fn register_ctor() {
    register();
}

// Shared process-wide mutex serialising PATH-mutating tests across every
// submodule test suite in this crate. Tests in `provision_local`, `provision_cloud`,
// and `push_cloud` all install shell shims via `PathPrepend` and would otherwise
// race on the environment variable.
#[cfg(all(test, unix))]
use std::sync::Mutex as PathMutationMutex;

#[cfg(all(test, unix))]
pub(crate) fn path_mutation_guard() -> &'static PathMutationMutex<()> {
    use std::sync::OnceLock;
    static GUARD: OnceLock<PathMutationMutex<()>> = OnceLock::new();
    GUARD.get_or_init(|| PathMutationMutex::new(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use edgezero_adapter::env_records;
    use std::fs;
    use tempfile::tempdir;

    // Shared fixture names. Pinning these as consts (instead of
    // inline `"sessions"` / `"app_config"` per call site) keeps the
    // setup-vs-assertion pair in sync -- a typo in one place no
    // longer silently divorces from the other, because both reference
    // the same const. Also names the intent: these are the LOGICAL
    // store ids the cloudflare adapter operates on, not arbitrary
    // strings.
    const TEST_SECRET_ID: &str = "default";

    // ---------- provision_typed (Local mode) — secret placeholders ----------

    #[test]
    fn cloudflare_provision_typed_appends_secret_placeholders_to_dev_vars() {
        // Fixture: nested wrangler.toml layout matching app-demo.
        // provision_typed writes `<key_value>=""` per entry into the
        // `.dev.vars` NEXT TO the wrangler manifest (append_lines_dedup
        // creates parent dirs, so no pre-seed of the wrangler.toml is
        // required for this test).
        let dir = tempdir().expect("tempdir");
        let entries = [TypedSecretEntry::new(
            TEST_SECRET_ID,
            "api_token",
            "demo_api_token",
        )];
        let outcome = CloudflareCliAdapter
            .provision_typed(
                dir.path(),
                Some("crates/cf/wrangler.toml"),
                None,
                &entries,
                ProvisionMode::Local,
                false,
            )
            .expect("provision_typed succeeds");
        let dev_vars_path = dir.path().join("crates/cf/.dev.vars");
        assert!(
            dev_vars_path.exists(),
            ".dev.vars exists at nested path: {}",
            dev_vars_path.display()
        );
        let dev_vars = fs::read_to_string(&dev_vars_path).expect("read .dev.vars");
        assert!(
            env_records::records(&dev_vars).iter().all(|record| {
                record
                    .assignment
                    .is_none_or(|entry| entry.key != "demo_api_token" || entry.commented)
            }),
            "a placeholder must not manufacture an empty secret: {dev_vars}"
        );
        assert!(
            dev_vars.contains(r#"demo_api_token="""#),
            "placeholder line present: {dev_vars}"
        );
        assert!(
            outcome
                .status_lines()
                .iter()
                .any(|line| line.contains(&dev_vars_path.display().to_string())),
            "status line names the .dev.vars path: {:?}",
            outcome.status_lines()
        );
        assert!(
            outcome.deployed.is_none(),
            "local provision_typed returns no deployed state"
        );
    }

    #[test]
    fn validate_typed_secrets_rejects_reserved_edgezero_namespace() {
        // A typed secret key ANYWHERE in the reserved `EDGEZERO__` namespace
        // (store overlays AND adapter/logging runtime config) would collide
        // with runtime config in the SAME `.dev.vars`. Preflight must refuse
        // it, case-insensitively.
        for reserved in [
            "EDGEZERO__STORES__CONFIG__APP__KEY",
            "EDGEZERO__ADAPTER__HOST",
            "EDGEZERO__LOGGING__LEVEL",
            "edgezero__adapter__port",
        ] {
            let entries = [TypedSecretEntry::new(TEST_SECRET_ID, "collision", reserved)];
            let Err(err) = CloudflareCliAdapter.validate_typed_secrets(&entries) else {
                panic!("a reserved-namespace secret key must be rejected: {reserved}");
            };
            assert!(
                err.contains("reserved") && err.contains("EDGEZERO__"),
                "error explains the reserved-namespace collision for {reserved}: {err}"
            );
        }
    }

    #[test]
    fn validate_typed_secrets_allows_ordinary_keys() {
        let entries = [TypedSecretEntry::new(
            TEST_SECRET_ID,
            "api",
            "demo_api_token",
        )];
        CloudflareCliAdapter
            .validate_typed_secrets(&entries)
            .expect("an ordinary secret key must pass preflight");
    }

    #[test]
    fn validate_typed_secrets_rejects_keys_that_cannot_round_trip() {
        // Each key would corrupt the `.dev.vars` `<key>=""` line or parse
        // back as a different key/value: empty, `=`, `#`-prefixed, an
        // embedded newline, and leading/trailing whitespace.
        for bad in [
            "",
            "partner=token",
            "#commented",
            "with\nnewline",
            " padded",
            "padded ",
        ] {
            let entries = [TypedSecretEntry::new(TEST_SECRET_ID, "field", bad)];
            CloudflareCliAdapter
                .validate_typed_secrets(&entries)
                .expect_err(
                    "a key that cannot round-trip through a .dev.vars line must be rejected",
                );
        }
    }

    #[test]
    fn cloudflare_provision_typed_dev_vars_lands_next_to_wrangler_toml() {
        // Locks the `wrangler_path.parent().join(".dev.vars")`
        // anchor against drift: with `adapter_manifest_path =
        // "crates/cf/wrangler.toml"`, `.dev.vars` MUST land at
        // `temp/crates/cf/.dev.vars` and NOT at `temp/.dev.vars`.
        let dir = tempdir().expect("tempdir");
        let entries = [TypedSecretEntry::new(
            TEST_SECRET_ID,
            "api_token",
            "demo_api_token",
        )];
        CloudflareCliAdapter
            .provision_typed(
                dir.path(),
                Some("crates/cf/wrangler.toml"),
                None,
                &entries,
                ProvisionMode::Local,
                false,
            )
            .expect("provision_typed succeeds");
        assert!(
            dir.path().join("crates/cf/.dev.vars").exists(),
            ".dev.vars anchored on wrangler.toml parent"
        );
        assert!(
            !dir.path().join(".dev.vars").exists(),
            "root-level .dev.vars must NOT be written"
        );
    }

    #[test]
    fn cloudflare_provision_typed_cloud_mode_is_a_no_op() {
        // Cloud is a no-op: `wrangler secret put` is the remote
        // path. Empty outcome, no `.dev.vars` written anywhere.
        let dir = tempdir().expect("tempdir");
        let entries = [TypedSecretEntry::new(
            TEST_SECRET_ID,
            "api_token",
            "demo_api_token",
        )];
        let outcome = CloudflareCliAdapter
            .provision_typed(
                dir.path(),
                Some("crates/cf/wrangler.toml"),
                None,
                &entries,
                ProvisionMode::Cloud,
                false,
            )
            .expect("provision_typed Cloud succeeds");
        assert!(
            outcome.status_lines().is_empty(),
            "cloud mode emits no status lines: {:?}",
            outcome.status_lines()
        );
        assert!(
            outcome.deployed.is_none(),
            "cloud mode returns no deployed state"
        );
        assert!(
            !dir.path().join("crates/cf/.dev.vars").exists(),
            "cloud mode must NOT touch .dev.vars"
        );
        assert!(
            !dir.path().join(".dev.vars").exists(),
            "cloud mode must NOT touch .dev.vars at manifest_root either"
        );
    }

    #[test]
    fn cloudflare_provision_typed_deduplicates_against_existing_dev_vars() {
        // Operator has already filled in the real value. Re-running
        // provision_typed must NOT clobber it with the empty
        // placeholder — append_lines_dedup collapses keys.
        let dir = tempdir().expect("tempdir");
        let dev_vars_dir = dir.path().join("crates/cf");
        fs::create_dir_all(&dev_vars_dir).expect("mkdir nested");
        let dev_vars_path = dev_vars_dir.join(".dev.vars");
        fs::write(&dev_vars_path, "demo_api_token=\"already_set\"\n").expect("seed .dev.vars");
        let entries = [TypedSecretEntry::new(
            TEST_SECRET_ID,
            "api_token",
            "demo_api_token",
        )];
        CloudflareCliAdapter
            .provision_typed(
                dir.path(),
                Some("crates/cf/wrangler.toml"),
                None,
                &entries,
                ProvisionMode::Local,
                false,
            )
            .expect("provision_typed succeeds");
        let dev_vars = fs::read_to_string(&dev_vars_path).expect("read .dev.vars");
        assert!(
            dev_vars.contains(r#"demo_api_token="already_set""#),
            "operator's real value survives: {dev_vars}"
        );
        assert!(
            !dev_vars.contains(r#"demo_api_token="""#),
            "empty-value placeholder must NOT be appended: {dev_vars}"
        );
        let token_lines = dev_vars
            .lines()
            .filter(|line| {
                let after_hash = line.trim_start().strip_prefix('#').unwrap_or(line);
                after_hash.trim_start().starts_with("demo_api_token=")
            })
            .count();
        assert_eq!(
            token_lines, 1,
            "exactly one demo_api_token line remains: {dev_vars}"
        );
    }

    /// Re-provision preserves the operator's filled-in secret and its mapping.
    #[test]
    fn provision_typed_local_re_run_preserves_operator_edit_to_dev_vars_secret() {
        // First run seeds `SECRET_KEY=""` (empty placeholder) into
        // `.dev.vars`. The operator hand-edits the file to
        // `SECRET_KEY="real_value_operator_set"`. A subsequent
        // `provision_typed` MUST NOT overwrite the operator's value
        // with the empty placeholder — append_lines_dedup collapses
        // commented + uncommented forms by normalised key, so the
        // uncommented real value survives byte-for-byte.
        let dir = tempdir().expect("tempdir");
        let entries = [TypedSecretEntry::new(
            TEST_SECRET_ID,
            "api_token",
            "SECRET_KEY",
        )];
        CloudflareCliAdapter
            .provision_typed(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &entries,
                ProvisionMode::Local,
                false,
            )
            .expect("first provision_typed writes empty placeholder");
        let dev_vars_path = dir.path().join(".dev.vars");
        let first = fs::read_to_string(&dev_vars_path).expect("read .dev.vars (first run)");
        assert!(
            first.contains(r#"SECRET_KEY="""#),
            "empty placeholder present after first run: {first}"
        );
        // Simulate the operator's hand-edit. Rewrite just the
        // SECRET_KEY line; everything else stays as provision wrote it.
        let edited = first.replace(
            r#"# SECRET_KEY="""#,
            r#"SECRET_KEY="real_value_operator_set""#,
        );
        assert_ne!(edited, first, "operator edit actually mutated the file");
        fs::write(&dev_vars_path, &edited).expect("operator hand-edit");
        CloudflareCliAdapter
            .provision_typed(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &entries,
                ProvisionMode::Local,
                false,
            )
            .expect("re-run provision_typed after operator edit");
        let after = fs::read_to_string(&dev_vars_path).expect("read .dev.vars (second run)");
        assert!(
            after.contains(r#"SECRET_KEY="real_value_operator_set""#),
            "operator's value survives byte-for-byte: {after}"
        );
        assert!(
            !after.contains(r#"SECRET_KEY="""#),
            "empty placeholder must NOT be re-appended: {after}"
        );
        // Exactly one SECRET_KEY line remains after dedup.
        let key_lines = after
            .lines()
            .filter(|line| {
                let after_hash = line.trim_start().strip_prefix('#').unwrap_or(line);
                after_hash.trim_start().starts_with("SECRET_KEY=")
            })
            .count();
        assert_eq!(
            key_lines, 1,
            "exactly one SECRET_KEY line remains after dedup: {after}"
        );
    }
}

#[cfg(test)]
mod integrated_contract_tests {
    use super::*;
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "keep the complete capability data table together"
    )]
    fn adapter_capability_matrix_matches_contracts() {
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
            (
                Capability::InboundReadDeadlines,
                CapabilitySupport::BestEffort,
            ),
            (Capability::IngressAdmission, CapabilitySupport::Native),
            (
                Capability::IngressAdmissionAbort,
                CapabilitySupport::BestEffort,
            ),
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
                CapabilitySupport::BestEffort,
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
                CapabilitySupport::BestEffort,
            ),
            (Capability::OutboundDeadlines, CapabilitySupport::BestEffort),
            (
                Capability::OutboundConnectTimeout,
                CapabilitySupport::BestEffort,
            ),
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
                CapabilitySupport::BestEffort,
            ),
            (
                Capability::OutboundBatchCancellation,
                CapabilitySupport::BestEffort,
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
                Capability::OutboundClientIdentity,
                CapabilitySupport::Unsupported,
            ),
            (
                Capability::OutboundImageOptimizer,
                CapabilitySupport::Unsupported,
            ),
            (
                Capability::StreamedUploadDeadlines,
                CapabilitySupport::BestEffort,
            ),
            (
                Capability::LazyStreamedResponsePassthrough,
                CapabilitySupport::Native,
            ),
        ] {
            assert_eq!(
                CLOUDFLARE_ADAPTER.capability(capability),
                support,
                "{capability:?}"
            );
        }
    }

    #[test]
    fn adapter_platform_metadata_matches_runtime_metadata() {
        let metadata = CLOUDFLARE_ADAPTER.platform_metadata();
        let source = edgezero_core::PlatformResourceSource::PlatformLimit {
            provider: "Cloudflare Workers",
        };

        assert_eq!(metadata, crate::CLOUDFLARE_PLATFORM);
        assert_eq!(
            metadata.memory_ceiling(),
            edgezero_core::PlatformFact::known(
                edgezero_core::MemoryCeiling::new(
                    128_000_000,
                    edgezero_core::MemoryCeilingScope::PerInstance,
                    None,
                ),
                source,
            )
        );
        assert_eq!(
            metadata.inbound_request_population_bound(),
            edgezero_core::PlatformFact::unknown(
                edgezero_core::PlatformUnknownReason::ProviderUnpublished
            )
        );
        assert_eq!(
            metadata.host_ingress_memory_accounting(),
            edgezero_core::PlatformFact::unknown(
                edgezero_core::PlatformUnknownReason::ProviderUnpublished
            )
        );
    }
}
