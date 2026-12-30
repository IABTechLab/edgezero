#![expect(
    clippy::self_named_module_files,
    reason = "the workspace denies both contradictory module-file conventions; retain its self-named-file convention"
)]
#![expect(
    clippy::arbitrary_source_item_ordering,
    reason = "group adapter CLI lifecycle methods and their helpers by responsibility"
)]

#[cfg(test)]
use edgezero_core::test_env::env_lock;
use edgezero_core::{Capability, CapabilitySupport, PlatformMetadata};
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::Mutex;

use ctor::ctor;
use edgezero_adapter::cli_support;
use edgezero_adapter::cli_support::{
    ManifestLock, atomically_replace_file, native_auth_status, run_native_cli,
};
use edgezero_adapter::local::{AdapterLocalContext, AdapterLocalLayout, LocalArtifactKind};
use edgezero_adapter::registry::{
    ActionOutcome, Adapter, AdapterAction, AdapterDeployContext, AdapterDeployedState,
    AdapterExecContext, AdapterExecutionTarget, AdapterPushContext, BuildOutcome, DeployOwnership,
    GcReport, ProvisionAction, ProvisionEntry, ProvisionMode, ProvisionOutcome, ProvisionStores,
    ReadConfigEntry, ResolvedStoreId, StoreKind, TypedSecretEntry, register_adapter,
};
use edgezero_adapter::scaffold::{
    AdapterBlueprint, AdapterFileSpec, CommandTemplates, DependencySpec, LoggingDefaults,
    ManifestSpec, ReadmeInfo, TemplateRegistration, register_adapter_blueprint,
};

mod provision_local;
mod push_cloud;
mod push_local;
mod run;
mod runtime_config;

static SPIN_ADAPTER: SpinCliAdapter = SpinCliAdapter;

static SPIN_BLUEPRINT: AdapterBlueprint = AdapterBlueprint {
    local_ignore_patterns: &[
        "spin.toml",
        "runtime-config.toml",
        ".spin/",
        ".*.edgezero-lock",
    ],
    tool_pins: &["spin 4.3.1"],
    install_notes: &[
        "Spin is not asdf-managed in this scaffold; install via",
        "https://spinframework.dev/install",
        "Requires Spin 4.1 or newer: spin-sdk 8 imports",
        "wasi:http/types@0.3.0, which Spin 4.0.x does not provide.",
        "On an older runtime the component builds and its tests",
        "pass, then the wasm linker rejects it at startup.",
    ],
    id: "spin",
    display_name: "Spin (Fermyon)",
    crate_suffix: "adapter-spin",
    dependency_crate: "edgezero-adapter-spin",
    dependency_repo_path: "crates/edgezero-adapter-spin",
    template_registrations: SPIN_TEMPLATE_REGISTRATIONS,
    files: SPIN_FILE_SPECS,
    extra_dirs: &["src"],
    dependencies: SPIN_DEPENDENCIES,
    manifest: ManifestSpec {
        adapter_defaults: "allowed_outbound_hosts = [\"https://*:*\"]\n",
        manifest_filename: "spin.toml",
        build_target: "wasm32-wasip2",
        build_profile: "release",
        build_features: &["spin"],
    },
    commands: CommandTemplates {
        // Omit the `[adapters.spin.commands]` shell block: a static shell
        // override bakes the manifest PATH at `edgezero new` time, so moving
        // the declaration to a nested `spin.toml` later would leave build /
        // serve / deploy targeting the old path while provision uses the new
        // one. With no block, all three route through the registry adapter,
        // which reads `[adapters.spin.adapter].manifest` DYNAMICALLY -- and
        // `run::build` refreshes the conventional `source` artifact (honouring
        // custom target dirs), so the stale-wasm hazard is handled without a
        // pinned `--target-dir`. These strings are unused while
        // `emit_commands` is false; kept for parity with the other blueprints.
        build: "cargo build --target wasm32-wasip2 --release --target-dir target -p {crate}",
        deploy: "spin cloud deploy --from {manifest}",
        serve: "spin up --from {manifest} --runtime-config-file {manifest_dir}/runtime-config.toml",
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
        dev_steps: &["`edgezero serve --adapter spin`"],
    },
    run_module: "edgezero_adapter_spin",
};

static SPIN_DEPENDENCIES: &[DependencySpec] = &[
    DependencySpec {
        key: "dep_edgezero_core_spin",
        repo_crate: "crates/edgezero-core",
        fallback: "edgezero-core = { git = \"https://github.com/IABTechLab/edgezero.git\", package = \"edgezero-core\", default-features = false }",
        features: &[],
    },
    DependencySpec {
        key: "dep_edgezero_adapter_spin_wasm",
        repo_crate: "crates/edgezero-adapter-spin",
        fallback: "edgezero-adapter-spin = { git = \"https://github.com/IABTechLab/edgezero.git\", package = \"edgezero-adapter-spin\", default-features = false, features = [\"spin\"] }",
        features: &["spin"],
    },
];

// `spin.toml` and `runtime-config.toml` are intentionally absent
// from the scaffold registration — same rationale as Axum's
// `axum.toml`. Both are written by the scaffold-time provision
// loop (see `generator::provision_all_selected_adapters` ->
// `Adapter::synthesise_baseline_manifest` -> `run::synthesise_spin_toml`
// + `run::synthesise_runtime_config_toml`). Registering a scaffold
// template here would cause the file to exist before provision
// runs; provision's `write_baseline_to_disk` skips existing
// files (spec § "Adapter manifests are gitignored"), so the two
// baselines would diverge — the scaffold template would win at
// `edgezero new`, but the synthesiser would win on a clean clone.
// Keep this single-source: only the synthesisers write these two
// files.
static SPIN_FILE_SPECS: &[AdapterFileSpec] = &[
    AdapterFileSpec {
        template: "spin_Cargo_toml",
        output: "Cargo.toml",
    },
    AdapterFileSpec {
        template: "spin_src_lib_rs",
        output: "src/lib.rs",
    },
];

static SPIN_TEMPLATE_REGISTRATIONS: &[TemplateRegistration] = &[
    TemplateRegistration {
        name: "spin_Cargo_toml",
        contents: include_str!("templates/Cargo.toml.hbs"),
    },
    TemplateRegistration {
        name: "spin_src_lib_rs",
        contents: include_str!("templates/src/lib.rs.hbs"),
    },
];

const SPIN_INSTALL_HINT: &str = "install the Spin CLI (https://spinframework.dev/) and try again";

struct SpinCliAdapter;

#[expect(
    clippy::missing_trait_methods,
    reason = "inherit the pinned deployment default and unsupported client-identity validation default"
)]
impl Adapter for SpinCliAdapter {
    fn capability(&self, capability: Capability) -> CapabilitySupport {
        match capability {
            Capability::IngressAdmission
            | Capability::OutboundBatchCompletionOrder
            | Capability::OutboundBatchSlotIsolation
            | Capability::OutboundCacheBypass
            | Capability::OutboundFailureDiagnostics
            | Capability::OutboundHttp
            | Capability::OutboundRedirectFollowing => CapabilitySupport::Native,
            Capability::BufferedResponseContentLength
            | Capability::ConfigReadDeadlines
            | Capability::InboundReadDeadlines
            | Capability::IngressAdmissionAbort
            | Capability::LazyStreamedResponsePassthrough
            | Capability::OutboundBatchCancellation
            | Capability::OutboundConnectTimeout
            | Capability::OutboundDeadlines
            | Capability::OutboundFlexiblePhaseBudget
            | Capability::OutboundHeaderFidelity
            | Capability::ResponseEgressAbort
            | Capability::ResponseEgressBackpressure
            | Capability::ResponseEgressCompletion
            | Capability::ResponseWriteDeadlines
            | Capability::StreamedUploadDeadlines => CapabilitySupport::BestEffort,
            Capability::AfterResponseTasks
            | Capability::ConfigReadAllocationBounds
            | Capability::OutboundAuthorityOverride
            | Capability::OutboundCompleteResourceAccounting
            | Capability::RawIngressFramingValidation
            | Capability::RawIngressHeadLimits
            | _ => CapabilitySupport::Unsupported,
        }
    }

    fn platform_metadata(&self) -> PlatformMetadata {
        crate::SPIN_PLATFORM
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
                "spin adapter does not support pinned target action {action:?}"
            ));
        }
        let manifest = target
            .platform_manifest()
            .map_or_else(|| target.app_root().join("spin.toml"), Path::to_path_buf);
        if !manifest.is_file() {
            return Err(format!(
                "pinned spin manifest {} is not a regular file",
                manifest.display()
            ));
        }
        let exec = AdapterExecContext::from_target(target).with_adapter_manifest(&manifest);
        self.execute(action, args, &exec)
    }

    fn manifest_option_fields(&self) -> &'static [&'static str] {
        &["allowed_outbound_hosts", "cloud"]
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

    fn execute(
        &self,
        action: AdapterAction,
        args: &[String],
        ctx: &AdapterExecContext<'_>,
    ) -> Result<ActionOutcome, String> {
        match action {
            // `spin cloud {login|logout|info}` is the native sign-in
            // surface for Fermyon Cloud. EdgeZero stores no
            // credentials — this is a thin shell-out.
            AdapterAction::AuthLogin => {
                run_native_cli("spin", &["cloud", "login"], SPIN_INSTALL_HINT)
                    .map(|()| ActionOutcome::Empty)
            }
            AdapterAction::AuthLogout => {
                run_native_cli("spin", &["cloud", "logout"], SPIN_INSTALL_HINT)
                    .map(|()| ActionOutcome::Empty)
            }
            AdapterAction::AuthStatus => {
                native_auth_status("spin", &["cloud", "info"], SPIN_INSTALL_HINT)
                    .map(ActionOutcome::AuthStatus)
            }
            AdapterAction::Build => {
                let artifact = run::build(args, ctx)?;
                log::info!("[edgezero] Spin build complete -> {}", artifact.display());
                Ok(ActionOutcome::Build(BuildOutcome {
                    artifact: Some(artifact),
                }))
            }
            AdapterAction::Deploy => run::deploy(args, ctx).map(|()| ActionOutcome::Empty),
            AdapterAction::Serve => run::serve(args, ctx).map(|()| ActionOutcome::Empty),
            // The Fastly staging lifecycle is Fastly-only.
            AdapterAction::DeployStaging
            | AdapterAction::EmitVersion
            | AdapterAction::Healthcheck
            | AdapterAction::Rollback => Err(format!(
                "spin adapter does not support the Fastly staging lifecycle action {action:?}"
            )),
            other => Err(format!("spin adapter does not support {other:?}")),
        }
    }

    // Spin has no cloud identifiers to persist across provisions —
    // Fermyon Cloud addresses apps by name, not by opaque id.
    #[inline]
    fn deployed_fields(&self) -> &'static [&'static str] {
        &[]
    }

    // KV-backed config dropped Spin's `^[a-z][a-z0-9]*(_[a-z][a-z0-9]*)*$`
    // key rule and the config-vs-secret collision check. No adapter-
    // specific check applies to raw config keys.
    #[inline]
    fn validate_app_config_keys(&self, _keys: &[&str]) -> Result<(), String> {
        Ok(())
    }

    fn merged_id_kinds(&self) -> &'static [&'static str] {
        // Both KV and Config back to `spin_sdk::key_value::Store` via
        // the same `provision` path; declaring the same logical id
        // under both kinds resolves to one underlying store with
        // silent write-collisions. CLI validate rejects.
        &["kv", "config"]
    }

    fn local_layout(
        &self,
        context: &AdapterLocalContext<'_>,
    ) -> Result<AdapterLocalLayout, String> {
        let manifest = context.manifest().unwrap_or("spin.toml");
        let parent = Path::new(manifest)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        let layout = AdapterLocalLayout::new_with_kind(manifest, LocalArtifactKind::SensitiveToml)
            .with_artifact(
                parent.join("runtime-config.toml"),
                LocalArtifactKind::SensitiveToml,
            )
            .with_artifact(parent.join(".env"), LocalArtifactKind::Env);
        Ok(if context.manifest().is_some() {
            layout.with_serve_env(parent.join(".env"))
        } else {
            layout
        })
    }

    fn name(&self) -> &'static str {
        "spin"
    }

    fn provision(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        component_selector: Option<&str>,
        stores: &ProvisionStores<'_>,
        _deployed: Option<&AdapterDeployedState>,
        mode: ProvisionMode,
        dry_run: bool,
    ) -> Result<ProvisionOutcome, String> {
        match mode {
            ProvisionMode::Cloud => {}
            ProvisionMode::Local => {
                return provision_local::provision(
                    manifest_root,
                    adapter_manifest_path,
                    component_selector,
                    stores,
                    dry_run,
                );
            }
            // ProvisionMode is #[non_exhaustive]; explicit error so a
            // future mode variant doesn't quietly fall into the cloud
            // arm below.
            other => {
                return Err(format!(
                    "spin adapter does not implement provision mode {other:?}"
                ));
            }
        }
        //: spin provision is pure spin.toml editing — no
        // shell-out (Spin KV stores are provisioned by the Spin
        // runtime / Fermyon at deploy). For each declared KV id
        // AND each declared CONFIG id (KV-backed now
        // of the spin-kv-config plan), append the env-resolved
        // platform label to the component's `key_value_stores`
        // array. Secret variables are manually declared by the
        // developer in spin.toml -- secrets stay on Spin
        // variables for the platform's `secret = true` flagging.
        let Some(rel) = adapter_manifest_path else {
            return Err(
                "[adapters.spin.adapter].manifest must point at spin.toml for provision".to_owned(),
            );
        };
        let spin_path = manifest_root.join(rel);

        let mut entries = Vec::new();
        // Resolve the component once if either KV or config has
        // anything to provision.
        let needs_component = !stores.kv.is_empty() || !stores.config.is_empty();
        if needs_component {
            let lock = (!dry_run)
                .then(|| ManifestLock::acquire(&spin_path))
                .transpose()?;
            let target = lock.as_ref().map_or(&*spin_path, ManifestLock::target);
            let component_id = resolve_spin_component(target, component_selector)?;
            for (kind, store_kind, store) in stores
                .kv
                .iter()
                .map(|store| ("KV", StoreKind::Kv, store))
                .chain(
                    stores
                        .config
                        .iter()
                        .map(|store| ("config", StoreKind::Config, store)),
                )
            {
                let logical = store.logical.as_str();
                // The label the runtime opens is what
                // `EDGEZERO__STORES__<KIND>__<LOGICAL>__NAME`
                // resolves to (default = the logical id). Provision
                // writes the PLATFORM label into
                // `[component.X].key_value_stores` so that both the
                // KV runtime lookup AND the KV-backed config
                // runtime lookup match.
                let label = store.platform.as_str();
                if dry_run {
                    entries.push(ProvisionEntry::for_store(ProvisionAction::WouldCreate, store_kind, store, format!(
                        "would ensure {kind} label `{label}` (logical id `{logical}`) is in [component.{component_id}].key_value_stores in {}",
                        spin_path.display()
                    )));
                    continue;
                }
                let added = ensure_kv_label_in_component(target, &component_id, label)?;
                if added {
                    entries.push(ProvisionEntry::for_store(ProvisionAction::Created, store_kind, store, format!(
                        "added {kind} label `{label}` (logical id `{logical}`) to [component.{component_id}].key_value_stores in {}",
                        spin_path.display()
                    )));
                } else {
                    entries.push(ProvisionEntry::for_store(ProvisionAction::AlreadyPresent, store_kind, store, format!(
                        "{kind} label `{label}` (logical id `{logical}`) already present in [component.{component_id}].key_value_stores in {}; skipping",
                        spin_path.display()
                    )));
                }
            }
        }
        for store in stores.secrets {
            let logical = store.logical.as_str();
            let platform = store.platform.as_str();
            entries.push(ProvisionEntry::for_store(ProvisionAction::NotApplicable, StoreKind::Secrets, store, format!(
                "spin secret id `{logical}` (platform name `{platform}`) requires manual `[variables].* secret = true` + `[component.*.variables].*` declarations in spin.toml; nothing to do here"
            )));
        }
        if entries.is_empty() {
            entries.push(ProvisionEntry::note(
                "spin has no declared stores to provision".to_owned(),
            ));
        }
        Ok(ProvisionOutcome::from_entries(entries))
    }

    fn provision_typed(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        component_selector: Option<&str>,
        typed_secrets: &[TypedSecretEntry<'_>],
        mode: ProvisionMode,
        dry_run: bool,
    ) -> Result<ProvisionOutcome, String> {
        // Cloud mode is a no-op: Fermyon Cloud manages secret variables
        // through its own dashboard / `spin cloud variable set` CLI, so
        // there is nothing for the CLI to write from typed metadata.
        if !matches!(mode, ProvisionMode::Local) {
            return Ok(ProvisionOutcome::default());
        }
        self.validate_typed_secrets(typed_secrets)?;
        provision_local::provision_typed(
            manifest_root,
            adapter_manifest_path,
            component_selector,
            typed_secrets,
            dry_run,
        )
    }

    fn push_config_entries(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        store: &ResolvedStoreId,
        entries: &[(String, String)],
        push_ctx: &AdapterPushContext<'_>,
        dry_run: bool,
    ) -> Result<Vec<String>, String> {
        push_local::dispatch_push(
            manifest_root,
            adapter_manifest_path,
            store,
            entries,
            push_ctx,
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
        push_ctx: &AdapterPushContext<'_>,
        dry_run: bool,
    ) -> Result<Vec<String>, String> {
        // `--local` lives in `push_ctx.local`. `dispatch_push` honours
        // it by suppressing the Fermyon Cloud auto-detect so the
        // operator can force a SQLite-direct write even when the
        // manifest's deploy command shells to `spin deploy`.
        push_local::dispatch_push(
            manifest_root,
            adapter_manifest_path,
            store,
            entries,
            push_ctx,
            dry_run,
        )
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
        // Four-branch dispatch mirroring `dispatch_push`:
        //
        // 1. `push_ctx.local` → delegate to `read_config_entry_local`
        //    (SQLite-direct, same as the `--local` write path).
        // 2. Explicit cloud target → `Unsupported`.
        //    Fermyon Cloud's `spin cloud key-value list` enumerates
        //    STORES, not keys; there is no stable per-key get CLI in
        //    v1 (8.3 / 9.4 of the spec). NO shell-out.
        // 3. `runtime-config.toml` declares a non-`spin` backend
        //    (Redis / AzureCosmos / Unknown) → error naming the backend
        //    and pointing at its native CLI, matching the writer at
        //    `cli.rs:639-650`.
        // 4. Default / `type = "spin"` → SQLite-direct read.
        //
        // Errors from `runtime_config::read` and from
        // `verify_label_declared` are PROPAGATED (not swallowed with
        // `.ok()`). Silently falling through on a malformed
        // runtime-config would let `config diff` report a result on a
        // tree where the writer would have errored hard.
        if push_ctx.local {
            return self.read_config_entry_local(
                manifest_root,
                adapter_manifest_path,
                component_selector,
                store,
                key,
                push_ctx,
            );
        }

        let spin_manifest_path = adapter_manifest_path
            .map(|rel| manifest_root.join(rel))
            .ok_or_else(|| {
                "[adapters.spin.adapter].manifest must point at spin.toml for config diff"
                    .to_owned()
            })?;
        let spin_manifest_dir = spin_manifest_path.parent().unwrap_or(manifest_root);
        let crate_root = cli_support::read_adapter_crate_root(manifest_root, adapter_manifest_path)
            .unwrap_or_else(|| spin_manifest_dir.to_path_buf());
        let runtime_config_path = push_ctx.runtime_config_path.map_or_else(
            || spin_manifest_dir.join("runtime-config.toml"),
            Path::to_path_buf,
        );
        let runtime_config_dir = runtime_config_path.parent().unwrap_or(spin_manifest_dir);
        let platform = store.platform.as_str();

        // Branch 2: explicitly selected Fermyon Cloud.
        if push_cloud::push_targets_fermyon_cloud(push_ctx) {
            return Ok(ReadConfigEntry::Unsupported(
                "Spin Cloud key-value CLI exposes no `get`; remote read-back unsupported in v1",
            ));
        }

        // Branches 3 + 4: parse runtime-config, propagating parse errors,
        // then dispatch on backend type.
        let parsed = runtime_config::read(&runtime_config_path)?;
        push_local::verify_label_declared(platform, &parsed, &runtime_config_path)?;
        let backend = parsed.key_value_stores.get(platform);
        match backend {
            Some(runtime_config::KeyValueBackend::Redis) => Err(format!(
                "store `{platform}` is backed by `type = \"redis\"` in {0}; \
                 use `redis-cli -u <url from {0}> GET <key>` to read entries from this store. \
                 edgezero does not read from redis backends.",
                runtime_config_path.display()
            )),
            Some(runtime_config::KeyValueBackend::AzureCosmos) => Err(format!(
                "store `{platform}` is backed by `type = \"azure_cosmos\"` in {}; \
                 use the Azure CosmosDB CLI to read this store. \
                 edgezero does not read from azure_cosmos backends.",
                runtime_config_path.display()
            )),
            Some(runtime_config::KeyValueBackend::Unknown { type_name }) => Err(format!(
                "store `{platform}` is backed by an unrecognised type `{type_name}` in {}; \
                 edgezero only reads from `type = \"spin\"` (SQLite) backends.",
                runtime_config_path.display()
            )),
            // Branch 4: `type = "spin"` or missing stanza (default).
            Some(runtime_config::KeyValueBackend::Spin { path }) => {
                let db_path = push_local::resolve_sqlite_path_guarded(
                    &crate_root,
                    spin_manifest_dir,
                    runtime_config_dir,
                    path.as_deref(),
                )?;
                push_local::read_sqlite_entry(&db_path, platform, key)
            }
            None => {
                let db_path = push_local::resolve_sqlite_path_guarded(
                    &crate_root,
                    spin_manifest_dir,
                    runtime_config_dir,
                    None,
                )?;
                push_local::read_sqlite_entry(&db_path, platform, key)
            }
        }
    }

    fn read_config_entry_local(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        store: &ResolvedStoreId,
        key: &str,
        push_ctx: &AdapterPushContext<'_>,
    ) -> Result<ReadConfigEntry, String> {
        // Branch 1: `--local` forces SQLite-direct regardless of the
        // runtime-config backend type or the Fermyon Cloud auto-detect.
        // Mirrors the write path at `dispatch_push` branch 1 (cli.rs:572).
        //
        // We still enforce that any non-`default` label is declared in
        // `runtime-config.toml` (same invariant as the writer) so the
        // read path can't silently succeed on a tree where `spin up`
        // would error with "unknown key_value_stores label X".
        //
        // An explicit `--runtime-config <path>` is honoured for path
        // resolution; the backend `type` is ignored (SQLite is always
        // the target for `--local`).
        let spin_manifest_path = adapter_manifest_path
            .map(|rel| manifest_root.join(rel))
            .ok_or_else(|| {
                "[adapters.spin.adapter].manifest must point at spin.toml for config diff --local"
                    .to_owned()
            })?;
        let spin_manifest_dir = spin_manifest_path.parent().unwrap_or(manifest_root);
        let crate_root = cli_support::read_adapter_crate_root(manifest_root, adapter_manifest_path)
            .unwrap_or_else(|| spin_manifest_dir.to_path_buf());
        let runtime_config_path = push_ctx.runtime_config_path.map_or_else(
            || spin_manifest_dir.join("runtime-config.toml"),
            Path::to_path_buf,
        );
        let runtime_config_dir = runtime_config_path.parent().unwrap_or(spin_manifest_dir);
        let platform = store.platform.as_str();

        // Parse runtime-config (propagating errors).
        let parsed = runtime_config::read(&runtime_config_path)?;
        push_local::verify_label_declared(platform, &parsed, &runtime_config_path)?;

        // Resolve the SQLite path via the SAME backend check the write
        // path uses: `type = "spin"` (honouring an explicit `path`) or an
        // undeclared label reads SQLite; a Redis/Azure/unknown backend is
        // REFUSED. Reading default SQLite for a non-SQLite label would
        // diff stale local data against the wrong backend and report a
        // false equality or false change.
        let explicit_path = push_local::local_sqlite_path(
            parsed.key_value_stores.get(platform),
            platform,
            store.logical.as_str(),
        )?;
        let db_path = push_local::resolve_sqlite_path_guarded(
            &crate_root,
            spin_manifest_dir,
            runtime_config_dir,
            explicit_path,
        )?;
        push_local::read_sqlite_entry(&db_path, platform, key)
    }

    // Spin config lives in KV (one value per key, no chunk fan-out), so there
    // are no orphaned chunk entries to reclaim -- inherit the trait's "not
    // implemented" default (spelled out for the `missing_trait_methods` lint).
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
        //: Multi for KV AND Config (both label-backed via the
        // Spin KV API now of the spin-kv-config plan).
        // Single for Secrets (still flat-variable namespace).
        &["secrets"]
    }

    fn synthesise_baseline_manifest(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        adapter_crate_path: Option<&str>,
        component_selector: Option<&str>,
        app_name: &str,
        _deployed: Option<&AdapterDeployedState>,
        allowed_outbound_hosts: &[String],
    ) -> Result<Vec<(PathBuf, String)>, String> {
        let spin_rel =
            adapter_manifest_path.map_or_else(|| PathBuf::from("spin.toml"), PathBuf::from);
        // runtime-config.toml sits next to spin.toml so a nested
        // `adapter_manifest_path` (e.g. `crates/spin/spin.toml`)
        // places runtime-config.toml at
        // `crates/spin/runtime-config.toml`. When `spin_rel` has no
        // parent (bare `spin.toml`), fall back to the workspace root.
        let rc_rel = spin_rel
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(
                || PathBuf::from("runtime-config.toml"),
                |parent| parent.join("runtime-config.toml"),
            );
        // Prefer the ACTUAL adapter crate name so the emitted wasm source
        // path names the artifact Cargo actually builds. The authoritative
        // source is the declared `[adapters.spin.adapter].crate` (e.g.
        // `crates/spin-server` → `spin_server.wasm`); fall back to the
        // ancestor `Cargo.toml` search, then the scaffold convention.
        // (An ancestor search alone could pick a nested package sitting
        // between the manifest and the intended crate root.)
        let derived_crate_name =
            match cli_support::read_crate_name_at(manifest_root, adapter_crate_path)? {
                Some(name) => name,
                None => cli_support::read_adapter_crate_name(manifest_root, adapter_manifest_path)
                    .unwrap_or_else(|| {
                        if app_name.is_empty() {
                            "app-adapter-spin".to_owned()
                        } else {
                            format!("{app_name}-adapter-spin")
                        }
                    }),
            };
        // `synthesise_spin_toml` needs the manifest's relative path
        // so it can compute the correct `../` prefix from
        // `[component.<id>].source` back to the workspace `target/`
        // dir. A hard-coded `../../target/...`,
        // which mispointed for anything but the scaffold-convention
        // `crates/<crate>/spin.toml` layout (2-deep). Nested paths
        // like `crates/spin-server/config/spin.toml` (3-deep) need
        // `../../../target/...`.
        let inferred_component = derived_crate_name.replace('_', "-").to_ascii_lowercase();
        let selected_component = component_selector.unwrap_or(&inferred_component);
        validate_component_id(selected_component)?;
        let spin_toml_body = run::synthesise_spin_toml(
            &derived_crate_name,
            Some(selected_component),
            &spin_rel,
            allowed_outbound_hosts,
        );
        Ok(vec![
            (spin_rel, spin_toml_body),
            (rc_rel, run::synthesise_runtime_config_toml()),
        ])
    }

    fn validate_adapter_manifest(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        component_selector: Option<&str>,
        allow_component_refresh: bool,
    ) -> Result<(), String> {
        // check 3: spin.toml must exist and either declare
        // exactly one `[component.*]` or carry an explicit selector
        // that matches one of the declared ids.
        let Some(rel) = adapter_manifest_path else {
            return Err(
                "[adapters.spin.adapter].manifest must point at spin.toml for Spin component discovery".to_owned()
            );
        };
        let spin_path = manifest_root.join(rel);
        let raw = fs::read_to_string(&spin_path).map_err(|err| {
            format!(
                "failed to read spin manifest at {}: {err}",
                spin_path.display()
            )
        })?;
        let parsed: toml::Value = toml::from_str(&raw).map_err(|_err| {
            format!(
                "failed to parse {} (parse details redacted)",
                spin_path.display()
            )
        })?;
        // The `toml` crate parse above can't distinguish an inline
        // `[component]` table from a standard one, but provision CAN only
        // edit standard tables. Reject inline/scalar component tables here
        // too (via the same helper provision uses) so validation and
        // provision agree instead of validation passing what provision
        // then rejects.
        let edit_doc = provision_local::parse_local_toml(&raw, &spin_path)?;
        provision_local::reject_inline_component_tables(&edit_doc, &spin_path)?;
        let component_ids = collect_spin_component_ids(&parsed);
        validate_component_selection(&component_ids, component_selector, allow_component_refresh)?;

        if component_ids.is_empty() {
            return Err(format!(
                "{}: no [component.*] declarations found",
                spin_path.display()
            ));
        }

        if let Some(selector) = component_selector {
            if component_ids.iter().any(|id| id == selector) {
                return Ok(());
            }
            // Single-component refresh: on the PROVISION pre-flight
            // (`allow_component_refresh`), the operator changed the
            // selector out of phase with the already-synthesised
            // spin.toml, and provision renames the sole component to
            // the new selector -- so this transient mismatch is
            // recoverable and must not block provision. `config
            // validate` (allow_component_refresh = false) stays strict
            // and reports it. Ambiguous multi-component mismatches are
            // always an error.
            if allow_component_refresh && component_ids.len() == 1 {
                return Ok(());
            }
            return Err(format!(
                "[adapters.spin.adapter].component = {:?} is not declared in {} (available: {}); with multiple components provision cannot infer which to rename -- add a `[component.{selector}]` block or point the selector at an existing id",
                selector,
                spin_path.display(),
                component_ids.join(", ")
            ));
        }

        if component_ids.len() == 1 {
            return Ok(());
        }
        Err(format!(
            "{} declares {} components ({}) but [adapters.spin.adapter].component is unset; set one explicitly",
            spin_path.display(),
            component_ids.len(),
            component_ids.join(", ")
        ))
    }

    fn validate_typed_secrets(&self, entries: &[TypedSecretEntry<'_>]) -> Result<(), String> {
        use std::collections::HashMap;
        // KV-backed config no longer shares Spin's flat
        // variable namespace, so config keys are NOT considered here
        // (and the trait dropped the parameter) — config
        // can use arbitrary UTF-8 keys without colliding with
        // `#[secret]` values. Secrets still resolve through
        // `spin_sdk::variables`, so two checks remain:
        //   1. each `#[secret]` value canonicalises (lowercase, no
        //      `.→__` — secrets don't get translated at runtime)
        //      to a valid Spin variable name, so invalid chars
        //      (dashes, digit-first) fail validation rather than
        //      at runtime with an opaque `InvalidName`;
        //   2. no two `#[secret]` values collapse to the same
        //      lowercased Spin variable, since Spin's flat
        //      namespace cannot disambiguate them.
        // Map lowercased-Spin-variable → original field name. When a
        // second entry collapses to the same name, the existing entry
        // tells us which field already claimed it.
        let mut seen: HashMap<String, &str> = HashMap::with_capacity(entries.len());
        for entry in entries {
            let spin_var = entry.key_value.to_ascii_lowercase();
            if !is_valid_spin_key(&spin_var) {
                let reason = spin_key_rule_violation(&spin_var);
                return Err(format!(
                    "`#[secret]` field `{field}` does not reference a valid Spin variable name. {reason}. Pick a secret reference that conforms; its value is redacted.",
                    field = entry.field_name,
                ));
            }
            if let Some(prev_field) = seen.insert(spin_var.clone(), entry.field_name.as_str()) {
                return Err(format!(
                    "`#[secret]` fields `{prev_field}` and `{this_field}` reference the same Spin variable after lowercasing; Spin's flat variable namespace cannot disambiguate them. Pick distinct secret references; their values are redacted.",
                    this_field = entry.field_name,
                ));
            }
        }
        Ok(())
    }
}

fn is_valid_spin_key(key: &str) -> bool {
    key.split('_').all(|word| {
        let mut chars = word.chars();
        chars.next().is_some_and(|first| first.is_ascii_lowercase())
            && chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
    })
}

/// Return a per-failure-mode diagnostic for a key that failed
/// `is_valid_spin_key`. Spin's variable-name rule
/// (`^[a-z][a-z0-9]*(_[a-z][a-z0-9]*)*$`) is one regex but the operator usually
/// wants to know WHICH bit they broke: digit-leading, uppercase,
/// or stray punctuation. Returns a short phrase to splice into
/// the caller's full error.
fn spin_key_rule_violation(key: &str) -> &'static str {
    // Callers only invoke this AFTER `is_valid_spin_key` returned
    // false; in production the per-char branches below exhaust the
    // failure modes and the catch-all at the bottom is unreachable.
    // It's kept defensively so a future regex tweak (e.g. allowing
    // a new char class) doesn't crash the diagnostic helper with
    // an unreachable!() before the caller can produce its error.
    //
    // Reachability notes for the per-mode branches:
    // - `push_config_entries` translates keys via
    //   `translate_key_for_spin` (which lowercases) BEFORE this
    //   call, so the uppercase-first branch is unreachable from
    //   that site. It IS reachable from `validate_app_config_keys`
    //   and `validate_typed_secrets`, which check raw user input.
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return "Spin variable names must not be empty";
    };
    if first.is_ascii_digit() {
        return "Spin variable names must start with a lowercase letter, not a digit";
    }
    if first.is_ascii_uppercase() {
        return "Spin variable names must be lowercase (uppercase letters are not allowed)";
    }
    if !first.is_ascii_lowercase() {
        return "Spin variable names must start with a lowercase ASCII letter";
    }
    for ch in chars {
        if ch.is_ascii_uppercase() {
            return "Spin variable names must be lowercase (uppercase letters are not allowed)";
        }
        if !(ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_') {
            return "Spin variable names may only contain lowercase letters, digits, and underscores";
        }
    }
    if key
        .split('_')
        .skip(1)
        .any(|word| !word.starts_with(|ch: char| ch.is_ascii_lowercase()))
    {
        return "Spin variable names require a lowercase letter after each underscore";
    }
    debug_assert!(
        false,
        "spin_key_rule_violation called with key `{key}` that satisfies the regex; check is_valid_spin_key + caller agreement"
    );
    "Spin variable names must match `^[a-z][a-z0-9]*(_[a-z][a-z0-9]*)*$`"
}

fn validate_component_id(id: &str) -> Result<(), String> {
    let valid = id.split('-').all(|word| {
        word.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && word.bytes().all(|byte| byte.is_ascii_alphanumeric())
            && (word == word.to_ascii_lowercase() || word == word.to_ascii_uppercase())
    });
    if valid {
        Ok(())
    } else {
        Err(format!(
            "invalid Spin component ID {id:?}: use hyphen-separated ASCII words, each starting with a letter and using uniform letter case; set a valid [adapters.spin.adapter].component explicitly"
        ))
    }
}

fn validate_component_selection(
    ids: &[String],
    selector: Option<&str>,
    refresh: bool,
) -> Result<(), String> {
    if let Some(selected) = selector {
        validate_component_id(selected)?;
        if refresh && ids.len() == 1 {
            return Ok(());
        }
    }
    for id in ids {
        validate_component_id(id)?;
    }
    Ok(())
}

fn collect_spin_component_ids(parsed: &toml::Value) -> Vec<String> {
    parsed
        .as_table()
        .and_then(|root| root.get("component"))
        .and_then(toml::Value::as_table)
        .map_or_default(|components| components.keys().cloned().collect())
}

/// Resolve which `[component.<id>]` table `provision` should
/// write into. Mirrors the rule used by `validate_adapter_manifest`:
/// single-component spin.toml resolves implicitly,
/// multi-component requires an explicit `component = "..."` in
/// `[adapters.spin.adapter]`, and a selector that doesn't match
/// any declared id is an error.
fn resolve_spin_component(
    spin_path: &Path,
    component_selector: Option<&str>,
) -> Result<String, String> {
    let raw = fs::read_to_string(spin_path).map_err(|err| {
        format!(
            "failed to read spin manifest at {}: {err}",
            spin_path.display()
        )
    })?;
    let parsed: toml::Value = toml::from_str(&raw).map_err(|_err| {
        format!(
            "failed to parse {} (parse details redacted)",
            spin_path.display()
        )
    })?;
    let component_ids = collect_spin_component_ids(&parsed);
    validate_component_selection(&component_ids, component_selector, false)?;

    if component_ids.is_empty() {
        return Err(format!(
            "{}: no [component.*] declarations found",
            spin_path.display()
        ));
    }
    if let Some(selector) = component_selector {
        if component_ids.iter().any(|id| id == selector) {
            return Ok(selector.to_owned());
        }
        return Err(format!(
            "[adapters.spin.adapter].component = {:?} is not declared in {} (available: {})",
            selector,
            spin_path.display(),
            component_ids.join(", ")
        ));
    }
    if component_ids.len() == 1 {
        return Ok(component_ids.into_iter().next().unwrap_or_default());
    }
    Err(format!(
        "{} declares {} components ({}) but [adapters.spin.adapter].component is unset; set one explicitly",
        spin_path.display(),
        component_ids.len(),
        component_ids.join(", ")
    ))
}

/// Ensure `label` appears in `[component.<component_id>]`'s
/// `key_value_stores = [...]` array. Creates the array if absent.
/// Returns `Ok(true)` if the label was newly added, `Ok(false)` if
/// it was already there (idempotent across re-runs). Preserves the
/// rest of the spin manifest, including formatting and comments.
/// `spin_path` is a [`ManifestLock::target`] whose lock the caller holds.
fn ensure_kv_label_in_component(
    spin_path: &Path,
    component_id: &str,
    label: &str,
) -> Result<bool, String> {
    use toml_edit::{Array, DocumentMut, Value, value};

    let raw = fs::read_to_string(spin_path)
        .map_err(|err| format!("failed to read {}: {err}", spin_path.display()))?;
    let mut doc: DocumentMut = raw.parse().map_err(|_err| {
        format!(
            "failed to parse {} (parse details redacted)",
            spin_path.display()
        )
    })?;

    let component_root = doc.get_mut("component").ok_or_else(|| {
        format!(
            "{}: [component.*] tables expected but `component` key missing",
            spin_path.display()
        )
    })?;
    let component_tbl = component_root
        .as_table_mut()
        .ok_or_else(|| format!("{}: `component` is not a table", spin_path.display()))?;
    let target = component_tbl.get_mut(component_id).ok_or_else(|| {
        format!(
            "{}: [component.{component_id}] is not declared",
            spin_path.display()
        )
    })?;
    let target_tbl = target.as_table_mut().ok_or_else(|| {
        format!(
            "{}: [component.{component_id}] is not a table",
            spin_path.display()
        )
    })?;

    let entry = target_tbl
        .entry("key_value_stores")
        .or_insert_with(|| value(Array::new()));
    let arr = entry
        .as_value_mut()
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            format!(
                "{}: [component.{component_id}].key_value_stores is not an array",
                spin_path.display()
            )
        })?;

    if arr.iter().any(|item| item.as_str() == Some(label)) {
        return Ok(false);
    }
    arr.push(label);

    atomically_replace_file(spin_path, &raw, &doc.to_string())?;
    Ok(true)
}

#[inline]
pub fn register() {
    register_adapter(&SPIN_ADAPTER);
    register_adapter_blueprint(&SPIN_BLUEPRINT);
}

#[ctor(unsafe)]
fn register_ctor() {
    register();
}

/// Process-wide mutex used by tests across `cli` submodules to
/// serialise mutations of the process environment (PATH prepend +
/// arbitrary env vars). Parallel test threads share process env, so
/// any test touching it must hold this guard. Sharing a single
/// mutex across `provision_local::tests` and `push_cloud::tests`
/// prevents PATH races between those suites.
#[cfg(test)]
pub(super) fn env_mutation_guard() -> &'static Mutex<()> {
    env_lock()
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use tempfile::tempdir;

    #[test]
    fn secret_validation_errors_redact_original_and_normalized_values() {
        for entries in [
            vec![TypedSecretEntry::new(
                "default",
                "credential",
                "Private-Canary",
            )],
            vec![
                TypedSecretEntry::new("default", "first", "Private_Canary"),
                TypedSecretEntry::new("default", "second", "private_canary"),
            ],
        ] {
            let err = SpinCliAdapter.validate_typed_secrets(&entries).unwrap_err();
            for entry in &entries {
                assert!(
                    !err.contains(entry.key_value),
                    "raw reference leaked: {err}"
                );
                assert!(
                    !err.contains(&entry.key_value.to_ascii_lowercase()),
                    "normalized reference leaked: {err}"
                );
                assert!(
                    err.contains(entry.field_name.as_str()),
                    "missing field: {err}"
                );
            }
        }
    }

    #[test]
    fn spin_blueprint_build_pins_target_dir_to_conventional_source() {
        // The generated `commands.build` must pin `--target-dir target` so a
        // custom `CARGO_TARGET_DIR` can't leave `spin.toml`'s `source`
        // pointing at a stale conventional artifact after a build.
        assert!(
            SPIN_BLUEPRINT
                .commands
                .build
                .contains("--target-dir target"),
            "spin build command must pin the conventional target dir: {}",
            SPIN_BLUEPRINT.commands.build
        );
    }

    // Shared fixture names. Pinning these as consts (instead of
    // inline `"sessions"` / `"app_config"` / `"demo"` per call site)
    // keeps the setup-vs-assertion pair in sync -- a typo in one
    // place no longer silently divorces from the other, because both
    // reference the same const. Also names the intent: these are the
    // LOGICAL store ids + spin component id the adapter operates on,
    // not arbitrary strings.
    const TEST_KV_ID: &str = "sessions";
    const TEST_COMPONENT_ID: &str = "demo";

    #[test]
    fn synthesized_component_id_is_independent_of_cargo_artifact_name() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname='spin_server'\n",
        )
        .unwrap();
        let files = SpinCliAdapter
            .synthesise_baseline_manifest(
                dir.path(),
                Some("spin.toml"),
                Some("."),
                None,
                "demo",
                None,
                &[],
            )
            .unwrap();
        let (_, body) = files
            .iter()
            .find(|(path, _)| path == Path::new("spin.toml"))
            .unwrap();
        let doc: toml::Value = toml::from_str(body).unwrap();
        assert!(doc["component"].get("spin-server").is_some(), "{body}");
        assert!(
            doc["component"]["spin-server"]["source"]
                .as_str()
                .unwrap()
                .ends_with("spin_server.wasm")
        );
        assert_eq!(
            doc["trigger"]["http"][0]["component"].as_str(),
            Some("spin-server")
        );
    }

    #[test]
    fn synthesis_and_validation_reject_invalid_spin_component_ids() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("Cargo.toml"), "[package]\nname='server'\n").unwrap();
        for id in [
            "spin_server",
            "Spin-Server",
            "server--worker",
            "server-7",
            "7server",
            "",
        ] {
            SpinCliAdapter
                .synthesise_baseline_manifest(
                    dir.path(),
                    Some("spin.toml"),
                    Some("."),
                    Some(id),
                    "demo",
                    None,
                    &[],
                )
                .expect_err("invalid explicit Spin ID must fail synthesis");
            let mut doc = toml_edit::DocumentMut::new();
            doc["component"][id]["source"] = toml_edit::value("server.wasm");
            fs::write(dir.path().join("spin.toml"), doc.to_string()).unwrap();
            SpinCliAdapter
                .validate_adapter_manifest(dir.path(), Some("spin.toml"), Some(id), false)
                .expect_err("TOML alone cannot validate a Spin identifier");
        }
    }

    #[test]
    fn valid_spin_selector_can_refresh_an_old_invalid_component() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("Cargo.toml"), "[package]\nname='server'\n").unwrap();
        for id in ["FOO-BAR", "FOO-bar", "URL-parser", "foo1-BAR2"] {
            let files = SpinCliAdapter
                .synthesise_baseline_manifest(
                    dir.path(),
                    Some("spin.toml"),
                    Some("."),
                    Some(id),
                    "demo",
                    None,
                    &[],
                )
                .unwrap();
            let (_, body) = files
                .iter()
                .find(|(path, _)| path == Path::new("spin.toml"))
                .unwrap();
            let doc: toml::Value = toml::from_str(body).unwrap();
            assert!(doc["component"].get(id).is_some());
        }
        fs::write(
            dir.path().join("spin.toml"),
            "[component.old_name]\nsource='server.wasm'\n",
        )
        .unwrap();
        fs::write(dir.path().join("runtime-config.toml"), "").unwrap();
        SpinCliAdapter
            .validate_adapter_manifest(dir.path(), Some("spin.toml"), Some("worker"), true)
            .unwrap();
        let config = [ResolvedStoreId::from_logical("settings")];
        let stores = ProvisionStores {
            config: &config,
            kv: &[],
            secrets: &[],
        };
        SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                Some("worker"),
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .unwrap();
        SpinCliAdapter
            .validate_adapter_manifest(dir.path(), Some("spin.toml"), Some("worker"), false)
            .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn local_sqlite_rejects_symlinks_after_runtime_config_parent_components() {
        use std::os::unix::fs::symlink;
        let cwd = env::current_dir().unwrap();
        let dir = tempfile::tempdir_in(&cwd).unwrap();
        let root = dir.path();
        let crate_root = root.join("crates/server");
        let outside = root.join("outside");
        fs::create_dir_all(&crate_root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(crate_root.join("Cargo.toml"), "[package]\nname='server'\n").unwrap();
        symlink(&outside, crate_root.join(".spin")).unwrap();
        let runtime_config = root.join("config/runtime-config.toml");
        fs::write(
            &runtime_config,
            "[key_value_store.settings]\ntype='spin'\npath='../crates/server/.spin/config.db'\n",
        )
        .unwrap();
        let relative_config = runtime_config.strip_prefix(&cwd).unwrap();
        let context = AdapterPushContext::new()
            .with_local(true)
            .with_runtime_config_path(relative_config);
        let store = ResolvedStoreId::new("settings", "settings");
        for dry_run in [true, false] {
            let error = SpinCliAdapter
                .push_config_entries_local(
                    root,
                    Some("crates/server/spin.toml"),
                    None,
                    &store,
                    &[("key".to_owned(), "value".to_owned())],
                    &context,
                    dry_run,
                )
                .expect_err("parent components must not skip the SQLite guard");
            assert!(error.contains("symlink"), "{error}");
            assert!(!outside.join("config.db").exists());
        }
        let Err(error) = SpinCliAdapter.read_config_entry_local(
            root,
            Some("crates/server/spin.toml"),
            None,
            &store,
            "key",
            &context,
        ) else {
            panic!("the read path must apply the same SQLite guard");
        };
        assert!(error.contains("symlink"), "{error}");
    }

    #[test]
    fn read_config_entry_local_rejects_non_sqlite_backend() {
        // The read/diff path must reject a Redis label the same way the
        // write path does, or a diff would read stale default-SQLite as
        // if it were the Redis backend's state.
        use edgezero_adapter::registry::{AdapterPushContext, ResolvedStoreId};
        let dir = tempdir().expect("tempdir");
        fs::write(
            dir.path().join("spin.toml"),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\n[[trigger.http]]\nroute = \"/...\"\ncomponent = \"demo\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        )
        .expect("write spin.toml");
        fs::write(
            dir.path().join("runtime-config.toml"),
            "[key_value_store.app_config]\ntype = \"redis\"\nurl = \"redis://:REDIS_PASSWORD_SENTINEL@localhost\"\n",
        )
        .expect("write runtime-config");
        let store = ResolvedStoreId::new("app_config".to_owned(), "app_config".to_owned());
        let ctx = AdapterPushContext::new().with_local(true);
        // `ReadConfigEntry` isn't `Debug`, so match rather than expect_err.
        let Err(err) = SpinCliAdapter.read_config_entry_local(
            dir.path(),
            Some("spin.toml"),
            None,
            &store,
            "greeting",
            &ctx,
        ) else {
            panic!("a redis backend must be refused on the read/diff path");
        };
        assert!(
            err.contains("redis") && err.contains("app_config"),
            "error names the backend and label: {err}"
        );
        assert!(!err.contains("REDIS_PASSWORD_SENTINEL"), "{err}");
        let Err(remote_err) = SpinCliAdapter.read_config_entry(
            dir.path(),
            Some("spin.toml"),
            None,
            &store,
            "greeting",
            &AdapterPushContext::new(),
        ) else {
            panic!("a redis backend must be refused on the non-local read path");
        };
        assert!(remote_err.contains("redis-cli"), "{remote_err}");
        assert!(
            !remote_err.contains("REDIS_PASSWORD_SENTINEL"),
            "{remote_err}"
        );
    }

    #[test]
    fn is_valid_spin_key_accepts_lowercase_with_digits_and_underscores() {
        assert!(is_valid_spin_key("foo"));
        assert!(is_valid_spin_key("foo_bar"));
        assert!(is_valid_spin_key("a1_b2"));
        assert!(is_valid_spin_key("a1b2"));
    }

    #[test]
    fn is_valid_spin_key_rejects_bad_starts_and_chars() {
        assert!(!is_valid_spin_key(""));
        assert!(!is_valid_spin_key("FOO"));
        assert!(!is_valid_spin_key("1foo"));
        assert!(!is_valid_spin_key("foo-bar"));
        assert!(!is_valid_spin_key("_foo"));
        for invalid in ["foo__bar", "token_2", "foo_"] {
            assert!(!is_valid_spin_key(invalid));
            assert!(spin_key_rule_violation(invalid).contains("underscore"));
        }
    }

    #[test]
    fn spin_key_rule_violation_picks_the_right_diagnostic_per_mode() {
        // Pin the exact diagnostic string per failure mode so a
        // future branch reorder can't pass these assertions by
        // accident (e.g. "lowercase" appears in two distinct return
        // values, so a substring-only check was too lax).
        assert_eq!(
            spin_key_rule_violation(""),
            "Spin variable names must not be empty"
        );
        assert_eq!(
            spin_key_rule_violation("1foo"),
            "Spin variable names must start with a lowercase letter, not a digit"
        );
        assert_eq!(
            spin_key_rule_violation("Foo"),
            "Spin variable names must be lowercase (uppercase letters are not allowed)"
        );
        assert_eq!(
            spin_key_rule_violation("foo-bar"),
            "Spin variable names may only contain lowercase letters, digits, and underscores"
        );
        assert_eq!(
            spin_key_rule_violation("fooBar"),
            "Spin variable names must be lowercase (uppercase letters are not allowed)"
        );
        // `_foo` starts with `_` -- not digit, not uppercase, not
        // lowercase ASCII letter. Falls through to the "must start
        // with a lowercase ASCII letter" branch.
        assert_eq!(
            spin_key_rule_violation("_foo"),
            "Spin variable names must start with a lowercase ASCII letter"
        );
    }

    #[test]
    fn validate_typed_secrets_passes_with_no_collision() {
        SpinCliAdapter
            .validate_typed_secrets(&[TypedSecretEntry::new(
                "default",
                "api_token",
                "demo_api_token",
            )])
            .expect("non-colliding inputs must pass");
    }

    /// `#[secret]` values must also be valid Spin variable names
    /// after canonicalisation. A dashed value like `"api-token"`
    /// reaches Spin at runtime and gets rejected with an opaque
    /// `InvalidName` — the validator should catch it earlier.
    #[test]
    fn validate_typed_secrets_rejects_invalid_spin_variable_in_secret_value() {
        let err = SpinCliAdapter
            .validate_typed_secrets(&[TypedSecretEntry::new("default", "api_token", "api-token")])
            .expect_err("dashed secret value must error");
        assert!(
            err.contains("api_token")
                && !err.contains("api-token")
                && err.contains("Spin variable"),
            "error names the field and rule without its value: {err}"
        );
    }

    /// Negative case: a lowercased secret value that happens to
    /// coincide with another lowercased value MUST collide
    /// (sanity check that the `seen` map still works post-fix).
    #[test]
    fn validate_typed_secrets_detects_collision_between_two_lowercased_secret_values() {
        let err = SpinCliAdapter
            .validate_typed_secrets(&[
                TypedSecretEntry::new("default", "first", "SHARED_NAME"),
                TypedSecretEntry::new("default", "second", "shared_name"),
            ])
            .expect_err("two values lowercasing to the same name must collide");
        assert!(
            !err.contains("shared_name") && err.contains("first") && err.contains("second"),
            "error names both fields without the shared value: {err}"
        );
    }

    // named-store secret adapter validation

    #[test]
    fn collision_error_names_both_fields_without_the_lowercased_value() {
        // case (b): KeyInDefault and KeyInNamedStore that
        // collide on the lowercased Spin variable.
        let entries = [
            TypedSecretEntry::new("default", "one", "Demo_Token"),
            TypedSecretEntry::new("vault", "two", "demo_token"),
        ];
        let err = SpinCliAdapter.validate_typed_secrets(&entries).unwrap_err();
        assert!(err.contains("`one`"), "{err}");
        assert!(err.contains("`two`"), "{err}");
        assert!(!err.contains("demo_token"), "{err}");
    }

    #[test]
    fn rejects_invalid_spin_variable_name_with_hyphen() {
        // case (a): KeyInNamedStore value contains a hyphen,
        // which is not a valid Spin variable name.
        let entries = [TypedSecretEntry::new("vault", "api_token", "demo-token")];
        let err = SpinCliAdapter.validate_typed_secrets(&entries).unwrap_err();
        assert!(err.contains("`api_token`"), "{err}");
        assert!(!err.contains("demo-token"), "{err}");
        assert!(
            err.contains("lowercase letters, digits, and underscores"),
            "{err}"
        );
    }

    #[test]
    fn non_spin_adapter_is_exempt_from_collision_check() {
        // same collision fixture against a manifest
        // declaring only [adapters.axum] — covered by run_adapter_
        // typed_checks NOT calling SpinCliAdapter at all. This is more
        // naturally a CLI-level integration test, but the adapter
        // unit test asserts that a non-Spin adapter's trait-default
        // `validate_typed_secrets` returns Ok(()) on the same input.
        struct StubAdapter;
        #[expect(
            clippy::missing_trait_methods,
            reason = "StubAdapter exercises only the trait default for validate_typed_secrets"
        )]
        impl Adapter for StubAdapter {
            fn execute(
                &self,
                _action: AdapterAction,
                _args: &[String],
                _ctx: &AdapterExecContext<'_>,
            ) -> Result<ActionOutcome, String> {
                Ok(ActionOutcome::Empty)
            }
            fn name(&self) -> &'static str {
                "stub"
            }
            fn provision(
                &self,
                _manifest_root: &Path,
                _adapter_manifest_path: Option<&str>,
                _component_selector: Option<&str>,
                _stores: &ProvisionStores<'_>,
                _deployed: Option<&AdapterDeployedState>,
                _mode: ProvisionMode,
                _dry_run: bool,
            ) -> Result<ProvisionOutcome, String> {
                Ok(ProvisionOutcome::default())
            }
        }
        let entries = [
            TypedSecretEntry::new("default", "one", "Demo_Token"),
            TypedSecretEntry::new("vault", "two", "demo_token"),
        ];
        StubAdapter
            .validate_typed_secrets(&entries)
            .expect("non-Spin adapter trait default must return Ok(()) for any entries");
    }

    #[test]
    fn validate_adapter_manifest_errors_on_zero_components() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("spin.toml"),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n",
        )
        .unwrap();
        let err = SpinCliAdapter
            .validate_adapter_manifest(dir.path(), Some("spin.toml"), None, false)
            .expect_err("no [component.*] must error");
        assert!(
            err.contains("no [component.*]"),
            "error explains the absence: {err}"
        );
    }

    #[test]
    fn validate_adapter_manifest_allows_single_component_selector_refresh() {
        // A selector that doesn't match the sole component is a
        // recoverable out-of-phase state: `provision --local` renames
        // the component to it. Validation must NOT block that, or
        // provision (which validates first) could never refresh.
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("spin.toml"),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.actual]\nsource = \"a.wasm\"\n",
        )
        .unwrap();
        SpinCliAdapter
            .validate_adapter_manifest(dir.path(), Some("spin.toml"), Some("worker"), true)
            .expect("single-component selector refresh must validate");
    }

    #[test]
    fn validate_adapter_manifest_strict_rejects_single_component_selector_mismatch() {
        // Without `allow_component_refresh` (the `config validate`
        // path), a selector that matches no component is reported as
        // the inconsistency it is -- even for a single-component
        // manifest. Only provision's pre-flight tolerates it.
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("spin.toml"),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.actual]\nsource = \"a.wasm\"\n",
        )
        .unwrap();
        let err = SpinCliAdapter
            .validate_adapter_manifest(dir.path(), Some("spin.toml"), Some("typo"), false)
            .expect_err("strict validate must reject a selector mismatch");
        assert!(
            err.contains("typo") && err.contains("actual"),
            "error names the bad selector and the available id: {err}"
        );
    }

    #[test]
    fn validate_adapter_manifest_rejects_bad_selector_against_multiple_components() {
        // With more than one component, a non-matching selector is
        // ambiguous -- provision can't infer which to rename -- so it
        // stays a hard error.
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("spin.toml"),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.a]\nsource = \"a.wasm\"\n[component.b]\nsource = \"b.wasm\"\n",
        )
        .unwrap();
        let err = SpinCliAdapter
            .validate_adapter_manifest(dir.path(), Some("spin.toml"), Some("typo"), true)
            .expect_err("ambiguous selector must error");
        assert!(
            err.contains("typo") && err.contains('a') && err.contains('b'),
            "error names the bad selector and the available ids: {err}"
        );
    }

    #[test]
    fn single_store_kinds_is_secrets_only() {
        // config moved to KV (provisioned via `key_value_stores`,
        // entries pushed via the seed handler). Secrets remain Spin
        // `[variables]` until we ship native secret support.
        assert_eq!(SpinCliAdapter.single_store_kinds(), &["secrets"]);
    }

    fn write_spin(dir: &Path, contents: &str) -> PathBuf {
        let path = dir.join("spin.toml");
        fs::write(&path, contents).expect("write spin.toml");
        path
    }

    #[test]
    fn spin_manifest_parse_errors_redact_source() {
        let dir = tempdir().expect("tempdir");
        let path = write_spin(
            dir.path(),
            "[component.demo]\nsource = 'd.wasm'\ntoken = 'PRIVATE_PARSE_SENTINEL' broken\n",
        );
        for err in [
            SpinCliAdapter
                .validate_adapter_manifest(dir.path(), Some("spin.toml"), Some("demo"), true)
                .expect_err("validate"),
            resolve_spin_component(&path, None).expect_err("resolve"),
            ensure_kv_label_in_component(&path, "demo", "default").expect_err("kv label"),
        ] {
            assert!(
                err.contains("spin.toml") && err.contains("redacted"),
                "{err}"
            );
            assert!(!err.contains("PRIVATE_PARSE_SENTINEL"), "{err}");
        }
    }

    #[test]
    fn resolve_spin_component_picks_single_component_implicitly() {
        let dir = tempdir().expect("tempdir");
        let path = write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.only]\nsource = \"a.wasm\"\n",
        );
        let resolved = resolve_spin_component(&path, None).expect("resolve");
        assert_eq!(resolved, "only");
    }

    #[test]
    fn resolve_spin_component_uses_selector_when_present() {
        let dir = tempdir().expect("tempdir");
        let path = write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.first]\nsource = \"a.wasm\"\n[component.second]\nsource = \"b.wasm\"\n",
        );
        let resolved = resolve_spin_component(&path, Some("second")).expect("resolve");
        assert_eq!(resolved, "second");
    }

    #[test]
    fn resolve_spin_component_errors_on_multi_without_selector() {
        let dir = tempdir().expect("tempdir");
        let path = write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.first]\nsource = \"a.wasm\"\n[component.second]\nsource = \"b.wasm\"\n",
        );
        let err = resolve_spin_component(&path, None).expect_err("ambiguous must error");
        assert!(
            err.contains("first") && err.contains("second"),
            "error lists candidates: {err}"
        );
    }

    #[test]
    fn resolve_spin_component_errors_on_bad_selector() {
        let dir = tempdir().expect("tempdir");
        let path = write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.real]\nsource = \"a.wasm\"\n",
        );
        let err = resolve_spin_component(&path, Some("typo")).expect_err("bad selector must error");
        assert!(
            err.contains("typo") && err.contains("real"),
            "error names bad selector and available id: {err}"
        );
    }

    // ---------- ensure_kv_label_in_component ----------

    #[test]
    fn ensure_kv_label_adds_to_component_without_key_value_stores() {
        let dir = tempdir().expect("tempdir");
        let path = write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        );
        let added =
            ensure_kv_label_in_component(&path, TEST_COMPONENT_ID, TEST_KV_ID).expect("ensure");
        assert!(added, "newly added label should return true");
        let after = fs::read_to_string(&path).expect("read back");
        assert!(
            after.contains("key_value_stores = [\"sessions\"]")
                || after.contains("key_value_stores = ['sessions']"),
            "added KV label: {after}"
        );
    }

    #[test]
    fn ensure_kv_label_appends_to_existing_array() {
        let dir = tempdir().expect("tempdir");
        let path = write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\nkey_value_stores = [\"cache\"]\n",
        );
        let added =
            ensure_kv_label_in_component(&path, TEST_COMPONENT_ID, TEST_KV_ID).expect("ensure");
        assert!(added);
        let after = fs::read_to_string(&path).expect("read back");
        assert!(after.contains("\"cache\""), "kept existing label: {after}");
        assert!(after.contains("\"sessions\""), "added new label: {after}");
    }

    #[test]
    fn ensure_kv_label_is_idempotent_when_already_present() {
        let dir = tempdir().expect("tempdir");
        let path = write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\nkey_value_stores = [\"sessions\"]\n",
        );
        let added =
            ensure_kv_label_in_component(&path, TEST_COMPONENT_ID, TEST_KV_ID).expect("ensure");
        assert!(!added, "duplicate label should return false");
    }

    #[test]
    fn ensure_kv_label_errors_when_component_missing() {
        let dir = tempdir().expect("tempdir");
        let path = write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        );
        let err = ensure_kv_label_in_component(&path, "missing", TEST_KV_ID)
            .expect_err("missing component must error");
        assert!(
            err.contains("missing"),
            "error names the missing component id: {err}"
        );
    }

    #[test]
    fn ensure_kv_label_preserves_top_comments_and_other_fields() {
        let dir = tempdir().expect("tempdir");
        let path = write_spin(
            dir.path(),
            "# keep me\nspin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\nallowed_outbound_hosts = []\n",
        );
        ensure_kv_label_in_component(&path, TEST_COMPONENT_ID, TEST_KV_ID).expect("ensure");
        let after = fs::read_to_string(&path).expect("read back");
        assert!(after.contains("# keep me"), "preserved comment: {after}");
        assert!(
            after.contains("allowed_outbound_hosts = []"),
            "preserved sibling field: {after}"
        );
    }
}

#[cfg(test)]
mod integrated_contract_tests {
    use super::*;
    use std::num::NonZeroU32;
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "keep the complete capability data table together"
    )]
    fn adapter_capability_matrix_matches_contracts() {
        for (capability, support) in [
            (
                Capability::AfterResponseTasks,
                CapabilitySupport::Unsupported,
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
                CapabilitySupport::Native,
            ),
            (
                Capability::OutboundFlexiblePhaseBudget,
                CapabilitySupport::BestEffort,
            ),
            (
                Capability::OutboundAuthorityOverride,
                CapabilitySupport::Unsupported,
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
                Capability::OutboundPublicDestination,
                CapabilitySupport::Unsupported,
            ),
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
                CapabilitySupport::BestEffort,
            ),
        ] {
            assert_eq!(
                SPIN_ADAPTER.capability(capability),
                support,
                "{capability:?}"
            );
        }
    }

    #[test]
    fn adapter_platform_metadata_distinguishes_generic_and_hosted_profiles() {
        let generic = SPIN_ADAPTER.platform_metadata();

        assert_eq!(generic, crate::SPIN_PLATFORM);
        assert_eq!(
            generic.memory_ceiling(),
            edgezero_core::PlatformFact::unknown(
                edgezero_core::PlatformUnknownReason::RuntimeConfigured
            )
        );
        assert_eq!(
            generic.inbound_request_population_bound(),
            edgezero_core::PlatformFact::unknown(
                edgezero_core::PlatformUnknownReason::RuntimeConfigured
            )
        );
        assert_eq!(
            generic.host_ingress_memory_accounting(),
            edgezero_core::PlatformFact::unknown(
                edgezero_core::PlatformUnknownReason::RuntimeConfigured
            )
        );

        let hosted = crate::AKAMAI_FUNCTIONS_PLATFORM;
        let source = edgezero_core::PlatformResourceSource::HostedDefault {
            provider: "Akamai Functions",
        };
        assert_eq!(
            hosted.memory_ceiling(),
            edgezero_core::PlatformFact::known(
                edgezero_core::MemoryCeiling::new(
                    128 * 1024 * 1024,
                    edgezero_core::MemoryCeilingScope::PerExecution,
                    None,
                ),
                source,
            )
        );
        assert_eq!(
            hosted.inbound_request_population_bound(),
            edgezero_core::PlatformFact::known(
                edgezero_core::InboundRequestPopulationBound::new(NonZeroU32::MIN),
                source,
            )
        );
        assert_eq!(
            hosted
                .inbound_request_population_bound()
                .value()
                .expect("the hosted profile publishes the per-execution population")
                .max_live_requests(),
            NonZeroU32::MIN
        );
        assert_eq!(
            hosted.host_ingress_memory_accounting(),
            edgezero_core::PlatformFact::unknown(
                edgezero_core::PlatformUnknownReason::ProviderUnpublished
            )
        );
    }
}
