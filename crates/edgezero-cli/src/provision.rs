//! `provision` command.
//!
//! Thin delegate to the adapter registry. The CLI loads the manifest,
//! resolves the named adapter, hands it the declared store ids per
//! kind, and prints the human-readable status lines the adapter
//! returns. All the platform-specific work — `wrangler kv namespace
//! create`, `fastly *-store create`, `spin.toml` editing — lives in
//! each `edgezero-adapter-*` crate's `Adapter::provision` impl, not
//! here.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

use similar::TextDiff;
use toml_edit::{DocumentMut, TableLike, table};

use crate::args::ProvisionArgs;
use crate::config::{
    ValidationContext, build_typed_secret_entries, effective_manifest_environment,
    enforce_single_store_capability, load_validation_context_with_options,
    reject_merged_id_collisions, resolve_app_config_path_primitive, run_typed_preflight,
    strict_handler_paths, validate_adapter_option_ownership, validate_deployed_field_ownership,
};
use crate::ensure_adapter_defined;
use crate::output::{self, CommandName, Failure, Outcome, OutputScope, ProvisionResult};
use crate::path_safety::{
    assert_provision_paths_contained, assert_provision_paths_safe, local_layout,
    reject_cross_directory_manifest_link, reject_symlink_components,
};
use crate::provision_lock::ProvisionLock;
use crate::stream;
use edgezero_adapter::cli_support::canonicalize_spin_http_hosts;
use edgezero_adapter::env_file::EDGEZERO_PROVISION_HEADER;
use edgezero_adapter::env_records::redaction_records;
use edgezero_adapter::local::{AdapterLocalContext, LocalArtifactKind};
use edgezero_adapter::registry::{
    self as adapter_registry, ProvisionEntry, ProvisionOutcome, ProvisionStores, ResolvedStoreId,
    TypedSecretEntry,
};
use edgezero_adapter::{AdapterDeployedState, atomic_file};
use edgezero_core::app_config::{self, AppConfigLoadOptions, AppConfigMeta};
use edgezero_core::env_config::EnvConfig;
use edgezero_core::manifest::{
    Manifest, ManifestAdapter, ManifestLoader, StoreDeclaration, canonicalize_outbound_hosts,
};
use serde::de::DeserializeOwned;
use validator::Validate;

/// Resolved per-adapter allow-list inputs the dry-run driver diffs.
/// Built by the CLI from the resolved adapter manifest path (NOT a
/// static filename) so nested paths like
/// `crates/cf/config/wrangler.toml` resolve correctly. Spec §"Per-
/// adapter local state" defines membership per adapter:
/// - Axum: resolved `axum.toml` + project-root `.edgezero/.env`.
/// - Cloudflare: resolved `wrangler.toml` + sibling `.dev.vars`.
/// - Fastly: resolved `fastly.toml`.
/// - Spin: resolved `spin.toml` + sibling `runtime-config.toml` +
///   sibling `.env`.
pub(crate) struct DryRunAllowList {
    pub kinds: BTreeMap<PathBuf, LocalArtifactKind>,
    /// (`project_path`, `staged_path`) pairs the driver diffs.
    pub pairs: Vec<(PathBuf, PathBuf)>,
}

/// Shared adapter identity and declared paths for transaction dispatch.
struct DispatchContext<'dispatch> {
    adapter: &'static dyn adapter_registry::Adapter,
    adapter_cfg: &'dispatch ManifestAdapter,
    adapter_name: &'dispatch str,
    manifest_root: &'dispatch Path,
}

/// Adapter identity, declared paths and typed context for staged provision.
struct DryRunTypedRequest<'req> {
    adapter: &'static dyn adapter_registry::Adapter,
    adapter_component: Option<&'req str>,
    adapter_crate_rel: Option<&'req str>,
    adapter_manifest_rel: Option<&'req str>,
    canonical_adapter_name: &'req str,
    ctx: &'req ValidationContext,
    manifest_root: &'req Path,
}

/// Manifest-shape gates run before the dispatch matrix: option ownership,
/// store capability, handler-path shape, and deployed-field ownership. The
/// ownership checks exist here for parity with `run_shared_checks` in
/// the config path, so `config validate` / `push` / `diff` and
/// `provision` all reject the same manifests.
///
/// # Errors
///
/// Returns the first check's error string when any of the four gates
/// rejects the manifest.
fn run_manifest_shape_gates(manifest: &Manifest, adapter_name: &str) -> Result<(), String> {
    validate_adapter_option_ownership(manifest, Some(adapter_name))?;
    enforce_single_store_capability(manifest, adapter_name)?;
    strict_handler_paths(manifest)?;
    validate_deployed_field_ownership(manifest, Some(adapter_name))?;
    Ok(())
}

/// Resolve the project root that hosts the manifest file. Returns
/// `.` when the manifest path has an empty parent (bare
/// `--manifest edgezero.toml`), matching `run_with_staging`'s
/// project-relative expectations.
fn manifest_root_from(manifest_path: &Path) -> &Path {
    manifest_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Reject absolute paths + `..` traversal in the adapter-declared
/// manifest / crate strings UNCONDITIONALLY. Cloud provision also
/// joins `manifest_root` with the adapter-declared manifest path to
/// write local files (Cloudflare's `wrangler.toml`, Fastly's
/// `fastly.toml`), so a poisoned `manifest = "../outside/foo.toml"`
/// in `edgezero.toml` would escape the tree in cloud mode too.
///
/// The stricter "manifest must sit inside the adapter crate dir"
/// step is `--local`-only: existing cloud fixtures legitimately use
/// e.g. `manifest = "wrangler.toml"` at the project root with
/// `crate = "crates/demo-cf"`, and the strict-local rule would
/// reject them. Cloud paths go through `assert_provision_paths_safe`
/// (Step 1 only); local paths get `assert_provision_paths_contained`
/// (Steps 1+2).
fn enforce_adapter_path_guard(
    args: &ProvisionArgs,
    adapter_cfg: &ManifestAdapter,
) -> Result<(), String> {
    let manifest_root_for_check = manifest_root_from(&args.manifest);
    if args.local {
        assert_provision_paths_contained(
            manifest_root_for_check,
            adapter_cfg.adapter.manifest.as_deref(),
            adapter_cfg.adapter.crate_path.as_deref(),
        )
    } else {
        assert_provision_paths_safe(
            manifest_root_for_check,
            adapter_cfg.adapter.manifest.as_deref(),
            adapter_cfg.adapter.crate_path.as_deref(),
        )
    }
}

/// Acquire one cross-process lock for the complete live transaction.
/// Dry-run stages independently and creates no lock sentinel.
fn acquire_provision_lock(args: &ProvisionArgs) -> Result<Option<ProvisionLock>, String> {
    fs::metadata(&args.manifest)
        .map_err(|err| format!("inspect {}: {err}", args.manifest.display()))?;
    reject_cross_directory_manifest_link(&args.manifest)?;
    if args.dry_run {
        // A dry-run stays truly non-mutating: it must NOT create the
        // `.edgezero/provision.lock` sentinel in the worktree. Snapshot
        // consistency is achieved instead by diffing against a PRISTINE copy
        // captured at staging time (see `run_local_dry_run` /
        // `run_with_staging`), so no live re-read races a concurrent writer.
        Ok(None)
    } else {
        Ok(Some(ProvisionLock::acquire(manifest_root_from(
            &args.manifest,
        ))?))
    }
}

/// # Errors
///
/// Returns an error string when the manifest fails to load, the
/// adapter isn't declared, path containment rejects a poisoned
/// manifest path, adapter dispatch fails, or the deployed-writeback
/// merge fails.
#[inline]
pub fn run_provision(args: &ProvisionArgs) -> Result<(), String> {
    let _scope = OutputScope::enter(args.format);
    output::finish(CommandName::Provision, args.format, provision(args))
}

fn provision(args: &ProvisionArgs) -> Outcome<ProvisionResult> {
    // Serialise concurrent invocations against the same tree so
    // read-modify-write on `.env` / `.dev.vars` / `edgezero.toml`
    // never silently drops a competing writer's edits. Dry-run skips the lock
    // (it must not create the lock sentinel) and gets snapshot consistency from
    // a pristine staged copy instead. See `provision_lock.rs` for the design.
    let _lock = acquire_provision_lock(args)?;
    run_provision_inner(args, None)
}

fn validate_local_layout(
    args: &ProvisionArgs,
    cfg: &ManifestAdapter,
    adapter: &dyn adapter_registry::Adapter,
) -> Result<(), String> {
    if args.local {
        local_layout(
            manifest_root_from(&args.manifest),
            adapter,
            cfg.adapter.manifest.as_deref(),
            cfg.adapter.crate_path.as_deref(),
            cfg.adapter.component.as_deref(),
        )?;
    }
    Ok(())
}

/// Lock-agnostic body of [`run_provision`]. Callers MUST hold the
/// `.edgezero/provision.lock` before invoking (see
/// [`acquire_provision_lock`]). Extracted so `run_provision_typed`
/// can hold a single lock across the base run + typed writeback +
/// deployed merge, without `run_provision`'s inner acquisition
/// re-entering flock (which is per-descriptor on Linux/macOS and
/// would deadlock a second acquire from the same process).
fn run_provision_inner(
    args: &ProvisionArgs,
    typed_entries: Option<&[TypedSecretEntry<'_>]>,
) -> Outcome<ProvisionResult> {
    let manifest_loader = ManifestLoader::from_path(&args.manifest)
        .map_err(|err| format!("failed to load {}: {err}", args.manifest.display()))?;
    let manifest = manifest_loader.manifest();

    // Declared in `edgezero.toml`? (Catches typos before we try to
    // look the adapter up in the registry.)
    ensure_adapter_defined(&args.adapter, Some(&manifest_loader))?;
    let (_canonical, adapter_cfg) = manifest.adapter_entry(&args.adapter).ok_or_else(|| {
        format!(
            "adapter `{}` is not declared in {}",
            args.adapter,
            args.manifest.display()
        )
    })?;

    enforce_adapter_path_guard(args, adapter_cfg)?;

    // Linked in this build? Adapters are feature-gated; a release
    // built without `--features cloudflare` won't have it
    // registered even if the manifest declares it.
    let adapter = adapter_registry::get_adapter(&args.adapter).ok_or_else(|| {
        format!(
            "adapter `{}` is declared in {} but not registered in this build (rebuild `edgezero-cli` with its feature enabled)",
            args.adapter,
            args.manifest.display()
        )
    })?;

    run_manifest_shape_gates(manifest, &args.adapter)?;

    let manifest_root = manifest_root_from(&args.manifest);
    validate_local_layout(args, adapter_cfg, adapter)?;

    // Fallback to "" when [app].name is unset: today's synthesiser
    // default is a no-op so the value isn't consulted; per-adapter
    // overrides that DO use it treat empty as the
    // "operator hasn't set app.name yet" case.
    let app_name = manifest.app.name.clone().unwrap_or_default();

    // Translate the manifest's deployed block into the neutral
    // `AdapterDeployedState` for the synthesiser call site.
    let deployed = deployed_state_for(manifest, &args.adapter);
    let definition = &adapter_cfg.adapter;
    let dispatch = DispatchContext {
        adapter,
        adapter_cfg,
        adapter_name: &args.adapter,
        manifest_root,
    };

    let outcome = match (args.local, args.dry_run) {
        (false, dry_run) => {
            // Cloud: no synthesis. Validate + build stores against the
            // real worktree, dispatch with mode=Cloud.
            //
            // The tracked `deployed` block is threaded in so a cloud
            // adapter can compare ids it discovers (e.g. Cloudflare's
            // created KV namespaces) against what the team already has
            // committed, rather than blindly overwriting it -- the
            // writeback below `insert`s whatever the adapter returns.
            //
            // Durability preflight: cloud provision MUTATES the account
            // (creates real resources) and records their ids in
            // `edgezero.toml` only AFTERWARDS. If that writeback then fails
            // on a read-only manifest, the resource is created but UNTRACKED
            // -- an orphan the operator must clean up by hand. Prove the
            // manifest is writable BEFORE any account mutation, so an
            // unwritable manifest aborts first. Only when a writeback will
            // actually happen (real run + the adapter tracks deployed ids).
            if !dry_run && !adapter.deployed_fields().is_empty() {
                assert_manifest_writable(&args.manifest)?;
            }
            validate_and_dispatch(
                &dispatch,
                manifest,
                deployed.as_ref(),
                adapter_registry::ProvisionMode::Cloud,
                dry_run,
            )?
        }
        (true, false) => {
            // Local real-write: synthesise baseline INSIDE this arm
            // so cloud never touches it. Write baseline to the
            // worktree, then validate + build stores + dispatch.
            let baseline_pairs = adapter.synthesise_baseline_manifest(
                manifest_root,
                definition.manifest.as_deref(),
                definition.crate_path.as_deref(),
                definition.component.as_deref(),
                &app_name,
                deployed.as_ref(),
                &outbound_hosts_for(manifest, adapter.name())?,
            )?;
            let (synthesised, merged) = run_local_transaction(
                &dispatch,
                manifest,
                deployed.as_ref(),
                &baseline_pairs,
                typed_entries,
            )?;
            prepend_baseline_status_lines_worktree(&args.adapter, &synthesised, merged)
        }
        (true, true) => run_local_dry_run(
            adapter,
            manifest,
            adapter_cfg,
            manifest_root,
            args,
            &app_name,
            deployed.as_ref(),
        )?,
    };

    if args.dry_run {
        log::info!("[edgezero] provision --dry-run for `{}`:", args.adapter);
    }
    // A local dry run already printed its entries as the preview report.
    if !(args.local && args.dry_run) {
        for line in outcome.status_lines() {
            log::info!("{line}");
        }
    }
    finish_provision(args, manifest, adapter, outcome)
}

/// Persist durable ids FIRST -- even on a partial failure (see
/// `ProvisionOutcome::error`), so identifiers already created (e.g.
/// Cloudflare namespaces) are checkpointed into tracked `edgezero.toml` and
/// not lost -- THEN surface any error. Provision steps already ran, so a
/// failure here still reports them.
fn finish_provision(
    args: &ProvisionArgs,
    manifest: &Manifest,
    adapter: &dyn adapter_registry::Adapter,
    outcome: ProvisionOutcome,
) -> Outcome<ProvisionResult> {
    let writeback = outcome
        .deployed
        .as_ref()
        .map_or(Ok(()), |deployed_writeback| {
            let (canonical_adapter_key, _) = manifest
                .adapter_entry(&args.adapter)
                .ok_or_else(|| format!("adapter `{}` vanished from manifest", args.adapter))?;
            merge_deployed_into_manifest(
                &args.manifest,
                canonical_adapter_key,
                deployed_writeback,
                adapter.deployed_fields(),
                args.dry_run,
            )
        });
    let result = ProvisionResult::new(&args.adapter, args.dry_run, args.local, &outcome);
    if let Err(err) = writeback {
        return Err(Failure::with_result(err, result));
    }
    if let Some(err) = outcome.error {
        return Err(Failure::with_result(err, result));
    }
    Ok(result)
}

/// Typed-secret companion to [`run_provision`]. Only meaningful in
/// local mode — cloud provisioning short-circuits to the base
/// `run_provision` (typed handling flows through vendor CLIs like
/// `wrangler secret put` at deploy time).
///
/// Combines `run_provision` (base) + `Adapter::provision_typed`
/// (secret placeholders) under a shared preflight. In dry-run,
/// both dispatch calls execute inside a single `run_with_staging`
/// tempdir so the typed merge sees the baseline manifest the base
/// step wrote.
///
/// # Errors
///
/// Returns an error string if the manifest can't be loaded, the
/// adapter isn't declared, the app-config fails validation, or any
/// adapter dispatch reports a failure.
#[inline]
pub fn run_provision_typed<C>(args: &ProvisionArgs) -> Result<(), String>
where
    C: DeserializeOwned + Validate + AppConfigMeta,
{
    // Cloud: delegate. No typed writeback in cloud mode.
    if !args.local {
        return run_provision(args);
    }
    let _scope = OutputScope::enter(args.format);
    output::finish(
        CommandName::Provision,
        args.format,
        provision_typed::<C>(args),
    )
}

fn provision_typed<C>(args: &ProvisionArgs) -> Outcome<ProvisionResult>
where
    C: DeserializeOwned + Validate + AppConfigMeta,
{
    // Acquire the cross-process lock ONCE and hold it for the entire
    // typed local flow: base run + typed writeback + deployed merge
    // are all read-modify-write against the same set of files, so a
    // peer sneaking in between the base and the typed step would
    // silently drop one of their appends. Dry-run skips (no writes).
    let _lock = acquire_provision_lock(args)?;

    // 1. Validation context (env_overlay=false — provision captures
    //    operator-typed values, not env-overridden ones).
    let ctx = load_validation_context_with_options(&args.manifest, None, false, false)?;

    // 2. Base preflight gates — must fire BEFORE any tempdir work
    //    so dry-run can't bypass expensive-mistake protection.
    //    Real-write inherits these from `run_provision_inner`'s
    //    own call below; dry-run must include ALL three gates
    //    (capability + handler paths + deployed-field ownership)
    //    or a manifest that the actual run would reject can slip
    //    past dry-run and mislead the operator into thinking
    //    provision will succeed.
    run_manifest_shape_gates(ctx.manifest(), &args.adapter)?;

    // 3. Canonical adapter lookup (case-insensitive on the key).
    //    Clone the canonical spelling so the borrow from
    //    `adapter_entry` frees before later re-borrows of
    //    `ctx.manifest()` inside the staging closure.
    let (canonical_borrow, adapter_cfg) = ctx
        .manifest()
        .adapter_entry(&args.adapter)
        .ok_or_else(|| format!("adapter `{}` not declared in manifest", args.adapter))?;
    let canonical_adapter_name = canonical_borrow.clone();
    let adapter_manifest_rel_owned = adapter_cfg.adapter.manifest.clone();
    let adapter_component_owned = adapter_cfg.adapter.component.clone();
    let adapter_crate_rel_owned = adapter_cfg.adapter.crate_path.clone();
    let manifest_root = manifest_root_from(&args.manifest);

    // 4. Path containment (mirrors run_provision's local-mode gate).
    assert_provision_paths_contained(
        manifest_root,
        adapter_manifest_rel_owned.as_deref(),
        adapter_crate_rel_owned.as_deref(),
    )?;

    // 5. Typed deserialise + non-secret validate. Reconstruct the
    //    app-config path + app name from the manifest instead of
    //    calling `ctx.app_config_path()` / `ctx.app_name()` — those
    //    accessors carry a `#[cfg_attr(not(test), expect(dead_code,
    //    ...))]` marker that would flip to `unfulfilled_lint
    //    _expectations` the moment this lib code exercised them.
    //    `load_validation_context_with_options` already guaranteed
    //    `manifest.app.name` is `Some`, so `unwrap_or_default` is
    //    load-bearing only for the impossible-shape case.
    let manifest = ctx.manifest();
    let app_name = manifest.app.name.clone().unwrap_or_default();
    let app_config_path = resolve_app_config_path_primitive(None, &args.manifest, &app_name);
    let mut opts = AppConfigLoadOptions::default();
    opts.env_overlay = false;
    let cfg: C =
        app_config::deserialize_app_config_with_options::<C>(&app_config_path, &app_name, &opts)
            .map_err(|err| format!("app config load failed: {err}"))?;
    app_config::validate_excluding_secrets(&cfg)
        .map_err(|err| format!("app config validation failed: {err}"))?;

    // 6. Shared typed preflight (typed_secret_checks + per-adapter
    //    validate_typed_secrets).
    run_typed_preflight(&cfg, &ctx, Some(&canonical_adapter_name))?;

    // 7. Build the TypedSecretEntry slice.
    let entries = build_typed_secret_entries::<C>(&ctx)?;

    // 8. Dispatch.
    let adapter = adapter_registry::get_adapter(&canonical_adapter_name).ok_or_else(|| {
        format!("adapter `{canonical_adapter_name}` is not registered in this build")
    })?;

    local_layout(
        manifest_root,
        adapter,
        adapter_manifest_rel_owned.as_deref(),
        adapter_crate_rel_owned.as_deref(),
        adapter_component_owned.as_deref(),
    )?;

    if !args.dry_run {
        return run_provision_inner(args, Some(&entries));
    }

    let (report, steps, dry_run_error) = run_local_dry_run_typed(
        &DryRunTypedRequest {
            adapter,
            ctx: &ctx,
            canonical_adapter_name: &canonical_adapter_name,
            adapter_manifest_rel: adapter_manifest_rel_owned.as_deref(),
            adapter_component: adapter_component_owned.as_deref(),
            adapter_crate_rel: adapter_crate_rel_owned.as_deref(),
            manifest_root,
        },
        &entries,
    )?;
    if !report.is_empty() {
        write_preview(&report)?;
    }
    let result = ProvisionResult::new(
        &args.adapter,
        true,
        true,
        &ProvisionOutcome::from_status_lines(steps),
    );
    // A partial-failure error from the staged provision must fail the
    // dry-run AFTER the report is logged -- otherwise a broken provision
    // previews cleanly and exits zero.
    if let Some(err) = dry_run_error {
        return Err(Failure::with_result(err, result));
    }
    Ok(result)
}

/// Merge the base + typed provision outcomes produced inside the staging
/// tempdir, prepend the baseline "wrote …" lines, and render the dry-run
/// report. Returns the rendered report, its step lines AND any
/// partial-failure `error`
/// the adapters surfaced -- the caller propagates the latter so a
/// dry-run over a failing provision exits non-zero instead of printing a
/// report and returning success.
fn merge_and_render_typed_dry_run(
    base: ProvisionOutcome,
    typed: ProvisionOutcome,
    synthesised: &[PathBuf],
    canonical_adapter_name: &str,
    context: &AdapterLocalContext<'_>,
    // `(project_root, staged_root)` -- bundled so the arg count stays within
    // the restriction-lint limit now that the pristine snapshot is threaded.
    roots: (&Path, &Path),
    pristine: Option<&BTreeMap<PathBuf, String>>,
) -> (String, Vec<String>, Option<String>) {
    let (manifest_root, staged_root) = roots;
    let staged_str = staged_root.to_string_lossy().into_owned();
    let project_str = manifest_root.to_string_lossy().into_owned();

    let mut merged_outcome = merge_provision_outcomes(base, typed);
    let merged_error = merged_outcome
        .error
        .take()
        .map(|error| error.replace(&staged_str, &project_str));
    let combined = prepend_baseline_status_lines_with_rewrite(
        canonical_adapter_name,
        synthesised,
        merged_outcome,
        |path| {
            path.display()
                .to_string()
                .replace(&staged_str, &project_str)
        },
    );
    let allow_list = match resolve_dry_run_allow_list(
        manifest_root,
        staged_root,
        canonical_adapter_name,
        context,
    ) {
        Ok(allow_list) => allow_list,
        Err(error) => return (String::new(), Vec::new(), Some(error)),
    };
    let report =
        render_dry_run_report(manifest_root, staged_root, &allow_list, &combined, pristine);
    let steps = dry_run_step_lines(manifest_root, staged_root, &combined);
    (report, steps, merged_error)
}

/// Stage base and typed provision together, then render before the temporary
/// root drops so secret placeholders see the same synthesized baseline.
fn run_local_dry_run_typed(
    req: &DryRunTypedRequest<'_>,
    entries: &[TypedSecretEntry<'_>],
) -> Result<(String, Vec<String>, Option<String>), String> {
    let &DryRunTypedRequest {
        adapter,
        ctx,
        canonical_adapter_name,
        adapter_manifest_rel,
        adapter_component,
        adapter_crate_rel,
        manifest_root,
    } = req;
    let adapter_crate_rel_path = adapter_crate_rel.map_or_else(|| Path::new("."), Path::new);
    let deployed_state = deployed_state_for(ctx.manifest(), canonical_adapter_name);
    let app_name = ctx.manifest().app.name.clone().unwrap_or_default();
    let baseline_pairs = adapter.synthesise_baseline_manifest(
        manifest_root,
        adapter_manifest_rel,
        adapter_crate_rel,
        adapter_component,
        &app_name,
        deployed_state.as_ref(),
        &outbound_hosts_for(ctx.manifest(), canonical_adapter_name)?,
    )?;

    let (preview, _tempdir) = run_with_staging(
        manifest_root,
        adapter_crate_rel_path,
        |staged_root, _staged_crate| {
            // Sanitiser: rewrite raw staged tempdir paths back to the
            // project root's display form before bubbling any error
            // to the operator (spec §"Dry-run": stdout must NEVER
            // carry raw tempdir paths, in either the success OR
            // error paths). Mirrors the untyped dry-run arm's
            // treatment.
            let staged_str = staged_root.to_string_lossy().into_owned();
            let project_str = manifest_root.to_string_lossy().into_owned();
            let sanitize = |err: String| err.replace(&staged_str, &project_str);
            // Snapshot the diff-target files NOW, before any baseline or
            // provision write mutates the staged tree, so the report's
            // "before" side is a single consistent worktree instant.
            stage_local_artifacts(
                manifest_root,
                staged_root,
                adapter,
                adapter_manifest_rel,
                adapter_crate_rel,
                adapter_component,
            )?;
            let pristine = capture_pristine_snapshot(&resolve_dry_run_allow_list(
                manifest_root,
                staged_root,
                canonical_adapter_name,
                &AdapterLocalContext::new(
                    adapter_manifest_rel,
                    adapter_crate_rel,
                    adapter_component,
                ),
            )?);
            let (_, adapter_cfg) = ctx
                .manifest()
                .adapter_entry(canonical_adapter_name)
                .ok_or_else(|| "selected adapter vanished".to_owned())?;
            let dispatch = DispatchContext {
                adapter,
                adapter_cfg,
                adapter_name: canonical_adapter_name,
                manifest_root: staged_root,
            };
            let (synthesised, base) = run_local_transaction(
                &dispatch,
                ctx.manifest(),
                deployed_state.as_ref(),
                &baseline_pairs,
                Some(entries),
            )
            .map_err(&sanitize)?;
            if let Some(state) = base.deployed.as_ref() {
                merge_deployed_into_manifest(
                    ctx.manifest_path(),
                    canonical_adapter_name,
                    state,
                    adapter.deployed_fields(),
                    true,
                )
                .map_err(&sanitize)?;
            }
            let typed = ProvisionOutcome::default();
            // Merge, prepend baseline lines, and render. The report and
            // any partial-failure error travel out together so the caller
            // can propagate the error after logging the report.
            Ok(merge_and_render_typed_dry_run(
                base,
                typed,
                &synthesised,
                canonical_adapter_name,
                &AdapterLocalContext::new(
                    adapter_manifest_rel,
                    adapter_crate_rel,
                    adapter_component,
                ),
                (manifest_root, staged_root),
                Some(&pristine),
            ))
        },
    )?;
    Ok(preview)
}

/// Pair each declared id in `declaration` with its platform name
/// via the `EDGEZERO__STORES__<KIND>__<ID>__NAME` env overlay.
/// Returns empty when the manifest doesn't declare the kind.
fn resolve_kind(
    declaration: Option<&StoreDeclaration>,
    env_config: &EnvConfig,
    kind: &str,
) -> Result<Vec<ResolvedStoreId>, String> {
    declaration.map_or_else(
        || Ok(Vec::new()),
        |decl| {
            decl.ids
                .iter()
                .map(|id| {
                    env_config
                        .store_name_checked(kind, id)
                        .map(|platform| ResolvedStoreId::new(id.clone(), platform))
                })
                .collect()
        },
    )
}

/// Write each `(rel, contents)` baseline pair under `root`, skipping
/// files that already exist. Preserves operator content and earlier
/// synthesis output. Used for worktree writes (real-write local) and
/// tempdir writes (dry-run staging) — the only difference is which
/// root is passed in.
///
/// **Path containment**: each `rel_path` MUST be relative and MUST NOT
/// contain a `..` component. Adapter-returned baseline paths are trusted
/// less than manifest-declared paths (which `assert_provision_paths
/// _contained` gates upstream); a buggy or hostile synthesiser
/// returning an absolute path or `../../etc/passwd` would otherwise
/// escape the project tree. Reject before `root.join()`.
/// Prepend one `"<adapter>: wrote baseline <path>"` status line per
/// file the synthesiser step actually created (`write_baseline_to_disk`
/// skips existing files, so `synthesised` only lists first-write
/// events, not re-provision no-ops). Gives the operator a visible
/// confirmation for every adapter manifest -- notably `axum.toml`,
/// whose merge path is a no-op and wouldn't otherwise appear in the
/// status output.
fn prepend_baseline_status_lines_worktree(
    adapter_name: &str,
    synthesised: &[PathBuf],
    outcome: adapter_registry::ProvisionOutcome,
) -> adapter_registry::ProvisionOutcome {
    prepend_baseline_status_lines_with_rewrite(adapter_name, synthesised, outcome, |path| {
        path.display().to_string()
    })
}

fn prepend_baseline_status_lines_with_rewrite(
    adapter_name: &str,
    synthesised: &[PathBuf],
    mut outcome: adapter_registry::ProvisionOutcome,
    rewrite: impl Fn(&Path) -> String,
) -> adapter_registry::ProvisionOutcome {
    outcome.entries.splice(
        0..0,
        synthesised.iter().map(|path| {
            ProvisionEntry::note(format!(
                "{adapter_name}: wrote baseline {}",
                rewrite(path.as_path())
            ))
        }),
    );
    // The partial-failure error and the deployed ids carry over unchanged.
    outcome
}

fn write_baseline_to_disk(
    root: &Path,
    pairs: &[(PathBuf, String)],
) -> Result<Vec<PathBuf>, String> {
    let mut written = Vec::new();
    for (rel_path, contents) in pairs {
        if rel_path.is_absolute() {
            return Err(format!(
                "baseline path must be project-relative, got `{}`",
                rel_path.display()
            ));
        }
        if rel_path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(format!(
                "baseline path must not contain `..` traversal: `{}`",
                rel_path.display()
            ));
        }
        let abs = root.join(rel_path);
        // Reject a symlinked component anywhere from `root` down to the
        // baseline file itself. `abs.exists()` follows links, so a
        // symlinked-to-existing target would be silently skipped, and a
        // DANGLING symlink would sail past `.exists()` into the
        // `fs::write` below, which creates the link's target outside
        // the tree.
        reject_symlink_components(
            root,
            &abs,
            &format!("baseline output `{}`", rel_path.display()),
        )?;
        if abs.exists() {
            continue;
        }
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        fs::write(&abs, contents).map_err(|err| format!("write {}: {err}", abs.display()))?;
        written.push(abs);
    }
    Ok(written)
}

/// Resolve Spin's generated HTTP policy from the application contract.
fn outbound_hosts_for(manifest: &Manifest, adapter_name: &str) -> Result<Vec<String>, String> {
    let explicit = manifest
        .adapter_entry(adapter_name)
        .and_then(|(_, cfg)| cfg.adapter.allowed_outbound_hosts.as_deref());
    if !adapter_name.eq_ignore_ascii_case("spin") {
        return Ok(explicit.unwrap_or_default().to_vec());
    }
    let expected = canonicalize_outbound_hosts(manifest.capabilities.outbound.hosts.as_deref())
        .map_err(|error| format!("invalid application outbound hosts: {error}"))?;
    if let Some(hosts) = explicit {
        let actual = canonicalize_spin_http_hosts(hosts)?;
        if actual != expected {
            return Err("Spin adapter allowed_outbound_hosts differs from capabilities.outbound.hosts; align the declarations before provisioning".to_owned());
        }
        return Ok(hosts.to_vec());
    }
    Ok(expected)
}

/// Translate the parent manifest's `[adapters.<name>.deployed]` block
/// into the neutral `AdapterDeployedState` shape adapters consume via
/// `synthesise_baseline_manifest` and `provision`. Field mapping:
///   - `service_id` (scalar) → `state.fields["service_id"]`.
///   - `kv_namespaces` (map) → `state.sub_tables["kv_namespaces"]`.
///   - `preview_kv_namespaces` (map) → `state.sub_tables["preview_kv_namespaces"]`.
///
/// Returns `None` when the adapter has no `deployed` block OR when every
/// field is empty — synthesise / provision impls treat `None` the same as
/// an empty state, so building an empty `AdapterDeployedState` would be
/// wasteful. The lookup is case-insensitive via `manifest.adapter_entry`,
/// matching how `[adapters.Fastly]` and `[adapters.fastly]` resolve to
/// the same declaration.
fn deployed_state_for(
    manifest: &Manifest,
    canonical_adapter_name: &str,
) -> Option<AdapterDeployedState> {
    let (_, adapter_cfg) = manifest.adapter_entry(canonical_adapter_name)?;
    let deployed = adapter_cfg.deployed.as_ref()?;
    let mut state = AdapterDeployedState::default();
    if let Some(service_id) = deployed.service_id.as_ref() {
        state
            .fields
            .insert("service_id".to_owned(), service_id.clone());
    }
    if !deployed.kv_namespaces.is_empty() {
        state
            .sub_tables
            .insert("kv_namespaces".to_owned(), deployed.kv_namespaces.clone());
    }
    if !deployed.preview_kv_namespaces.is_empty() {
        state.sub_tables.insert(
            "preview_kv_namespaces".to_owned(),
            deployed.preview_kv_namespaces.clone(),
        );
    }
    if state.fields.is_empty() && state.sub_tables.is_empty() {
        None
    } else {
        Some(state)
    }
}

/// Set `table[key] = new` in place, preserving the existing value's
/// decor (trailing inline comments survive) per the spec's
/// byte-preserving merge contract. `Table::insert` would replace the
/// whole item and drop that decor; a plain insert is used only when the
/// key is absent or not a scalar.
fn set_str_preserving_decor(table: &mut dyn TableLike, key: &str, new: &str) {
    if let Some(existing) = table.get_mut(key).and_then(toml_edit::Item::as_value_mut) {
        let mut replacement = toml_edit::Value::from(new);
        *replacement.decor_mut() = existing.decor().clone();
        *existing = replacement;
    } else {
        table.insert(key, toml_edit::value(new));
    }
}

/// Get-or-insert a child table under `parent`, returning it as a
/// `TableLike` so BOTH the standard `[header]` form AND the inline
/// `key = { … }` form are editable. The manifest schema accepts inline
/// deployed tables (e.g. `kv_namespaces = { sessions = "…" }`), so
/// `as_table_mut()` — which only matches the standard form — would fail
/// writeback for a perfectly valid manifest and strand a just-created
/// cloud resource uncheckpointed.
fn get_or_insert_table_like<'parent>(
    parent: &'parent mut dyn TableLike,
    key: &str,
    context: &str,
) -> Result<&'parent mut dyn TableLike, String> {
    if parent.get(key).is_none() {
        parent.insert(key, table());
    }
    parent
        .get_mut(key)
        .and_then(toml_edit::Item::as_table_like_mut)
        .ok_or_else(|| {
            format!("{context}: `{key}` exists but is not a table; refusing to edit in place")
        })
}

/// Check the existing file and its canonical parent's sibling-file capability
/// before creating cloud resources whose identifiers must be checkpointed.
fn assert_manifest_writable(manifest_path: &Path) -> Result<(), String> {
    let probe = || -> io::Result<()> {
        let _file = fs::OpenOptions::new().write(true).open(manifest_path)?;
        let target = fs::canonicalize(manifest_path)?;
        let parent = target
            .parent()
            .ok_or_else(|| io::Error::other("manifest has no parent"))?;
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
        tempfile::Builder::new()
            .prefix(".edgezero-write-probe-")
            .tempfile_in(parent)?
            .close()
    };
    probe().map_err(|err| format!(
        "manifest {} is not writable for atomic writeback ({err}); cloud provision records created resource ids here. An unwritable manifest or target directory would leave remote resources UNTRACKED. Fix the file and target-directory permissions and re-run.",
        manifest_path.display()
    ))
}

/// Merge `state` into `[adapters.<adapter_name>.deployed]` inside
/// `manifest_path`, preserving all sibling content and adjacent
/// operator comments via `toml_edit`. `adapter_name` MUST be the
/// canonical operator-spelled key (result of
/// `manifest.adapter_entry(...)`); passing the raw `args.adapter`
/// risks creating a parallel lowercased `[adapters.cloudflare.deployed]`
/// beside an operator-spelled `[adapters.Cloudflare]` table.
///
/// `state.fields` become scalar leaves; `state.sub_tables` become
/// nested `[<sub_name>]` sub-tables under `.deployed`. When
/// `dry_run` is true the helper builds the doc in memory then
/// returns without writing — used by callers who want the write
/// gated on the same `--dry-run` semantic as the surrounding
/// dispatch.
///
/// **Adapter-emitted schema check**: every key in `state.fields` and
/// `state.sub_tables` MUST be in the known `ManifestAdapterDeployed`
/// schema AND in `owned_fields`. `validate_deployed_field_ownership`
/// gates operator-written manifests before dispatch; this gate does
/// the same for adapter-emitted output before writing back. Without
/// it, a buggy adapter's `AdapterDeployedState` could persist
/// unknown or non-owned keys into `edgezero.toml`, breaking future
/// manifest loads.
pub(crate) fn merge_deployed_into_manifest(
    manifest_path: &Path,
    adapter_name: &str,
    state: &adapter_registry::AdapterDeployedState,
    owned_fields: &[&str],
    dry_run: bool,
) -> Result<(), String> {
    // The canonical `ManifestAdapterDeployed` schema — the field
    // arrays live on the struct itself in `edgezero_core::manifest`
    // so this check tracks the schema without a hand-copied duplicate
    // list to drift.
    use edgezero_core::manifest::ManifestAdapterDeployed;

    for key in state.fields.keys() {
        if !ManifestAdapterDeployed::SCALAR_FIELDS.contains(&key.as_str()) {
            return Err(format!(
                "adapter `{adapter_name}` returned unknown deployed field `{key}` (known scalar fields: [{}])",
                ManifestAdapterDeployed::SCALAR_FIELDS.join(", ")
            ));
        }
        if !owned_fields.contains(&key.as_str()) {
            return Err(format!(
                "adapter `{adapter_name}` returned deployed field `{key}` it does not own (owned: [{}])",
                owned_fields.join(", ")
            ));
        }
    }
    for key in state.sub_tables.keys() {
        if !ManifestAdapterDeployed::SUB_TABLE_FIELDS.contains(&key.as_str()) {
            return Err(format!(
                "adapter `{adapter_name}` returned unknown deployed sub-table `{key}` (known sub-tables: [{}])",
                ManifestAdapterDeployed::SUB_TABLE_FIELDS.join(", ")
            ));
        }
        if !owned_fields.contains(&key.as_str()) {
            return Err(format!(
                "adapter `{adapter_name}` returned deployed sub-table `{key}` it does not own (owned: [{}])",
                owned_fields.join(", ")
            ));
        }
    }

    let raw = fs::read_to_string(manifest_path)
        .map_err(|err| format!("read {}: {err}", manifest_path.display()))?;
    let mut doc: DocumentMut = raw
        .parse()
        .map_err(|err| format!("parse {}: {err}", manifest_path.display()))?;

    // `entry(...).or_insert_with(table)` avoids the `IndexMut` lint
    // (`clippy::indexing_slicing`) that fires on `doc["adapters"]`.
    // If a sibling exists but isn't a table, we bail cleanly instead
    // of clobbering it — mirrors the fastly adapter's editor pattern.
    // Use `TableLike` access at EVERY level (including top-level
    // `adapters`) so a manifest that declares any of `adapters`, the
    // per-adapter table, `deployed`, or a sub-table like `kv_namespaces`
    // in inline `key = { … }` form is still editable. `as_table_mut()`
    // matches only the `[header]` form and would reject valid inline
    // state, stranding a just-created cloud resource uncheckpointed.
    let adapters_item = doc.entry("adapters").or_insert_with(table);
    let adapters_tbl = adapters_item.as_table_like_mut().ok_or_else(|| {
        format!(
            "{}: `adapters` exists but is not a table; refusing to edit in place",
            manifest_path.display()
        )
    })?;
    let named_tbl = get_or_insert_table_like(
        adapters_tbl,
        adapter_name,
        &format!("{}: adapters", manifest_path.display()),
    )?;
    let deployed_tbl = get_or_insert_table_like(
        named_tbl,
        "deployed",
        &format!("{}: adapters.{adapter_name}", manifest_path.display()),
    )?;

    for (key, val) in &state.fields {
        set_str_preserving_decor(deployed_tbl, key, val);
    }
    // Add or update only: a cloud ID is never dropped silently. Adapters read
    // IDs by logical key. A retained entry can become active again when a
    // store reuses that key, even across Cloudflare's KV-to-config cutover.
    for (sub_name, sub_map) in &state.sub_tables {
        let sub_tbl = get_or_insert_table_like(
            deployed_tbl,
            sub_name,
            &format!(
                "{}: adapters.{adapter_name}.deployed",
                manifest_path.display()
            ),
        )?;
        for (key, val) in sub_map {
            set_str_preserving_decor(sub_tbl, key, val);
        }
    }

    let updated = doc.to_string();
    if updated == raw {
        if dry_run {
            stream::info_line(&format!(
                "[edgezero] dry-run: `{}` already carries the same deployed writeback for adapter `{adapter_name}`; no change",
                manifest_path.display()
            ));
        }
        return Ok(());
    }
    if dry_run {
        let diff = TextDiff::from_lines(&raw, &updated);
        let path_display = manifest_path.display().to_string();
        return write_preview(&format!(
            "[edgezero] dry-run: would rewrite `{}` with deployed writeback for adapter `{adapter_name}`:\n{}",
            manifest_path.display(),
            diff.unified_diff()
                .context_radius(3)
                .header(&path_display, &path_display),
        ));
    }
    // Preserve supported top-level manifest symlinks and the target's mode.
    let target = fs::canonicalize(manifest_path)
        .map_err(|err| format!("resolve {}: {err}", manifest_path.display()))?;
    let permissions = fs::metadata(&target)
        .map_err(|err| format!("inspect {}: {err}", manifest_path.display()))?
        .permissions();
    atomic_file::replace(&target, updated.as_bytes(), Some(permissions))
        .map_err(|err| format!("write {}: {err}", manifest_path.display()))?;
    Ok(())
}

/// Validate the selected manifest, resolve stores and dispatch the live transaction.
fn validate_and_dispatch(
    ctx: &DispatchContext<'_>,

    manifest: &Manifest,
    deployed: Option<&AdapterDeployedState>,
    mode: adapter_registry::ProvisionMode,
    dry_run: bool,
) -> Result<adapter_registry::ProvisionOutcome, String> {
    ctx.adapter.validate_adapter_manifest(
        ctx.manifest_root,
        ctx.adapter_cfg.adapter.manifest.as_deref(),
        ctx.adapter_cfg.adapter.component.as_deref(),
        // provision may refresh a single-component selector mismatch.
        true,
    )?;
    let env_config = effective_manifest_environment(manifest, ctx.adapter_name, env::vars());
    reject_merged_id_collisions(ctx.adapter_name, ctx.adapter, manifest, &env_config)?;
    let config_ids = resolve_kind(manifest.stores.config.as_ref(), &env_config, "config")?;
    let kv_ids = resolve_kind(manifest.stores.kv.as_ref(), &env_config, "kv")?;
    let secret_ids = resolve_kind(manifest.stores.secrets.as_ref(), &env_config, "secrets")?;
    let stores = ProvisionStores {
        config: &config_ids,
        kv: &kv_ids,
        secrets: &secret_ids,
    };
    ctx.adapter.provision(
        ctx.manifest_root,
        ctx.adapter_cfg.adapter.manifest.as_deref(),
        ctx.adapter_cfg.adapter.component.as_deref(),
        &stores,
        deployed,
        mode,
        dry_run,
    )
}

/// Shared ordered local pipeline; only the supplied filesystem root changes
/// between real writes and staged previews.
fn run_local_transaction(
    dispatch: &DispatchContext<'_>,
    manifest: &Manifest,
    deployed: Option<&AdapterDeployedState>,
    baseline: &[(PathBuf, String)],
    entries: Option<&[TypedSecretEntry<'_>]>,
) -> Result<(Vec<PathBuf>, ProvisionOutcome), String> {
    let written = write_baseline_to_disk(dispatch.manifest_root, baseline)?;
    let mut outcome = validate_and_dispatch(
        dispatch,
        manifest,
        deployed,
        adapter_registry::ProvisionMode::Local,
        false,
    )?;
    if outcome.error.is_none()
        && let Some(typed_entries) = entries
    {
        let typed_result = dispatch.adapter.provision_typed(
            dispatch.manifest_root,
            dispatch.adapter_cfg.adapter.manifest.as_deref(),
            dispatch.adapter_cfg.adapter.component.as_deref(),
            typed_entries,
            adapter_registry::ProvisionMode::Local,
            false,
        );
        outcome = match typed_result {
            Ok(typed) => merge_provision_outcomes(outcome, typed),
            Err(error) => outcome.with_error(error),
        };
    }
    Ok((written, outcome))
}

fn merge_provision_outcomes(
    mut base: ProvisionOutcome,
    typed: ProvisionOutcome,
) -> ProvisionOutcome {
    base.entries.extend(typed.entries);
    base.error = base.error.or(typed.error);
    if let Some(typed_state) = typed.deployed {
        let state = base
            .deployed
            .get_or_insert_with(AdapterDeployedState::default);
        state.fields.extend(typed_state.fields);
        for (name, fields) in typed_state.sub_tables {
            state.sub_tables.entry(name).or_default().extend(fields);
        }
    }
    base
}

/// Resolve an adapter's declared artifacts into project/staged pairs.
#[cfg(test)]
pub(crate) fn build_dry_run_allow_list(
    project_root: &Path,
    staged_root: &Path,
    adapter_name: &str,
    adapter_manifest_abs: &Path,
) -> Result<DryRunAllowList, String> {
    let relative = adapter_manifest_abs
        .strip_prefix(staged_root)
        .map_err(|err| format!("adapter manifest is outside staging: {err}"))?;
    resolve_dry_run_allow_list(
        project_root,
        staged_root,
        adapter_name,
        &AdapterLocalContext::new(relative.to_str(), None, None),
    )
}

/// Snapshot the pre-provision content of every diff-target file in the
/// staged tree, keyed by its staged path. Captured at staging time (T1),
/// BEFORE the adapter writes into the tempdir, so the dry-run diff's
/// "before" side reflects a single consistent worktree snapshot instead of
/// re-reading the live project files at render time (T2). An external
/// process rewriting `edgezero.toml` / `.env` mid-run can then no longer
/// smear two snapshots together into a misleading diff. Files absent at T1
/// are simply omitted -- their "before" side is empty, exactly as a
/// freshly synthesised manifest should read.
fn capture_pristine_snapshot(allow_list: &DryRunAllowList) -> BTreeMap<PathBuf, String> {
    allow_list
        .pairs
        .iter()
        .filter_map(|(_project, staged)| {
            fs::read_to_string(staged)
                .ok()
                .map(|body| (staged.clone(), body))
        })
        .collect()
}

/// Obtain reporting policy from the registered adapter.
fn resolve_dry_run_allow_list(
    manifest_root: &Path,
    staged_root: &Path,
    adapter_name: &str,
    context: &AdapterLocalContext<'_>,
) -> Result<DryRunAllowList, String> {
    let adapter = adapter_registry::get_adapter(adapter_name)
        .ok_or_else(|| format!("unknown adapter `{adapter_name}`"))?;
    let layout = local_layout(
        manifest_root,
        adapter,
        context.manifest(),
        context.crate_path(),
        context.component(),
    )?;
    let mut pairs = Vec::new();
    let mut kinds = BTreeMap::new();
    for artifact in layout.artifacts {
        let project = manifest_root.join(&artifact.path);
        kinds.insert(project.clone(), artifact.kind);
        pairs.push((project, staged_root.join(&artifact.path)));
    }
    Ok(DryRunAllowList { kinds, pairs })
}

/// Permission delta (`project_mode`, `staged_mode`) between a project file
/// and its staged twin, in the low 9 mode bits, or `None` when they match
/// (or either mode can't be read). Lets the dry-run preview a
/// permission-only repair the content diff would otherwise hide.
#[cfg(unix)]
fn staged_mode_change(proj_path: &Path, staged_path: &Path) -> Option<(u32, u32)> {
    use std::os::unix::fs::PermissionsExt as _;
    let proj = fs::metadata(proj_path).ok()?.permissions().mode() & 0o777;
    let staged = fs::metadata(staged_path).ok()?.permissions().mode() & 0o777;
    (proj != staged).then_some((proj, staged))
}

#[cfg(not(unix))]
fn staged_mode_change(_proj_path: &Path, _staged_path: &Path) -> Option<(u32, u32)> {
    None
}

/// A dry run's step lines: each status line with staged-tempdir paths
/// rewritten back to project-relative AND each verb prefixed with "would ".
/// They open the dry-run report, and are the `--format json` entries.
fn dry_run_step_lines(
    project_root: &Path,
    staged_root: &Path,
    outcome: &adapter_registry::ProvisionOutcome,
) -> Vec<String> {
    outcome
        .status_lines()
        .into_iter()
        .map(|line| dry_run_step_line(project_root, staged_root, line))
        .collect()
}

fn dry_run_step_line(project_root: &Path, staged_root: &Path, line: &str) -> String {
    let rewritten = line.replace(
        staged_root.to_string_lossy().as_ref(),
        project_root.to_string_lossy().as_ref(),
    );
    rewritten
        .replacen("wrote ", "would write ", 1)
        .replacen("created ", "would create ", 1)
        .replacen("appended ", "would append ", 1)
        // Fastly pins a deployed `service_id` into fastly.toml; Cloudflare
        // upserts a `kv binding` into wrangler.toml; Axum `ensured` the
        // `.edgezero/.env` file. All were reported in the factual past
        // tense, so a dry-run read as if the write had already happened --
        // rewrite them to the conditional too. `ensured` is applied before
        // `wrote`/`appended` above already ran, so a line carrying both
        // (`ensured X + appended Y`) gets both verbs rewritten.
        .replacen("pinned ", "would pin ", 1)
        .replacen("kv binding ", "would bind kv ", 1)
        .replacen("ensured ", "would ensure ", 1)
}

/// Render the dry-run report: the step lines ([`dry_run_step_lines`]) +
/// per-file unified diff. Status-line rewriting (`wrote X` → `would write
/// X`) uses only the (`project_root`, `staged_root`) prefix swap plus a
/// verb-prefix table.
pub(crate) fn render_dry_run_report(
    project_root: &Path,
    staged_root: &Path,
    allow_list: &DryRunAllowList,
    outcome: &adapter_registry::ProvisionOutcome,
    pristine: Option<&BTreeMap<PathBuf, String>>,
) -> String {
    let mut out = String::new();

    for step in dry_run_step_lines(project_root, staged_root, outcome) {
        out.push_str(&step);
        out.push('\n');
    }

    // Per-file diff section: caller-provided pairs already resolved
    // (project_path, staged_path).
    for (proj_path, staged_path) in &allow_list.pairs {
        if !staged_path.exists() {
            continue;
        }
        let new = fs::read_to_string(staged_path).unwrap_or_default();
        // The "before" side. In snapshot mode (`pristine` is `Some`) it is
        // read from the T1 staging snapshot keyed by `staged_path`, so the
        // diff reflects one consistent worktree instant even if an external
        // process rewrites the live file mid-run; an absent key means the
        // file did not exist at T1 (empty "before"). The snapshot was taken
        // from the staged copy, which artifact staging builds WITHOUT
        // following symlinks, so no external target's bytes can leak in.
        //
        // Legacy mode (`None`, unit tests only) reads the live project file.
        // We still must NOT follow a symlinked project file there: the real
        // provision writer rejects a symlinked `.env` / `.dev.vars` target,
        // so following the link would read (and render into the diff) the
        // content of whatever it points at -- e.g. `~/.aws/credentials`.
        let old = match pristine {
            Some(snapshot) => snapshot.get(staged_path).cloned().unwrap_or_default(),
            None => {
                if proj_path
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.file_type().is_symlink())
                {
                    String::new()
                } else {
                    fs::read_to_string(proj_path).unwrap_or_default()
                }
            }
        };
        if old == new {
            // Content is identical, but a PERMISSION-only repair (e.g.
            // tightening a 0644 secret-carriage file to 0600) is still a
            // real mutation the operator must see. The staged copy carries
            // the mode the real run would apply, so a mode delta here means
            // the live run would chmod the file -- preview it instead of
            // silently skipping.
            if let Some((from, to)) = staged_mode_change(proj_path, staged_path) {
                let display = proj_path.display();
                let mode_line = format!(
                    "\n--- {display}\n+++ {display}\n  would change file mode {from:04o} -> {to:04o}\n"
                );
                out.push_str(&mode_line);
            }
            continue;
        }
        // Context lines carry credentials too. Apply the adapter-selected
        // format policy to both sides before computing any diff context.
        let kind = allow_list
            .kinds
            .get(proj_path)
            .copied()
            .unwrap_or(LocalArtifactKind::Text);
        let old_render = render_artifact_body(&old, kind);
        let new_render = render_artifact_body(&new, kind);
        if old_render == new_render {
            // Only redacted contents changed. Emit a
            // single line so the operator knows something changed
            // without leaking the specific keys or values.
            let path_display = proj_path.display();
            out.push('\n');
            out.push_str("--- ");
            out.push_str(&path_display.to_string());
            out.push_str("\n+++ ");
            out.push_str(&path_display.to_string());
            out.push_str("\n@@ (redacted: local artifact -- contents differ) @@\n");
            continue;
        }
        let diff = TextDiff::from_lines(&old_render, &new_render);
        let path_display = proj_path.display().to_string();
        out.push('\n');
        out.push_str(
            &diff
                .unified_diff()
                .context_radius(2)
                .header(&path_display, &path_display)
                .to_string(),
        );
    }
    out
}

fn render_artifact_body(body: &str, kind: LocalArtifactKind) -> String {
    match kind {
        LocalArtifactKind::Text => body.to_owned(),
        LocalArtifactKind::Env => redact_env_body_for_diff(body),
        LocalArtifactKind::SensitiveToml => {
            let Ok(mut value) = toml::from_str::<toml::Value>(body) else {
                return "# <redacted TOML contents>\n".to_owned();
            };
            redact_toml_values(&mut value);
            // Serializing fresh values drops comments and decoration that can
            // also contain credentials. Never fall back to original bytes.
            toml::to_string_pretty(&value)
                .unwrap_or_else(|_error| "# <redacted TOML contents>\n".to_owned())
        }
        _ => "# <redacted artifact contents>\n".to_owned(),
    }
}

fn redact_toml_values(value: &mut toml::Value) {
    match value {
        toml::Value::Table(table) => {
            for (_, child) in table.iter_mut() {
                redact_toml_values(child);
            }
        }
        toml::Value::Array(values) => {
            for child in values {
                redact_toml_values(child);
            }
        }
        toml::Value::String(_)
        | toml::Value::Integer(_)
        | toml::Value::Float(_)
        | toml::Value::Boolean(_)
        | toml::Value::Datetime(_) => {
            *value = toml::Value::String("<redacted>".to_owned());
        }
    }
}

fn write_preview(report: &str) -> Result<(), String> {
    // `--format json` keeps stdout for the envelope; the preview goes to
    // stderr with the rest of the human-readable output.
    if crate::info_to_stderr() {
        stream::info_line(report);
        return Ok(());
    }
    stream::stdout_line(report).map_err(|err| format!("write provision preview: {err}"))
}

/// Redact entire logical values, malformed prefixes, and untrusted comments.
fn redact_env_body_for_diff(body: &str) -> String {
    let mut out = String::new();
    for record in redaction_records(body) {
        if record.raw.trim() == EDGEZERO_PROVISION_HEADER {
            out.push_str(record.raw);
            continue;
        }
        if let Some(entry) = record.assignment {
            // A comment may contain a credential which merely resembles a key.
            out.push_str(if entry.commented { "# " } else { entry.prefix });
            out.push_str("<redacted>");
            // Preserve the number of physical lines without copying their contents.
            for _ in 0..record.raw.bytes().filter(|ch| *ch == b'\n').count() {
                out.push('\n');
            }
        } else if record.raw.trim().is_empty() {
            out.push_str(record.raw);
        } else {
            if record.raw.trim_start().starts_with('#') {
                out.push_str("# ");
            }
            out.push_str("<redacted>");
            if record.raw.ends_with('\n') {
                out.push('\n');
            }
        }
    }
    out
}

/// The `(true, true)` dispatch arm: synthesise the baseline manifest
/// (bytes only — no I/O against the real worktree), then stage the
/// declared artifacts and Cargo/application metadata into a private tempdir and
/// run validate + build stores + dispatch entirely against the staged
/// root. The real worktree is never mutated.
///
/// The synthesiser runs against the REAL `manifest_root` because it
/// produces bytes only; every subsequent filesystem-touching call
/// (`write_baseline_to_disk`, `validate_adapter_manifest`,
/// `build_stores_against`, `adapter.provision`) receives
/// `staged_root` from inside the `run_with_staging` closure.
fn run_local_dry_run(
    adapter: &'static dyn adapter_registry::Adapter,
    manifest: &Manifest,
    adapter_cfg: &ManifestAdapter,
    manifest_root: &Path,
    args: &ProvisionArgs,
    app_name: &str,
    deployed: Option<&AdapterDeployedState>,
) -> Result<adapter_registry::ProvisionOutcome, String> {
    let definition = &adapter_cfg.adapter;
    let local_context = AdapterLocalContext::new(
        definition.manifest.as_deref(),
        definition.crate_path.as_deref(),
        definition.component.as_deref(),
    );
    let baseline_pairs = adapter.synthesise_baseline_manifest(
        manifest_root,
        definition.manifest.as_deref(),
        definition.crate_path.as_deref(),
        definition.component.as_deref(),
        app_name,
        deployed,
        &outbound_hosts_for(manifest, adapter.name())?,
    )?;
    let adapter_crate_rel = adapter_cfg
        .adapter
        .crate_path
        .as_deref()
        .map_or_else(|| Path::new("."), Path::new);
    let (staged_result, tempdir) = run_with_staging(
        manifest_root,
        adapter_crate_rel,
        |staged_root, _staged_crate| {
            // Errors surfaced from within the staging closure carry
            // raw `/var/folders/.../edgezero-staging-*` paths in the
            // formatted messages. Rewrite those back to the project
            // root's display form BEFORE bubbling -- spec §"Dry-run":
            // stdout must NEVER contain raw tempdir paths, in either
            // the success (status_lines) or error path.
            let staged_str = staged_root.to_string_lossy().into_owned();
            let project_str = manifest_root.to_string_lossy().into_owned();
            let sanitize = |err: String| err.replace(&staged_str, &project_str);
            // Snapshot the diff-target files NOW, before any baseline or
            // provision write mutates the staged tree, so the report's
            // "before" side is a single consistent worktree instant. Keys
            // match the allow-list rebuilt below the closure (same
            // `staged_root` + manifest resolution).
            stage_local_artifacts(
                manifest_root,
                staged_root,
                adapter,
                adapter_cfg.adapter.manifest.as_deref(),
                adapter_cfg.adapter.crate_path.as_deref(),
                adapter_cfg.adapter.component.as_deref(),
            )?;
            let pristine = capture_pristine_snapshot(&resolve_dry_run_allow_list(
                manifest_root,
                staged_root,
                &args.adapter,
                &local_context,
            )?);
            let dispatch = DispatchContext {
                adapter,
                adapter_cfg,
                adapter_name: &args.adapter,
                manifest_root: staged_root,
            };
            let (synthesised, outcome) =
                run_local_transaction(&dispatch, manifest, deployed, &baseline_pairs, None)
                    .map_err(sanitize)?;
            // Prepend baseline-write lines with staged paths rewritten
            // back to project-relative form (spec §"Dry-run": stdout
            // must NEVER carry raw tempdir paths).
            let rewritten = prepend_baseline_status_lines_with_rewrite(
                &args.adapter,
                &synthesised,
                outcome,
                |path| {
                    path.display()
                        .to_string()
                        .replace(&staged_str, &project_str)
                },
            );
            Ok((rewritten, pristine))
        },
    )?;
    let (outcome, pristine) = staged_result;

    let staged_root = tempdir.path();
    let allow_list =
        resolve_dry_run_allow_list(manifest_root, staged_root, &args.adapter, &local_context)?;
    let report = render_dry_run_report(
        manifest_root,
        staged_root,
        &allow_list,
        &outcome,
        Some(&pristine),
    );
    // Only emit the report if it's non-empty (avoids extraneous blank
    // log lines when the adapter status_lines are empty and no
    // allow-list file differs).
    if !report.is_empty() {
        write_preview(&report)?;
    }
    // Replace the entries with the report's step lines: the rewritten
    // "would write ..." lines with staged-tempdir paths swapped back to
    // project-relative form. The raw entries would leak `/var/folders/…`
    // tempdir paths to operators (spec §"Dry-run": output must NEVER contain
    // raw tempdir paths), and `run_provision` does not re-log these, since
    // the report above already showed them. The per-file diff stays in the
    // report only. The `deployed` payload is intentionally kept: cloud
    // writeback under (false, _) uses it, and local dry-run today always
    // sees `None` there (adapters populate `deployed` only when writing
    // real cloud state).
    let previewed = adapter_registry::ProvisionOutcome::from_status_lines(dry_run_step_lines(
        manifest_root,
        staged_root,
        &outcome,
    ));
    let rebuilt = match outcome.deployed {
        Some(state) => previewed.with_deployed(state),
        None => previewed,
    };
    // Carry a partial-failure error through: `run_provision` returns
    // `Err(outcome.error)` after writeback, so an adapter that reported
    // `with_error` fails the dry-run instead of exiting zero. SANITISE it
    // first -- the adapter built it against the staged tempdir, and spec
    // §"Dry-run" forbids raw tempdir paths in output on the error path too.
    Ok(match outcome.error {
        Some(err) => {
            let sanitised = err.replace(
                staged_root.to_string_lossy().as_ref(),
                manifest_root.to_string_lossy().as_ref(),
            );
            rebuilt.with_error(sanitised)
        }
        None => rebuilt,
    })
}

fn stage_local_artifacts(
    project: &Path,
    staged: &Path,
    adapter: &dyn adapter_registry::Adapter,
    manifest: Option<&str>,
    crate_path: Option<&str>,
    component: Option<&str>,
) -> Result<(), String> {
    let layout = local_layout(project, adapter, manifest, crate_path, component)?;
    for path in layout
        .artifacts
        .iter()
        .map(|artifact| &artifact.path)
        .chain(layout.serve_env.iter())
    {
        let source = project.join(path);
        if source.is_file() {
            let target = staged.join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|err| err.to_string())?;
            }
            match fs::copy(&source, &target) {
                Ok(_) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(format!("stage {}: {err}", source.display())),
            }
        }
    }
    Ok(())
}

/// Stage application/Cargo metadata in a private directory. The body stages
/// adapter-declared artifacts before dispatch; unrelated source and runtime
/// state are never copied.
pub(crate) fn run_with_staging<F, R>(
    project_root: &Path,
    adapter_crate_rel: &Path,
    body: F,
) -> Result<(R, tempfile::TempDir), String>
where
    F: FnOnce(&Path, &Path) -> Result<R, String>,
{
    run_with_staging_in(project_root, adapter_crate_rel, &env::temp_dir(), body)
}

fn run_with_staging_in<F, R>(
    project_root: &Path,
    adapter_crate_rel: &Path,
    temp_parent: &Path,
    body: F,
) -> Result<(R, tempfile::TempDir), String>
where
    F: FnOnce(&Path, &Path) -> Result<R, String>,
{
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(fs::Permissions::from_mode(0o700))
    };
    let tempdir = builder
        .tempdir_in(temp_parent)
        .map_err(|err| format!("failed to create staging tempdir: {err}"))?;
    let staged_root = tempdir.path();

    // Keep transient copies of secrets outside the project, including when
    // the caller's temporary-directory setting points into the source tree.
    let project_canon =
        fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
    let staged_canon = fs::canonicalize(staged_root).unwrap_or_else(|_| staged_root.to_path_buf());
    if staged_canon.starts_with(&project_canon) {
        return Err(format!(
            "staging tempdir {} is inside the project tree {} -- `TMPDIR` points into the \
             project. Temporary secret-bearing files must stay outside the project. \
             Set `TMPDIR` to a directory OUTSIDE the project and re-run.",
            staged_canon.display(),
            project_canon.display()
        ));
    }

    // Copy `edgezero.toml` (read-only input). Symlinking would be
    // tempting as an optimisation, but for the default
    // `--manifest edgezero.toml` shape `project_root` is "." and
    // `project_root.join("edgezero.toml")` is `./edgezero.toml`.
    // Unix `symlink(src, dst)` interprets a relative `src` as
    // relative to `dst`'s parent — so
    // `staged_root/edgezero.toml -> ./edgezero.toml` resolves back
    // to `staged_root/edgezero.toml` itself, a broken self-loop.
    // Copying is small and correct.
    let edgezero_toml = project_root.join("edgezero.toml");
    if edgezero_toml.exists() {
        let staged_edgezero = staged_root.join("edgezero.toml");
        if let Some(parent) = staged_edgezero.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create staged parent dir: {err}"))?;
        }
        fs::copy(&edgezero_toml, &staged_edgezero)
            .map_err(|err| format!("failed to stage edgezero.toml: {err}"))?;
    }

    let staged_crate = staged_root.join(adapter_crate_rel);
    fs::create_dir_all(&staged_crate)
        .map_err(|err| format!("create staged crate directory: {err}"))?;
    // Crate-name discovery and workspace-inherited package metadata need only
    // Cargo manifests along this ancestry, never source/build/cache trees.
    // These are read-only inputs: follow source links as real discovery does,
    // while copying their bytes into regular files in the private staging tree.
    for relative in adapter_crate_rel.ancestors() {
        let cargo = relative.join("Cargo.toml");
        let source = project_root.join(&cargo);
        match fs::copy(&source, staged_root.join(&cargo)) {
            Ok(_) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(format!("stage {}: {err}", source.display())),
        }
    }

    // Create an empty state directory; only declared artifacts are staged.
    let dot_edgezero = project_root.join(".edgezero");
    let staged_dot = staged_root.join(".edgezero");
    reject_symlink_components(
        project_root,
        &dot_edgezero,
        "the local-state directory `<project>/.edgezero`",
    )?;
    fs::create_dir_all(&staged_dot)
        .map_err(|err| format!("failed to create staged .edgezero/: {err}"))?;

    let result = body(staged_root, &staged_crate)?;
    Ok((result, tempdir))
}

#[cfg(test)]
#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "keep test-only adapters and fixture types alongside their scenarios"
)]
mod tests {
    use super::*;
    use crate::args::{OutputFormat, ProvisionArgs};
    use crate::test_support::{
        EnvOverride, LAYOUT_TEST_ADAPTER, PROVISION_MANIFEST, manifest_guard,
    };
    use edgezero_adapter::registry::{
        ActionOutcome, Adapter, AdapterAction, AdapterExecContext, ProvisionMode, ProvisionOutcome,
        get_adapter, register_adapter,
    };
    use edgezero_core::app_config::{SecretField, SecretKind, SecretPathSegment};
    use std::borrow::Cow;
    use std::collections::BTreeMap;
    use std::env;
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tempfile::TempDir;

    // ----- fixtures for CLI-owned first-run bootstrap synthesis -----
    //
    // A distinct fake adapter (`__test_bootstrap_fake__`) is
    // registered per-test into the global adapter registry via the
    // public `register_adapter` helper. The `manifest_guard()` mutex
    // already serialises tests that touch the registry, so a
    // second registration under the same name from a concurrent
    // test cannot race. Observability is via two module-scope
    // `AtomicBool` flags — `SYNTH_CALLED` for the synthesiser call
    // and `VALIDATE_SAW_FILE` for the downstream
    // `validate_adapter_manifest` invariant.
    //
    // The fake echoes `adapter_manifest_path` back as the
    // synthesised file's relative path, mirroring the Spin override
    // that the Spin synthesiser lands — the file must land at
    // `<root>/<adapter_cfg.adapter.manifest>`, NOT at a hard-coded
    // path.

    const FAKE_MANIFEST_BODY: &str = r#"
[app]
name = "demo-app"

[adapters.__test_bootstrap_fake__.adapter]
crate = "crates/spin"
manifest = "crates/spin/spin.toml"

[adapters.__test_bootstrap_fake__.commands]
build = "echo"
deploy = "echo"
serve = "echo"
"#;

    static FAKE_ADAPTER: FakeBootstrapAdapter = FakeBootstrapAdapter;
    static NO_FIELDS_FAKE_ADAPTER: NoFieldsFakeAdapter = NoFieldsFakeAdapter;
    static RECORDED_DRY_RUN: AtomicBool = AtomicBool::new(false);
    // Captures the `deployed` argument the CLI passes into
    // `FakeBootstrapAdapter::synthesise_baseline_manifest`. Used by
    // Section-4 tests that assert `deployed_state_for` translated a
    // real `[adapters.<name>.deployed]` block and threaded it
    // through — not left it silently `None`.
    static RECORDED_SYNTH_DEPLOYED: Mutex<Option<AdapterDeployedState>> = Mutex::new(None);
    // captures the `TypedSecretEntry` slice the CLI passes
    // into `FakeBootstrapAdapter::provision_typed`. Recorded as
    // `(store_id, field_name, key_value)` triples because the entry
    // itself borrows from the `ValidationContext`'s raw config; the
    // owned form outlives the closure so tests can read it back.
    static RECORDED_TYPED_ENTRIES: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
    static SYNTH_CALLED: AtomicBool = AtomicBool::new(false);
    static VALIDATE_SAW_FILE: AtomicBool = AtomicBool::new(false);
    // When set, the fake's base `provision` returns a partial-failure
    // (`with_error`) outcome; `TYPED_CALLED` records whether the typed arm
    // ran, so a dry-run test can prove it is skipped after a base failure.
    static PROVISION_SHOULD_ERROR: AtomicBool = AtomicBool::new(false);
    static TYPED_CALLED: AtomicBool = AtomicBool::new(false);
    static PROVISION_CALLED: AtomicBool = AtomicBool::new(false);
    // Captures the (staged) manifest root the fake's `provision` saw when it
    // returned a partial-failure error, so a dry-run test can assert the
    // staged tempdir path is stripped from the surfaced error.
    static RECORDED_PROVISION_ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);

    /// RAII guard: on `set`, chdir into `new_cwd`; on drop, restore
    /// the previous cwd. Callers MUST hold `manifest_guard()` while
    /// this is live — process cwd is global state and can only be
    /// mutated safely under that serialisation lock.
    struct CwdGuard(PathBuf);

    struct FakeBootstrapAdapter;

    struct NoFieldsFakeAdapter;

    impl CwdGuard {
        fn set(new_cwd: &Path) -> io::Result<Self> {
            let prev = env::current_dir()?;
            env::set_current_dir(new_cwd)?;
            Ok(Self(prev))
        }
    }

    impl Drop for CwdGuard {
        fn drop(&mut self) {
            // Best-effort cwd restore during unwind or normal drop.
            // A failure here is unrecoverable at the drop site; the
            // manifest_guard() lock the caller holds is released
            // regardless, so the next test acquiring it will
            // set_current_dir explicitly if it needs to.
            drop(env::set_current_dir(&self.0));
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "the fake overrides name/deployed_fields/provision/provision_typed/single_store_kinds/synthesise_baseline_manifest/validate_adapter_manifest; every other trait method inherits its default (no-op or Unsupported)"
    )]
    impl Adapter for FakeBootstrapAdapter {
        fn deployed_fields(&self) -> &'static [&'static str] {
            &["service_id"]
        }

        fn execute(
            &self,
            _action: AdapterAction,
            _args: &[String],
            _ctx: &AdapterExecContext<'_>,
        ) -> Result<ActionOutcome, String> {
            Ok(ActionOutcome::Empty)
        }

        fn name(&self) -> &'static str {
            "__test_bootstrap_fake__"
        }

        fn provision(
            &self,
            manifest_root: &Path,
            _adapter_manifest_path: Option<&str>,
            _component_selector: Option<&str>,
            _stores: &ProvisionStores<'_>,
            _deployed: Option<&AdapterDeployedState>,
            _mode: ProvisionMode,
            dry_run: bool,
        ) -> Result<ProvisionOutcome, String> {
            RECORDED_DRY_RUN.store(dry_run, Ordering::SeqCst);
            PROVISION_CALLED.store(true, Ordering::SeqCst);
            if PROVISION_SHOULD_ERROR.load(Ordering::SeqCst) {
                if let Ok(mut slot) = RECORDED_PROVISION_ROOT.lock() {
                    *slot = Some(manifest_root.to_path_buf());
                }
                // Embed the (staged) manifest root so a dry-run test can
                // prove the error is sanitised before it reaches the operator.
                return Ok(ProvisionOutcome::default()
                    .with_error(format!("base store failed at {}", manifest_root.display())));
            }
            Ok(ProvisionOutcome::default())
        }

        fn provision_typed(
            &self,
            _manifest_root: &Path,
            _adapter_manifest_path: Option<&str>,
            _component_selector: Option<&str>,
            typed_secrets: &[TypedSecretEntry<'_>],
            _mode: ProvisionMode,
            _dry_run: bool,
        ) -> Result<ProvisionOutcome, String> {
            TYPED_CALLED.store(true, Ordering::SeqCst);
            if let Ok(mut slot) = RECORDED_TYPED_ENTRIES.lock() {
                slot.clear();
                slot.extend(typed_secrets.iter().map(|entry| {
                    (
                        entry.store_id.to_owned(),
                        entry.field_name.clone(),
                        entry.key_value.to_owned(),
                    )
                }));
            }
            Ok(ProvisionOutcome::default())
        }

        fn single_store_kinds(&self) -> &'static [&'static str] {
            // The fake advertises `secrets` as Single-capable so the
            // capability-gate test can drive
            // `enforce_single_store_capability` without leaning on a
            // real adapter's registration. Existing fake fixtures
            // declare zero or one secret id, so this override does
            // not regress the other test cases.
            &["secrets"]
        }

        fn synthesise_baseline_manifest(
            &self,
            _manifest_root: &Path,
            adapter_manifest_path: Option<&str>,
            _adapter_crate_path: Option<&str>,
            _component_selector: Option<&str>,
            _app_name: &str,
            deployed: Option<&AdapterDeployedState>,
            _allowed_outbound_hosts: &[String],
        ) -> Result<Vec<(PathBuf, String)>, String> {
            SYNTH_CALLED.store(true, Ordering::SeqCst);
            if let Ok(mut slot) = RECORDED_SYNTH_DEPLOYED.lock() {
                *slot = deployed.cloned();
            }
            let rel = adapter_manifest_path.unwrap_or("spin.toml").to_owned();
            Ok(vec![(PathBuf::from(rel), "# stub\n".to_owned())])
        }

        fn validate_adapter_manifest(
            &self,
            manifest_root: &Path,
            adapter_manifest_path: Option<&str>,
            _component_selector: Option<&str>,
            _allow_component_refresh: bool,
        ) -> Result<(), String> {
            // The synthesised file MUST exist by the time validate
            // runs — that's the invariant this whole guards.
            let rel = adapter_manifest_path.unwrap_or("spin.toml");
            let abs = manifest_root.join(rel);
            if abs.exists() {
                VALIDATE_SAW_FILE.store(true, Ordering::SeqCst);
                Ok(())
            } else {
                Err(format!(
                    "fake validate: {} missing at validate time",
                    abs.display()
                ))
            }
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "the no-fields fake overrides execute/name/provision (required by the trait) and inherits every defaulted method — including deployed_fields, whose default `&[]` is the intent this fake exercises"
    )]
    impl Adapter for NoFieldsFakeAdapter {
        fn execute(
            &self,
            _action: AdapterAction,
            _args: &[String],
            _ctx: &AdapterExecContext<'_>,
        ) -> Result<ActionOutcome, String> {
            Ok(ActionOutcome::Empty)
        }

        fn name(&self) -> &'static str {
            "__test_no_fields_fake__"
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

    fn reset_fake_state() {
        RECORDED_DRY_RUN.store(false, Ordering::SeqCst);
        if let Ok(mut slot) = RECORDED_SYNTH_DEPLOYED.lock() {
            *slot = None;
        }
        if let Ok(mut slot) = RECORDED_TYPED_ENTRIES.lock() {
            slot.clear();
        }
        SYNTH_CALLED.store(false, Ordering::SeqCst);
        VALIDATE_SAW_FILE.store(false, Ordering::SeqCst);
        PROVISION_SHOULD_ERROR.store(false, Ordering::SeqCst);
        TYPED_CALLED.store(false, Ordering::SeqCst);
        PROVISION_CALLED.store(false, Ordering::SeqCst);
        if let Ok(mut slot) = RECORDED_PROVISION_ROOT.lock() {
            *slot = None;
        }
    }

    /// Walks the tree at `root` and returns a sorted `Vec<(relative
    /// path, content bytes)>`. Two calls yield equal `Vec`s iff the
    /// tree is byte-identical. Used by the dry-run cleanliness
    /// assertion — any staging leak that writes into the worktree
    /// flips one of the pairs.
    fn snapshot_dir(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        snapshot_dir_excluding(root, &[])
    }

    /// Same as `snapshot_dir` but skips directories whose file name
    /// matches an entry in `excluded_dir_names` (at any depth).
    /// Used by the app-demo dry-run test: `examples/app-demo/target`
    /// alone is tens of gigabytes of Rust build output whose contents
    /// are irrelevant to "did dry-run mutate the worktree" — reading
    /// them into memory would time the test out with no signal gain.
    fn snapshot_dir_excluding(root: &Path, excluded_dir_names: &[&str]) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        snapshot_walk(root, root, excluded_dir_names, &mut out).expect("snapshot walk");
        out.sort_by(|left, right| left.0.cmp(&right.0));
        out
    }

    fn snapshot_walk(
        base: &Path,
        dir: &Path,
        excluded_dir_names: &[&str],
        out: &mut Vec<(PathBuf, Vec<u8>)>,
    ) -> io::Result<()> {
        for read_result in fs::read_dir(dir)? {
            let entry = read_result?;
            let file_type = entry.file_type()?;
            let path = entry.path();
            if file_type.is_dir() {
                let name = entry.file_name();
                if excluded_dir_names
                    .iter()
                    .any(|excluded| name.as_os_str() == *excluded)
                {
                    continue;
                }
                snapshot_walk(base, &path, excluded_dir_names, out)?;
            } else if !file_type.is_symlink() {
                // Regular files only — symlinks are intentionally
                // skipped so the snapshot excludes symlinks just like artifact staging's
                // regular-files-only semantics.
                let rel = path.strip_prefix(base).unwrap_or(&path).to_path_buf();
                let content = fs::read(&path)?;
                out.push((rel, content));
            } else {
                // Symlink — skip.
            }
        }
        Ok(())
    }

    const SPIN_MANIFEST: &str = "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n";

    fn spin_provision_manifest(environment_default: Option<&str>) -> String {
        let environment = environment_default.map_or_else(String::new, |value| {
            format!(
                r#"
[[environment.variables]]
name = "CONFIG_STORE"
env = "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME"
value = "{value}"
adapters = ["spin"]
"#
            )
        });
        format!(
            r#"
[app]
name = "demo-app"
{environment}
[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "spin.toml"

[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]
"#
        )
    }

    #[test]
    fn spin_provision_baseline_inherits_canonical_http_hosts() {
        let manifest = ManifestLoader::load_from_str("[app]\nname='test'\n[adapters.spin]\n");
        assert_eq!(
            outbound_hosts_for(manifest.manifest(), "spin").unwrap(),
            ["https://*:*".to_owned()]
        );
    }

    #[test]
    fn run_provision_cloud_non_dry_run_succeeds_when_adapter_is_side_effect_free() {
        // Cloud non-dry-run smoke: the CLI dispatch matrix reaches
        // the adapter and exits 0 when the adapter's Cloud arm has no
        // side effects to perform. Uses axum because its Cloud
        // provision is a no-op; any adapter with an empty Cloud arm
        // would fit — the assertion is about the CLI's dispatch,
        // not axum-specific behavior. Stronger dispatch-shape
        // coverage (which dry_run value the adapter observes, which
        // arm of the (local, dry_run) matrix runs) is in the
        // fake-based tests: provision_cloud_dry_run_passes_dry_run
        // _true_to_adapter, provision_local_no_dry_run_writes_to
        // _worktree, provision_local_dry_run_leaves_worktree_clean.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, PROVISION_MANIFEST).expect("write manifest");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);

        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "axum".to_owned(),
            dry_run: false,
            local: false,
            manifest: manifest_path.clone(),
        })
        .expect("side-effect-free adapter cloud provision exits 0");
    }

    #[cfg(feature = "edgezero-adapter-axum")]
    #[test]
    fn axum_multi_secret_ids_pass_provision() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest = PROVISION_MANIFEST.replace(
            "ids = [\"default\"]",
            "ids = [\"default\", \"extra\"]\ndefault = \"default\"",
        );
        fs::write(&manifest_path, manifest).expect("write manifest");
        for dry_run in [true, false] {
            run_provision(&ProvisionArgs {
                format: OutputFormat::Text,
                adapter: "axum".to_owned(),
                dry_run,
                manifest: manifest_path.clone(),
                local: false,
            })
            .expect("Axum provision accepts multiple secret IDs");
        }
    }

    #[test]
    fn run_provision_errors_on_unknown_adapter() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, PROVISION_MANIFEST).expect("write manifest");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);

        let err = run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "wat".to_owned(),
            dry_run: false,
            local: false,
            manifest: manifest_path.clone(),
        })
        .expect_err("unknown adapter must error");
        assert!(
            err.contains("wat"),
            "error should name the unknown adapter: {err}"
        );
    }

    #[test]
    fn run_provision_rejects_malformed_handler_path_before_dispatching() {
        // Provision is the most expensive operation in the CLI --
        // it can create real platform resources. A trigger handler
        // path that isn't a well-formed Rust `module::function`
        // must fail HERE, not after the remote create succeeded.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest_body = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[[triggers.http]]
path = "/"
methods = ["GET"]
handler = "not a valid path"
adapters = ["axum"]
"#;
        fs::write(&manifest_path, manifest_body).expect("write manifest");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);

        let err = run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "axum".to_owned(),
            dry_run: true,
            local: false,
            manifest: manifest_path.clone(),
        })
        .expect_err("malformed handler must error before dispatch");
        assert!(
            err.contains("handler") && err.contains("Rust path"),
            "error names handler + Rust-path hint: {err}"
        );
    }

    #[test]
    fn run_provision_spin_rejects_malformed_adapter_manifest_before_dispatching() {
        // CLI-logic test: `run_provision` MUST call
        // `adapter.validate_adapter_manifest` before dispatch, and
        // MUST surface its error. Spin is the illustrative example
        // because its `validate_adapter_manifest` actually validates
        // (a spin.toml with zero components errors); axum's is a
        // no-op so it can't drive this assertion. The check itself
        // is CLI-side, not Spin-specific.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, PROVISION_MANIFEST).expect("write manifest");
        // spin.toml with NO [component.*] table. PROVISION_MANIFEST
        // declares Spin's manifest at `crates/demo-spin/spin.toml`
        // (nested inside the crate dir under the strict-local
        // containment requirement).
        let spin_manifest = temp.path().join("crates/demo-spin/spin.toml");
        fs::create_dir_all(spin_manifest.parent().unwrap()).expect("mkdir demo-spin");
        fs::write(
            &spin_manifest,
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n",
        )
        .expect("write empty spin.toml");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);

        let err = run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "spin".to_owned(),
            dry_run: true,
            local: false,
            manifest: manifest_path.clone(),
        })
        .expect_err("zero-component spin.toml must error pre-dispatch");
        assert!(
            err.contains("component") || err.contains("spin"),
            "error names the manifest shape problem: {err}"
        );
    }

    #[test]
    fn run_provision_spin_rejects_multi_secret_ids_via_capability_gate() {
        // CLI-logic test: the capability gate
        // (`enforce_single_store_capability`) reads the adapter's
        // `merged_id_kinds()` and rejects manifests declaring more
        // than one id in a single-capable kind. Spin is the
        // illustrative example because secrets remain Single-capable
        // there while `config` moved to KV; any adapter with a
        // Single-capable kind + a manifest exceeding that limit would
        // fit. Pins parity with `config validate --strict`.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest_body = r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "spin.toml"
[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]
default = "app_config"

[stores.secrets]
ids = ["default", "other"]
default = "default"
"#;
        fs::write(&manifest_path, manifest_body).expect("write manifest");
        fs::write(
            temp.path().join("spin.toml"),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        )
        .expect("write spin.toml");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);

        let err = run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "spin".to_owned(),
            dry_run: true,
            local: false,
            manifest: manifest_path.clone(),
        })
        .expect_err("Single-capability violation must error");
        assert!(
            err.contains("spin") && err.contains("Single-capable for secrets"),
            "error names the adapter + kind: {err}"
        );
    }

    #[test]
    fn run_provision_spin_accepts_multi_config_ids_since_kv_migration() {
        // CLI-logic test: the capability gate accepts multiple ids
        // when the adapter's `merged_id_kinds()` includes the kind.
        // Spin is the illustrative example because its `config` kind
        // is KV-backed (multi-capable) post-migration; any adapter
        // with a multi-capable kind would fit.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest_body = r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "spin.toml"
[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config", "other_config"]
default = "app_config"

[stores.secrets]
ids = ["default"]
"#;
        fs::write(&manifest_path, manifest_body).expect("write manifest");
        fs::write(
            temp.path().join("spin.toml"),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        )
        .expect("write spin.toml");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);

        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "spin".to_owned(),
            dry_run: true,
            local: false,
            manifest: manifest_path.clone(),
        })
        .expect("multi-config dispatch must succeed under KV-backed config");
    }

    #[cfg(feature = "edgezero-adapter-cloudflare")]
    #[test]
    fn cloudflare_only_config_ids_share_the_workers_kv_binding_space() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().unwrap();
        let args = ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "cloudflare".to_owned(),
            dry_run: true,
            local: false,
            manifest: temp.path().join("edgezero.toml"),
        };
        fs::write(
            &args.manifest,
            r#"
[app]
name = "demo-app"
[adapters.cloudflare.adapter]
crate = "crates/demo-cloudflare"
manifest = "wrangler.toml"
[stores.kv]
ids = ["shared"]
[stores.config]
ids = ["shared", "other"]
default = "shared"
"#,
        )
        .unwrap();
        fs::write(temp.path().join("wrangler.toml"), "name = 'demo'\n").unwrap();
        run_provision(&args).expect("application and config names are independent");
        let _alias = EnvOverride::set("EDGEZERO__STORES__CONFIG__OTHER__NAME", "shared");
        let error = run_provision(&args).expect_err("two config bindings would collide");
        assert!(
            error.contains("[stores.config].other") && error.contains("[stores.config].shared")
        );
    }

    #[test]
    fn run_provision_spin_rejects_env_overlay_platform_label_collision_across_kv_and_config() {
        // CLI-logic test: `reject_merged_id_collisions` catches
        // env-overlay collisions where distinct logical ids across
        // merged kinds resolve to the same platform label. Spin is
        // the illustrative example because it merges kv + config
        // into a single KV backend (any adapter whose
        // `merged_id_kinds()` covers 2+ kinds would fit). Pins parity
        // with the same check `config validate` runs.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest_body = r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "spin.toml"
[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.kv]
ids = ["sessions"]

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        fs::write(&manifest_path, manifest_body).expect("write manifest");
        fs::write(
            temp.path().join("spin.toml"),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        )
        .expect("write spin.toml");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);
        let _kv_override = EnvOverride::set("EDGEZERO__STORES__KV__SESSIONS__NAME", "shared");
        let _config_override =
            EnvOverride::set("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME", "shared");

        let err = run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "spin".to_owned(),
            dry_run: true,
            local: false,
            manifest: manifest_path.clone(),
        })
        .expect_err("env-overlay platform-label collision must fail provision");
        assert!(
            err.contains("`shared`")
                && err.contains("[stores.kv].sessions")
                && err.contains("[stores.config].app_config"),
            "error names the resolved platform label + both logical ids: {err}"
        );
    }

    /// End-to-end lock for spec §"env-overlay precedence": the
    /// `EDGEZERO__STORES__<KIND>__<LOGICAL>__NAME` env var MUST flow
    /// through `EnvConfig::store_name()` at `provision.rs::build_stores`
    /// into every adapter's writeback so the PLATFORM name in the
    /// emitted file reflects the override, not the raw logical id.
    ///
    /// Every adapter-level "env-overlay round-trip" test constructs
    /// `ResolvedStoreId` directly and bypasses this resolver, so a
    /// refactor that drops the `env_config.store_name(kind, id)` call
    /// would silently write logical names into every adapter manifest
    /// and every adapter test still passes. This test locks the
    /// integration by driving `run_provision` all the way from env
    /// var → CLI orchestration → adapter → emitted file.
    ///
    /// Uses the axum adapter because it writes a single deterministic
    /// line-oriented file (`.edgezero/.env`) with no vendor CLI
    /// dependency.
    #[test]
    fn run_provision_local_flows_env_overlay_platform_name_into_emitted_file() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, PROVISION_MANIFEST).expect("write manifest");
        fs::create_dir_all(temp.path().join("crates/demo-axum")).expect("create adapter crate dir");
        fs::write(
            temp.path().join("crates/demo-axum/Cargo.toml"),
            "[package]\nname = \"demo-axum\"\n",
        )
        .expect("write adapter crate Cargo.toml");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);
        // The env overlay: for logical id `sessions` in KV, resolve
        // the platform NAME to `custom_kv_platform`. Provision must
        // pick this up via `EnvConfig::store_name()` and write it
        // into `.edgezero/.env`.
        let _kv_override =
            EnvOverride::set("EDGEZERO__STORES__KV__SESSIONS__NAME", "custom_kv_platform");

        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "axum".to_owned(),
            dry_run: false,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect("local provision succeeds");

        let env_path = temp.path().join(".edgezero").join(".env");
        let env_contents = fs::read_to_string(&env_path).expect("read .edgezero/.env");
        assert!(
            env_contents.contains("EDGEZERO__STORES__KV__SESSIONS__NAME=custom_kv_platform"),
            "overlay-resolved platform name must reach .edgezero/.env: {env_contents}"
        );
        // Negative: the raw logical id must NOT appear as the platform
        // value (that would mean the resolver was bypassed).
        assert!(
            !env_contents.contains("EDGEZERO__STORES__KV__SESSIONS__NAME=sessions"),
            ".env still carries the un-overridden logical id — the env overlay was bypassed: {env_contents}"
        );
    }

    #[test]
    fn run_provision_applies_manifest_store_name_default() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(
            &manifest_path,
            spin_provision_manifest(Some("manifest_config")),
        )
        .expect("write manifest");
        let spin_path = temp.path().join("spin.toml");
        fs::write(&spin_path, SPIN_MANIFEST).expect("write spin manifest");

        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            local: false,
            adapter: "spin".to_owned(),
            dry_run: false,
            manifest: manifest_path,
        })
        .expect("manifest store default must provision");

        let spin = fs::read_to_string(spin_path).expect("read spin manifest");
        assert!(
            spin.contains("\"manifest_config\""),
            "provision must write the adapter-scoped manifest default: {spin}"
        );
        assert!(
            !spin.contains("\"app_config\""),
            "logical fallback must not replace a declared manifest default: {spin}"
        );
    }

    #[test]
    fn run_provision_parent_selector_overrides_manifest_default() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let _selector = EnvOverride::set(
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME",
            "parent_config",
        );
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(
            &manifest_path,
            spin_provision_manifest(Some("manifest_config")),
        )
        .expect("write manifest");
        let spin_path = temp.path().join("spin.toml");
        fs::write(&spin_path, SPIN_MANIFEST).expect("write spin manifest");

        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            local: false,
            adapter: "spin".to_owned(),
            dry_run: false,
            manifest: manifest_path,
        })
        .expect("parent selector must provision");

        let spin = fs::read_to_string(spin_path).expect("read spin manifest");
        assert!(
            spin.contains("\"parent_config\""),
            "parent selector must override the manifest default: {spin}"
        );
        assert!(
            !spin.contains("\"manifest_config\""),
            "stale default: {spin}"
        );
    }

    #[test]
    fn run_provision_rejects_empty_store_selector_before_adapter_write() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let _selector = EnvOverride::set("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME", "");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, spin_provision_manifest(None)).expect("write manifest");
        let spin_path = temp.path().join("spin.toml");
        fs::write(&spin_path, SPIN_MANIFEST).expect("write spin manifest");
        let before = fs::read_to_string(&spin_path).expect("read before");

        let error = run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            local: false,
            adapter: "spin".to_owned(),
            dry_run: false,
            manifest: manifest_path,
        })
        .expect_err("an explicitly empty selector must fail before provision");

        assert!(
            error.contains("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME"),
            "error must identify the invalid selector without its value: {error}"
        );
        assert_eq!(
            fs::read_to_string(spin_path).expect("read after"),
            before,
            "invalid selector must not mutate the adapter manifest"
        );
    }

    #[test]
    fn run_provision_skips_capability_gate_for_kinds_within_single_id_floor() {
        // Sanity: the capability gate fires ONLY when ids.len() > 1.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, PROVISION_MANIFEST).expect("write manifest");
        let spin_manifest = temp.path().join("crates/demo-spin/spin.toml");
        fs::create_dir_all(spin_manifest.parent().unwrap()).expect("mkdir demo-spin");
        fs::write(
            &spin_manifest,
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        )
        .expect("write spin.toml");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);

        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "spin".to_owned(),
            dry_run: true,
            local: false,
            manifest: manifest_path.clone(),
        })
        .expect("single-id case dispatches cleanly");
    }

    // ---------- provision --local path containment ----------

    #[test]
    fn provision_local_rejects_parent_traversal_in_adapter_manifest() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest_body = r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "../outside/spin.toml"
[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        fs::write(&manifest_path, manifest_body).expect("write manifest");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);
        // Canary: the traversal target resolves to `<parent>/outside/spin.toml`.
        // If path-safety fires before dispatch, this path must not exist after.
        let outside_dir = temp
            .path()
            .parent()
            .expect("tempdir has parent")
            .join("outside");
        assert!(!outside_dir.exists(), "sentinel: outside/ absent pre-call");

        let err = run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "spin".to_owned(),
            dry_run: true,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect_err("parent traversal in adapter manifest must be rejected");
        assert!(
            err.contains("must not contain `..` traversal"),
            "error must name the traversal violation: {err}"
        );
        assert!(
            !outside_dir.exists(),
            "sentinel: outside/ still absent after call (dispatch did not fire)"
        );
    }

    #[test]
    fn provision_local_rejects_absolute_adapter_manifest() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        // Use a path inside a fresh tempdir subtree so we can prove
        // it stays absent even though nothing outside the test would
        // reasonably poke it: /tmp/some.toml would be a shared name.
        let outside_root = TempDir::new().expect("outside temp dir");
        let outside_abs = outside_root.path().join("some.toml");
        let manifest_body = format!(
            r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "{}"
[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#,
            outside_abs.display()
        );
        fs::write(&manifest_path, &manifest_body).expect("write manifest");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);
        assert!(
            !outside_abs.exists(),
            "sentinel: absolute path absent pre-call"
        );

        let err = run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "spin".to_owned(),
            dry_run: true,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect_err("absolute adapter manifest path must be rejected");
        assert!(
            err.contains("must be a project-relative path"),
            "error must name the absolute-path violation: {err}"
        );
        assert!(
            !outside_abs.exists(),
            "sentinel: absolute path still absent after call"
        );
    }

    #[test]
    fn provision_local_rejects_parent_traversal_in_adapter_crate() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest_body = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "../escape"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        fs::write(&manifest_path, manifest_body).expect("write manifest");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);
        let escape_dir = temp
            .path()
            .parent()
            .expect("tempdir has parent")
            .join("escape");
        assert!(!escape_dir.exists(), "sentinel: escape/ absent pre-call");

        let err = run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "axum".to_owned(),
            dry_run: true,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect_err("parent traversal in adapter crate must be rejected");
        assert!(
            err.contains("must not contain `..` traversal"),
            "error must name the traversal violation: {err}"
        );
        assert!(
            !escape_dir.exists(),
            "sentinel: escape/ still absent after call"
        );
    }

    #[test]
    fn provision_local_accepts_relative_manifest_root_default() {
        // Bare `--manifest edgezero.toml` — `args.manifest.parent()`
        // returns "", triggering the `.unwrap_or_else(|| Path::new("."))`
        // fallback. To reach that fallback we must actually load
        // edgezero.toml relative to cwd, so chdir into a tempdir
        // that holds a valid fixture. The `_cwd` RAII guard restores
        // the previous cwd on drop; `_lock` serialises all cwd + env
        // manipulation.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        fs::write(temp.path().join("edgezero.toml"), PROVISION_MANIFEST).expect("write manifest");
        // The (true, true) arm is wired through `run_with_staging`,
        // which recursively copies the adapter crate dir into the
        // staging tempdir. The fixture must pre-create the crate dir
        // referenced by PROVISION_MANIFEST or staging errors before
        // dispatch reaches axum's Local arm.
        fs::create_dir_all(temp.path().join("crates/demo-axum")).expect("create adapter crate dir");
        fs::write(
            temp.path().join("crates/demo-axum/Cargo.toml"),
            "[package]\nname = \"demo-axum\"\n",
        )
        .expect("write adapter crate Cargo.toml");
        let _cwd = CwdGuard::set(temp.path()).expect("chdir into tempdir");

        // axum's Local arm now succeeds (writes .env into a
        // `.edgezero/` under `manifest_root`). This test used to
        // sentinel on the Section-5 stub's error; the equivalent
        // positive signal is a status line that names axum's Local
        // outcome. Reaching THAT line proves the manifest loaded,
        // path-safety passed, AND `run_with_staging` routed the
        // closure through validate + build_stores + provision.
        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "axum".to_owned(),
            dry_run: true,
            local: true,
            manifest: PathBuf::from("edgezero.toml"),
        })
        .expect("axum's Local arm succeeds through the staged dispatch");
    }

    #[test]
    fn provision_local_accepts_relative_manifest_root_nested() {
        // Nested `--manifest <tempdir>/edgezero.toml` — parent is the
        // tempdir path (non-empty), exercising the standard
        // `args.manifest.parent()` code path.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, PROVISION_MANIFEST).expect("write manifest");
        fs::create_dir_all(temp.path().join("crates/demo-axum")).expect("create adapter crate dir");
        fs::write(
            temp.path().join("crates/demo-axum/Cargo.toml"),
            "[package]\nname = \"demo-axum\"\n",
        )
        .expect("write adapter crate Cargo.toml");

        // same successful-Local-arm sentinel as the "_default"
        // sibling above.
        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "axum".to_owned(),
            dry_run: true,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect("axum's Local arm succeeds through the staged dispatch");
    }

    // ---------- CLI-owned first-run bootstrap synthesis ----------

    #[test]
    fn provision_local_synthesises_missing_adapter_manifest_before_validation() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        // Fixture: crates/spin/ exists but spin.toml does NOT.
        fs::create_dir_all(temp.path().join("crates/spin")).expect("create adapter crate dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, FAKE_MANIFEST_BODY).expect("write manifest");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);

        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);

        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: false,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect("local provision synthesises baseline then validates");

        assert!(
            SYNTH_CALLED.load(Ordering::SeqCst),
            "synthesiser must fire in local mode"
        );
        assert!(
            VALIDATE_SAW_FILE.load(Ordering::SeqCst),
            "validate must see synthesised file"
        );
        let synth_path = temp.path().join("crates/spin/spin.toml");
        let synth = fs::read_to_string(&synth_path)
            .expect("synthesised file lands under the configured adapter manifest path");
        assert!(
            synth.contains("# stub"),
            "synthesised file contains the fake payload: {synth}"
        );
        // Regression guard: the synthesised file must NOT land at
        // <root>/spin.toml — that path is what the earlier "hard-code
        // spin.toml" shape produced.
        assert!(
            !temp.path().join("spin.toml").exists(),
            "sentinel: synthesis must not write to a hard-coded root-level path"
        );
    }

    /// `--format json` keeps what a failed provision already did: the
    /// baseline it wrote is still in the result, with `ok: false`.
    #[test]
    fn local_partial_failure_keeps_its_entries_in_the_json_result() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        fs::create_dir_all(temp.path().join("crates/spin")).expect("create adapter crate dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, FAKE_MANIFEST_BODY).expect("write manifest");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);
        PROVISION_SHOULD_ERROR.store(true, Ordering::SeqCst);

        let args = ProvisionArgs {
            format: OutputFormat::Json,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: false,
            local: true,
            manifest: manifest_path,
        };
        let rendered =
            output::render_envelope(CommandName::Provision, &provision(&args)).expect("renders");
        let envelope: serde_json::Value = serde_json::from_str(&rendered).expect("valid JSON");
        assert_eq!(envelope["ok"], serde_json::json!(false), "{envelope}");
        let message = envelope["error"]["message"].as_str().expect("message");
        assert!(message.contains("base store failed"), "{message}");
        assert_eq!(envelope["result"]["local"], serde_json::json!(true));
        assert_eq!(envelope["result"]["dry_run"], serde_json::json!(false));
        let entries = envelope["result"]["entries"]
            .as_array()
            .expect("entries survive the failure");
        assert!(
            entries.iter().any(|entry| {
                entry["action"] == "note"
                    && entry["store"].is_null()
                    && entry["message"]
                        .as_str()
                        .is_some_and(|line| line.contains("wrote baseline"))
            }),
            "the baseline written before the failure is reported: {entries:?}"
        );
    }

    /// A local dry run's entries are the preview's step lines, with the
    /// staged tempdir rewritten to the project path; the diff stays in the
    /// preview.
    #[test]
    fn local_dry_run_json_entries_are_the_sanitised_preview() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        fs::create_dir_all(temp.path().join("crates/spin")).expect("create adapter crate dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, FAKE_MANIFEST_BODY).expect("write manifest");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);

        let args = ProvisionArgs {
            format: OutputFormat::Json,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: true,
            local: true,
            manifest: manifest_path,
        };
        let rendered =
            output::render_envelope(CommandName::Provision, &provision(&args)).expect("renders");
        let envelope: serde_json::Value = serde_json::from_str(&rendered).expect("valid JSON");
        assert_eq!(envelope["ok"], serde_json::json!(true), "{envelope}");
        let messages: Vec<&str> = envelope["result"]["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| entry["message"].as_str().expect("message"))
            .collect();
        assert!(
            messages
                .iter()
                .any(|line| line.contains("would write baseline")),
            "the preview's would-write lines are the entries: {messages:?}"
        );
        assert!(
            messages
                .iter()
                .all(|line| line.starts_with("__test_bootstrap_fake__: would ")),
            "only step lines, never the preview's diff: {messages:?}"
        );
        // The staged root is a sibling of the project under the temp dir, so
        // every temp-dir path in an entry must be the project's.
        let project = temp.path().to_string_lossy().into_owned();
        let temp_root = env::temp_dir().to_string_lossy().into_owned();
        for line in &messages {
            for (at, _) in line.match_indices(&temp_root) {
                assert!(
                    line.get(at..)
                        .is_some_and(|rest| rest.starts_with(&project)),
                    "a staged tempdir path leaked into an entry: {line}"
                );
            }
        }
        assert!(
            !temp.path().join("crates/spin/spin.toml").exists(),
            "a dry run writes nothing"
        );
    }

    #[test]
    fn provision_local_bootstrap_is_a_no_op_when_manifest_already_present() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        fs::create_dir_all(temp.path().join("crates/spin")).expect("create adapter crate dir");
        // Operator-authored content that must survive.
        let operator_body = "# operator-authored\n";
        fs::write(temp.path().join("crates/spin/spin.toml"), operator_body)
            .expect("write operator manifest");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, FAKE_MANIFEST_BODY).expect("write manifest");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);

        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);

        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: false,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect("provision passes when manifest already exists");

        // The synthesiser fires, but write_baseline_to_disk skips
        // existing files, so operator content survives byte-for-byte.
        let after = fs::read_to_string(temp.path().join("crates/spin/spin.toml"))
            .expect("existing spin.toml still readable");
        assert_eq!(
            after, operator_body,
            "existing operator-authored file must remain byte-for-byte unchanged"
        );
    }

    #[test]
    fn provision_cloud_never_runs_bootstrap_synthesis() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        // crates/spin/ exists but spin.toml does NOT — validation must
        // therefore fail in cloud mode because bootstrap synthesis is
        // NOT invoked to fill the gap.
        fs::create_dir_all(temp.path().join("crates/spin")).expect("create adapter crate dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, FAKE_MANIFEST_BODY).expect("write manifest");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);

        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);

        let err = run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: false,
            local: false,
            manifest: manifest_path.clone(),
        })
        .expect_err("cloud mode with missing adapter manifest must error at validate");
        assert!(
            err.contains("missing at validate time"),
            "error surfaces the missing-manifest failure: {err}"
        );
        assert!(
            !SYNTH_CALLED.load(Ordering::SeqCst),
            "synthesiser must NOT fire in cloud mode"
        );
    }

    #[test]
    fn provision_dry_run_rejects_unowned_options_before_staging() {
        let _guard = manifest_guard().lock().unwrap();
        register_adapter(&FAKE_ADAPTER);
        let project = TempDir::new().unwrap();
        let mut raw: toml::Value = toml::from_str(TYPED_FAKE_MANIFEST_BODY).unwrap();
        raw["adapters"][FAKE_ADAPTER.name()]["adapter"]
            .as_table_mut()
            .unwrap()
            .insert("cloud".to_owned(), toml::Value::Boolean(false));
        let manifest = project.path().join("edgezero.toml");
        fs::write(&manifest, toml::to_string(&raw).unwrap()).unwrap();
        fs::write(project.path().join("demo-app.toml"), TYPED_APP_CONFIG).unwrap();
        let _manifest = EnvOverride::set("EDGEZERO_MANIFEST", &manifest);
        let args = ProvisionArgs {
            format: OutputFormat::Text,
            manifest,
            adapter: FAKE_ADAPTER.name().to_owned(),
            local: true,
            dry_run: true,
        };
        for typed in [false, true] {
            reset_fake_state();
            let result = if typed {
                run_provision_typed::<TypedTestConfig>(&args)
            } else {
                run_provision(&args)
            };
            let error = result.expect_err("unowned options must fail before staging");
            assert!(error.contains("not owned"), "{error}");
            assert!(!SYNTH_CALLED.load(Ordering::SeqCst));
            assert!(!PROVISION_CALLED.load(Ordering::SeqCst));
        }
    }

    // ---------- run_with_staging dry-run helper ----------

    #[cfg(unix)]
    #[test]
    fn provision_previews_propagate_closed_stdout() {
        use std::process::{Command, Stdio};
        use std::thread;
        use std::time::{Duration, Instant};
        const CHILD: &str = "EDGEZERO_PROVISION_OUTPUT_CHILD";
        if let Some(child_root) = env::var_os(CHILD) {
            let root = Path::new(&child_root);
            let manifest = root.join("edgezero.toml");
            fs::write(&manifest, TYPED_FAKE_MANIFEST_BODY).unwrap();
            fs::write(root.join("demo-app.toml"), TYPED_APP_CONFIG).unwrap();
            register_adapter(&FAKE_ADAPTER);
            let _manifest = EnvOverride::set("EDGEZERO_MANIFEST", &manifest);
            let args = ProvisionArgs {
                format: OutputFormat::Text,
                manifest,
                adapter: FAKE_ADAPTER.name().to_owned(),
                local: true,
                dry_run: true,
            };
            fs::write(root.join("ready"), "").unwrap();
            while !root.join("release").exists() {
                thread::sleep(Duration::from_millis(5));
            }
            let result = match env::var("EDGEZERO_PROVISION_OUTPUT_KIND").unwrap().as_str() {
                "typed" => run_provision_typed::<TypedTestConfig>(&args),
                "writeback" => {
                    let mut state = AdapterDeployedState::default();
                    state
                        .fields
                        .insert("service_id".to_owned(), "test-service".to_owned());
                    merge_deployed_into_manifest(
                        &args.manifest,
                        FAKE_ADAPTER.name(),
                        &state,
                        &["service_id"],
                        true,
                    )
                }
                _ => run_provision(&args),
            };
            fs::write(root.join("outcome"), format!("{result:?}")).unwrap();
            return;
        }
        let _guard = manifest_guard().lock().unwrap();
        for kind in ["untyped", "typed", "writeback"] {
            let dir = TempDir::new().unwrap();
            let test = format!(
                "{}::provision_previews_propagate_closed_stdout",
                module_path!().split_once("::").unwrap().1
            );
            #[expect(
                clippy::disallowed_methods,
                reason = "stdout is piped and stderr is null, so the child never writes to our stdout"
            )]
            let mut child = Command::new(env::current_exe().unwrap())
                .args(["--exact", &test])
                .env(CHILD, dir.path())
                .env("EDGEZERO_PROVISION_OUTPUT_KIND", kind)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let started = Instant::now();
            while !dir.path().join("ready").exists() {
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "preview child did not start"
                );
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "preview child exited before ready"
                );
                thread::sleep(Duration::from_millis(5));
            }
            drop(child.stdout.take());
            fs::write(dir.path().join("release"), "").unwrap();
            let _status = child.wait().unwrap();
            let result = fs::read_to_string(dir.path().join("outcome")).unwrap();
            assert!(
                result.starts_with("Err(\"write provision preview:"),
                "{kind}: {result}"
            );
        }
    }

    #[test]
    fn staging_copies_metadata_without_unrelated_source_or_state() {
        for crate_rel in [".", "crates/worker"] {
            let project = TempDir::new().unwrap();
            let crate_dir = project.path().join(crate_rel);
            fs::create_dir_all(&crate_dir).unwrap();
            fs::write(project.path().join("Cargo.toml"), "[workspace]\n").unwrap();
            fs::write(crate_dir.join("Cargo.toml"), "[package]\nname = 'worker'\n").unwrap();
            for unwanted in [
                "target/cache",
                ".git/index",
                "node_modules/cache",
                ".wrangler/state",
                ".spin/state",
                "src/private.rs",
            ] {
                let path = crate_dir.join(unwanted);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, "unrelated").unwrap();
            }
            fs::create_dir_all(project.path().join(".edgezero")).unwrap();
            fs::write(project.path().join(".edgezero/unrelated-state"), "private").unwrap();
            run_with_staging(
                project.path(),
                Path::new(crate_rel),
                |root, staged_crate| {
                    assert!(root.join("Cargo.toml").is_file());
                    assert!(staged_crate.join("Cargo.toml").is_file());
                    for unwanted in [
                        "target",
                        ".git",
                        "node_modules",
                        ".wrangler",
                        ".spin",
                        "src",
                    ] {
                        assert!(!staged_crate.join(unwanted).exists(), "copied {unwanted}");
                    }
                    assert!(!root.join(".edgezero/unrelated-state").exists());
                    Ok(())
                },
            )
            .unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn staging_reads_symlinked_cargo_metadata_without_changing_the_source() {
        use std::os::unix::fs::symlink;
        for crate_rel in [".", "crates/worker"] {
            let project = TempDir::new().unwrap();
            let shared = project.path().join("shared");
            fs::create_dir_all(&shared).unwrap();
            let source = shared.join("worker-Cargo.toml");
            let body = "[package]\nname = 'worker'\nversion = '0.1.0'\n";
            fs::write(&source, body).unwrap();
            let crate_dir = project.path().join(crate_rel);
            fs::create_dir_all(&crate_dir).unwrap();
            let cargo = crate_dir.join("Cargo.toml");
            symlink(&source, &cargo).unwrap();
            run_with_staging(project.path(), Path::new(crate_rel), |_, staged| {
                let copied = staged.join("Cargo.toml");
                assert!(fs::symlink_metadata(&copied).unwrap().is_file());
                assert_eq!(fs::read_to_string(copied).unwrap(), body);
                Ok(())
            })
            .expect("read-only Cargo metadata links must work in previews");
            assert!(fs::symlink_metadata(&cargo).unwrap().is_symlink());
            assert_eq!(fs::read_to_string(&source).unwrap(), body);
        }
    }

    #[cfg(unix)]
    #[test]
    fn staging_is_private_under_permissive_umask() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::process::Command;
        const CHILD: &str = "EDGEZERO_PRIVATE_STAGING_CHILD";
        if env::var_os(CHILD).is_none() {
            let test = format!(
                "{}::staging_is_private_under_permissive_umask",
                module_path!().split_once("::").unwrap().1
            );
            let output = Command::new("sh")
                .args(["-c", "umask 022; exec \"$@\"", "sh"])
                .arg(env::current_exe().unwrap())
                .args(["--exact", &test])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                String::from_utf8_lossy(&output.stdout)
                    .contains("test result: ok. 1 passed; 0 failed;")
            );
            return;
        }
        let project = TempDir::new().unwrap();
        run_with_staging(project.path(), Path::new("."), |root, _| {
            assert_eq!(
                fs::metadata(root).unwrap().permissions().mode() & 0o777,
                0o700
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn missing_manifest_does_not_create_provision_lock_directories() {
        let project = TempDir::new().unwrap();
        let args = ProvisionArgs {
            format: OutputFormat::Text,
            manifest: project.path().join("typo/edgezero.toml"),
            adapter: "axum".to_owned(),
            local: true,
            dry_run: false,
        };
        assert!(run_provision(&args).is_err());
        assert!(!project.path().join("typo").exists());
    }

    #[test]
    fn run_with_staging_drops_tempdir_after_body() {
        let project = tempfile::TempDir::new().unwrap();
        fs::write(project.path().join("edgezero.toml"), "x").unwrap();
        let adapter_crate_rel = Path::new("crates/sample");
        let adapter_crate_abs = project.path().join(adapter_crate_rel);
        fs::create_dir_all(&adapter_crate_abs).unwrap();
        fs::write(adapter_crate_abs.join("manifest.toml"), "y").unwrap();

        let staged_paths = run_with_staging(
            project.path(),
            adapter_crate_rel,
            |staged_root, staged_crate| Ok((staged_root.to_path_buf(), staged_crate.to_path_buf())),
        )
        .unwrap();
        let (staged_root, staged_crate) = staged_paths.0;
        // After staging the original project tree is byte-identical:
        assert_eq!(
            fs::read_to_string(project.path().join("edgezero.toml")).unwrap(),
            "x"
        );
        // Staged copies existed during body execution:
        assert!(staged_root.is_absolute());
        assert!(staged_crate.starts_with(&staged_root));
    }

    #[test]
    fn run_with_staging_refuses_a_tempdir_inside_the_project() {
        let project = tempfile::TempDir::new().unwrap();
        fs::write(project.path().join("edgezero.toml"), "x").unwrap();
        let inside = project.path().join("inside-tmp");
        fs::create_dir_all(&inside).unwrap();
        let err = run_with_staging_in(project.path(), Path::new("."), &inside, |_root, _crate| {
            Ok(())
        })
        .expect_err("a staging tempdir inside the project must be refused");
        assert!(
            err.contains("inside the project tree"),
            "error explains the containment failure: {err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn cloud_provision_checks_atomic_writeback_parent_before_dispatch() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let _guard = manifest_guard().lock().unwrap();
        for (through_link, mode) in [(false, 0o555), (true, 0o555), (false, 0o300), (true, 0o300)] {
            reset_fake_state();
            register_adapter(&FAKE_ADAPTER);
            let project = TempDir::new().unwrap();
            let restricted = project.path().join("restricted");
            fs::create_dir_all(&restricted).unwrap();
            let target = restricted.join("edgezero.toml");
            fs::write(&target, FAKE_MANIFEST_BODY).unwrap();
            let manifest = if through_link {
                let link = restricted.join("alias.toml");
                symlink("edgezero.toml", &link).unwrap();
                link
            } else {
                target.clone()
            };
            let root = manifest.parent().unwrap();
            fs::create_dir_all(root.join(".edgezero")).unwrap();
            fs::create_dir_all(root.join("crates/spin")).unwrap();
            fs::write(root.join("crates/spin/spin.toml"), "# stub\n").unwrap();
            let _manifest = EnvOverride::set("EDGEZERO_MANIFEST", &manifest);
            fs::set_permissions(&restricted, fs::Permissions::from_mode(mode)).unwrap();
            let result = run_provision(&ProvisionArgs {
                format: OutputFormat::Text,
                manifest: manifest.clone(),
                adapter: FAKE_ADAPTER.name().to_owned(),
                local: false,
                dry_run: false,
            });
            fs::set_permissions(&restricted, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(
                !PROVISION_CALLED.load(Ordering::SeqCst),
                "provider ran before atomic writeback was possible"
            );
            let error = result.expect_err(
                "an unwritable target parent must fail before creating cloud resources",
            );
            assert!(error.contains("writeback"), "{error}");
            assert_eq!(fs::read_to_string(&target).unwrap(), FAKE_MANIFEST_BODY);
        }
    }

    #[cfg(unix)]
    #[test]
    fn provision_rejects_a_manifest_linked_from_another_directory() {
        use std::os::unix::fs::symlink;
        let _guard = manifest_guard().lock().unwrap();
        let project = TempDir::new().unwrap();
        let (app, other) = (project.path().join("app"), project.path().join("other"));
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(app.join("edgezero.toml"), FAKE_MANIFEST_BODY).unwrap();
        let link = other.join("edgezero.toml");
        symlink("../app/edgezero.toml", &link).unwrap();
        for (local, dry_run) in [(true, false), (true, true), (false, false)] {
            let error = run_provision(&ProvisionArgs {
                format: OutputFormat::Text,
                manifest: link.clone(),
                adapter: FAKE_ADAPTER.name().to_owned(),
                local,
                dry_run,
            })
            .expect_err("a cross-directory manifest link must be refused");
            assert!(error.contains("another directory"), "{error}");
        }
        assert!(!other.join(".edgezero").exists());
        assert!(!app.join(".edgezero").exists());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_writeback_preserves_manifest_symlink_mode_and_unchanged_timestamp() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
        use std::time::UNIX_EPOCH;
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("tracked.toml");
        let manifest = dir.path().join("edgezero.toml");
        let old_link = dir.path().join("old-version");
        let original = "# operator comment\n[app]\nname='demo'\n";
        fs::write(&target, original).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        fs::hard_link(&target, &old_link).unwrap();
        symlink(&target, &manifest).unwrap();
        let mut state = AdapterDeployedState::default();
        state
            .fields
            .insert("service_id".to_owned(), "test-service".to_owned());
        merge_deployed_into_manifest(&manifest, "fake", &state, &["service_id"], false).unwrap();
        assert!(
            fs::symlink_metadata(&manifest)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(fs::read_to_string(old_link).unwrap(), original);
        fs::File::open(&target)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH))
            .unwrap();
        let before = fs::metadata(&target).unwrap();
        merge_deployed_into_manifest(&manifest, "fake", &state, &["service_id"], false).unwrap();
        let after = fs::metadata(&target).unwrap();
        assert_eq!(before.ino(), after.ino());
        assert_eq!(after.modified().unwrap(), UNIX_EPOCH);
    }

    #[cfg(unix)]
    #[test]
    fn assert_manifest_writable_rejects_a_read_only_manifest() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::TempDir::new().unwrap();
        let manifest = dir.path().join("edgezero.toml");
        fs::write(&manifest, "x").unwrap();
        fs::set_permissions(&manifest, fs::Permissions::from_mode(0o444)).unwrap();
        let result = assert_manifest_writable(&manifest);
        // Restore write so the tempdir can be cleaned up regardless.
        drop(fs::set_permissions(
            &manifest,
            fs::Permissions::from_mode(0o644),
        ));
        let err = result.expect_err("a read-only manifest must be refused before account mutation");
        assert!(
            err.contains("not writable") && err.contains("UNTRACKED"),
            "error explains the orphan-resource risk: {err}"
        );
    }

    #[test]
    fn run_with_staging_copies_edgezero_toml_into_staged_root() {
        // Regression for the relative-source-symlink bug AND the
        // strip_prefix bug (fixed by switching to project-RELATIVE
        // crate paths). Reads staged_root/edgezero.toml INSIDE the
        // closure and asserts the bytes match. Uses an ABSOLUTE
        // project_root to avoid mutating process cwd — the
        // strip_prefix bug is not about relative project_root
        // resolution itself, it's about the staging helper computing
        // crate_rel incorrectly.
        let project = tempfile::TempDir::new().unwrap();
        fs::write(project.path().join("edgezero.toml"), "real-project-bytes\n").unwrap();
        let adapter_crate_rel = Path::new("crates/sample");
        fs::create_dir_all(project.path().join(adapter_crate_rel)).unwrap();
        fs::write(
            project.path().join(adapter_crate_rel).join("manifest.toml"),
            "x",
        )
        .unwrap();

        let observed = run_with_staging(
            project.path(),
            adapter_crate_rel,
            |staged_root, _staged_crate| {
                fs::read_to_string(staged_root.join("edgezero.toml"))
                    .map_err(|err| format!("read staged edgezero.toml: {err}"))
            },
        )
        .unwrap();
        assert_eq!(observed.0, "real-project-bytes\n");
    }

    // ---------- (local, dry-run) dispatch matrix ----------

    #[test]
    fn provision_local_dry_run_leaves_worktree_clean() {
        // Snapshot the tempdir contents (relative path → content
        // bytes) before the call. Run run_provision with local=true,
        // dry_run=true. The axum adapter's Section-5 stub will Err
        // — that's fine. The core claim is: after the call, EVERY
        // file in the tempdir is byte-identical to its pre-call
        // snapshot. Any staging leak (a file written into the
        // worktree instead of the tempdir) would flip the assertion.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, PROVISION_MANIFEST).unwrap();
        // Pre-create the axum adapter crate dir + a canary file so
        // the staging copy has real content to work with. This also
        // proves the crate dir itself is not clobbered.
        let axum_crate = temp.path().join("crates/demo-axum");
        fs::create_dir_all(&axum_crate).unwrap();
        fs::write(axum_crate.join("Cargo.toml"), "# stub").unwrap();

        let before = snapshot_dir(temp.path());

        // Ignore the Result — axum's Section-5 stub Errs today; the
        // core assertion is that the worktree is unchanged either way.
        // Explicit type annotation quiets `let_underscore_untyped`
        // and `let_underscore_must_use` — the Result is genuinely
        // irrelevant to the assertion below.
        let _result: Result<(), String> = run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "axum".to_owned(),
            dry_run: true,
            local: true,
            manifest: manifest_path,
        });

        let after = snapshot_dir(temp.path());
        assert_eq!(
            before, after,
            "dry-run must leave the worktree byte-identical"
        );
    }

    #[test]
    fn provision_local_no_dry_run_writes_to_worktree() {
        // Non-dry-run local mode DOES write. axum can't demonstrate
        // the dispatch shape alone, so use the fake adapter — its
        // synthesise_baseline_manifest returns a stub file at the
        // configured manifest path. In (true, false) mode, the CLI
        // calls write_baseline_to_disk which materialises that file
        // into the worktree before validate_adapter_manifest runs.
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, FAKE_MANIFEST_BODY).unwrap();
        // Pre-create the crate dir the fake references so the
        // manifest validates.
        fs::create_dir_all(temp.path().join("crates/spin")).unwrap();
        let synthesised = temp.path().join("crates/spin/spin.toml");
        assert!(
            !synthesised.exists(),
            "pre-condition: synthesised file absent"
        );

        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: false,
            local: true,
            manifest: manifest_path,
        })
        .expect("(true, false) arm should succeed with the fake adapter");

        assert!(
            synthesised.exists(),
            "(true, false) arm must write synthesised baseline into the worktree"
        );
        let bytes = fs::read_to_string(&synthesised).expect("read synthesised file");
        assert!(
            bytes.contains("# stub"),
            "content should match fake's synthesiser output"
        );
    }

    // ---------- dry-run allow-list + report rendering ----------

    #[cfg(unix)]
    #[test]
    fn dry_run_previews_a_permission_only_repair() {
        use std::os::unix::fs::PermissionsExt as _;
        // Identical content, but the staged twin carries the tightened
        // 0600 an idempotent real provision would apply. The dry-run must
        // surface that mode change, not silently skip it.
        let temp = TempDir::new().expect("temp dir");
        let proj = temp.path().join(".dev.vars");
        let staged = temp.path().join("staged.dev.vars");
        fs::write(&proj, "SECRET=x\n").expect("write proj");
        fs::write(&staged, "SECRET=x\n").expect("write staged");
        fs::set_permissions(&proj, fs::Permissions::from_mode(0o644)).expect("chmod proj");
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o600)).expect("chmod staged");

        let allow_list = DryRunAllowList {
            pairs: vec![(proj.clone(), staged.clone())],
            kinds: BTreeMap::new(),
        };
        let outcome = ProvisionOutcome::from_status_lines(vec![]);
        let report = render_dry_run_report(temp.path(), temp.path(), &allow_list, &outcome, None);
        assert!(
            report.contains("would change file mode 0644 -> 0600"),
            "a permission-only repair must be previewed: {report}"
        );
    }

    #[test]
    fn dry_run_snapshot_mode_diffs_against_the_captured_before_not_the_live_file() {
        // Snapshot consistency: the "before" side must come from the T1
        // staging snapshot, so a concurrent external rewrite of the live
        // project file between staging and render cannot smear two
        // worktree instants into one misleading diff.
        let temp = TempDir::new().expect("temp dir");
        let proj = temp.path().join("wrangler.toml");
        let staged = temp.path().join("staged.wrangler.toml");
        // T1: the file held `name = "before"` when staging copied it.
        fs::write(&proj, "name = \"before\"\n").expect("write proj");
        fs::write(&staged, "name = \"before\"\n").expect("write staged");
        let allow_list = DryRunAllowList {
            pairs: vec![(proj.clone(), staged.clone())],
            kinds: BTreeMap::new(),
        };
        let pristine = capture_pristine_snapshot(&allow_list);

        // Provision writes the staged twin (`new` side).
        fs::write(&staged, "name = \"after\"\n").expect("rewrite staged");
        // An external process concurrently rewrites the LIVE file. Legacy
        // mode would read this as `old`; snapshot mode must ignore it.
        fs::write(&proj, "name = \"CONCURRENT\"\n").expect("rewrite proj");

        let outcome = ProvisionOutcome::from_status_lines(vec![]);
        let report = render_dry_run_report(
            temp.path(),
            temp.path(),
            &allow_list,
            &outcome,
            Some(&pristine),
        );
        assert!(
            report.contains("-name = \"before\"") && report.contains("+name = \"after\""),
            "snapshot mode must diff the captured before against the staged after: {report}"
        );
        assert!(
            !report.contains("CONCURRENT"),
            "the concurrently-rewritten live file must never enter the diff: {report}"
        );
    }

    #[test]
    fn dry_run_status_lines_use_would_write_verb() {
        // Direct fn-under-test: call render_dry_run_report against a
        // synthetic ProvisionOutcome whose status_lines exercise all
        // three verbs the rewriter handles.
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, FAKE_MANIFEST_BODY).expect("write manifest");
        fs::create_dir_all(temp.path().join("crates/spin")).expect("create crate dir");

        let outcome = ProvisionOutcome::from_status_lines(vec![
            "wrote crates/spin/spin.toml".to_owned(),
            "created .edgezero/.env".to_owned(),
            "appended crates/spin/.env".to_owned(),
            "fastly: pinned service_id = \"abc123\" from deployed".to_owned(),
            "cloudflare: kv binding `sessions` -> id `ns1` (logical id `sessions`) in wrangler.toml"
                .to_owned(),
            "axum: ensured .edgezero/.env + appended 3 lines to .edgezero/.env".to_owned(),
            "fastly: wrote local kv_store `sessions` (logical id `sessions`) in fastly.toml"
                .to_owned(),
        ]);
        let allow_list = DryRunAllowList {
            pairs: vec![],
            kinds: BTreeMap::new(),
        };
        let report = render_dry_run_report(temp.path(), temp.path(), &allow_list, &outcome, None);
        assert!(
            report.contains("would write crates/spin/spin.toml"),
            "verb-rewriting must turn 'wrote' into 'would write': {report}"
        );
        assert!(
            report.contains("would create .edgezero/.env"),
            "verb-rewriting must turn 'created' into 'would create': {report}"
        );
        assert!(
            report.contains("would append crates/spin/.env"),
            "verb-rewriting must turn 'appended' into 'would append': {report}"
        );
        assert!(
            report.contains("fastly: would pin service_id"),
            "verb-rewriting must turn 'pinned' into 'would pin': {report}"
        );
        assert!(
            report.contains("cloudflare: would bind kv `sessions`"),
            "verb-rewriting must turn 'kv binding' into 'would bind kv': {report}"
        );
        assert!(
            report.contains("axum: would ensure .edgezero/.env + would append 3 lines"),
            "verb-rewriting must turn 'ensured'/'appended' into conditional: {report}"
        );
        assert!(
            report.contains("fastly: would write local kv_store `sessions`"),
            "verb-rewriting must turn fastly 'wrote local kv_store' into conditional: {report}"
        );
        // Negative: raw verbs must not survive
        assert!(!report.contains("\nwrote "), "raw 'wrote' must be gone");
        assert!(!report.contains("\ncreated "), "raw 'created' must be gone");
        assert!(
            !report.contains("\nappended "),
            "raw 'appended' must be gone"
        );
        assert!(!report.contains(" pinned "), "raw 'pinned' must be gone");
        assert!(
            !report.contains(" kv binding "),
            "raw 'kv binding' must be gone"
        );
    }

    #[test]
    fn baseline_prepend_preserves_partial_failure_error() {
        // Recomposing the outcome must not drop `error`: an adapter that
        // returned `with_error` has NOT fully succeeded, and losing the
        // error here would report a failed local provision as clean.
        let outcome = ProvisionOutcome::from_status_lines(vec!["did a thing".to_owned()])
            .with_error("store `sessions` failed".to_owned());
        let rebuilt = prepend_baseline_status_lines_worktree(
            "spin",
            &[PathBuf::from("/proj/crates/spin/spin.toml")],
            outcome,
        );
        assert_eq!(
            rebuilt.error.as_deref(),
            Some("store `sessions` failed"),
            "partial-failure error must survive baseline prepending"
        );
        assert!(
            rebuilt
                .status_lines()
                .iter()
                .any(|line| line.contains("wrote baseline")),
            "baseline line still prepended: {:?}",
            rebuilt.status_lines()
        );
    }

    #[test]
    fn typed_dry_run_render_surfaces_partial_failure_error() {
        // The typed dry-run merge must return a partial-failure error
        // alongside the rendered report so the caller can exit non-zero
        // instead of printing a clean preview.
        let dir = tempfile::tempdir().expect("tempdir");
        let base = ProvisionOutcome::from_status_lines(vec!["base ok".to_owned()])
            .with_error("kv store `sessions` failed".to_owned());
        let typed = ProvisionOutcome::from_status_lines(vec!["typed ok".to_owned()]);
        let (_report, _steps, error) = merge_and_render_typed_dry_run(
            base,
            typed,
            &[],
            "axum",
            &AdapterLocalContext::new(Some("axum.toml"), None, None),
            (dir.path(), dir.path()),
            None,
        );
        assert_eq!(
            error.as_deref(),
            Some("kv store `sessions` failed"),
            "the dry-run must carry the adapter's partial-failure error out"
        );
    }

    #[test]
    fn dry_run_status_lines_rewrite_staged_tempdir_paths_to_project_relative() {
        // A status line naming the staged tempdir must be rewritten back
        // to the project root so no staging path (e.g. `/var/folders/…`
        // or `/tmp/…`) leaks into the report the CLI prints.
        let project = Path::new("/home/dev/proj");
        let staged = Path::new("/tmp/staging-xyz/proj");
        let outcome = ProvisionOutcome::from_status_lines(vec![
            "wrote /tmp/staging-xyz/proj/crates/spin/spin.toml".to_owned(),
        ]);
        let allow_list = DryRunAllowList {
            pairs: vec![],
            kinds: BTreeMap::new(),
        };
        let report = render_dry_run_report(project, staged, &allow_list, &outcome, None);
        assert!(
            report.contains("would write /home/dev/proj/crates/spin/spin.toml"),
            "staged path rewritten to project-relative: {report}"
        );
        assert!(
            !report.contains("/tmp/staging-xyz"),
            "no staged tempdir path may leak into the report: {report}"
        );
    }

    #[test]
    fn preview_redacts_backtick_and_unterminated_records() {
        for quote in ['\'', '"', '`'] {
            let input = format!(
                "TOKEN={quote}first sentinel\nSECOND_SENTINEL\nlast{quote}\nNEXT=visible-key\n"
            );
            let report = redact_env_body_for_diff(&input);
            assert!(
                !report.contains("sentinel") && !report.contains("SECOND_SENTINEL"),
                "{report}"
            );
            let malformed_report =
                redact_env_body_for_diff(&format!("TOKEN={quote}first\nSECRET_SENTINEL\n"));
            assert!(
                !malformed_report.contains("SECRET_SENTINEL"),
                "{malformed_report}"
            );
        }
    }

    #[test]
    fn custom_layout_reports_and_redacts_sidecars_derived_from_full_context() {
        let adapter = &LAYOUT_TEST_ADAPTER;
        adapter_registry::register_adapter(adapter);
        let project = TempDir::new().unwrap();
        let staged = TempDir::new().unwrap();
        let context = AdapterLocalContext::new(
            Some("crate/provider.settings"),
            Some("crate"),
            Some("selected"),
        );
        fs::create_dir_all(project.path().join("crate")).unwrap();
        fs::write(
            project.path().join("crate/selected.credentials"),
            "TOKEN=`FIRST_SENTINEL\nSECOND_SENTINEL`\n",
        )
        .unwrap();
        stage_local_artifacts(
            project.path(),
            staged.path(),
            adapter,
            context.manifest(),
            context.crate_path(),
            context.component(),
        )
        .unwrap();
        let allow =
            resolve_dry_run_allow_list(project.path(), staged.path(), adapter.name(), &context)
                .unwrap();
        let pristine = capture_pristine_snapshot(&allow);
        fs::write(
            staged.path().join("crate/selected.credentials"),
            "TOKEN=new\nADDED=THIRD_SENTINEL\n",
        )
        .unwrap();
        let report = render_dry_run_report(
            project.path(),
            staged.path(),
            &allow,
            &ProvisionOutcome::default(),
            Some(&pristine),
        );
        assert!(
            report.contains("selected.credentials") && report.contains("ADDED=<redacted>"),
            "{report}"
        );
        assert!(!report.contains("SENTINEL"), "{report}");
    }

    #[cfg(unix)]
    #[test]
    fn derived_symlinks_are_rejected_before_staging_and_real_writes() {
        use std::os::unix::fs::symlink;
        let _guard = manifest_guard().lock().unwrap();
        let adapter = &LAYOUT_TEST_ADAPTER;
        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        fs::create_dir_all(project.path().join("crate")).unwrap();
        symlink(
            outside.path().join("untouched"),
            project.path().join("crate/selected.credentials"),
        )
        .unwrap();
        adapter_registry::register_adapter(adapter);
        let manifest = project.path().join("edgezero.toml");
        fs::write(&manifest, "[app]\nname='demo'\n[adapters.__layout_test__.adapter]\ncrate='crate'\nmanifest='crate/provider.settings'\ncomponent='selected'\n").unwrap();
        for dry_run in [true, false] {
            let error = run_provision(&ProvisionArgs {
                format: OutputFormat::Text,
                adapter: adapter.name().to_owned(),
                local: true,
                dry_run,
                manifest: manifest.clone(),
            })
            .unwrap_err();
            assert!(error.contains("symlink"), "dry_run={dry_run}: {error}");
        }
        assert!(!outside.path().join("untouched").exists());
    }

    #[test]
    fn native_toml_previews_redact_values_comments_and_malformed_input() {
        use crate::test_support::LAYOUT_TEST_ADAPTER;
        let _guard = manifest_guard().lock().unwrap();
        adapter_registry::register_adapter(&LAYOUT_TEST_ADAPTER);
        for adapter in ["fastly", "spin", "cloudflare", "__layout_test__"] {
            for original in [
                "[[local_server.secret_stores.vault]]\nkey='token'\ndata='PRIVATE_PREVIEW_SENTINEL'\n",
                "[key_value_store.redis]\ntype='redis'\nurl='redis://user:PRIVATE_PREVIEW_SENTINEL@localhost/'\n",
                "[nested]\nvalues=[{password='PRIVATE_PREVIEW_SENTINEL'}, ['PRIVATE_ARRAY_SENTINEL']]\n",
                "[variables]\ntoken='''PRIVATE_PREVIEW_SENTINEL\nPRIVATE_CONTINUATION_SENTINEL'''\n",
                "name='demo'\n# PRIVATE_COMMENT_SENTINEL\n",
                "password='PRIVATE_PREVIEW_SENTINEL' broken\n",
            ] {
                let project = TempDir::new().unwrap();
                let staged = TempDir::new().unwrap();
                let context = AdapterLocalContext::new(
                    Some("crate/custom.provider"),
                    Some("crate"),
                    Some("sensitive"),
                );
                let allow =
                    resolve_dry_run_allow_list(project.path(), staged.path(), adapter, &context)
                        .unwrap();
                for (source, destination) in &allow.pairs {
                    if allow.kinds.get(source) == Some(&LocalArtifactKind::Env) {
                        continue;
                    }
                    fs::create_dir_all(source.parent().unwrap()).unwrap();
                    fs::create_dir_all(destination.parent().unwrap()).unwrap();
                    fs::write(source, original).unwrap();
                    fs::write(
                        destination,
                        format!("{original}\n[added]\nvalue='PRIVATE_ADDED_SENTINEL'\n"),
                    )
                    .unwrap();
                }
                let report = render_dry_run_report(
                    project.path(),
                    staged.path(),
                    &allow,
                    &ProvisionOutcome::default(),
                    None,
                );
                assert!(!report.contains("SENTINEL"), "{adapter}: {report}");
                if toml::from_str::<toml::Value>(original).is_ok() {
                    assert!(
                        report.contains("added"),
                        "structural changes must remain visible: {report}"
                    );
                } else {
                    assert!(report.contains("redacted"), "{report}");
                }
                for (source, _) in &allow.pairs {
                    if source.exists() {
                        assert_eq!(fs::read_to_string(source).unwrap(), original);
                    }
                }
            }
        }
    }

    #[test]
    fn dry_run_reports_a_registered_adapter_with_an_unusual_manifest() {
        let _guard = manifest_guard().lock().expect("manifest guard");
        adapter_registry::register_adapter(&FAKE_ADAPTER);
        let project = TempDir::new().expect("project");
        let staged = TempDir::new().expect("staged");
        let relative = Path::new("crates/custom/provider.settings");
        let staged_manifest = staged.path().join(relative);
        fs::create_dir_all(staged_manifest.parent().expect("manifest parent"))
            .expect("create parent");
        fs::write(&staged_manifest, "provider = 'custom'\n").expect("staged manifest");
        let allow_list = build_dry_run_allow_list(
            project.path(),
            staged.path(),
            FAKE_ADAPTER.name(),
            &staged_manifest,
        )
        .expect("adapter layout");
        let report = render_dry_run_report(
            project.path(),
            staged.path(),
            &allow_list,
            &ProvisionOutcome::default(),
            None,
        );
        assert!(
            report.contains("provider.settings"),
            "registered adapters must participate without a CLI provider branch: {report}"
        );
    }

    #[test]
    fn dry_run_diff_covers_all_allowlist_paths() {
        // Table-driven: for each adapter, build a fixture where the
        // allow-listed files exist in the staged tree, then call
        // render_dry_run_report and assert the printed diff section
        // mentions each expected path and excludes non-listed paths.
        let project = TempDir::new().expect("project");
        let staged = TempDir::new().expect("staged");

        // Cloudflare fixture: wrangler.toml + sibling .dev.vars
        fs::write(staged.path().join("wrangler.toml"), "name = \"cf\"\n").unwrap();
        fs::write(staged.path().join(".dev.vars"), "SECRET=abc\n").unwrap();
        let cf_allow = build_dry_run_allow_list(
            project.path(),
            staged.path(),
            "cloudflare",
            &staged.path().join("wrangler.toml"),
        )
        .expect("adapter layout");
        let cf_report = render_dry_run_report(
            project.path(),
            staged.path(),
            &cf_allow,
            &ProvisionOutcome::default(),
            None,
        );
        assert!(
            cf_report.contains("wrangler.toml"),
            "cloudflare must diff wrangler.toml: {cf_report}"
        );
        assert!(
            cf_report.contains(".dev.vars"),
            "cloudflare must diff .dev.vars: {cf_report}"
        );
        // Negative: axum-only paths must not appear
        assert!(
            !cf_report.contains("axum.toml"),
            "axum.toml must not appear in cloudflare diff"
        );

        // Axum fixture: axum.toml (provision-synthesised) + .edgezero/.env
        let axum_project = TempDir::new().expect("axum project");
        let axum_staged = TempDir::new().expect("axum staged");
        fs::create_dir_all(axum_staged.path().join(".edgezero")).unwrap();
        fs::write(axum_staged.path().join(".edgezero/.env"), "K=V\n").unwrap();
        fs::write(
            axum_staged.path().join("axum.toml"),
            "[adapter]\ncrate=\"demo\"\n",
        )
        .unwrap();
        let axum_allow = build_dry_run_allow_list(
            axum_project.path(),
            axum_staged.path(),
            "axum",
            &axum_staged.path().join("axum.toml"),
        )
        .expect("adapter layout");
        let axum_report = render_dry_run_report(
            axum_project.path(),
            axum_staged.path(),
            &axum_allow,
            &ProvisionOutcome::default(),
            None,
        );
        assert!(
            axum_report.contains(".edgezero/.env"),
            "axum must diff .edgezero/.env: {axum_report}"
        );
        assert!(
            axum_report.contains("axum.toml"),
            "axum must diff axum.toml (provision-synthesised): {axum_report}"
        );
        // Negative: cloudflare-only paths
        assert!(
            !axum_report.contains("wrangler.toml"),
            "wrangler.toml must not appear in axum diff"
        );
    }

    #[test]
    fn dry_run_diff_handles_manifest_in_subdir_of_adapter_crate() {
        // Fixture: manifest in a SUB-directory of the adapter crate.
        //   [adapters.cloudflare.adapter]
        //   crate = "crates/cf"
        //   manifest = "crates/cf/config/wrangler.toml"
        // The static-name allow-list would compute pair location as
        // `crates/cf/wrangler.toml` — WRONG. Both sides absent →
        // silent no-diff.
        let project = TempDir::new().expect("project");
        let staged = TempDir::new().expect("staged");
        fs::create_dir_all(staged.path().join("crates/cf/config")).unwrap();
        fs::write(
            staged.path().join("crates/cf/config/wrangler.toml"),
            "name = \"cf-nested\"\n",
        )
        .unwrap();
        fs::write(
            staged.path().join("crates/cf/config/.dev.vars"),
            "SECRET=abc\n",
        )
        .unwrap();

        let allow = build_dry_run_allow_list(
            project.path(),
            staged.path(),
            "cloudflare",
            &staged.path().join("crates/cf/config/wrangler.toml"),
        )
        .expect("adapter layout");
        let report = render_dry_run_report(
            project.path(),
            staged.path(),
            &allow,
            &ProvisionOutcome::default(),
            None,
        );

        // Positive: nested paths present
        assert!(
            report.contains("crates/cf/config/wrangler.toml"),
            "nested wrangler.toml must appear in the diff: {report}"
        );
        assert!(
            report.contains("crates/cf/config/.dev.vars"),
            "nested .dev.vars (sibling of the resolved manifest) must appear: {report}"
        );
        // Negative: the WRONG (static-name) location must NOT appear.
        // A regression to the old shape would silently write
        // `--- crates/cf/wrangler.toml` here.
        assert!(
            !report.contains("--- crates/cf/wrangler.toml"),
            "diff must not reference the wrong (adapter-crate-relative) location: {report}"
        );
    }

    #[test]
    fn provision_cloud_dry_run_passes_dry_run_true_to_adapter() {
        // Cloud dry-run must not synthesise (the CLI bootstrap covers that) and
        // must pass dry_run=true down to the adapter. Use the fake and
        // read back RECORDED_DRY_RUN to confirm the boolean rode
        // through the dispatch matrix untouched.
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, FAKE_MANIFEST_BODY).unwrap();
        // Cloud validates the real worktree, so the fake's synthesised
        // file must already be present or validate_adapter_manifest
        // will Err before dispatch.
        fs::create_dir_all(temp.path().join("crates/spin")).unwrap();
        fs::write(temp.path().join("crates/spin/spin.toml"), "# stub\n").unwrap();

        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: true,
            local: false,
            manifest: manifest_path,
        })
        .expect("cloud dry-run should succeed with fake adapter");

        assert!(
            RECORDED_DRY_RUN.load(Ordering::SeqCst),
            "adapter.provision must have been called with dry_run = true"
        );
        assert!(
            !SYNTH_CALLED.load(Ordering::SeqCst),
            "cloud must never invoke synthesise_baseline_manifest"
        );
    }

    #[test]
    fn provision_local_dry_run_passes_dry_run_false_to_adapter() {
        // Spec §"Dry-run" step 3: local dry-run stages a tempdir and
        // dispatches with `dry_run = false` so adapters take their
        // real-write branches against the staged tree. If the CLI
        // hardcoded `true` here, adapters would early-return from
        // their dry-run branches (cloudflare cli.rs:263, spin
        // cli.rs:223) and leave the staged tree empty — the diff
        // report would then miss the very files operators want to
        // preview.
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, FAKE_MANIFEST_BODY).unwrap();
        // Local dry-run stages into a tempdir, so crates/spin/ must
        // exist under the source tree for run_with_staging to copy
        // it. The fake's synthesiser writes spin.toml INSIDE the
        // staged tree, so we do NOT need to pre-create spin.toml
        // here.
        fs::create_dir_all(temp.path().join("crates/spin")).unwrap();

        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: true,
            local: true,
            manifest: manifest_path,
        })
        .expect("local dry-run should succeed with fake adapter");

        assert!(
            !RECORDED_DRY_RUN.load(Ordering::SeqCst),
            "adapter.provision must be called with dry_run = false: \
             the tempdir IS the dry-run mechanism, not the boolean"
        );
        assert!(
            SYNTH_CALLED.load(Ordering::SeqCst),
            "local dry-run must invoke synthesise_baseline_manifest"
        );
    }

    // Dry-run cleanliness against the real in-tree app-demo fixture,
    // across every adapter: a local dry-run must SUCCEED and leave the
    // worktree byte-identical -- it stages into a tempdir and only
    // reports what it WOULD write. That no staged-tempdir path leaks
    // into the reported status lines is covered directly by
    // `render_dry_run_report`'s unit tests (the staged->project prefix
    // swap); the CLI's `log::info!` output cannot be captured here
    // because `log::set_logger` is a process-wide one-shot that would
    // race the other tests sharing the crate's logger init.
    #[test]
    fn provision_local_dry_run_succeeds_and_leaves_worktree_byte_identical() {
        let _lock = manifest_guard().lock().expect("manifest guard");

        // Resolve the repo root from the crate's manifest dir:
        // `<repo>/crates/edgezero-cli` → `<repo>`. `CARGO_MANIFEST_DIR`
        // is always set for `cargo test`.
        let manifest_dir = env::var("CARGO_MANIFEST_DIR")
            .map(PathBuf::from)
            .expect("CARGO_MANIFEST_DIR must be set under cargo test");
        let repo_root = manifest_dir
            .parent()
            .and_then(Path::parent)
            .expect("resolve repo root from CARGO_MANIFEST_DIR")
            .to_path_buf();
        let manifest_path = repo_root.join("examples/app-demo/edgezero.toml");
        let app_demo_root = manifest_path.parent().expect("app-demo dir").to_path_buf();
        assert!(
            manifest_path.exists(),
            "fixture missing: {}",
            manifest_path.display()
        );

        // Exclude directories that are gitignored / test-runtime-only.
        // `target/` alone is tens of gigabytes of Rust build output;
        // reading it would time the test out with no signal — build
        // artifacts are gitignored and outside the "did dry-run touch
        // the worktree" question. `.spin/` and `.wrangler/` hold
        // adapter runtime state (sqlite KV files, cached tokens) that
        // fluctuate under normal `run_serve` and are also gitignored.
        let excluded: &[&str] = &["target", ".git", ".spin", ".wrangler"];

        for adapter in ["cloudflare", "fastly", "spin", "axum"] {
            let before = snapshot_dir_excluding(&app_demo_root, excluded);

            // A local dry-run must succeed: it synthesises a baseline
            // into a staging tempdir and reports what it WOULD write. An
            // Err here means the dry-run path is broken, not merely that
            // it declined to touch disk.
            run_provision(&ProvisionArgs {
                format: OutputFormat::Text,
                adapter: (*adapter).to_owned(),
                dry_run: true,
                local: true,
                manifest: manifest_path.clone(),
            })
            .unwrap_or_else(|err| panic!("adapter {adapter}: local dry-run must succeed: {err}"));

            let after = snapshot_dir_excluding(&app_demo_root, excluded);
            assert_eq!(
                before, after,
                "adapter {adapter}: dry-run must leave the worktree byte-identical"
            );
        }
    }

    #[test]
    fn validate_deployed_field_ownership_accepts_declared_field() {
        // Fake registers itself as owning `service_id`. A manifest
        // with [adapters.__test_bootstrap_fake__.deployed] service_id
        // = "..." must validate cleanly.
        use crate::config::validate_deployed_field_ownership;
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);

        let toml_body = r#"
        [app]
        name = "demo"
        [adapters.__test_bootstrap_fake__]
        [adapters.__test_bootstrap_fake__.adapter]
        crate = "crates/spin"
        manifest = "crates/spin/spin.toml"
        [adapters.__test_bootstrap_fake__.deployed]
        service_id = "SVC1"
        "#;
        let manifest: Manifest = toml::from_str(toml_body).unwrap();
        manifest.validate().unwrap();
        validate_deployed_field_ownership(&manifest, None)
            .expect("fake owns service_id -- must validate cleanly");
    }

    #[test]
    fn validate_deployed_field_ownership_rejects_undeclared_field() {
        // A different fake that owns NO deployed fields. A manifest
        // with service_id under its section must be rejected.
        use crate::config::validate_deployed_field_ownership;
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&NO_FIELDS_FAKE_ADAPTER);

        let toml_body = r#"
        [app]
        name = "demo"
        [adapters.__test_no_fields_fake__]
        [adapters.__test_no_fields_fake__.adapter]
        crate = "crates/spin"
        manifest = "crates/spin/spin.toml"
        [adapters.__test_no_fields_fake__.deployed]
        service_id = "SVC1"
        "#;
        let manifest: Manifest = toml::from_str(toml_body).unwrap();
        manifest.validate().unwrap();
        let err = validate_deployed_field_ownership(&manifest, None)
            .expect_err("adapter declares no fields -- must reject");
        assert!(
            err.contains("service_id") && err.contains("__test_no_fields_fake__"),
            "error must name the offending field and adapter: {err}"
        );
    }

    // ---------- deployed_state_for + run_provision wiring ----------

    #[test]
    fn deployed_state_for_translates_all_field_kinds() {
        // Manifest with a `demo` adapter carrying every deployed-field
        // kind: scalar service_id, kv_namespaces map, and
        // preview_kv_namespaces map. The translator must land them at
        // the neutral positions each adapter reads from — scalar
        // fields under `state.fields`, maps under `state.sub_tables`.
        let toml_body = r#"
[app]
name = "demo"

[adapters.demo]
[adapters.demo.adapter]
crate = "crates/x"
manifest = "crates/x/m.toml"

[adapters.demo.deployed]
service_id = "SVC1"
kv_namespaces.sessions = "abc123"
preview_kv_namespaces.sessions = "abc123_preview"
"#;
        let manifest: Manifest = toml::from_str(toml_body).unwrap();
        let state =
            deployed_state_for(&manifest, "demo").expect("populated deployed must be Some(state)");
        assert_eq!(
            state.fields.get("service_id").map(String::as_str),
            Some("SVC1")
        );
        assert_eq!(
            state
                .sub_tables
                .get("kv_namespaces")
                .and_then(|map| map.get("sessions"))
                .map(String::as_str),
            Some("abc123")
        );
        assert_eq!(
            state
                .sub_tables
                .get("preview_kv_namespaces")
                .and_then(|map| map.get("sessions"))
                .map(String::as_str),
            Some("abc123_preview")
        );
    }

    #[test]
    fn deployed_state_for_returns_none_when_all_fields_empty() {
        // Adapter has NO deployed block: translator returns None so
        // synthesise / provision impls see the same signal they did
        // in the pre-Task-14 world (empty state = None).
        let toml_body = r#"
[app]
name = "demo"

[adapters.demo]
[adapters.demo.adapter]
crate = "crates/x"
manifest = "crates/x/m.toml"
"#;
        let manifest: Manifest = toml::from_str(toml_body).unwrap();
        assert!(deployed_state_for(&manifest, "demo").is_none());
    }

    #[test]
    fn provision_local_threads_deployed_state_into_synthesiser() {
        // Regression: `deployed_state_for` was left returning None
        // instead of the tracked state. Real deployed IDs
        // in edgezero.toml never reached the adapter's
        // synthesise_baseline_manifest call, defeating the "teammates
        // regenerate local manifests from tracked durable IDs" spec
        // promise. This test asserts the CLI reads
        // `[adapters.<fake>.deployed]` and passes it through.
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest_body = r#"
[app]
name = "demo"

[adapters.__test_bootstrap_fake__]
[adapters.__test_bootstrap_fake__.adapter]
crate = "crates/spin"
manifest = "crates/spin/spin.toml"

[adapters.__test_bootstrap_fake__.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[adapters.__test_bootstrap_fake__.deployed]
service_id = "SVC1"
"#;
        fs::write(&manifest_path, manifest_body).unwrap();
        fs::create_dir_all(temp.path().join("crates/spin")).unwrap();

        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: false,
            local: true,
            manifest: manifest_path,
        })
        .expect("local real-write should reach the fake's synthesiser");

        assert!(SYNTH_CALLED.load(Ordering::SeqCst));
        let observed = RECORDED_SYNTH_DEPLOYED
            .lock()
            .expect("recorded deployed slot poisoned")
            .clone()
            .expect("synthesiser must have received Some(state)");
        assert_eq!(
            observed.fields.get("service_id").map(String::as_str),
            Some("SVC1"),
            "manifest's `[adapters.*.deployed] service_id` must reach the adapter: {observed:?}"
        );
    }

    #[test]
    fn provision_rejects_deployed_block_with_field_adapter_does_not_own() {
        // The ownership check exists in run_shared_checks (config
        // validate + push + diff pick it up), but until this patch
        // run_provision did NOT call it. That gap let
        // `edgezero provision` accept manifests that `edgezero config
        // validate` correctly rejected. Regression test: register
        // NoFieldsFakeAdapter (owns nothing per deployed_fields()),
        // put a service_id under its deployed block, and assert
        // run_provision Errs with the ownership violation before
        // reaching the dispatch matrix.
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&NO_FIELDS_FAKE_ADAPTER);
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest_body = r#"
[app]
name = "demo"

[adapters.__test_no_fields_fake__]
[adapters.__test_no_fields_fake__.adapter]
crate = "crates/x"
manifest = "crates/x/m.toml"

[adapters.__test_no_fields_fake__.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[adapters.__test_no_fields_fake__.deployed]
service_id = "SVC1"
"#;
        fs::write(&manifest_path, manifest_body).unwrap();
        fs::create_dir_all(temp.path().join("crates/x")).unwrap();

        let err = run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_no_fields_fake__".to_owned(),
            dry_run: true,
            local: false,
            manifest: manifest_path,
        })
        .expect_err("adapter owns no deployed fields: service_id must be rejected");
        assert!(
            err.contains("service_id") && err.contains("__test_no_fields_fake__"),
            "error must name offending field + adapter: {err}"
        );
        assert!(
            !SYNTH_CALLED.load(Ordering::SeqCst),
            "ownership check must fire before synthesise_baseline_manifest"
        );
    }

    // ---------- merge_deployed_into_manifest ----------

    #[test]
    fn merge_deployed_round_trips_cloudflare_namespaces_with_canonical_key() {
        // Fixture declares mixed-case [adapters.Cloudflare]. Merger
        // MUST use the canonical operator-spelled key — not a
        // lowercased sibling — otherwise a parallel
        // [adapters.cloudflare.deployed] table would appear beside
        // the operator's [adapters.Cloudflare] one.
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(
            &manifest_path,
            r#"
[app]
name = "demo"

[adapters.Cloudflare]
[adapters.Cloudflare.adapter]
crate = "crates/cf"
manifest = "crates/cf/wrangler.toml"
"#,
        )
        .unwrap();

        let mut state = AdapterDeployedState::default();
        let mut kv = BTreeMap::new();
        kv.insert("sessions".to_owned(), "abc123".to_owned());
        state.sub_tables.insert("kv_namespaces".to_owned(), kv);

        // Canonical key is "Cloudflare" (as written in the manifest).
        // owned_fields = &["kv_namespaces", "preview_kv_namespaces"] matches
        // Cloudflare's real deployed_fields() surface.
        merge_deployed_into_manifest(
            &manifest_path,
            "Cloudflare",
            &state,
            &["kv_namespaces", "preview_kv_namespaces"],
            false,
        )
        .unwrap();

        let raw = fs::read_to_string(&manifest_path).unwrap();
        // Must land under the operator's spelling; NO lowercased sibling.
        assert!(
            raw.contains("[adapters.Cloudflare.deployed"),
            "must land under operator spelling: {raw}"
        );
        assert!(
            !raw.contains("[adapters.cloudflare.deployed"),
            "must NOT create a lowercased parallel: {raw}"
        );
        // Value present.
        assert!(
            raw.contains("sessions = \"abc123\""),
            "kv id must round-trip: {raw}"
        );
    }

    #[test]
    fn merge_deployed_preserves_adjacent_operator_comments() {
        // Non-touched adapter sections must survive byte-for-byte,
        // including their comments.
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        let source = r#"
[app]
name = "demo"

# operator note about spin ordering
[adapters.spin]
[adapters.spin.adapter]
crate = "crates/spin"
manifest = "crates/spin/spin.toml"

[adapters.cloudflare]
[adapters.cloudflare.adapter]
crate = "crates/cf"
manifest = "crates/cf/wrangler.toml"
"#;
        fs::write(&manifest_path, source).unwrap();

        let mut state = AdapterDeployedState::default();
        state
            .fields
            .insert("service_id".to_owned(), "SVC1".to_owned());
        // owned_fields for the cloudflare-shaped comment test needs
        // to include service_id (the Fastly-only field the test uses
        // here) — this is a unit test of the toml_edit writeback,
        // not the ownership gate. Passing a superset keeps the test's
        // focus on comment preservation.
        merge_deployed_into_manifest(
            &manifest_path,
            "cloudflare",
            &state,
            &["service_id", "kv_namespaces", "preview_kv_namespaces"],
            false,
        )
        .unwrap();

        let raw = fs::read_to_string(&manifest_path).unwrap();
        assert!(
            raw.contains("# operator note about spin ordering"),
            "operator comment must survive writeback: {raw}"
        );
    }

    #[test]
    fn merge_deployed_dry_run_does_not_mutate_file() {
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        let source = r#"
[app]
name = "demo"

[adapters.cloudflare]
[adapters.cloudflare.adapter]
crate = "crates/cf"
manifest = "crates/cf/wrangler.toml"
"#;
        fs::write(&manifest_path, source).unwrap();
        let before = fs::read_to_string(&manifest_path).unwrap();

        let mut state = AdapterDeployedState::default();
        let mut kv = BTreeMap::new();
        kv.insert("sessions".to_owned(), "abc".to_owned());
        state.sub_tables.insert("kv_namespaces".to_owned(), kv);

        merge_deployed_into_manifest(
            &manifest_path,
            "cloudflare",
            &state,
            &["kv_namespaces", "preview_kv_namespaces"],
            true,
        )
        .unwrap();

        let after = fs::read_to_string(&manifest_path).unwrap();
        assert_eq!(before, after, "dry-run must leave file byte-identical");
    }

    #[test]
    fn merge_deployed_updates_inline_table_deployed_state() {
        // The manifest schema accepts inline-table deployed state
        // (`deployed = { kv_namespaces = { sessions = "old" } }`).
        // Writeback must UPDATE it in place rather than reject it with
        // "not a table" -- otherwise a just-created cloud resource can't
        // be checkpointed and a retry re-creates it.
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        let source = r#"
[app]
name = "demo"

[adapters.cloudflare]
deployed = { kv_namespaces = { sessions = "old-id" } }
[adapters.cloudflare.adapter]
crate = "crates/cf"
manifest = "crates/cf/wrangler.toml"
"#;
        fs::write(&manifest_path, source).unwrap();
        let before: toml_edit::DocumentMut = source.parse().unwrap();
        assert!(before["adapters"]["cloudflare"]["deployed"].is_inline_table());
        assert_eq!(
            before["adapters"]["cloudflare"]["deployed"]["kv_namespaces"]["sessions"].as_str(),
            Some("old-id")
        );

        let mut state = AdapterDeployedState::default();
        let mut kv = BTreeMap::new();
        kv.insert("sessions".to_owned(), "new-id".to_owned());
        kv.insert("cache".to_owned(), "cache-id".to_owned());
        state.sub_tables.insert("kv_namespaces".to_owned(), kv);

        merge_deployed_into_manifest(
            &manifest_path,
            "cloudflare",
            &state,
            &["kv_namespaces", "preview_kv_namespaces"],
            false,
        )
        .expect("inline-table deployed state must be updatable");

        let raw = fs::read_to_string(&manifest_path).unwrap();
        let doc: toml_edit::DocumentMut = raw.parse().unwrap();
        let kv_ns = doc["adapters"]["cloudflare"]["deployed"]["kv_namespaces"]
            .as_table_like()
            .expect("kv_namespaces present");
        assert_eq!(
            kv_ns.get("sessions").and_then(|i| i.as_str()),
            Some("new-id"),
            "existing inline key updated: {raw}"
        );
        assert_eq!(
            kv_ns.get("cache").and_then(|i| i.as_str()),
            Some("cache-id"),
            "new key added to the inline table: {raw}"
        );
    }

    #[test]
    fn merge_deployed_updates_top_level_inline_adapters_table() {
        // The whole `adapters` table (and the per-adapter table) may be
        // written inline. Writeback must edit it in place, not reject it
        // with "adapters is not a table" and strand a created resource.
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        let source = "adapters = { cloudflare = { adapter = { crate = \"crates/cf\", manifest = \"crates/cf/wrangler.toml\" } } }\n[app]\nname = \"demo\"\n\n";
        fs::write(&manifest_path, source).unwrap();
        let before: toml_edit::DocumentMut = source.parse().unwrap();
        assert!(before["adapters"].is_inline_table());
        assert!(before["adapters"]["cloudflare"].is_inline_table());

        let mut state = AdapterDeployedState::default();
        let mut kv = BTreeMap::new();
        kv.insert("sessions".to_owned(), "sess-id".to_owned());
        state.sub_tables.insert("kv_namespaces".to_owned(), kv);

        merge_deployed_into_manifest(
            &manifest_path,
            "cloudflare",
            &state,
            &["kv_namespaces", "preview_kv_namespaces"],
            false,
        )
        .expect("inline top-level adapters table must be updatable");

        let raw = fs::read_to_string(&manifest_path).unwrap();
        let doc: toml_edit::DocumentMut = raw.parse().unwrap();
        assert_eq!(
            doc["adapters"]["cloudflare"]["deployed"]["kv_namespaces"]["sessions"].as_str(),
            Some("sess-id"),
            "deployed id written into the inline adapters tree: {raw}"
        );
    }

    #[test]
    fn merge_deployed_rejects_adapter_emitted_unknown_field() {
        // A buggy adapter returning a deployed key that isn't in the
        // `ManifestAdapterDeployed` schema must be rejected BEFORE we
        // write anything to edgezero.toml. Otherwise the manifest
        // would fail future loads via `deny_unknown_fields`.
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, "[app]\nname = \"demo\"\n").unwrap();

        let mut state = AdapterDeployedState::default();
        state
            .fields
            .insert("nonsense_key".to_owned(), "x".to_owned());

        let err = merge_deployed_into_manifest(
            &manifest_path,
            "cloudflare",
            &state,
            &["service_id", "kv_namespaces", "preview_kv_namespaces"],
            false,
        )
        .expect_err("unknown deployed field must be rejected before writeback");
        assert!(
            err.contains("nonsense_key") && err.contains("unknown"),
            "error must name the offending field: {err}"
        );
        // File must be untouched — write never happened.
        assert_eq!(
            fs::read_to_string(&manifest_path).unwrap(),
            "[app]\nname = \"demo\"\n"
        );
    }

    #[test]
    fn merge_deployed_rejects_adapter_emitted_non_owned_field() {
        // A buggy adapter that emits a known deployed field it does
        // NOT own must be rejected. Symmetric to
        // `validate_deployed_field_ownership`, which gates operator-
        // written manifests before dispatch.
        let temp = TempDir::new().unwrap();
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, "[app]\nname = \"demo\"\n").unwrap();

        let mut state = AdapterDeployedState::default();
        state
            .fields
            .insert("service_id".to_owned(), "SVC1".to_owned());

        // Cloudflare owns kv_namespaces + preview_kv_namespaces, NOT
        // service_id. A Cloudflare adapter emitting service_id is a
        // bug the writeback must catch.
        let err = merge_deployed_into_manifest(
            &manifest_path,
            "cloudflare",
            &state,
            &["kv_namespaces", "preview_kv_namespaces"],
            false,
        )
        .expect_err("known-but-non-owned deployed field must be rejected");
        assert!(
            err.contains("service_id") && err.contains("does not own"),
            "error must name the offending field: {err}"
        );
    }

    // ---------- write_baseline_to_disk containment ----------

    #[test]
    fn write_baseline_rejects_absolute_path() {
        // An adapter's `synthesise_baseline_manifest` returning an
        // absolute path would escape the project tree via
        // `root.join(abs)` (Rust replaces `root` when the joined
        // path is absolute).
        let temp = TempDir::new().unwrap();
        let pairs = vec![(PathBuf::from("/tmp/x.toml"), "content".to_owned())];
        let err = write_baseline_to_disk(temp.path(), &pairs)
            .expect_err("absolute baseline path must be rejected");
        assert!(
            err.contains("project-relative") && err.contains("/tmp/x.toml"),
            "error must name the violation + offending path: {err}"
        );
        assert!(
            !temp.path().join("tmp/x.toml").exists(),
            "no file must have been written"
        );
    }

    #[test]
    fn write_baseline_rejects_parent_traversal() {
        // `../` in the adapter-returned rel path would let a buggy
        // synthesiser write outside the staged root or the project
        // crate. Reject before touching disk.
        let temp = TempDir::new().unwrap();
        let pairs = vec![(PathBuf::from("../outside.toml"), "content".to_owned())];
        let err = write_baseline_to_disk(temp.path(), &pairs)
            .expect_err("`..` traversal in baseline path must be rejected");
        assert!(
            err.contains("`..` traversal") && err.contains("../outside.toml"),
            "error must name the violation + offending path: {err}"
        );
        assert!(
            !temp.path().parent().unwrap().join("outside.toml").exists(),
            "no file must have been written outside the root"
        );
    }

    /// A symlinked baseline output (e.g. a planted
    /// `spin.toml -> ~/.ssh/config`) must be refused. `.exists()`
    /// follows the link, so a dangling one sails past the skip check
    /// into `fs::write`, which creates the link's target off-tree.
    #[cfg(unix)]
    #[test]
    fn write_baseline_rejects_symlinked_output() {
        use std::os::unix::fs::symlink;
        let temp = TempDir::new().unwrap();
        let victim = temp.path().join("victim-outside");
        symlink(&victim, temp.path().join("spin.toml")).expect("symlink");
        let pairs = vec![(PathBuf::from("spin.toml"), "content".to_owned())];
        let err = write_baseline_to_disk(temp.path(), &pairs)
            .expect_err("a symlinked baseline output must be rejected");
        assert!(err.contains("symlink"), "{err}");
        assert!(
            !victim.exists(),
            "the refused write must not have created the link target"
        );
    }

    // ---------- run_provision_typed ----------
    //
    // The CLI's typed-secret companion is wired to `run_provision`.
    // The public entry cloud-short-circuits (delegates to
    // `run_provision`) and only performs typed-secret handling in local
    // mode. Local mode runs the shared preflight (capability +
    // handler-path gates) BEFORE any staging, then dispatches
    // `provision` + `provision_typed` inside the same tempdir so the
    // typed merge sees the baseline manifest the base step wrote.

    /// Small `AppConfigMeta` fixture used across the
    /// `run_provision_typed` tests. Mirrors the shape of production
    /// configs: one non-secret field with a `validator` rule
    /// (`greeting`) so the "malformed non-secret" test can trigger
    /// `validate_excluding_secrets`, and one `#[secret]` field with
    /// `KeyInDefault` so `build_typed_secret_entries` produces a
    /// single entry against `[stores.secrets].default`.
    #[derive(Debug, serde::Deserialize, serde::Serialize, validator::Validate)]
    struct TypedTestConfig {
        api_token: String,
        #[validate(length(min = 1_u64))]
        greeting: String,
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "the fixture uses the default-empty diagnostic metadata"
    )]
    impl AppConfigMeta for TypedTestConfig {
        fn secret_fields() -> Vec<SecretField> {
            vec![SecretField {
                kind: SecretKind::KeyInDefault,
                optional: false,
                path: vec![SecretPathSegment::Field(Cow::Borrowed("api_token"))],
            }]
        }
    }

    const TYPED_APP_CONFIG: &str = r#"
api_token = "demo_api_token"
greeting = "hello"
"#;

    /// Manifest the local-mode typed-provision tests share. Uses the
    /// fake adapter so `provision` + `provision_typed` are observable
    /// via the module-scope statics. Declares a single-id secret store
    /// so the fake's `single_store_kinds = &["secrets"]` capability
    /// gate passes.
    const TYPED_FAKE_MANIFEST_BODY: &str = r#"
[app]
name = "demo-app"

[adapters.__test_bootstrap_fake__.adapter]
crate = "crates/spin"
manifest = "crates/spin/spin.toml"

[adapters.__test_bootstrap_fake__.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.secrets]
ids = ["default"]
"#;

    #[cfg(feature = "edgezero-adapter-cloudflare")]
    #[test]
    fn provision_root_cloudflare_crate_with_nested_manifest_through_all_local_modes() {
        let _lock = manifest_guard().lock().unwrap();
        for crate_decl in [".", "./"] {
            for typed in [false, true] {
                for dry_run in [true, false] {
                    let temp = TempDir::new().unwrap();
                    let root = temp.path();
                    fs::write(
                        root.join("Cargo.toml"),
                        "[package]\nname='custom-cf'\nversion='0.1.0'\n",
                    )
                    .unwrap();
                    fs::write(root.join("demo-app.toml"), TYPED_APP_CONFIG).unwrap();
                    let manifest = root.join("edgezero.toml");
                    fs::write(&manifest, format!(
                        "[app]\nname='demo-app'\n[adapters.cloudflare.adapter]\ncrate='{crate_decl}'\nmanifest='config/wrangler.toml'\n[stores.secrets]\nids=['default']\n"
                    )).unwrap();
                    let before = snapshot_dir(root);
                    let args = ProvisionArgs {
                        format: OutputFormat::Text,
                        adapter: "cloudflare".to_owned(),
                        local: true,
                        dry_run,
                        manifest,
                    };
                    if typed {
                        run_provision_typed::<TypedTestConfig>(&args).unwrap();
                    } else {
                        run_provision(&args).unwrap();
                    }
                    if dry_run {
                        assert_eq!(
                            snapshot_dir(root),
                            before,
                            "dry-run must preserve the project"
                        );
                    } else {
                        let body = fs::read_to_string(root.join("config/wrangler.toml")).unwrap();
                        let doc: toml::Value = toml::from_str(&body).unwrap();
                        assert_eq!(doc["main"].as_str(), Some("../build/worker/shim.mjs"));
                        assert_eq!(doc["build"]["watch_dir"].as_str(), Some("../src"));
                        if typed {
                            assert!(
                                fs::read_to_string(root.join("config/.dev.vars"))
                                    .unwrap()
                                    .contains("demo_api_token")
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn run_provision_typed_cloud_short_circuits_without_loading_app_config() {
        // Cloud mode has no typed writeback (Cloudflare's `wrangler
        // secret put` and Fastly's compute deploy handle secrets via
        // their own flows). The typed entry point MUST short-circuit
        // to `run_provision` BEFORE touching the app-config file —
        // otherwise a cloud call with a missing <app>.toml would fail
        // where it never used to.
        //
        // Fixture: valid edgezero.toml, deliberately NO `demo-app.toml`.
        // Cloud short-circuit = Ok. A regression that loaded the typed
        // config unconditionally would surface as an "io" / "not
        // found" error naming `demo-app.toml`.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, PROVISION_MANIFEST).expect("write manifest");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);
        assert!(
            !temp.path().join("demo-app.toml").exists(),
            "pre-condition: no <app>.toml"
        );

        run_provision_typed::<TypedTestConfig>(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "axum".to_owned(),
            dry_run: false,
            local: false,
            manifest: manifest_path.clone(),
        })
        .expect("cloud short-circuit must succeed without touching <app>.toml");
    }

    #[test]
    fn run_provision_typed_local_fails_loud_on_malformed_app_config() {
        // Local mode runs `validate_excluding_secrets` on the typed
        // config. A validator-rejected NON-secret value must surface
        // as our fn's wrapped `app config validation failed: …` error.
        // (Secret fields skip validators here; the check is in the
        // shared `run_typed_preflight` typed_secret_checks that we
        // gate on separately.)
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, TYPED_FAKE_MANIFEST_BODY).expect("write manifest");
        // `greeting = ""` violates `#[validate(length(min = 1))]` on
        // TypedTestConfig; `api_token` is non-empty so
        // typed_secret_checks would pass on its own.
        let malformed_app_config = "api_token = \"tok\"\ngreeting = \"\"\n";
        fs::write(temp.path().join("demo-app.toml"), malformed_app_config)
            .expect("write app config");
        fs::create_dir_all(temp.path().join("crates/spin")).expect("create adapter crate dir");

        let err = run_provision_typed::<TypedTestConfig>(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: true,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect_err("malformed non-secret value must be rejected");
        assert!(
            err.contains("app config validation failed"),
            "error must be the wrapped validator failure: {err}"
        );
    }

    #[test]
    fn run_provision_typed_local_builds_typed_secret_entries_from_raw_table() {
        // The public typed entry point must feed adapters a slice of
        // `TypedSecretEntry` values derived from the raw app-config
        // table via `build_typed_secret_entries`. This test locks the
        // raw-table → `TypedSecretEntry` translation end-to-end: the
        // fake's `provision_typed` captures the slice, and we assert
        // (store_id, field_name, key_value) matches what the fixture
        // wrote.
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, TYPED_FAKE_MANIFEST_BODY).expect("write manifest");
        fs::write(temp.path().join("demo-app.toml"), TYPED_APP_CONFIG).expect("write app config");
        fs::create_dir_all(temp.path().join("crates/spin")).expect("create adapter crate dir");

        run_provision_typed::<TypedTestConfig>(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: false,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect("typed real-write path must succeed with the fake adapter");

        let recorded = RECORDED_TYPED_ENTRIES
            .lock()
            .expect("recorded typed entries lock")
            .clone();
        assert_eq!(
            recorded,
            vec![(
                "default".to_owned(),
                "api_token".to_owned(),
                "demo_api_token".to_owned()
            )],
            "typed secret entry must map (default store, api_token field, demo_api_token key): {recorded:?}"
        );
    }

    #[test]
    fn run_provision_typed_local_dry_run_runs_capability_preflight() {
        // The capability gate MUST fire BEFORE any staging so dry-run
        // can't bypass expensive-mistake protection. Fake declares
        // `single_store_kinds = &["secrets"]`, so a manifest with two
        // secret ids trips the gate. Assert the wording matches
        // `enforce_single_store_capability`'s existing message and
        // that `SYNTH_CALLED` is still false (the gate short-circuited
        // before the tempdir + baseline synthesis fired).
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest_body = r#"
[app]
name = "demo-app"

[adapters.__test_bootstrap_fake__.adapter]
crate = "crates/spin"
manifest = "crates/spin/spin.toml"

[adapters.__test_bootstrap_fake__.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.secrets]
ids = ["default", "other"]
default = "default"
"#;
        fs::write(&manifest_path, manifest_body).expect("write manifest");
        fs::write(temp.path().join("demo-app.toml"), TYPED_APP_CONFIG).expect("write app config");
        fs::create_dir_all(temp.path().join("crates/spin")).expect("create adapter crate dir");

        let err = run_provision_typed::<TypedTestConfig>(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: true,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect_err("capability gate must reject multi-id declaration");
        assert!(
            err.contains("Single-capable for secrets"),
            "error must match `enforce_single_store_capability`: {err}"
        );
        assert!(
            !SYNTH_CALLED.load(Ordering::SeqCst),
            "capability gate must fire BEFORE staging (synth not called)"
        );
    }

    #[test]
    fn typed_dry_run_skips_typed_provision_when_base_partially_fails() {
        // Real execution stops (returns Err) on a base partial failure
        // BEFORE typed provision runs, so the typed writes never happen.
        // The dry-run must mirror that: it must NOT preview typed mutations
        // and must surface the base error.
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);
        PROVISION_SHOULD_ERROR.store(true, Ordering::SeqCst);
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest_body = r#"
[app]
name = "demo-app"

[adapters.__test_bootstrap_fake__.adapter]
crate = "crates/spin"
manifest = "crates/spin/spin.toml"

[adapters.__test_bootstrap_fake__.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.secrets]
ids = ["default"]
default = "default"
"#;
        fs::write(&manifest_path, manifest_body).expect("write manifest");
        fs::write(temp.path().join("demo-app.toml"), TYPED_APP_CONFIG).expect("write app config");
        fs::create_dir_all(temp.path().join("crates/spin")).expect("create adapter crate dir");

        let err = run_provision_typed::<TypedTestConfig>(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: true,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect_err("a base partial failure must fail the typed dry-run");
        assert!(
            err.contains("base store failed"),
            "the base error must surface: {err}"
        );
        assert!(
            !TYPED_CALLED.load(Ordering::SeqCst),
            "typed provision must NOT run after a base partial failure (real execution stops first)"
        );
        // The error is built against the STAGED tempdir; it must be
        // sanitised so no raw staging path leaks to the operator.
        let staged = RECORDED_PROVISION_ROOT
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .expect("the fake recorded the staged provision root");
        assert!(
            !err.contains(&*staged.to_string_lossy()),
            "the staged tempdir path must be stripped from the surfaced error: {err}"
        );
    }

    #[test]
    fn run_provision_typed_local_dry_run_runs_handler_paths_preflight() {
        // Symmetric to the capability-gate test but for
        // `strict_handler_paths`. A malformed trigger handler must
        // reject BEFORE the tempdir + synthesis fire. Uses the fake
        // adapter so we can observe `SYNTH_CALLED` staying false.
        let _lock = manifest_guard().lock().expect("manifest guard");
        reset_fake_state();
        register_adapter(&FAKE_ADAPTER);
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest_body = r#"
[app]
name = "demo-app"

[adapters.__test_bootstrap_fake__.adapter]
crate = "crates/spin"
manifest = "crates/spin/spin.toml"

[adapters.__test_bootstrap_fake__.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.secrets]
ids = ["default"]

[[triggers.http]]
path = "/"
methods = ["GET"]
handler = "not a valid path"
adapters = ["__test_bootstrap_fake__"]
"#;
        fs::write(&manifest_path, manifest_body).expect("write manifest");
        fs::write(temp.path().join("demo-app.toml"), TYPED_APP_CONFIG).expect("write app config");
        fs::create_dir_all(temp.path().join("crates/spin")).expect("create adapter crate dir");

        let err = run_provision_typed::<TypedTestConfig>(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "__test_bootstrap_fake__".to_owned(),
            dry_run: true,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect_err("handler-path gate must reject malformed handler");
        assert!(
            err.contains("handler") && err.contains("Rust path"),
            "error must match `strict_handler_paths`: {err}"
        );
        assert!(
            !SYNTH_CALLED.load(Ordering::SeqCst),
            "handler-path gate must fire BEFORE staging (synth not called)"
        );
    }

    #[test]
    fn run_provision_typed_local_dry_run_handles_case_preserving_adapter_key() {
        // The allow-list builder / `default_adapter_manifest_for` both
        // match on lowercase — the CLI MUST lowercase the canonical
        // adapter name (as spelled in `[adapters.<name>]`) before
        // dispatch, or nested paths like `.edgezero/.env` would never
        // appear in the dry-run diff for a manifest that spells the
        // adapter with a leading capital.
        //
        // Fixture: `[adapters.Axum]` mixed case (canonical returned
        // from `adapter_entry("axum")` = "Axum"). If our code fails to
        // lowercase, the axum arm in `build_dry_run_allow_list` misses,
        // the allow-list stays empty, and `.edgezero/.env` never
        // appears in the rendered diff. Asserting the report contains
        // the `--- ` header for `.edgezero/.env` proves the lowercase
        // step happened. Call `run_local_dry_run_typed` directly (not
        // `run_provision_typed`) so the report is inspectable — the
        // public entry only `log::info!`s it.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        let manifest_body = r#"
[app]
name = "demo-app"

[adapters.Axum.adapter]
crate = "crates/demo-axum"
manifest = "crates/demo-axum/axum.toml"

[adapters.Axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.secrets]
ids = ["default"]
"#;
        fs::write(&manifest_path, manifest_body).expect("write manifest");
        fs::write(temp.path().join("demo-app.toml"), TYPED_APP_CONFIG).expect("write app config");
        fs::create_dir_all(temp.path().join("crates/demo-axum")).expect("create adapter crate dir");
        fs::write(
            temp.path().join("crates/demo-axum/Cargo.toml"),
            "[package]\nname = \"demo-axum\"\n",
        )
        .expect("write adapter crate Cargo.toml");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);

        let args = ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "axum".to_owned(),
            dry_run: true,
            local: true,
            manifest: manifest_path.clone(),
        };

        // First: prove the public entry point returns Ok end-to-end.
        run_provision_typed::<TypedTestConfig>(&args)
            .expect("typed dry-run must succeed with a mixed-case adapter key");

        // Second: re-run the dry-run helper directly so we can inspect
        // the rendered report. Reconstruct the same context the public
        // fn built — this is the CLI's own private path and the test
        // module is in the same crate.
        let ctx = load_validation_context_with_options(&args.manifest, None, false, false)
            .expect("load validation context");
        let (canonical_borrow, adapter_cfg) = ctx
            .manifest()
            .adapter_entry(&args.adapter)
            .expect("adapter_entry lookup");
        assert_eq!(
            canonical_borrow, "Axum",
            "sentinel: canonical spelling stays mixed-case"
        );
        let canonical_name = canonical_borrow.clone();
        let adapter_manifest_rel = adapter_cfg.adapter.manifest.clone();
        let adapter_component = adapter_cfg.adapter.component.clone();
        let adapter_crate_rel = adapter_cfg.adapter.crate_path.clone();
        let adapter = get_adapter(&canonical_name).expect("registry lookup case-insensitive");
        let entries = build_typed_secret_entries::<TypedTestConfig>(&ctx)
            .expect("build typed secret entries");
        let manifest_root = manifest_root_from(&args.manifest);
        let (report, _steps, dry_run_error) = run_local_dry_run_typed(
            &DryRunTypedRequest {
                adapter,
                ctx: &ctx,
                canonical_adapter_name: &canonical_name,
                adapter_manifest_rel: adapter_manifest_rel.as_deref(),
                adapter_component: adapter_component.as_deref(),
                adapter_crate_rel: adapter_crate_rel.as_deref(),
                manifest_root,
            },
            &entries,
        )
        .expect("dry-run helper must succeed");
        assert!(
            dry_run_error.is_none(),
            "a clean dry-run must not surface a partial-failure error: {dry_run_error:?}"
        );

        assert!(
            report.contains("--- "),
            "diff section must be present (allow-list arm matched via lowercase): {report}"
        );
        assert!(
            report.contains(".edgezero/.env"),
            "axum's `.edgezero/.env` file must appear in the diff: {report}"
        );
    }

    /// Reverse of the sibling test: manifest declares
    /// `[adapters.axum]` (lowercase, canonical form) and the
    /// operator passes `--adapter AXUM` (all-caps). Both directions
    /// of the case-insensitive lookup MUST work -- prior coverage only
    /// tested (Axum manifest, "axum" arg), leaving a code path that
    /// lowercased only ONE side untested.
    #[test]
    fn run_provision_local_handles_all_caps_adapter_arg_against_lowercase_manifest_key() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let temp = TempDir::new().expect("temp dir");
        let manifest_path = temp.path().join("edgezero.toml");
        fs::write(&manifest_path, PROVISION_MANIFEST).expect("write manifest");
        fs::create_dir_all(temp.path().join("crates/demo-axum")).expect("create adapter crate dir");
        fs::write(
            temp.path().join("crates/demo-axum/Cargo.toml"),
            "[package]\nname = \"demo-axum\"\n",
        )
        .expect("write adapter crate Cargo.toml");
        let manifest_str = manifest_path.to_string_lossy().into_owned();
        let _env = EnvOverride::set("EDGEZERO_MANIFEST", &manifest_str);

        // All-caps arg against the lowercase manifest key `axum`.
        run_provision(&ProvisionArgs {
            format: OutputFormat::Text,
            adapter: "AXUM".to_owned(),
            dry_run: false,
            local: true,
            manifest: manifest_path.clone(),
        })
        .expect("case-insensitive arg lookup must succeed");
    }

    // ---------- H3 regression: dry-run env / secret redaction ----------

    #[test]
    fn dry_run_diff_redacts_env_values_and_never_leaks_context() {
        // An unredacted dry-run renderer emits the raw `.env`
        // pre-image around each hunk with a 2-line context radius.
        // When provision appends new lines at EOF, the LAST two
        // real operator secret lines surface as unchanged context —
        // and a real `.env` populated with API_TOKEN=<secret>
        // leaks the secret into CI logs, screen recordings, and
        // terminal scrollback.
        //
        // The current renderer redacts `KEY=<value>` lines through a
        // `KEY=<redacted>` filter for env-shaped paths BEFORE
        // diffing. This regression pins that behaviour: the diff
        // output MUST NOT contain the raw secret value.
        let project = TempDir::new().expect("project dir");
        let staged = TempDir::new().expect("staged dir");
        let project_env = project.path().join(".edgezero/.env");
        let staged_env = staged.path().join(".edgezero/.env");
        fs::create_dir_all(project_env.parent().unwrap()).expect("mkdir project");
        fs::create_dir_all(staged_env.parent().unwrap()).expect("mkdir staged");

        let secret_value = "sk-live-super-secret-do-not-leak";
        fs::write(
            &project_env,
            format!("# preexisting operator overrides\nAPI_TOKEN={secret_value}\n"),
        )
        .unwrap();
        fs::write(
            &staged_env,
            format!(
                "# preexisting operator overrides\nAPI_TOKEN={secret_value}\nEDGEZERO__STORES__KV__SESSIONS__NAME=sessions\n"
            ),
        )
        .unwrap();

        let allow_list = DryRunAllowList {
            pairs: vec![(project_env.clone(), staged_env.clone())],
            kinds: [
                project.path().join(".env"),
                project.path().join(".dev.vars"),
                project.path().join(".edgezero/.env"),
            ]
            .into_iter()
            .map(|path| (path, LocalArtifactKind::Env))
            .collect(),
        };
        let outcome = adapter_registry::ProvisionOutcome::default();
        let report =
            render_dry_run_report(project.path(), staged.path(), &allow_list, &outcome, None);

        assert!(
            !report.contains(secret_value),
            "SECURITY: real .env value leaked into dry-run diff — got: {report}"
        );
        assert!(
            report.contains("API_TOKEN=<redacted>"),
            "existing KEY=value line must appear in redacted form so structural diff still reads: {report}"
        );
        assert!(
            report.contains("EDGEZERO__STORES__KV__SESSIONS__NAME=<redacted>"),
            "newly-appended KEY=value line must also be redacted (values never surface): {report}"
        );
    }

    #[test]
    fn dry_run_diff_emits_redacted_placeholder_when_only_values_changed() {
        // Provision that ONLY rewrites secret values (no structural
        // change) must show the operator that something changed
        // without leaking either the old or new value. The renderer
        // emits a single redacted-header line for that case.
        let project = TempDir::new().expect("project dir");
        let staged = TempDir::new().expect("staged dir");
        let project_env = project.path().join(".dev.vars");
        let staged_env = staged.path().join(".dev.vars");

        fs::write(&project_env, "API_TOKEN=old-secret\n").unwrap();
        fs::write(&staged_env, "API_TOKEN=new-secret\n").unwrap();

        let allow_list = DryRunAllowList {
            pairs: vec![(project_env.clone(), staged_env.clone())],
            kinds: [
                project.path().join(".env"),
                project.path().join(".dev.vars"),
                project.path().join(".edgezero/.env"),
            ]
            .into_iter()
            .map(|path| (path, LocalArtifactKind::Env))
            .collect(),
        };
        let outcome = adapter_registry::ProvisionOutcome::default();
        let report =
            render_dry_run_report(project.path(), staged.path(), &allow_list, &outcome, None);

        assert!(!report.contains("old-secret"), "old value leaked: {report}");
        assert!(!report.contains("new-secret"), "new value leaked: {report}");
        assert!(
            report.contains("(redacted:") && report.contains("contents differ"),
            "value-only churn must surface a single redacted-header line: {report}"
        );
    }

    #[test]
    fn dry_run_diff_leaves_non_env_files_unredacted() {
        // Ordinary Text policy remains available regardless of file suffix.
        // The adapter, rather than a filename heuristic, selects redaction.
        let project = TempDir::new().expect("project dir");
        let staged = TempDir::new().expect("staged dir");
        let project_toml = project.path().join("spin.toml");
        let staged_toml = staged.path().join("spin.toml");

        fs::write(&project_toml, "name = \"old-name\"\n").unwrap();
        fs::write(&staged_toml, "name = \"new-name\"\n").unwrap();

        let allow_list = DryRunAllowList {
            pairs: vec![(project_toml.clone(), staged_toml.clone())],
            kinds: [
                project.path().join(".env"),
                project.path().join(".dev.vars"),
                project.path().join(".edgezero/.env"),
            ]
            .into_iter()
            .map(|path| (path, LocalArtifactKind::Env))
            .collect(),
        };
        let outcome = adapter_registry::ProvisionOutcome::default();
        let report =
            render_dry_run_report(project.path(), staged.path(), &allow_list, &outcome, None);

        assert!(
            report.contains("old-name") && report.contains("new-name"),
            "non-env file must diff normally without redaction: {report}"
        );
    }

    #[test]
    fn dry_run_redacts_untrusted_comments_and_malformed_prefixes() {
        let project = TempDir::new().unwrap();
        let staged = TempDir::new().unwrap();
        let before = project.path().join(".env");
        let after = staged.path().join(".env");
        let body = concat!(
            "# edgezero-provision: v1\n",
            "# https://user:SENTINEL_ONE@host/?token=secret\n",
            "# U0VOVElORUxfVFdP==\n",
            "https://user:SENTINEL_THREE@host/?token=secret\n",
            "# SENTINEL_FOUR without an assignment\n",
        );
        fs::write(&before, body).unwrap();
        fs::write(&after, format!("{body}NEW_KEY=value\n")).unwrap();
        let allow_list = DryRunAllowList {
            pairs: vec![(before.clone(), after)],
            kinds: [(before, LocalArtifactKind::Env)].into_iter().collect(),
        };
        let report = render_dry_run_report(
            project.path(),
            staged.path(),
            &allow_list,
            &ProvisionOutcome::default(),
            None,
        );
        for output in [redact_env_body_for_diff(body), report] {
            for sentinel in [
                "SENTINEL_ONE",
                "U0VOVElORUxfVFdP",
                "SENTINEL_THREE",
                "SENTINEL_FOUR",
            ] {
                assert!(!output.contains(sentinel), "secret prefix leaked: {output}");
            }
        }
        assert!(redact_env_body_for_diff(body).contains(EDGEZERO_PROVISION_HEADER));
    }

    #[test]
    fn redact_env_body_redacts_commented_key_value_lines() {
        // Regression: the pre-fix filter treated ANY `#`-starting
        // line as a pure comment and passed it through verbatim.
        // But the adapter provisioners emit commented placeholder
        // env entries (e.g. `# EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=`)
        // and operators frequently stash real values behind a
        // leading `#` for later use. Both shapes must be redacted.
        // Comments are untrusted data too; only the framework header survives.
        //
        // Concatenate line-by-line via `format!` (not string
        // continuation `\`) so leading whitespace on indented lines
        // survives verbatim — Rust's `\n\` continuation would strip
        // the two leading spaces on the `  # DATABASE_URL=...` line.
        let body = format!(
            "{}{}{}{}{}",
            "# edgezero-provision: v1\n",
            "# API_TOKEN=sk-live-stashed-secret-do-not-leak\n",
            "#EDGEZERO__STORES__SECRETS__DEFAULT__NAME=some_value\n",
            "  # DATABASE_URL=postgres://user:pass@host/db\n",
            "API_TOKEN=live-secret\n",
        );
        let redacted = redact_env_body_for_diff(&body);
        assert!(
            redacted.contains("# edgezero-provision: v1"),
            "banner-shaped pure comment preserved: {redacted}"
        );
        assert!(
            !redacted.contains("sk-live-stashed-secret-do-not-leak"),
            "SECURITY: commented `# KEY=value` MUST be redacted: {redacted}"
        );
        assert!(
            redacted.contains("# <redacted>"),
            "commented data is hidden: {redacted}"
        );
        assert!(
            !redacted.contains("some_value"),
            "SECURITY: no-space `#KEY=value` MUST also be redacted: {redacted}"
        );
        assert!(
            !redacted.contains("EDGEZERO__STORES__SECRETS__DEFAULT__NAME"),
            "comment prefixes are hidden too: {redacted}"
        );
        assert!(
            !redacted.contains("postgres://"),
            "SECURITY: indented commented `KEY=value` MUST be redacted: {redacted}"
        );
        assert!(
            !redacted.contains("# DATABASE_URL="),
            "indented comment content is hidden: {redacted}"
        );
        assert!(
            !redacted.contains("live-secret"),
            "SECURITY: non-comment value redacted (sanity check): {redacted}"
        );
    }

    #[test]
    fn redact_env_body_redacts_multiline_quoted_values() {
        // A dotenv multiline quoted value: only the first line is `KEY=`-
        // shaped. The CONTINUATION lines carry secret bytes and must be
        // redacted, not passed through into the diff. A following ordinary
        // line must resume normal handling once the quote closes.
        let body = "\
API_KEY=\"line-one-SECRET\n\
line-two-SECRET\n\
line-three-SECRET\"\n\
GREETING=hello\n";
        let redacted = redact_env_body_for_diff(body);
        assert!(
            !redacted.contains("SECRET"),
            "no secret continuation bytes may survive: {redacted}"
        );
        assert!(
            redacted.contains("API_KEY=<redacted>"),
            "the opening line is redacted: {redacted}"
        );
        assert!(
            redacted.contains("GREETING=<redacted>"),
            "handling resumes after the closing quote: {redacted}"
        );
        // Line count is preserved (each continuation becomes `<redacted>`).
        assert_eq!(redacted.lines().count(), 4, "line structure preserved");
    }

    #[test]
    fn redact_env_body_hides_comments_and_preserves_blank_lines() {
        let body = "\
# A comment\n\
\n\
API_TOKEN=very-secret-value\n\
\n\
# another comment\n\
DATABASE_URL=postgres://user:pass@host/db\n\
";
        let redacted = redact_env_body_for_diff(body);
        assert!(!redacted.contains("# A comment"), "comment hidden");
        assert!(
            !redacted.contains("# another comment"),
            "second comment hidden"
        );
        assert_eq!(redacted.lines().count(), body.lines().count());
        assert!(
            redacted.contains("API_TOKEN=<redacted>"),
            "value redacted, key preserved: {redacted}"
        );
        assert!(
            redacted.contains("DATABASE_URL=<redacted>"),
            "value with = in it fully redacted: {redacted}"
        );
        assert!(
            !redacted.contains("very-secret-value"),
            "secret value must not survive: {redacted}"
        );
        assert!(
            !redacted.contains("postgres://"),
            "value must be replaced entirely (nothing after the first `=`): {redacted}"
        );
    }
}
