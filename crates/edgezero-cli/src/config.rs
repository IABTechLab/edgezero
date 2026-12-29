//! `config validate`.
//!
//! Two entry points share the same checks against the manifest, the
//! app-config file, and the per-adapter validators (`[component.*]`
//! discovery for Spin, etc.):
//!
//! - [`run_config_validate`] — raw flow. Loads the file's root
//!   table as a [`toml::Value`] only; the typed deserialise /
//!   `validator` / secret checks are skipped because no `C` is in
//!   scope. The default `edgezero` binary uses this.
//! - [`run_config_validate_typed`] — typed flow. Adds typed
//!   deserialisation, `validator::Validate::validate()`, and the
//!   `#[secret]` / `#[secret(store_ref)]` checks. Downstream project
//!   CLIs that own an app-config struct wire this up.
//!
//! Both run the manifest through [`ManifestLoader`] (which itself
//! validates everything) and apply the typed app-config's
//! env-overlay unless `--no-env` is passed, so the validation sees
//! the values the runtime would.

use crate::args::{
    ConfigDiffArgs, ConfigGcArgs, ConfigPushArgs, ConfigValidateArgs, DiffFormat,
    parse_duration_secs,
};
use crate::diff::{collect_changes, render_json, render_structured};
use crate::ensure_adapter_defined;
use crate::manifest_variable_defaults;
use crate::output::{
    self, CommandName, Failure, GcResult, Outcome, OutputScope, ValidateMode, ValidateResult,
};
use crate::path_safety::{
    assert_provision_paths_contained, assert_provision_paths_safe,
    reject_cross_directory_manifest_link,
};
use crate::provision_lock::ProvisionLock;
use crate::stream::{info_line as write_to_stderr_line, prompt as prompt_stderr};
use edgezero_adapter::registry::{
    self as adapter_registry, ReadConfigEntry, ResolvedStoreId, TypedSecretEntry,
};
#[cfg(feature = "edgezero-adapter-axum")]
use edgezero_adapter_axum::native_bindings::{
    NativeBindingsLimits, NativeConfigBinding, NativeProviderCapabilities, NativeSourceSelection,
    NativeStoreBindings, NativeStoreDeclarations, NativeSuppliedIds,
};
use edgezero_core::app_config::{
    self, AppConfigError, AppConfigLoadOptions, AppConfigMeta, SecretField, SecretKind,
    SecretPathSegment,
};
use edgezero_core::blob_envelope::{BlobEnvelope, BlobEnvelopeError, ENVELOPE_VERSION_V1};
use edgezero_core::config_diagnostics::ValidationReport;
use edgezero_core::env_config::{EnvConfig, merge_env_defaults};
use edgezero_core::manifest::{Manifest, ManifestAdapter, ManifestLoader, StoreDeclaration};
use serde::Serialize;
use serde::de::DeserializeOwned;
use similar::TextDiff;
use std::any::type_name;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Error as IoError, IsTerminal as _, Write, stdin};
use std::iter;
use std::path::{Path, PathBuf};
use time::OffsetDateTime;
use time::format_description::BorrowedFormatItem;
use time::macros::format_description;
use toml::Value;
use toml::value::Table;
use validator::Validate;

/// Hard-error message shown when a push would overwrite a NEWER envelope format.
const FUTURE_FORMAT_PUSH_ERROR: &str = "the remote value uses an envelope version this CLI does not recognise (a newer format); \
     UPGRADE the CLI to push to this store rather than overwrite a newer format.";

/// `generated_at` stamps: UTC with whole seconds and a trailing `Z`.
const GENERATED_AT: &[BorrowedFormatItem<'_>] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]Z");

/// A `Present` remote body, classified for the push/diff flow.
enum PresentBody {
    /// The value exists but is corrupt (malformed, or a SHA mismatch). Treated
    /// like `Corrupt`: the push OVERWRITES it (the in-band repair). This makes the
    /// repair contract hold for EVERY adapter, not just Fastly -- axum, Cloudflare
    /// and Spin return a raw stored value as `Present`, and the generic layer here
    /// (not each adapter) turns an unverifiable one into a repairable overwrite.
    Corrupt,
    /// A valid, integrity-verified envelope to diff against.
    Valid(Box<BlobEnvelope>),
}

/// Pre-loaded state for either push flow. Shares
/// [`ValidationContext`] with the validate flows (manifest, raw
/// config, env-overlay-aware app-config path) and adds the resolved
/// target adapter + store id.
struct PushContext {
    adapter: &'static dyn adapter_registry::Adapter,
    /// Resolved push-time overlay values (seed URL / token / local
    /// flag). Owned so the lifetime story stays simple; the typed-push
    /// helper borrows from this to build the `AdapterPushContext<'_>`
    /// it hands the adapter trait method.
    adapter_push_ctx: ResolvedAdapterPushContext,
    /// Final config entry key after CLI/environment resolution and adapter
    /// policy validation.
    key: String,
    /// Resolved config store id (`--store` or the manifest
    /// default), paired with its env-resolved platform name. The
    /// platform name is what the adapter writes / pushes into
    /// the per-platform backing (wrangler.toml binding, fastly
    /// config-store-name, spin variable space), so an operator
    /// who sets `EDGEZERO__STORES__CONFIG__<ID>__NAME=...` sees
    /// it honoured at push time, not just at runtime.
    store: ResolvedStoreId,
    /// Validate-shaped pre-loaded state (manifest + raw config).
    validation: ValidationContext,
}

/// Push-time overlay values resolved by [`load_push_context`].
/// Owned strings/paths so the CLI's borrow story stays simple —
/// the typed-push helper creates the borrowing
/// [`adapter_registry::AdapterPushContext`] at the trait call boundary.
#[derive(Debug, Default)]
struct ResolvedAdapterPushContext {
    local: bool,
    runtime_config_path: Option<PathBuf>,
}

/// Typed config command invoking application validation hooks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum TypedConfigCommand {
    /// Compare a typed source with its selected destination.
    Diff,
    /// Publish a typed source to its selected destination.
    Push,
    /// Validate without reading or writing a destination.
    Validate,
}

/// Exact source and command selection, before typed deserialization.
///
/// Source bytes and secret references must not be logged.
pub struct TypedConfigSourceContext<'context> {
    /// Application-selected targets; validate may select none or several.
    pub adapters: &'context [String],
    /// App environment prefix, including the trailing double underscore.
    pub app_environment_prefix: String,
    /// Manifest application name.
    pub app_name: &'context str,
    /// Command that resolved this context.
    pub command: TypedConfigCommand,
    /// Whether environment overlays are disabled.
    pub no_env: bool,
    /// Resolved app-config path; callbacks must not reopen it.
    pub path: &'context Path,
    /// Exact bytes read once for this command.
    pub raw_bytes: &'context [u8],
    /// Existing `EdgeZero` manifest-completeness validation setting.
    pub strict: bool,
}

/// The effective typed value, after the built-in checks.
///
/// Diff and push serialize this same value.
pub struct TypedConfigCommandContext<'context, C> {
    /// Effective value, with the environment overlay applied unless `source.no_env` is set.
    pub config: &'context C,
    /// Exact source and resolved command metadata.
    pub source: TypedConfigSourceContext<'context>,
}

/// Application source and deploy checks over a single command read.
///
/// Hooks must not reopen the source, resolve secret values, or perform writes.
pub trait TypedConfigHooks<C> {
    /// Check the same effective value used for diff or publication.
    ///
    /// # Errors
    /// Return a non-disclosing application validation error before provider I/O.
    #[inline]
    fn validate_command(&self, _context: &TypedConfigCommandContext<'_, C>) -> Result<(), String> {
        Ok(())
    }

    /// Check source structure before the environment overlay and typed parse.
    ///
    /// # Errors
    /// Return a non-disclosing application source error to stop the command.
    #[inline]
    fn validate_source(&self, _context: &TypedConfigSourceContext<'_>) -> Result<(), String> {
        Ok(())
    }
}

/// Default hooks used by existing typed config entry points.
pub struct NoopTypedConfigHooks;
#[expect(
    clippy::missing_trait_methods,
    reason = "deliberately use both hook defaults"
)]
impl<C> TypedConfigHooks<C> for NoopTypedConfigHooks {}

/// Manifest and source selection, before reading or overlaying the app config.
struct ValidationSource {
    app_config_path: PathBuf,
    app_name: String,
    env_overlay: bool,
    manifest_loader: ManifestLoader,
    manifest_path: PathBuf,
    strict: bool,
}

/// Shared checks only accept the effective table, never pre-overlay TOML.
pub(crate) struct ValidationContext {
    raw_config: Value,
    source: ValidationSource,
}

#[derive(Clone, Copy)]
enum AdapterValidationScope {
    All,
    Selected(&'static dyn adapter_registry::Adapter),
}

impl ValidationSource {
    fn parse(self, bytes: &[u8]) -> Result<ValidationContext, String> {
        let mut opts = AppConfigLoadOptions::default();
        opts.env_overlay = self.env_overlay;
        let raw_config = app_config::parse_app_config_raw_with_options(
            bytes,
            &self.app_config_path,
            &self.app_name,
            &opts,
        )
        .map_err(|err| format_app_config_error(&err))?;
        Ok(ValidationContext {
            source: self,
            raw_config,
        })
    }

    fn resolve(
        manifest_path: &Path,
        app_config_override: Option<&Path>,
        strict: bool,
        env_overlay: bool,
    ) -> Result<Self, String> {
        let manifest_loader = ManifestLoader::from_path(manifest_path)
            .map_err(|err| format!("failed to load {}: {err}", manifest_path.display()))?;

        // Every project carries a `[app].name`. Without it we
        // can't compute the env-overlay prefix or resolve the default
        // app-config path.
        let app_name = manifest_loader.manifest().app.name.clone().ok_or_else(|| {
            format!(
                "{} has no `[app].name` — required to resolve the typed app-config",
                manifest_path.display()
            )
        })?;

        let app_config_path =
            resolve_app_config_path_primitive(app_config_override, manifest_path, &app_name);

        Ok(Self {
            app_config_path,
            app_name,
            env_overlay,
            manifest_loader,
            manifest_path: manifest_path.to_path_buf(),
            strict,
        })
    }

    fn validate_typed<C>(
        self,
        command: TypedConfigCommand,
        adapters: &[String],
        scope: AdapterValidationScope,
        hooks: &dyn TypedConfigHooks<C>,
    ) -> Result<(ValidationContext, C), String>
    where
        C: DeserializeOwned + Validate + AppConfigMeta,
    {
        let raw = app_config::read_app_config_source(&self.app_config_path)
            .map_err(|err| format_app_config_error(&err))?;
        // Keep the metadata borrowed by both callbacks independent of the
        // move into ValidationContext. The source bytes are never copied.
        let app_name = self.app_name.clone();
        let path = self.app_config_path.clone();
        let metadata = TypedConfigSourceContext {
            adapters,
            app_environment_prefix: format!("{}__", app_config::app_name_prefix(&app_name)),
            app_name: &app_name,
            command,
            no_env: !self.env_overlay,
            path: &path,
            raw_bytes: &raw,
            strict: self.strict,
        };
        hooks
            .validate_source(&metadata)
            .map_err(|err| format!("application source validation failed: {err}"))?;
        let ctx = self.parse(&raw)?;
        run_shared_checks(&ctx, scope)?;

        // Keep the effective table for secret-reference checks. Only the
        // runtime validates resolved secret values.
        let typed: C = ctx.raw_config.clone().try_into().map_err(|source| {
            format_app_config_error(&AppConfigError::Deserialize {
                path: ctx.source.app_config_path.clone(),
                target_type: type_name::<C>(),
                source: Box::new(source),
            })
        })?;
        app_config::validate_excluding_secrets(&typed).map_err(|err| {
            let prefix = match command {
                TypedConfigCommand::Diff => "local validation failed",
                TypedConfigCommand::Push | TypedConfigCommand::Validate => {
                    "typed app-config failed validation"
                }
            };
            format_validation_error::<C>(prefix, &err)
        })?;
        typed_secret_checks(&typed, &ctx)?;
        run_adapter_typed_checks::<C>(&ctx, scope)?;
        hooks
            .validate_command(&TypedConfigCommandContext {
                source: metadata,
                config: &typed,
            })
            .map_err(|err| format!("application command validation failed: {err}"))?;
        Ok((ctx, typed))
    }
}

impl ValidationContext {
    pub(crate) fn app_config_path(&self) -> &Path {
        &self.source.app_config_path
    }

    pub(crate) fn app_name(&self) -> &str {
        &self.source.app_name
    }

    pub(crate) fn manifest(&self) -> &Manifest {
        self.source.manifest_loader.manifest()
    }

    pub(crate) fn manifest_path(&self) -> &Path {
        &self.source.manifest_path
    }
}

// -------------------------------------------------------------------
// Types (must precede all fns per clippy::arbitrary_source_item_ordering)
// -------------------------------------------------------------------

/// Typed exit-code outcome of a successful `config diff` run.
///
/// Returned so the generated CLI's main can pick the right exit code.
/// NOT used on the error path — `Result::Err` bypasses this
/// and the main always exits ≥ 2.
///
/// Exit code semantics:
/// - `0` — no changes, or `--exit-code` is false.
/// - `1` — diff present AND `--exit-code` was set (CI gate signal).
/// - `2` — diff structurally impossible (`Unsupported`).
#[derive(Debug)]
pub struct DiffExit {
    /// 0 (no changes), 1 (diff present with `--exit-code`), or 2 (Unsupported).
    pub code: i32,
}

/// Internal outcome of a `config diff` run. Drives `apply_exit_code`.
/// Variants are alphabetical per `clippy::arbitrary_source_item_ordering`.
enum DiffOutcome {
    /// The remote entry exists but is CORRUPT — no valid comparison was
    /// possible. Reported distinctly (never as "no changes" or "all added") so a
    /// scripted `config diff` cannot read it as a successful clean comparison.
    CorruptRemote,
    /// Diff is present (remote != local, or remote absent).
    DiffPresent,
    /// SHA matched — no changes.
    NoChanges,
    /// Remote was absent (`MissingKey` or `MissingStore`). Treated as
    /// "all leaves added" — rendered as a diff but reported separately
    /// so `--exit-code` can still signal "something would change".
    RemoteAbsent,
    /// Adapter does not support remote read-back (e.g. Spin Cloud).
    /// The `reason` string is printed to stderr before this variant is
    /// constructed, so the field itself is not read here.
    Unsupported,
}

/// Outcome of the first read + diff render step.
enum FirstReadOutcome {
    /// Remote SHA == local SHA; caller returns `Ok(())` immediately.
    NoChange,
    /// Remote was Missing or Unsupported; nothing to compare against,
    /// caller proceeds to consent.
    ProceedFromMissingOrUnsupported,
    /// Remote was `Present` with a different SHA; carry the SHA forward so
    /// The pre-write re-fetch can race-detect against it.
    ProceedFromPresent { approved_remote_sha: String },
}

/// Borrowed adapter paths threaded through the typed-push helpers.
/// All fields are borrowed so the struct is `Copy`-cheap.
struct PushPathRefs<'pp> {
    adapter_manifest_path: Option<&'pp str>,
    component_selector: Option<&'pp str>,
    manifest_root: &'pp Path,
    push_ctx: &'pp adapter_registry::AdapterPushContext<'pp>,
}

/// Borrowed identity and initial read for the pre-write recheck.
struct RecheckContext<'ctx> {
    adapter: &'ctx dyn adapter_registry::Adapter,
    args: &'ctx ConfigPushArgs,
    first_read: &'ctx ReadConfigEntry,
    key: &'ctx str,
    paths: &'ctx PushPathRefs<'ctx>,
    store: &'ctx ResolvedStoreId,
}

/// Outcome of the pre-write re-check.
enum RecheckOutcome {
    /// Concurrent push reached the same state — skip the write.
    Skip,
    /// Proceed to write (any warnings already emitted).
    Write,
}

/// Owned resolved push paths, borrowed into [`PushPathRefs`] for dispatch.
struct ResolvedPushPaths<'ctx> {
    adapter_manifest_path: Option<String>,
    component_selector: Option<String>,
    manifest_root: &'ctx Path,
    push_ctx: adapter_registry::AdapterPushContext<'ctx>,
}

/// One resolved `#[secret]` leaf located in the raw app-config TOML.
///
/// `label` carries concrete `[n]` array indices (the runtime dotted
/// form used in CLI output and errors). `store_ref_value` is the sibling
/// store id resolved from the leaf's INNERMOST parent table — populated
/// only for `KeyInNamedStore` leaves.
#[derive(Debug)]
struct ResolvedTomlLeaf<'raw> {
    /// Dotted runtime label, e.g. `partners[1].api_key`.
    label: String,
    /// Sibling store id for `KeyInNamedStore`; `None` otherwise.
    store_ref_value: Option<&'raw str>,
    /// The secret leaf's string value (a secret-store KEY NAME).
    value: &'raw str,
}

/// Raw flow — no typed `C`. Runs every check the typed flow runs
/// *except* the typed deserialise, the validator rules, the secret
/// presence / store-ref checks, and the Spin config-vs-secret
/// collision, which all require `AppConfigMeta`.
///
/// # Errors
/// Returns a human-readable error string on any validation failure.
#[inline]
pub fn run_config_validate(args: &ConfigValidateArgs) -> Result<(), String> {
    if args.store_bindings.is_some() || args.adapter.is_some() {
        return run_bindings_only_validate(args);
    }
    let _scope = OutputScope::enter(args.format);
    output::finish(CommandName::ConfigValidate, args.format, validate_raw(args))
}

/// Bindings-only validation (`--adapter` / `--store-bindings`).
fn run_bindings_only_validate(args: &ConfigValidateArgs) -> Result<(), String> {
    let _scope = OutputScope::enter(args.format);
    output::finish(
        CommandName::ConfigValidate,
        args.format,
        validate_bindings_only(args),
    )
}

fn validate_bindings_only(args: &ConfigValidateArgs) -> Outcome<ValidateResult> {
    run_native_bindings_validate(args)?;
    let store_bindings = args.store_bindings.as_deref().ok_or_else(|| {
        "bindings-only validation requires `--store-bindings <absolute-path>`".to_owned()
    })?;
    Ok(ValidateResult::bindings(&args.manifest, store_bindings))
}

fn validate_raw(args: &ConfigValidateArgs) -> Outcome<ValidateResult> {
    let ctx = load_validation_context(args)?;
    run_shared_checks(&ctx, AdapterValidationScope::All)?;
    log::info!(
        "[edgezero] config validate (raw): {} OK{}",
        args.manifest.display(),
        if args.strict { " (strict)" } else { "" },
    );
    Ok(ValidateResult::new(
        &args.manifest,
        ctx.app_config_path(),
        ctx.app_name(),
        args.strict,
        ValidateMode::Raw,
    ))
}

/// Typed flow — adds the checks that need the user's `C` struct.
///
/// # Errors
/// Returns a human-readable error string on any validation failure.
#[inline]
pub fn run_config_validate_typed<C>(args: &ConfigValidateArgs) -> Result<(), String>
where
    C: DeserializeOwned + Validate + AppConfigMeta,
{
    run_config_validate_typed_with_hooks::<C>(args, &[], &NoopTypedConfigHooks)
}

/// Run typed config validate with application validation before destination I/O.
///
/// `adapters` are caller-resolved application targets (possibly empty); they
/// never narrow the manifest checks. The native bindings-only mode selected
/// by `args.adapter` or `args.store_bindings` bypasses app config and both hooks.
///
/// # Errors
/// Returns the normal command errors or the application's hook error.
#[inline]
pub fn run_config_validate_typed_with_hooks<C>(
    args: &ConfigValidateArgs,
    adapters: &[String],
    hooks: &dyn TypedConfigHooks<C>,
) -> Result<(), String>
where
    C: DeserializeOwned + Validate + AppConfigMeta,
{
    if args.store_bindings.is_some() || args.adapter.is_some() {
        return run_bindings_only_validate(args);
    }
    let _scope = OutputScope::enter(args.format);
    output::finish(
        CommandName::ConfigValidate,
        args.format,
        validate_typed_with_hooks(args, adapters, hooks),
    )
}

fn validate_typed_with_hooks<C>(
    args: &ConfigValidateArgs,
    adapters: &[String],
    hooks: &dyn TypedConfigHooks<C>,
) -> Outcome<ValidateResult>
where
    C: DeserializeOwned + Validate + AppConfigMeta,
{
    let source = ValidationSource::resolve(
        &args.manifest,
        args.app_config.as_deref(),
        args.strict,
        !args.no_env,
    )?;
    let (ctx, _) = source.validate_typed(
        TypedConfigCommand::Validate,
        adapters,
        AdapterValidationScope::All,
        hooks,
    )?;

    log::info!(
        "[edgezero] config validate (typed): {} + {} OK{}",
        args.manifest.display(),
        ctx.app_config_path().display(),
        if args.strict { " (strict)" } else { "" },
    );
    Ok(ValidateResult::new(
        &args.manifest,
        ctx.app_config_path(),
        ctx.app_name(),
        args.strict,
        ValidateMode::Typed,
    ))
}

// -------------------------------------------------------------------
/// Stub-pointer for the bundled `edgezero` binary's `config push`
/// subcommand.
///
/// The blob app-config rewrite requires a TYPED downstream CLI that
/// embeds the app's `AppConfig<C>` struct. The bundled `edgezero`
/// binary has no such type in scope, so `config push` on the bundled
/// binary is intentionally unsupported in v1. Downstream projects
/// generate their own `<app-name>-cli` binary that calls
/// [`run_config_push_typed`] with their concrete `C`.
///
/// This function always returns `Err(...)` with a pointer to the
/// typed downstream CLI. The subcommand itself
/// must still be registered in the bundled binary's `Command` enum so
/// `edgezero config push --help` is reachable and the error message
/// can be displayed.
///
/// # Errors
/// Always returns a pointer error.
#[inline]
pub fn run_config_push(_args: &ConfigPushArgs) -> Result<(), String> {
    Err(
        "`config push` on the bundled `edgezero` binary is not supported in v1; \
         the blob app-config rewrite requires the typed downstream CLI \
         (e.g. `<app-name>-cli config push`) which embeds your typed \
         AppConfig<C>. See docs/superpowers/specs/2026-06-16-blob-app-config.md \u{00a7}3.2.1."
            .to_owned(),
    )
}

/// `config gc` — reclaim chunk entries no live config pointer references.
///
/// Runs in-band in the bundled binary: unlike `push` / `diff` it needs no typed
/// app-config, only the store's own contents.
///
/// SAFE BY DEFAULT: without `--yes` this is a dry-run. The adapter fails closed
/// — if it cannot classify the store's state with confidence it deletes nothing.
///
/// # Errors
///
/// Returns `Err` if `dry_run` and `yes` are BOTH set (contradictory), the
/// manifest/adapter cannot be resolved, `--older-than` is unparseable, or the
/// adapter refuses to reclaim (unreadable/unclassifiable state).
#[inline]
pub fn run_config_gc(args: &ConfigGcArgs) -> Result<(), String> {
    let _scope = OutputScope::enter(args.format);
    output::finish(CommandName::ConfigGc, args.format, config_gc(args))
}

/// The `--older-than` window `config gc` sweeps with, in seconds.
///
/// A destructive run must not invent the operator's safety assertion: `--yes`
/// requires an explicit, non-zero window. A dry-run without one previews every
/// orphan (a zero window).
fn gc_older_than_secs(args: &ConfigGcArgs) -> Result<u64, String> {
    match (args.yes, args.older_than.as_deref()) {
        (true, None) => Err(
            "`config gc --yes` requires an explicit `--older-than <dur>`: a destructive run \
             must not guess it. It asserts that NO root in the selected store changed within \
             that window and that no writer is targeting the store, so nothing POPs may still \
             be serving is deleted -- `gc` sweeps the whole physical store, not just the \
             config you have in mind. Run without `--yes` first to preview every orphan and \
             its age."
                .to_owned(),
        ),
        (yes, Some(raw)) => {
            let secs = parse_duration_secs(raw)?;
            // `--older-than 0 --yes` asserts nothing: it makes EVERY orphan
            // eligible, including one superseded a second ago whose pointer
            // POPs are still serving. Dry-run may preview at zero; a delete
            // may not run at it.
            if yes && secs == 0 {
                return Err(format!(
                    "`config gc --yes --older-than {raw}` resolves to 0 seconds, which asserts \
                     nothing: it would make every orphan eligible, including chunks a pointer POPs \
                     are still serving. Pass a window at least as long as Fastly's propagation \
                     time and no longer than the time since ANY root in this store last changed."
                ));
            }
            Ok(secs)
        }
        // Dry-run with no threshold: preview EVERY orphan (age >= 0) with ages,
        // so the operator can choose `--older-than` from real data.
        (false, None) => Ok(0),
    }
}

fn config_gc(args: &ConfigGcArgs) -> Outcome<GcResult> {
    // Reject the contradictory combination clap also forbids, so the PUBLIC API is
    // safe for a library caller that bypasses clap: a single run cannot both
    // preview and delete. Checked FIRST so the error is unambiguous, rather than
    // the threshold validation or the `dry_run || !yes` fallback silently
    // resolving it. (Passing NEITHER flag is valid -- that is the default dry-run.)
    if args.dry_run && args.yes {
        return Err(
            "`config gc` cannot both preview and delete: `--dry-run` and `--yes` are mutually \
             exclusive. Pass at most one (omit both for the default dry-run preview)."
                .to_owned()
                .into(),
        );
    }
    let older_than_secs = gc_older_than_secs(args)?;

    // Manifest-only resolution. Unlike `push`/`diff`, `gc` reclaims by
    // inspecting the STORE, so it must NOT require the typed app-config file to
    // exist — resolve the adapter + store straight from `edgezero.toml`.
    let manifest_loader = ManifestLoader::from_path(&args.manifest)
        .map_err(|err| format!("failed to load {}: {err}", args.manifest.display()))?;
    let manifest = manifest_loader.manifest();
    ensure_adapter_defined(&args.adapter, Some(&manifest_loader))?;
    let adapter = adapter_registry::get_adapter(&args.adapter).ok_or_else(|| {
        format!(
            "adapter `{}` is declared in {} but not registered in this build (rebuild the CLI with its feature enabled)",
            args.adapter,
            args.manifest.display()
        )
    })?;
    let (_canonical, adapter_cfg) = manifest.adapter_entry(adapter.name()).ok_or_else(|| {
        format!(
            "adapter `{}` has no `[adapters.{}]` block",
            args.adapter, args.adapter
        )
    })?;

    let logical = resolve_config_store_id(args.store.as_deref(), manifest)?;
    // `--no-env` means: do not overlay `EDGEZERO__*`. An empty config yields the
    // logical id as the platform name (`store_name`'s fallback).
    let env_config = if args.no_env {
        EnvConfig::from_vars(iter::empty::<(String, String)>())
    } else {
        effective_manifest_environment(manifest, &args.adapter, env::vars())
    };
    let platform = env_config.store_name_checked("config", &logical)?;
    let store = ResolvedStoreId::new(logical, platform);

    let manifest_root = args
        .manifest
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let adapter_manifest_path = adapter_cfg.adapter.manifest.clone();
    let component_selector = adapter_cfg.adapter.component.clone();
    let push_ctx = adapter_registry::AdapterPushContext::new()
        .with_cloud_target(adapter_cfg.adapter.cloud.unwrap_or(false));

    // A dry-run reports and deletes nothing. It is the DEFAULT (no `--yes`), and
    // `--dry-run` states that intent explicitly (clap makes the two mutually
    // exclusive, so an explicit `--dry-run` always means `--yes` is unset).
    let dry_run = args.dry_run || !args.yes;
    let report = adapter.gc_config_entries(
        manifest_root,
        adapter_manifest_path.as_deref(),
        component_selector.as_deref(),
        &store,
        &push_ctx,
        older_than_secs,
        dry_run,
    )?;
    let result = GcResult::new(
        &args.adapter,
        &store,
        dry_run,
        args.older_than.is_some().then_some(older_than_secs),
        &report,
    );
    // A run whose deletes failed reports through its error (the full report
    // plus recovery commands), exactly as before; its lines are not logged
    // separately.
    if let Some(failure) = report.failure {
        return Err(Failure::with_result(failure.diagnostic, result));
    }
    for line in &report.text_lines {
        log::info!("[edgezero] {line}");
    }
    if dry_run {
        match args.older_than.as_deref() {
            Some(dur) => log::info!(
                "[edgezero] dry-run: nothing was deleted. Re-run with `--yes --older-than {dur}` to apply (a destructive run requires the explicit window). `--older-than {dur}` asserts that NO root in this store changed within that window and that no writer is targeting it -- this sweeps the whole physical store, not just one config."
            ),
            None => log::info!(
                "[edgezero] dry-run: previewing ALL orphans and their ages. Choose an `--older-than <dur>` that is (a) at least Fastly's propagation window, so POPs have stopped serving the superseded pointer, and (b) no longer than the time since ANY root in this store last changed -- gc sweeps every root here, so a sibling you re-pushed recently also constrains the window. Then re-run with `--yes --older-than <dur>` (a bare `--yes` is rejected)."
            ),
        }
    }
    Ok(result)
}

/// Check the selected adapter before validation or destination I/O. Local
/// commands additionally require containment inside the adapter crate.
fn assert_push_adapter_paths(
    source: &ValidationSource,
    local: bool,
    selected: &str,
) -> Result<(), String> {
    let manifest_root_for_check = source
        .manifest_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    for (name, adapter_cfg) in &source.manifest_loader.manifest().adapters {
        if !name.eq_ignore_ascii_case(selected) {
            continue;
        }
        if local {
            assert_provision_paths_contained(
                manifest_root_for_check,
                adapter_cfg.adapter.manifest.as_deref(),
                adapter_cfg.adapter.crate_path.as_deref(),
            )?;
        } else {
            assert_provision_paths_safe(
                manifest_root_for_check,
                adapter_cfg.adapter.manifest.as_deref(),
                adapter_cfg.adapter.crate_path.as_deref(),
            )?;
        }
    }
    Ok(())
}

/// Typed flow — push the user's `C` struct. Runs strict pre-flight
/// validation, then builds a `BlobEnvelope`, reads back the current
/// remote for skip-on-equal + inline diff, prompts for consent, and
/// writes via the adapter.
///
/// # Errors
/// Returns a human-readable error string on any validation, read-back,
/// consent, or push failure.
#[inline]
pub fn run_config_push_typed<C>(args: &ConfigPushArgs) -> Result<(), String>
where
    C: DeserializeOwned + Serialize + Validate + AppConfigMeta,
{
    run_config_push_typed_with_hooks::<C>(args, &NoopTypedConfigHooks, None)
}

fn project_event_endpoints(
    events: Option<edgezero_adapter::EventConfigProjection>,
    data: &serde_json::Value,
    logical_store: &str,
) -> Result<Vec<String>, String> {
    let Some(projection) = events else {
        return Ok(Vec::new());
    };
    let selected = (projection.project)(data)?;
    if !selected.is_empty() && logical_store != projection.store_alias {
        return Err(format!(
            "active events require the application's config store alias `{}`, not `{logical_store}`",
            projection.store_alias
        ));
    }
    Ok(selected)
}

/// Push typed configuration with the application's opt-in event requirements.
/// Resolve against the final document after environment overlays and serialization.
///
/// # Errors
/// Returns a validation or publication error before writing an unverified target.
#[inline]
pub fn run_config_push_with_events<C>(
    args: &ConfigPushArgs,
    events: Option<edgezero_adapter::EventConfigProjection>,
) -> Result<(), String>
where
    C: DeserializeOwned + Serialize + Validate + AppConfigMeta,
{
    run_config_push_typed_with_hooks::<C>(args, &NoopTypedConfigHooks, events)
}

/// Run typed config push with application validation before destination I/O.
///
/// `events` is the same opt-in projection as [`run_config_push_with_events`].
/// It runs after both hooks, on the value they accepted. `None` skips the
/// event endpoint checks.
///
/// # Errors
/// Returns the normal command errors, the application's hook error, or an
/// event validation error before writing an unverified target.
#[inline]
pub fn run_config_push_typed_with_hooks<C>(
    args: &ConfigPushArgs,
    hooks: &dyn TypedConfigHooks<C>,
    events: Option<edgezero_adapter::EventConfigProjection>,
) -> Result<(), String>
where
    C: DeserializeOwned + Serialize + Validate + AppConfigMeta,
{
    validate_runtime_config_adapter(&args.adapter, args.runtime_config.as_deref())?;
    reject_aws_bound_config_push(args)?;
    fs::metadata(&args.manifest)
        .map_err(|err| format!("inspect {}: {err}", args.manifest.display()))?;
    reject_cross_directory_manifest_link(&args.manifest)?;
    // Cross-process advisory lock (shared with `provision`) --
    // config push --local writes into `fastly.toml` / `.dev.vars` /
    // spin's local SQLite key-value store, all of which provision
    // also reads/writes. Cloud push writes to the remote store;
    // hold the same lock so we don't race with a concurrent
    // provision's edgezero.toml deployed writeback.
    //
    // Acquire BEFORE `load_push_context` -- that call reads
    // edgezero.toml, the typed app-config, env overlay, adapter
    // paths, and store context. A concurrent provision write could
    // otherwise race with those reads before we start waiting on
    // the lock. Derive the lock's manifest root from the CLI arg's
    // parent (not from ctx, which we haven't loaded yet).
    let manifest_root_for_lock = args
        .manifest
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    // Held across the READ phase (edgezero.toml + app-config + adapter
    // paths + the remote diff read) so a concurrent provision can't race
    // those reads. RELEASED before the consent prompt below -- a human at
    // an interactive `y/N` must not hold the cross-process lock and block
    // peers indefinitely -- then RE-ACQUIRED for the write, where
    // `recheck_before_write` re-reads remote state to close the window.
    let read_lock = if args.dry_run {
        None
    } else {
        Some(ProvisionLock::acquire(&manifest_root_for_lock)?)
    };

    // Pre-flight: load + validate.
    let (ctx, typed) = load_push_context(args, hooks)?;

    // Resolve adapter paths.
    let ResolvedPushPaths {
        manifest_root,
        adapter_manifest_path,
        component_selector,
        push_ctx: base_ctx,
    } = resolve_push_paths(&ctx)?;
    // Build the envelope only after selector and adapter key-policy validation.
    let key = ctx.key.clone();
    let body = build_config_envelope::<C>(&typed)?;
    let local_envelope: BlobEnvelope =
        serde_json::from_str(&body).map_err(|err| format!("local envelope parse failed: {err}"))?;
    let local_sha = local_envelope.sha256.clone();
    let endpoints = project_event_endpoints(events, &local_envelope.data, &ctx.store.logical)?;
    let push_ctx = base_ctx.with_event_endpoints(&endpoints, args.staging);
    let paths = PushPathRefs {
        manifest_root,
        adapter_manifest_path: adapter_manifest_path.as_deref(),
        component_selector: component_selector.as_deref(),
        push_ctx: &push_ctx,
    };

    // Reject an infeasible push (bad/over-limit key, over-limit derived chunk
    // keys, oversized pointer) BEFORE any provider I/O — otherwise it would
    // trigger a list/describe round-trip only to be rejected by the write path
    // afterwards. `body` is the envelope JSON the write would store.
    ctx.adapter.preflight_config_write(&key, &body)?;

    // First read + diff.
    let remote = read_remote(ctx.adapter, args.local, &paths, &ctx.store, &key)?;
    let approved_remote_sha =
        match render_first_read_diff(&remote, &key, &local_envelope, &local_sha, args.no_diff)? {
            FirstReadOutcome::NoChange => {
                push_info(&format!("# no changes (sha256 matches: {local_sha})"));
                // A no-op push still SUCCEEDED at putting `key` in the store, so
                // it reports the same outputs a writing push does. Config push is
                // idempotent; re-running it must not fail the caller.
                emit_push_outputs(args, &key, &ctx.store.logical);
                return Ok(());
            }
            FirstReadOutcome::ProceedFromPresent {
                approved_remote_sha,
            } => Some(approved_remote_sha),
            FirstReadOutcome::ProceedFromMissingOrUnsupported => None,
        };

    // Release the lock across the (possibly interactive) consent prompt
    // so a human at the prompt doesn't block peers. The write phase below
    // re-acquires it and `recheck_before_write` re-reads remote state.
    drop(read_lock);

    // Consent gate (default flow or Spin Cloud Unsupported).
    handle_consent(args, &remote)?;

    // Re-acquire for the write phase; held to the end of the function.
    let _write_lock = if args.dry_run {
        None
    } else {
        Some(ProvisionLock::acquire(&manifest_root_for_lock)?)
    };

    // Pre-write re-fetch + skip-on-equal + concurrent-push detection.
    if !args.dry_run && !matches!(remote, ReadConfigEntry::Unsupported(_)) {
        let recheck_ctx = RecheckContext {
            adapter: ctx.adapter,
            args,
            paths: &paths,
            store: &ctx.store,
            key: &key,
            first_read: &remote,
        };
        match recheck_before_write(&recheck_ctx, &local_sha, approved_remote_sha.as_deref())? {
            RecheckOutcome::Skip => {
                // A concurrent push already landed the same content — the store
                // holds what we wanted, so this is a success with the same
                // outputs, not a silent no-output exit.
                emit_push_outputs(args, &key, &ctx.store.logical);
                return Ok(());
            }
            RecheckOutcome::Write => {}
        }
    }

    // Write.
    write_envelope(ctx.adapter, args, &ctx, &paths, &key, body)?;
    emit_push_outputs(args, &key, &ctx.store.logical);
    Ok(())
}

/// Emit the canonical machine-readable lines the config-push-fastly action greps
/// (`^pushed-key=<key>$` / `^pushed-store=<id>$`) to thread the written key and
/// the resolved store out as outputs.
///
/// Every SUCCESSFUL push emits these — including the idempotent no-op paths,
/// where the store already holds the desired content. The action treats their
/// absence as a failure, so a push that changed nothing must still report what
/// key it put there. The store must come from here: the wrapper only has the
/// optional raw input, which is empty on the default path where the id is
/// resolved from the manifest. The CLI logger routes `log::info!` to stdout, so
/// these reach the action's log.
fn emit_push_outputs(args: &ConfigPushArgs, key: &str, store: &str) {
    if !args.dry_run {
        log::info!("pushed-key={key}");
        log::info!("pushed-store={store}");
    }
}

// -------------------------------------------------------------------
// run_config_diff_typed — typed diff entry point
// -------------------------------------------------------------------

/// Write a diff informational message to stderr.
/// All non-error diff messages go through this helper -- stream
/// discipline: informational messages go to stderr, never stdout.
/// Uses `writeln!` on a locked `io::stderr()` handle rather than
/// `eprintln!` so the workspace `clippy::print_stderr` restriction
/// still catches accidental stderr prints in other code paths.
fn diff_info(msg: &str) {
    write_to_stderr_line(msg);
}

/// Translate an outcome + `--exit-code` flag into a typed exit code.
fn apply_exit_code(exit_code_flag: bool, outcome: DiffOutcome) -> DiffExit {
    let code = match (exit_code_flag, outcome) {
        // "Could not compare" (unsupported read-back, or a corrupt remote) is
        // exit 2 REGARDLESS of --exit-code, so it is never mistaken for a clean
        // comparison by a script.
        (_, DiffOutcome::Unsupported | DiffOutcome::CorruptRemote) => 2_i32,
        (true, DiffOutcome::DiffPresent | DiffOutcome::RemoteAbsent) => 1_i32,
        // false + any, or true + NoChanges → no signal.
        _ => 0_i32,
    };
    DiffExit { code }
}

/// Typed diff flow — reads the local `<name>.toml`, builds the local
/// `BlobEnvelope`, reads back the remote (or local-emulator) entry, and
/// renders the diff via the selected `--format`.
///
/// Returns `Ok(DiffExit { code })` on the success path so the generated
/// CLI's main can call `process::exit(code)` for the non-zero CI gate
/// codes.  Returns `Err(String)` on parse / network / manifest-load
/// errors (the main always exits ≥ 2 for these).
///
/// # Errors
/// Returns a human-readable error string on any load, parse, or
/// envelope verification failure.
#[inline]
pub fn run_config_diff_typed<C>(args: &ConfigDiffArgs) -> Result<DiffExit, String>
where
    C: DeserializeOwned + Serialize + Validate + AppConfigMeta,
{
    run_config_diff_typed_with_hooks::<C>(args, &NoopTypedConfigHooks)
}

/// Run typed config diff with application validation before destination I/O.
///
/// # Errors
/// Returns the normal command errors or the application's hook error.
#[inline]
pub fn run_config_diff_typed_with_hooks<C>(
    args: &ConfigDiffArgs,
    hooks: &dyn TypedConfigHooks<C>,
) -> Result<DiffExit, String>
where
    C: DeserializeOwned + Serialize + Validate + AppConfigMeta,
{
    validate_runtime_config_adapter(&args.adapter, args.runtime_config.as_deref())?;

    // Load + validate (diff runs the same structural
    // checks as push — validate_excluding_secrets + typed_secret_checks +
    // adapter_typed_checks; no consent gate, no re-fetch).
    let source = ValidationSource::resolve(
        &args.manifest,
        args.app_config.as_deref(),
        false,
        !args.no_env,
    )?;
    // As for push, guard selected paths before adapter validators or reads.
    assert_push_adapter_paths(&source, args.local, &args.adapter)?;
    ensure_adapter_defined(&args.adapter, Some(&source.manifest_loader))?;
    let adapter = adapter_registry::get_adapter(&args.adapter).ok_or_else(|| {
        format!(
            "adapter `{}` is declared in {} but not registered in this build",
            args.adapter,
            args.manifest.display()
        )
    })?;
    let (ctx, typed) = source.validate_typed(
        TypedConfigCommand::Diff,
        &[adapter.name().to_owned()],
        AdapterValidationScope::Selected(adapter),
        hooks,
    )?;

    // Build the local envelope.
    let local_data: serde_json::Value = serde_json::to_value(&typed)
        .map_err(|err| format!("failed to serialise local config: {err}"))?;
    let local_envelope = BlobEnvelope::new(local_data, generated_at_rfc3339());
    let local_sha = local_envelope.sha256.clone();

    // Resolve adapter + store + key (mirrors the push flow).
    let logical = resolve_config_store_id(args.store.as_deref(), ctx.manifest())?;
    let env_config = effective_manifest_environment(ctx.manifest(), &args.adapter, env::vars());
    let (store, key) = resolve_config_store_and_key(
        adapter,
        &env_config,
        &logical,
        args.key.as_deref(),
        args.staging,
        args.local,
    )?;

    // Resolve adapter paths for the read call.
    let manifest_root = ctx
        .manifest_path()
        .parent()
        .filter(|pp| !pp.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let manifest_data = ctx.manifest();
    let (adapter_manifest_path, component_selector, cloud_target) =
        if let Some((_canonical, adapter_cfg)) = manifest_data.adapter_entry(&args.adapter) {
            (
                adapter_cfg.adapter.manifest.clone(),
                adapter_cfg.adapter.component.clone(),
                adapter_cfg.adapter.cloud.unwrap_or(false),
            )
        } else {
            (None, None, false)
        };
    let mut push_ctx = adapter_registry::AdapterPushContext::new().with_local(args.local);
    if let Some(path) = args.runtime_config.as_deref() {
        push_ctx = push_ctx.with_runtime_config_path(path);
    }
    // Thread the explicit `[adapters.spin.adapter].cloud` flag, exactly as
    // `resolve_push_paths` does for push. Without it the Spin adapter's remote
    // read can't tell a Fermyon Cloud config apart from local, and `config
    // diff` would read local SQLite as if it were remote state -- producing a
    // false diff or false "no changes" instead of the Cloud-unsupported
    // signal. `cloud = true` is the SOLE cloud selector (no deploy-command
    // heuristic).
    push_ctx = push_ctx.with_cloud_target(cloud_target);
    let paths = PushPathRefs {
        manifest_root,
        adapter_manifest_path: adapter_manifest_path.as_deref(),
        component_selector: component_selector.as_deref(),
        push_ctx: &push_ctx,
    };

    // Read the remote entry.
    let remote = read_remote(adapter, args.local, &paths, &store, &key)?;

    // Branch per variant, render, determine outcome.
    let outcome = render_diff_for_remote_entry(&remote, &local_envelope, &local_sha, &key, args)?;

    Ok(apply_exit_code(args.exit_code, outcome))
}

/// Render the diff (or absence) for a single remote-read result and
/// return the appropriate `DiffOutcome`. Extracted from
/// `run_config_diff_typed` so the orchestration fn stays under the
/// workspace `too_many_lines` lint without a per-callsite suppression.
fn render_diff_for_remote_entry(
    remote: &ReadConfigEntry,
    local_envelope: &BlobEnvelope,
    local_sha: &str,
    key: &str,
    args: &ConfigDiffArgs,
) -> Result<DiffOutcome, String> {
    let outcome = match remote {
        ReadConfigEntry::Present(body) => match classify_present_body(body)? {
            // A future envelope version returns Err above (hard error).
            PresentBody::Valid(remote_envelope) => {
                if remote_envelope.sha256 == local_sha {
                    diff_info(&format!("# no changes (sha256 matches: {local_sha})"));
                    DiffOutcome::NoChanges
                } else {
                    dispatch_diff_format(
                        &remote_envelope.data,
                        &local_envelope.data,
                        &remote_envelope.sha256,
                        local_sha,
                        &args.format,
                    )
                    .map_err(|error| format!("write config output: {error}"))?;
                    DiffOutcome::DiffPresent
                }
            }
            PresentBody::Corrupt => {
                diff_info(&format!(
                    "# existing value at key `{key}` is unusable; NO diff was computed. \
                     `<app-cli> config push --adapter {} --yes` will REPLACE it.",
                    args.adapter,
                ));
                DiffOutcome::CorruptRemote
            }
        },
        ReadConfigEntry::MissingKey => {
            let leaf_count = collect_changes(&serde_json::json!({}), &local_envelope.data).len();
            diff_info(&format!(
                "# no remote at key `{key}`; all {leaf_count} leaves added"
            ));
            dispatch_diff_format(
                &serde_json::json!({}),
                &local_envelope.data,
                "(none)",
                local_sha,
                &args.format,
            )
            .map_err(|error| format!("write config output: {error}"))?;
            DiffOutcome::RemoteAbsent
        }
        ReadConfigEntry::MissingStore => {
            let leaf_count = collect_changes(&serde_json::json!({}), &local_envelope.data).len();
            diff_info(&format!(
                "# store has no matching backend yet \u{2014} run `edgezero provision \
                 --adapter {}` first if this is the live remote; all {leaf_count} leaves added",
                args.adapter
            ));
            dispatch_diff_format(
                &serde_json::json!({}),
                &local_envelope.data,
                "(none)",
                local_sha,
                &args.format,
            )
            .map_err(|error| format!("write config output: {error}"))?;
            DiffOutcome::RemoteAbsent
        }
        ReadConfigEntry::Corrupt(reason) => {
            diff_info(&format!(
                "# existing value at key `{key}` is unusable ({reason}); NO diff was computed. \
                 `<app-cli> config push --adapter {} --yes` will REPLACE it.",
                args.adapter,
            ));
            DiffOutcome::CorruptRemote
        }
        ReadConfigEntry::Unsupported(reason) => {
            diff_info(&format!(
                "config diff for {} is unsupported ({reason}). Re-run with --local for the \
                 on-disk read, or push unconditionally with `<app-cli> config push \
                 --adapter {} --yes` to update without seeing the diff.",
                args.adapter, args.adapter,
            ));
            DiffOutcome::Unsupported
        }
        // `ReadConfigEntry` is `#[non_exhaustive]`; forward-compat fallback.
        _ => DiffOutcome::Unsupported,
    };
    Ok(outcome)
}

/// Dispatch the diff to the correct renderer based on `format`.
///
/// `unified` re-uses `print_unified_diff_inline` from this module (no duplication).
/// `structured` and `json` delegate to `crate::diff`.
fn dispatch_diff_format(
    remote_data: &serde_json::Value,
    local_data: &serde_json::Value,
    remote_sha: &str,
    local_sha: &str,
    format: &DiffFormat,
) -> io::Result<()> {
    match format {
        DiffFormat::Unified => {
            print_unified_diff_inline(remote_data, local_data, remote_sha, local_sha)
        }
        DiffFormat::Structured => render_structured(remote_data, local_data, remote_sha, local_sha),
        DiffFormat::Json => render_json(remote_data, local_data, remote_sha, local_sha),
    }
}

// -------------------------------------------------------------------
// Helpers for run_config_push_typed
// -------------------------------------------------------------------

/// Consent gate: Spin Cloud four-branch UX when `remote` is
/// `Unsupported`; default flow otherwise.
fn handle_consent(args: &ConfigPushArgs, remote: &ReadConfigEntry) -> Result<(), String> {
    // A CORRUPT remote (the value exists but does not resolve) is NOT handled
    // here — it falls to the `else` NORMAL consent path below, so a push
    // overwrites the broken generation with just `--yes`. That is the in-band
    // repair the runtime and spec promise.
    //
    // The `Unsupported` branch below is for a read that could not be COMPUTED at
    // all: a CLOUD read that cannot reach the backend (Spin Cloud), where a
    // dry-run is genuinely impossible; or a LOCAL read of malformed on-disk state
    // (unreadable/invalid TOML, a non-table parent) — a recoverable single-file
    // overwrite that takes the normal consent path (`if args.local`).
    if let ReadConfigEntry::Unsupported(reason) = remote {
        if args.local {
            return require_consent(args, remote);
        }
        if args.dry_run {
            return Err(format!(
                "config push --dry-run against the selected adapter is unsupported \
                 ({reason}); re-run with --local for local state or drop \
                 --dry-run to write unconditionally with --yes"
            ));
        }
        if !args.yes {
            if !stdin().is_terminal() {
                return Err(format!(
                    "remote read-back unsupported ({reason}); pass --yes for \
                     non-interactive runs (the push writes unconditionally)"
                ));
            }
            prompt_stderr(&format!(
                "cannot read remote for this adapter ({reason}); write anyway? [y/N] "
            ));
            let mut buf = String::new();
            stdin()
                .read_line(&mut buf)
                .map_err(|err| format!("stdin read failed: {err}"))?;
            if !matches!(buf.trim(), "y" | "Y") {
                return Err("aborted by operator".into());
            }
        }
        Ok(())
    } else {
        require_consent(args, remote)
    }
}

/// Write an informational message to stderr. All push messages that are
/// not errors go here.
fn push_info(msg: &str) {
    write_to_stderr_line(msg);
}

/// Dispatch a single read to either `read_config_entry_local` or
/// `read_config_entry` based on `local`. Collapses the repeated
/// if/else adapter-read pattern that appears 3× in the typed push flow.
fn read_remote(
    adapter: &dyn adapter_registry::Adapter,
    local: bool,
    paths: &PushPathRefs<'_>,
    store: &ResolvedStoreId,
    key: &str,
) -> Result<ReadConfigEntry, String> {
    if local {
        adapter.read_config_entry_local(
            paths.manifest_root,
            paths.adapter_manifest_path,
            paths.component_selector,
            store,
            key,
            paths.push_ctx,
        )
    } else {
        adapter.read_config_entry(
            paths.manifest_root,
            paths.adapter_manifest_path,
            paths.component_selector,
            store,
            key,
            paths.push_ctx,
        )
    }
}

/// Re-fetch right before the write to detect concurrent pushes
/// and skip-on-equal.
fn recheck_before_write(
    ctx: &RecheckContext<'_>,
    local_sha: &str,
    approved_remote_sha: Option<&str>,
) -> Result<RecheckOutcome, String> {
    let RecheckContext {
        adapter,
        args,
        paths,
        store,
        key,
        first_read,
    } = *ctx;
    let remote_now = read_remote(adapter, args.local, paths, store, key)?;
    // A Present body that no longer verifies (a concurrent write landed a corrupt
    // value on any adapter) is handled like the `Corrupt` variant below: overwrite
    // to repair. A FUTURE envelope version returns Err (hard error).
    let present_now = if let ReadConfigEntry::Present(body_now) = &remote_now {
        Some(classify_present_body(body_now)?)
    } else {
        None
    };
    if let Some(PresentBody::Valid(remote_now_env)) = &present_now {
        if remote_now_env.sha256 == local_sha {
            push_info(&format!(
                "# concurrent push reached the same state (sha256 matches: {local_sha}); skipping write"
            ));
            return Ok(RecheckOutcome::Skip);
        }
        // Compare against approved_remote_sha (the inner remote_envelope
        // from the first read is out of scope here).
        // approved_remote_sha is None for MissingKey/MissingStore
        // first reads — display "(none)".
        let approved_display = approved_remote_sha.map_or("(none)", short_ref);
        if approved_remote_sha != Some(remote_now_env.sha256.as_str()) {
            push_info(&format!(
                "# warning: remote changed between diff and write (was {} now {}); applying local anyway",
                approved_display,
                short_ref(&remote_now_env.sha256),
            ));
        }
    } else if matches!(remote_now, ReadConfigEntry::Corrupt(_))
        || matches!(present_now, Some(PresentBody::Corrupt))
    {
        // The remote is (or became) CORRUPT: report it precisely instead of
        // modelling it as a removal, then overwrite. A Present→Corrupt transition
        // is a concurrent write that landed a broken value, not a deletion.
        push_info(&format!(
            "# remote value at key `{key}` is unusable at write time; overwriting to repair it"
        ));
    } else if matches!(first_read, ReadConfigEntry::Present(_)) {
        // First read Present, second read MissingKey/MissingStore:
        // the remote was removed while we waited for consent. Warn
        // and fall through — creating rather than overwriting is fine.
        if let Some(approved) = approved_remote_sha {
            push_info(&format!(
                "# warning: remote was removed between diff and write (was {}); creating fresh",
                short_ref(approved),
            ));
        }
    } else {
        // First read MissingKey/MissingStore/Corrupt, second also non-Present —
        // nothing to compare; fall through to write.
    }
    Ok(RecheckOutcome::Write)
}

/// Classify a `Present` body. `Err` for a FUTURE format (a bumped envelope
/// version) — the push must refuse rather than overwrite a newer format.
fn classify_present_body(body: &str) -> Result<PresentBody, String> {
    // Detect a NEWER envelope version BEFORE deserializing as the exact v1 schema.
    // A v2 envelope may add/rename/retype fields and fail to deserialize as the v1
    // `BlobEnvelope`, which would otherwise fall through to `Corrupt` and let a
    // downgrade push overwrite a newer format. Version detection must come first.
    if body_is_future_envelope(body) {
        return Err(FUTURE_FORMAT_PUSH_ERROR.to_owned());
    }
    match serde_json::from_str::<BlobEnvelope>(body) {
        Ok(envelope) => match envelope.verify() {
            Ok(()) => Ok(PresentBody::Valid(Box::new(envelope))),
            // A bumped envelope version is a newer format: do NOT overwrite it.
            Err(BlobEnvelopeError::UnknownVersion(_)) => Err(FUTURE_FORMAT_PUSH_ERROR.to_owned()),
            // A SHA mismatch is corruption a push repairs.
            Err(_) => Ok(PresentBody::Corrupt),
        },
        // Not a parseable envelope at all: corruption a push repairs.
        Err(_) => Ok(PresentBody::Corrupt),
    }
}

/// Is `body` a NEWER format this CLI must not overwrite?
///
/// A cheap, schema-agnostic pre-check that parses only as a generic JSON object.
/// True when EITHER:
/// - it carries an `edgezero_kind` field. A v1 `BlobEnvelope` never has one; its
///   presence means a chunk pointer or a newer discriminated format. serde would
///   otherwise ignore the unknown field and deserialize a v1-shaped envelope with
///   `edgezero_kind: "new_format"` as valid, letting a push overwrite it; or
/// - it carries a `version` field that is present but NOT 1 -- a newer envelope
///   even when it no longer deserializes as the exact v1 [`BlobEnvelope`].
///
/// A missing/absent version with no `edgezero_kind` is NOT future (that stays
/// repairable corruption).
fn body_is_future_envelope(body: &str) -> bool {
    let Ok(serde_json::Value::Object(obj)) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    if obj.contains_key("edgezero_kind") {
        return true;
    }
    // A `version` PRESENT but not EXACTLY integer 1 is a newer format. `as_u64()`
    // alone fails open on `"2"`, `-1`, `2.5`, or `1.0`.
    obj.get("version")
        .is_some_and(|version| version.as_u64() != Some(u64::from(ENVELOPE_VERSION_V1)))
}

/// Render the first-read diff and return the outcome.
///
/// - `Present` with matching SHA → `NoChange`.
/// - `Present` with differing SHA → renders diff (when `!no_diff`) and
///   returns `ProceedFromPresent` with the remote SHA.
/// - `Present` but unverifiable (corrupt) → proceeds to overwrite (repair);
///   a FUTURE envelope version is a hard error instead.
/// - `MissingKey` / `MissingStore` → renders "all leaves added" diff
///   (when `!no_diff`) and returns `ProceedFromMissingOrUnsupported`.
/// - `Unsupported` → returns `ProceedFromMissingOrUnsupported` without
///   rendering.
fn render_first_read_diff(
    remote: &ReadConfigEntry,
    key: &str,
    local_envelope: &BlobEnvelope,
    local_sha: &str,
    no_diff: bool,
) -> Result<FirstReadOutcome, String> {
    match remote {
        ReadConfigEntry::Present(body_str) => match classify_present_body(body_str)? {
            PresentBody::Valid(remote_envelope) => {
                if remote_envelope.sha256 == local_sha {
                    return Ok(FirstReadOutcome::NoChange);
                }
                if !no_diff {
                    print_unified_diff_inline(
                        &remote_envelope.data,
                        &local_envelope.data,
                        &remote_envelope.sha256,
                        local_sha,
                    )
                    .map_err(|error| format!("write config output: {error}"))?;
                }
                Ok(FirstReadOutcome::ProceedFromPresent {
                    approved_remote_sha: remote_envelope.sha256.clone(),
                })
            }
            PresentBody::Corrupt => {
                // Corrupt on ANY adapter (an unverifiable Present value): no real
                // prior to diff. Report it and overwrite -- the in-band repair.
                push_info(&format!(
                    "# existing value at key `{key}` is unusable; NO diff was computed. It will be \
                     REPLACED by this push."
                ));
                Ok(FirstReadOutcome::ProceedFromMissingOrUnsupported)
            }
        },
        ReadConfigEntry::MissingKey if !no_diff => {
            push_info(&format!("# no remote at key `{key}`; all leaves added"));
            print_unified_diff_inline(
                &serde_json::json!({}),
                &local_envelope.data,
                "(none)",
                local_sha,
            )
            .map_err(|error| format!("write config output: {error}"))?;
            Ok(FirstReadOutcome::ProceedFromMissingOrUnsupported)
        }
        ReadConfigEntry::MissingStore if !no_diff => {
            push_info(
                "# store has no matching backend yet \u{2014} run `edgezero provision \
                 --adapter <name>` first if this is the live remote",
            );
            push_info("# no remote store; all leaves added");
            print_unified_diff_inline(
                &serde_json::json!({}),
                &local_envelope.data,
                "(none)",
                local_sha,
            )
            .map_err(|error| format!("write config output: {error}"))?;
            Ok(FirstReadOutcome::ProceedFromMissingOrUnsupported)
        }
        ReadConfigEntry::Corrupt(reason) => {
            // The existing remote value is unreadable, so there is NO real prior
            // to diff against. Do NOT fabricate a local-vs-empty diff (that reads
            // as "the remote was empty"); just report the corruption and proceed
            // to overwrite (the in-band repair).
            push_info(&format!(
                "# existing value at key `{key}` is unusable ({reason}); NO diff was computed. It \
                 will be REPLACED by this push."
            ));
            Ok(FirstReadOutcome::ProceedFromMissingOrUnsupported)
        }
        // `no_diff` variants + Unsupported: skip the diff render but
        // still proceed. Explicit enumeration (not `_`) so a future
        // `ReadConfigEntry` variant fails compilation and forces the
        // reviewer to decide whether it should render or not. The
        // trailing wildcard is required because `ReadConfigEntry` is
        // `#[non_exhaustive]` -- named the pattern `_future` to make
        // the intent explicit.
        ReadConfigEntry::MissingKey | ReadConfigEntry::MissingStore => {
            Ok(FirstReadOutcome::ProceedFromMissingOrUnsupported)
        }
        ReadConfigEntry::Unsupported(_) => Ok(FirstReadOutcome::ProceedFromMissingOrUnsupported),
        _future => Ok(FirstReadOutcome::ProceedFromMissingOrUnsupported),
    }
}

/// Consent gate for the default flow (non-Spin-Cloud adapters and all
/// read-capable variants). `--yes` or `--dry-run` bypass the prompt.
/// TTY: prompt. Non-TTY without `--yes`: error.
fn require_consent(args: &ConfigPushArgs, _read: &ReadConfigEntry) -> Result<(), String> {
    if args.yes {
        return Ok(());
    }
    if args.dry_run {
        return Ok(());
    }
    if stdin().is_terminal() {
        prompt_stderr("Apply changes? [y/N] ");
        let mut buf = String::new();
        stdin()
            .read_line(&mut buf)
            .map_err(|err| format!("stdin read failed: {err}"))?;
        if !matches!(buf.trim(), "y" | "Y") {
            return Err("aborted by operator".into());
        }
        Ok(())
    } else {
        Err("non-interactive run requires --yes (no TTY available for prompt)".into())
    }
}

/// Resolve the adapter-manifest root, adapter manifest path, component
/// selector, and `AdapterPushContext` from the push context.
fn resolve_push_paths(ctx: &PushContext) -> Result<ResolvedPushPaths<'_>, String> {
    let manifest = ctx.validation.manifest();
    let (_canonical, adapter_cfg) =
        manifest.adapter_entry(ctx.adapter.name()).ok_or_else(|| {
            format!(
                "adapter `{}` vanished from the manifest after lookup",
                ctx.adapter.name()
            )
        })?;
    let manifest_root = ctx
        .validation
        .manifest_path()
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let resolved = &ctx.adapter_push_ctx;
    let mut push_ctx = adapter_registry::AdapterPushContext::new().with_local(resolved.local);
    if let Some(path) = resolved.runtime_config_path.as_deref() {
        push_ctx = push_ctx.with_runtime_config_path(path);
    }
    push_ctx = push_ctx.with_cloud_target(adapter_cfg.adapter.cloud.unwrap_or(false));
    let adapter_manifest_path = adapter_cfg.adapter.manifest.clone();
    let component_selector = adapter_cfg.adapter.component.clone();
    Ok(ResolvedPushPaths {
        adapter_manifest_path,
        component_selector,
        manifest_root,
        push_ctx,
    })
}

/// Dry-run log + adapter write dispatch.
fn write_envelope(
    adapter: &dyn adapter_registry::Adapter,
    args: &ConfigPushArgs,
    ctx: &PushContext,
    paths: &PushPathRefs<'_>,
    key: &str,
    body: String,
) -> Result<(), String> {
    if args.dry_run {
        log::info!(
            "[edgezero] config push --dry-run{} for `{}` -> store `{}` (platform name `{}`):",
            if args.local { " --local" } else { "" },
            adapter.name(),
            ctx.store.logical,
            ctx.store.platform
        );
    }
    let entries: Vec<(String, String)> = vec![(key.to_owned(), body)];
    let lines = if args.local {
        adapter.push_config_entries_local(
            paths.manifest_root,
            paths.adapter_manifest_path,
            paths.component_selector,
            &ctx.store,
            &entries,
            paths.push_ctx,
            args.dry_run,
        )?
    } else {
        adapter.push_config_entries(
            paths.manifest_root,
            paths.adapter_manifest_path,
            paths.component_selector,
            &ctx.store,
            &entries,
            paths.push_ctx,
            args.dry_run,
        )?
    };
    for line in lines {
        log::info!("{line}");
    }
    // The canonical `pushed-*` lines are emitted by the caller, so that the
    // idempotent no-op paths (which never reach this function) report them too.
    Ok(())
}

/// Truncate a SHA to 8 characters for display. Returns the input
/// unchanged when ≤ 8 bytes (the `"(none)"` sentinel is 6 bytes —
/// avoids a panic on the `&sha[..8]` index).
pub(crate) fn short_ref(sha: &str) -> &str {
    // sha is ASCII hex (SHA-256 fingerprint), so `str::get(..8)`
    // never returns None unless the string is shorter than 8 bytes,
    // in which case we return the full string. Avoids the
    // panic-on-byte-index that `&sha[..8]` would risk on a
    // multi-byte prefix.
    sha.get(..8).unwrap_or(sha)
}

/// Pretty-print a `serde_json::Value` with object keys sorted
/// recursively by UTF-8 byte order. Used by the diff renderer so two
/// trees with identical content but different source-key order produce
/// identical normalised text (and thus an empty diff).
pub(crate) fn render_for_diff(value: &serde_json::Value) -> String {
    let sorted = sort_keys_recursive(value);
    serde_json::to_string_pretty(&sorted).unwrap_or_else(|_| "<unrenderable>".into())
}

fn sort_keys_recursive(value: &serde_json::Value) -> serde_json::Value {
    use serde_json::{Map, Value as JValue};
    match value {
        JValue::Object(map) => {
            let mut sorted_map = Map::new();
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_unstable_by(|ka, kb| ka.as_bytes().cmp(kb.as_bytes()));
            for key in keys {
                sorted_map.insert(key.clone(), sort_keys_recursive(&map[key]));
            }
            JValue::Object(sorted_map)
        }
        JValue::Array(items) => JValue::Array(items.iter().map(sort_keys_recursive).collect()),
        // Scalar leaf types — clone unchanged. Explicit arms required by
        // `clippy::wildcard_enum_match_arm` (serde_json::Value is #[non_exhaustive]).
        other @ (JValue::Null | JValue::Bool(_) | JValue::Number(_) | JValue::String(_)) => {
            other.clone()
        }
    }
}

/// Write a unified diff of `remote_data` vs `local_data` to `out`.
/// Both trees are normalised via [`render_for_diff`] before diffing so
/// key-ordering differences produce an empty diff. Uses
/// `similar::TextDiff` to produce standard git-style unified diff output.
///
/// **Stream discipline:** diff CONTENT goes to `out` (stdout
/// in production) so operators can pipe through `git diff` colour
/// wrappers. Informational messages go to stderr via `eprintln!` in the
/// caller. Never `log::*` — prefixes corrupt TTY renders and `jq` consumers.
pub(crate) fn print_unified_diff_to_writer<W>(
    remote_data: &serde_json::Value,
    local_data: &serde_json::Value,
    remote_sha: &str,
    local_sha: &str,
    out: &mut W,
) -> Result<(), IoError>
where
    W: Write,
{
    let remote_text = render_for_diff(remote_data);
    let local_text = render_for_diff(local_data);
    let diff = TextDiff::from_lines(&remote_text, &local_text);
    let remote_header = format!("remote (sha256: {})", short_ref(remote_sha));
    let local_header = format!("local  (sha256: {})", short_ref(local_sha));
    let mut builder = diff.unified_diff();
    let unified = builder
        .header(&remote_header, &local_header)
        .context_radius(3);
    write!(out, "{unified}")
}

/// Inline unified diff renderer — writes to stdout. Production path
/// for `config push`'s inline-diff prompt. Tests use
/// [`print_unified_diff_to_writer`] to capture into a `Vec<u8>`.
pub(crate) fn print_unified_diff_inline(
    remote_data: &serde_json::Value,
    local_data: &serde_json::Value,
    remote_sha: &str,
    local_sha: &str,
) -> io::Result<()> {
    use std::io::stdout;
    #[expect(
        clippy::disallowed_methods,
        reason = "`config push` and `config diff` have no `--format json` envelope; this inline diff is text-only output"
    )]
    let mut stdout = stdout().lock();
    print_unified_diff_to_writer(remote_data, local_data, remote_sha, local_sha, &mut stdout)
}

// -------------------------------------------------------------------
// Push context + dispatch
// -------------------------------------------------------------------

fn validate_runtime_config_adapter(
    adapter: &str,
    runtime_config: Option<&Path>,
) -> Result<(), String> {
    // This is the shared CLI's current supported-option policy: only Spin
    // consumes an explicit runtime config. Check before file/provider access;
    // backend-specific loading and writeback still belong to the adapters.
    if runtime_config.is_some() && !adapter.eq_ignore_ascii_case("spin") {
        return Err(format!(
            "--runtime-config is only supported with --adapter spin (got `--adapter {adapter}`)"
        ));
    }
    Ok(())
}

fn load_push_context<C>(
    args: &ConfigPushArgs,
    hooks: &dyn TypedConfigHooks<C>,
) -> Result<(PushContext, C), String>
where
    C: DeserializeOwned + Validate + AppConfigMeta,
{
    // Push always enforces strict manifest checks on the selected adapter.
    let source = ValidationSource::resolve(
        &args.manifest,
        args.app_config.as_deref(),
        true,
        !args.no_env,
    )?;
    ensure_adapter_defined(&args.adapter, Some(&source.manifest_loader))?;
    let adapter = adapter_registry::get_adapter(&args.adapter).ok_or_else(|| {
        format!(
            "adapter `{}` is declared in {} but not registered in this build (rebuild `edgezero-cli` with its feature enabled)",
            args.adapter,
            args.manifest.display()
        )
    })?;
    let manifest = source.manifest_loader.manifest();
    let logical = resolve_config_store_id(args.store.as_deref(), manifest)?;
    let env_config = effective_manifest_environment(manifest, &args.adapter, env::vars());
    let (store, key) = resolve_config_store_and_key(
        adapter,
        &env_config,
        &logical,
        args.key.as_deref(),
        args.staging,
        args.local,
    )?;
    let adapter_push_ctx = resolve_adapter_push_ctx(args, &env_config, manifest, &args.adapter);
    assert_push_adapter_paths(&source, args.local, &args.adapter)?;
    let (validation, typed) = source.validate_typed(
        TypedConfigCommand::Push,
        &[adapter.name().to_owned()],
        AdapterValidationScope::Selected(adapter),
        hooks,
    )?;
    Ok((
        PushContext {
            adapter,
            adapter_push_ctx,
            key,
            store,
            validation,
        },
        typed,
    ))
}

pub(crate) fn effective_manifest_environment<I, K, V>(
    manifest: &Manifest,
    adapter: &str,
    parent: I,
) -> EnvConfig
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str>,
{
    EnvConfig::from_vars(merge_env_defaults(
        manifest_variable_defaults(manifest, adapter),
        parent,
    ))
}

/// Resolve the push-time overlay values: `--local` flag (passed
/// through verbatim) and the adapter-runtime-config path (`--runtime-
/// config` flag if set; the adapter resolves a default location
/// otherwise).
fn resolve_adapter_push_ctx(
    args: &ConfigPushArgs,
    _env_config: &EnvConfig,
    _manifest: &Manifest,
    _adapter_name: &str,
) -> ResolvedAdapterPushContext {
    ResolvedAdapterPushContext {
        local: args.local,
        runtime_config_path: args.runtime_config.clone(),
    }
}

/// Resolve the config-store key a push or diff targets after [`EnvConfig`] has
/// applied the canonical environment override and production/staging fallback.
///
/// `--key` keeps its production override behavior. It remains incompatible with
/// `--staging`, because a staged push must use the canonical target key resolved
/// from `EDGEZERO__STORES__CONFIG__<ID>__KEY` and the adapter policy.
fn resolve_config_key(
    explicit: Option<&str>,
    runtime_key: &str,
    staging: bool,
) -> Result<String, String> {
    match (explicit, staging) {
        (Some(key), true) => Err(format!(
            "`--key {key}` cannot be combined with `--staging`. A staged push must use the canonical `EDGEZERO__STORES__CONFIG__<ID>__KEY` selected for that target (currently `{runtime_key}`), so the pushed entry and deployed runtime cannot diverge.\n  Set that canonical KEY in the staging environment and push without `--key`, or push to `--key {key}` without `--staging`."
        )),
        (Some(key), false) => Ok(key.to_owned()),
        (None, _) => Ok(runtime_key.to_owned()),
    }
}

fn resolve_config_store_and_key(
    adapter: &dyn adapter_registry::Adapter,
    env_config: &EnvConfig,
    logical: &str,
    explicit_key: Option<&str>,
    staging: bool,
    local: bool,
) -> Result<(ResolvedStoreId, String), String> {
    let platform = env_config.store_name_checked("config", logical)?;
    let runtime_key = env_config.store_key_checked("config", logical)?;
    let key = resolve_config_key(explicit_key, &runtime_key, staging)?;
    adapter.validate_config_key_for_target(logical, &key, staging, local)?;
    Ok((ResolvedStoreId::new(logical, platform), key))
}

fn resolve_config_store_id(requested: Option<&str>, manifest: &Manifest) -> Result<String, String> {
    let Some(declaration) = manifest.stores.config.as_ref() else {
        return Err(
            "manifest has no `[stores.config]` section; declare it before pushing config"
                .to_owned(),
        );
    };
    if declaration.ids.is_empty() {
        return Err("[stores.config].ids is empty; declare at least one id".to_owned());
    }
    if let Some(name) = requested {
        if declaration.ids.iter().any(|id| id == name) {
            return Ok(name.to_owned());
        }
        return Err(format!(
            "--store={name:?} is not in [stores.config].ids ({:?})",
            declaration.ids
        ));
    }
    Ok(resolved_default(declaration))
}

fn resolved_default(declaration: &StoreDeclaration) -> String {
    declaration.default_id().to_owned()
}

// -------------------------------------------------------------------
// Blob envelope build — typed push only
// -------------------------------------------------------------------

/// Serialise `typed` to a [`BlobEnvelope`] JSON string.
///
/// Every field — including `#[secret]` and `#[secret(store_ref)]` fields —
/// is stored VERBATIM in the blob. The value at rest for a secret field is
/// the operator-supplied key NAME (e.g. `"demo_api_token"`), NOT the
/// resolved secret value. The runtime extractor
/// (`crates/edgezero-core/src/extractor.rs`, `secret_walk`) reads those
/// key names from `data` and swaps each one for the resolved secret value
/// from the appropriate secret store (secret-key NAMES at rest).
///
/// `generated_at` is stamped with the current UTC second.
///
/// # Errors
/// Returns a human-readable error string if serialisation fails.
fn build_config_envelope<C>(typed: &C) -> Result<String, String>
where
    C: Serialize,
{
    // The blob carries every typed field VERBATIM — including #[secret]
    // and #[secret(store_ref)] fields, whose value at rest is the
    // operator-supplied key NAME (e.g. "demo_api_token"). The runtime
    // extractor reads those key names from data and swaps each one for
    // the resolved secret value (secret-key NAMES at rest).
    let data: serde_json::Value = serde_json::to_value(typed)
        .map_err(|err| format!("failed to serialise typed config: {err}"))?;
    let envelope = BlobEnvelope::new(data, generated_at_rfc3339());
    serde_json::to_string(&envelope).map_err(|err| format!("failed to serialise envelope: {err}"))
}

/// Current UTC timestamp formatted as RFC 3339 with second precision and
/// a trailing `Z` (`2026-06-17T18:42:31Z`).
/// `generated_at` is informational only — it is NOT part of the SHA.
fn generated_at_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .format(GENERATED_AT)
        .unwrap_or_default()
}

#[cfg(feature = "edgezero-adapter-axum")]
fn load_native_bindings_inputs(
    manifest_path: &Path,
    bindings_path: &Path,
) -> Result<(ManifestLoader, NativeStoreBindings), String> {
    if !bindings_path.is_absolute() {
        return Err("`--store-bindings` must be an absolute path".to_owned());
    }
    let manifest = ManifestLoader::from_path(manifest_path).map_err(|error| {
        format!(
            "failed to load application manifest {}: {}",
            manifest_path.display(),
            error.kind()
        )
    })?;
    let bindings = NativeStoreBindings::read(bindings_path, NativeBindingsLimits::default())
        .map_err(|error| format!("failed to load `--store-bindings`: {error}"))?;
    Ok((manifest, bindings))
}

#[cfg(feature = "edgezero-adapter-axum")]
fn validate_native_bindings<'manifest>(
    manifest: &'manifest Manifest,
    bindings: &NativeStoreBindings,
) -> Result<NativeSourceSelection<'manifest>, String> {
    let declarations = NativeStoreDeclarations::try_from(&manifest.stores)
        .map_err(|error| format!("invalid store declarations for native bindings: {error}"))?;
    NativeSourceSelection::validate(
        declarations,
        bindings,
        &NativeSuppliedIds::default(),
        &EnvConfig::default(),
        // Validate the source layout without claiming any provider is compiled.
        NativeProviderCapabilities {
            appconfig_agent: true,
            secrets_manager: true,
            dynamodb: true,
            dynamodb_records: true,
            celld_kv: true,
            celld_records: true,
        },
        NativeBindingsLimits::default(),
        None,
    )
    .map_err(|error| format!("invalid native store source selection: {error}"))
}

/// Validate a caller-selected bindings file without loading app TOML or ambient environment.
fn run_native_bindings_validate(args: &ConfigValidateArgs) -> Result<(), String> {
    let adapter = args
        .adapter
        .as_deref()
        .ok_or_else(|| "bindings-only validation requires `--adapter axum`".to_owned())?;
    if !adapter.eq_ignore_ascii_case("axum") {
        return Err("bindings-only validation is supported only for `--adapter axum`".to_owned());
    }
    let path = args.store_bindings.as_deref().ok_or_else(|| {
        "bindings-only validation requires `--store-bindings <absolute-path>`".to_owned()
    })?;
    for (present, flag) in [
        (args.app_config.is_some(), "--app-config"),
        (args.no_env, "--no-env"),
        (args.strict, "--strict"),
    ] {
        if present {
            return Err(format!(
                "`{flag}` cannot be used with bindings-only validation"
            ));
        }
    }
    validate_explicit_native_bindings(&args.manifest, path)
}

#[cfg(feature = "edgezero-adapter-axum")]
fn validate_explicit_native_bindings(manifest_path: &Path, path: &Path) -> Result<(), String> {
    let (manifest, bindings) = load_native_bindings_inputs(manifest_path, path)?;
    validate_native_bindings(manifest.manifest(), &bindings)?
        .validate_local_secret_namespace()
        .map_err(|error| format!("invalid native store source selection: {error}"))?;
    log::info!(
        "[edgezero] native store bindings structurally valid; target provider availability unknown"
    );
    Ok(())
}

#[cfg(not(feature = "edgezero-adapter-axum"))]
fn validate_explicit_native_bindings(_manifest: &Path, _path: &Path) -> Result<(), String> {
    Err("bindings-only validation requires the CLI Axum native-bindings feature".to_owned())
}

#[cfg(feature = "edgezero-adapter-axum")]
fn reject_aws_bound_config_push(args: &ConfigPushArgs) -> Result<(), String> {
    let Some(path) = args.store_bindings.as_deref() else {
        return Ok(());
    };
    if !args.adapter.eq_ignore_ascii_case("axum") {
        return Err("`--store-bindings` push selection requires `--adapter axum`".to_owned());
    }
    let (manifest, bindings) = load_native_bindings_inputs(&args.manifest, path)?;
    let logical = resolve_config_store_id(args.store.as_deref(), manifest.manifest())?;
    // Push does not build secret providers; the app may supply its own stores at startup.
    validate_native_bindings(manifest.manifest(), &bindings)?;
    if matches!(
        bindings.config().get(&logical),
        Some(NativeConfigBinding::AppConfigAgent(_))
    ) {
        return Err("config push does not publish to AWS-bound native config stores; update the selected binding through its deployment workflow".to_owned());
    }
    Ok(())
}

#[cfg(not(feature = "edgezero-adapter-axum"))]
fn reject_aws_bound_config_push(args: &ConfigPushArgs) -> Result<(), String> {
    if args.store_bindings.is_some() {
        return Err("`--store-bindings` requires the CLI Axum native-bindings feature".to_owned());
    }
    Ok(())
}

pub(crate) fn load_validation_context_with_options(
    manifest_path: &Path,
    app_config_override: Option<&Path>,
    strict: bool,
    env_overlay: bool,
) -> Result<ValidationContext, String> {
    let source =
        ValidationSource::resolve(manifest_path, app_config_override, strict, env_overlay)?;
    let raw = app_config::read_app_config_source(&source.app_config_path)
        .map_err(|err| format_app_config_error(&err))?;
    source.parse(&raw)
}

fn load_validation_context(args: &ConfigValidateArgs) -> Result<ValidationContext, String> {
    load_validation_context_with_options(
        &args.manifest,
        args.app_config.as_deref(),
        args.strict,
        !args.no_env,
    )
}

fn resolve_app_config_path_primitive(
    explicit: Option<&Path>,
    manifest_path: &Path,
    app_name: &str,
) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    let manifest_dir = manifest_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    let default_name = format!("{app_name}.toml");
    manifest_dir.map_or_else(
        || PathBuf::from(&default_name),
        |dir| dir.join(&default_name),
    )
}

fn run_shared_checks(
    ctx: &ValidationContext,
    adapter_scope: AdapterValidationScope,
) -> Result<(), String> {
    validate_adapter_option_ownership(
        ctx.manifest(),
        match adapter_scope {
            AdapterValidationScope::All => None,
            AdapterValidationScope::Selected(adapter) => Some(adapter.name()),
        },
    )?;
    run_adapter_shared_checks(ctx, adapter_scope)?;
    validate_deployed_field_ownership(
        ctx.manifest(),
        match adapter_scope {
            AdapterValidationScope::All => None,
            AdapterValidationScope::Selected(adapter) => Some(adapter.name()),
        },
    )?;
    if ctx.source.strict {
        match adapter_scope {
            AdapterValidationScope::All => strict_capability_completeness(ctx.manifest())?,
            AdapterValidationScope::Selected(adapter) => {
                enforce_single_store_capability(ctx.manifest(), adapter.name())?;
            }
        }
        strict_handler_paths(ctx.manifest())?;
    }
    Ok(())
}

/// Cross-check: every populated field in a `[adapters.<name>.deployed]`
/// block must be owned by the registered adapter for that name. If
/// the adapter isn't registered in this build (feature disabled or
/// typo in the section name), skip the check — `ensure_adapter_defined`
/// surfaces the missing adapter separately.
///
/// **Case handling:** `adapter_registry::get_adapter` normalises the
/// lookup key to `to_ascii_lowercase()` at registration and lookup
/// time, so operator spellings like `[adapters.Fastly.deployed]`,
/// `[adapters.FASTLY.deployed]`, and `[adapters.fastly.deployed]`
/// all resolve to the same registered adapter and cross-check
/// against the same `deployed_fields()` list.
///
/// Runs at manifest-shape validation time via `run_shared_checks`
/// so `config validate --strict`, `provision`, `config push --local`,
/// and `config diff` all see the same rejection.
pub(crate) fn validate_deployed_field_ownership(
    manifest: &Manifest,
    selected: Option<&str>,
) -> Result<(), String> {
    for (name, adapter_cfg) in &manifest.adapters {
        if selected.is_some_and(|target| !name.eq_ignore_ascii_case(target)) {
            continue;
        }
        let Some(deployed) = adapter_cfg.deployed.as_ref() else {
            continue;
        };
        let populated = deployed.populated_fields();
        if populated.is_empty() {
            continue;
        }
        let Some(adapter) = adapter_registry::get_adapter(name) else {
            // Not registered in this build; skip. Typo-detection
            // is `ensure_adapter_defined`'s job.
            continue;
        };
        let owned = adapter.deployed_fields();
        for field in &populated {
            if !owned.contains(field) {
                return Err(format!(
                    "[adapters.{name}.deployed].{field}: field is not owned by the `{name}` adapter (owned fields: [{}])",
                    owned.join(", ")
                ));
            }
        }
    }
    Ok(())
}

/// Enforce adapter-owned extension options without provider identity dispatch.
/// Whole-project validation skips adapters disabled in this CLI build; a
/// selected adapter needs a registered implementation to claim any options.
pub(crate) fn validate_adapter_option_ownership(
    manifest: &Manifest,
    selected: Option<&str>,
) -> Result<(), String> {
    for (name, configured) in &manifest.adapters {
        if selected.is_some_and(|target| !name.eq_ignore_ascii_case(target)) {
            continue;
        }
        let fields = configured.adapter.configured_option_fields();
        if fields.is_empty() {
            continue;
        }
        let Some(adapter) = adapter_registry::get_adapter(name) else {
            if selected.is_some() {
                return Err(format!(
                    "adapter `{name}` is not registered; cannot validate its configured options"
                ));
            }
            continue;
        };
        let owned = adapter.manifest_option_fields();
        for field in fields {
            if !owned.contains(&field) {
                return Err(format!(
                    "[adapters.{name}.adapter].{field}: field is not owned by the `{name}` adapter"
                ));
            }
        }
    }
    Ok(())
}

// -------------------------------------------------------------------
// Adapter dispatch — defer per-adapter rules to each adapter crate's
// `Adapter` trait impl. No `if adapter == "spin"` branches here.
// -------------------------------------------------------------------

/// Run adapter-specific shared checks for the requested scope. Whole-project
/// validation checks every registered adapter declared in the manifest;
/// targeted lifecycle commands check only their selected adapter.
fn run_adapter_shared_checks(
    ctx: &ValidationContext,
    adapter_scope: AdapterValidationScope,
) -> Result<(), String> {
    let raw_table = ctx
        .raw_config
        .as_table()
        .ok_or_else(|| "raw app-config was not a TOML table after load".to_owned())?;
    let flattened = flatten_keys(raw_table);
    let key_refs: Vec<&str> = flattened.iter().map(String::as_str).collect();
    let manifest_root = ctx
        .manifest_path()
        .parent()
        .unwrap_or_else(|| Path::new("."));
    let parent_variables = env::vars().collect::<Vec<_>>();

    let validate = |name: &str,
                    adapter_cfg: &ManifestAdapter,
                    adapter: &'static dyn adapter_registry::Adapter|
     -> Result<(), String> {
        let env_config = effective_manifest_environment(
            ctx.manifest(),
            name,
            parent_variables.iter().map(|(key, value)| (key, value)),
        );
        // Absolute-path + `..`-traversal + under-project-root gate
        // BEFORE the adapter joins `manifest_root` with the declared
        // manifest path and reads whatever's there.
        //
        // Push and diff already run this loop upfront with the
        // stricter contained variant (see `run_config_push_typed` /
        // `run_config_diff_typed`), so this call is redundant on
        // those paths — but it's the ONLY guard on `run_config_validate*`.
        // Without it, Spin's `validate_adapter_manifest` reads
        // `manifest_root.join(adapter_manifest_path)` unchecked and
        // an absolute or traversing manifest string surfaces its
        // file contents as the validation error message.
        assert_provision_paths_safe(
            manifest_root,
            adapter_cfg.adapter.manifest.as_deref(),
            adapter_cfg.adapter.crate_path.as_deref(),
        )?;
        adapter.validate_app_config_keys(&key_refs)?;
        adapter.validate_adapter_manifest(
            manifest_root,
            adapter_cfg.adapter.manifest.as_deref(),
            adapter_cfg.adapter.component.as_deref(),
            // `config validate` is a static check: an out-of-phase Spin
            // selector is reported as an inconsistency, not silently
            // refreshed (that is provision's job).
            false,
        )?;
        reject_merged_id_collisions(name, adapter, ctx.manifest(), &env_config)?;
        Ok(())
    };

    match adapter_scope {
        AdapterValidationScope::All => {
            for (name, adapter_cfg) in &ctx.manifest().adapters {
                let Some(adapter) = adapter_registry::get_adapter(name) else {
                    continue;
                };
                validate(name, adapter_cfg, adapter)?;
            }
        }
        AdapterValidationScope::Selected(adapter) => {
            let (name, adapter_cfg) =
                ctx.manifest()
                    .adapter_entry(adapter.name())
                    .ok_or_else(|| {
                        format!(
                            "adapter `{}` has no `[adapters.{}]` block",
                            adapter.name(),
                            adapter.name()
                        )
                    })?;
            validate(name, adapter_cfg, adapter)?;
        }
    }
    Ok(())
}

/// Reject overlap across store kinds the adapter merges into a single
/// backend (e.g. Spin's KV + Config both back to
/// `spin_sdk::key_value::Store`). Checks BOTH logical-id collisions
/// (`[stores.kv].ids = ["x"]` + `[stores.config].ids = ["x"]`) AND
/// env-resolved platform-label collisions (different logical ids
/// pointing at the same platform label via
/// `EDGEZERO__STORES__<KIND>__<ID>__NAME=shared`). Without the
/// platform-label half, an operator can use the env overlay to
/// silently route two logically-distinct stores to the same
/// underlying KV label at runtime.
pub(crate) fn reject_merged_id_collisions(
    adapter_name: &str,
    adapter: &'static dyn adapter_registry::Adapter,
    manifest: &Manifest,
    env_config: &EnvConfig,
) -> Result<(), String> {
    let merged = adapter.merged_id_kinds();
    if merged.is_empty() {
        return Ok(());
    }
    // (id -> first-seen-kind) tracks logical-id collisions.
    // (platform_label -> (kind, id)) tracks env-resolved platform-label
    // collisions across kinds.
    let mut seen_ids: BTreeMap<&str, &str> = BTreeMap::new();
    let mut seen_platform: BTreeMap<String, (&str, String)> = BTreeMap::new();
    for kind in merged {
        let maybe_decl = match *kind {
            "kv" => manifest.stores.kv.as_ref(),
            "config" => manifest.stores.config.as_ref(),
            "secrets" => manifest.stores.secrets.as_ref(),
            _ => continue,
        };
        let Some(decl) = maybe_decl else {
            continue;
        };
        for id in &decl.ids {
            if let Some(prior_kind) = seen_ids.insert(id.as_str(), kind) {
                return Err(format!(
                    "logical id `{id}` is declared under BOTH `[stores.{prior_kind}]` and `[stores.{kind}]`, but adapter `{adapter_name}` backs those kinds with the same runtime store. Rename one -- the two would silently share writes via the same `key_value_stores` label.",
                ));
            }

            // Resolve the platform label per env: looks up
            // EDGEZERO__STORES__<KIND>__<ID>__NAME, falling back to
            // the logical id. Two distinct logical ids that resolve
            // to the same platform label across merged kinds collide
            // at runtime exactly the same way as a logical-id
            // collision — silently shared writes.
            let platform = env_config.store_name(kind, id);
            if let Some((prior_kind, prior_id)) =
                seen_platform.insert(platform.clone(), (kind, id.clone()))
                && (prior_kind != *kind || prior_id != *id)
            {
                return Err(format!(
                    "stores `[stores.{prior_kind}].{prior_id}` and `[stores.{kind}].{id}` both resolve to platform label `{platform}` (via the `EDGEZERO__STORES__<KIND>__<ID>__NAME` overlay or matching logical-id default), but adapter `{adapter_name}` backs those kinds with the same runtime store. Renaming one of the env overrides (or removing them so the logical ids stay distinct) fixes this -- both writes currently land on the same storage binding.",
                ));
            }
        }
    }
    Ok(())
}

fn collect_secret_leaf<'raw>(
    node: &'raw Value,
    field: &SecretField,
    name: &str,
    rendered: &str,
    optional_segment: bool,
    out: &mut Vec<ResolvedTomlLeaf<'raw>>,
) -> Result<(), String> {
    let parent = node
        .as_table()
        .ok_or_else(|| format!("expected a table containing `{name}` at `{rendered}`"))?;
    let leaf_label = if rendered.is_empty() {
        name.to_owned()
    } else {
        format!("{rendered}.{name}")
    };
    match parent.get(name).and_then(Value::as_str) {
        Some(value) => {
            let store_ref_value = match field.kind {
                SecretKind::KeyInNamedStore { store_ref_field } => {
                    parent.get(store_ref_field).and_then(Value::as_str)
                }
                SecretKind::KeyInDefault | SecretKind::StoreRef => None,
            };
            out.push(ResolvedTomlLeaf {
                label: leaf_label,
                store_ref_value,
                value,
            });
            Ok(())
        }
        None if (field.optional || optional_segment) && parent.get(name).is_none() => Ok(()),
        None => Err(format!(
            "`#[secret]` field `{leaf_label}` is missing or not a string"
        )),
    }
}

/// Collect every concrete secret leaf a `SecretField` resolves to in the
/// raw app-config TOML, navigating `Field` (table descent) and `ArrayEach`
/// (per-element) segments. `label` uses concrete `[n]` indices and, for a
/// `KeyInNamedStore` leaf, `store_ref_value` is resolved from the leaf's
/// innermost parent table. Absent optional leaves yield nothing; a missing
/// required leaf yields an `Err` carrying the dotted label.
fn collect_secret_leaves<'raw>(
    root: &'raw Value,
    field: &SecretField,
) -> Result<Vec<ResolvedTomlLeaf<'raw>>, String> {
    fn walk<'raw>(
        node: &'raw Value,
        field: &SecretField,
        remaining: &[SecretPathSegment],
        rendered: &str,
        out: &mut Vec<ResolvedTomlLeaf<'raw>>,
    ) -> Result<(), String> {
        match remaining.split_first() {
            Some((SecretPathSegment::Field(name), [])) => {
                collect_secret_leaf(node, field, name, rendered, false, out)
            }
            Some((SecretPathSegment::OptionalField(name), [])) => {
                collect_secret_leaf(node, field, name, rendered, true, out)
            }
            Some((SecretPathSegment::Field(name), rest)) => {
                let table = node
                    .as_table()
                    .ok_or_else(|| format!("expected a table at `{rendered}`"))?;
                let next_rendered = if rendered.is_empty() {
                    name.to_string()
                } else {
                    format!("{rendered}.{name}")
                };
                match table.get(name.as_ref()) {
                    Some(child) => walk(child, field, rest, &next_rendered, out),
                    None => Err(format!("missing `{next_rendered}`")),
                }
            }
            Some((SecretPathSegment::OptionalField(name), rest)) => {
                let table = node
                    .as_table()
                    .ok_or_else(|| format!("expected a table at `{rendered}`"))?;
                let next_rendered = if rendered.is_empty() {
                    name.to_string()
                } else {
                    format!("{rendered}.{name}")
                };
                match table.get(name.as_ref()) {
                    Some(child) => walk(child, field, rest, &next_rendered, out),
                    None => Ok(()),
                }
            }
            Some((SecretPathSegment::ArrayEach, rest)) => {
                let arr = node
                    .as_array()
                    .ok_or_else(|| format!("expected an array at `{rendered}`"))?;
                for (idx, item) in arr.iter().enumerate() {
                    let indexed = format!("{rendered}[{idx}]");
                    walk(item, field, rest, &indexed, out)?;
                }
                Ok(())
            }
            Some((_unsupported, _)) => Err(format!(
                "unsupported secret path segment in `{}`",
                field.dotted_path()
            )),
            None => Ok(()),
        }
    }
    let mut out = Vec::new();
    walk(root, field, &field.path, "", &mut out)?;
    Ok(out)
}

/// Build every `TypedSecretEntry` reachable from `C`'s
/// `#[secret]` / `#[secret(store_ref)]` fields, walking nested +
/// array secret paths via [`collect_secret_leaves`]. Consumed by
/// `run_adapter_typed_checks` (validate / push / diff) AND by
/// `run_provision_typed` (which hands the entries to each
/// adapter's `provision_typed` for placeholder emission), so it
/// stays `pub(crate)` at module scope rather than inlined.
pub(crate) fn build_typed_secret_entries<'ctx, C>(
    ctx: &'ctx ValidationContext,
) -> Result<Vec<TypedSecretEntry<'ctx>>, String>
where
    C: AppConfigMeta,
{
    let default_store_id = ctx
        .manifest()
        .stores
        .secrets
        .as_ref()
        .map(StoreDeclaration::default_id);
    // Resolve each secret store's PLATFORM name the same way the
    // runtime does -- through the `EDGEZERO__STORES__SECRETS__<ID>__NAME`
    // overlay -- so an adapter that seeds a local emulator store keys
    // it by the name the runtime will open, not the raw logical id.
    let env_config = EnvConfig::from_env();
    let resolve = |store_id: &'ctx str, label, value| {
        TypedSecretEntry::new(store_id, label, value)
            .with_platform(env_config.store_name("secrets", store_id))
    };
    let mut entries: Vec<TypedSecretEntry<'ctx>> = Vec::new();
    for field in C::secret_fields() {
        for leaf in collect_secret_leaves(&ctx.raw_config, &field)? {
            match field.kind {
                SecretKind::KeyInDefault => {
                    if let Some(store_id) = default_store_id {
                        entries.push(resolve(store_id, leaf.label, leaf.value));
                    }
                }
                SecretKind::KeyInNamedStore { .. } => {
                    let store_id = leaf.store_ref_value.ok_or_else(|| {
                        format!(
                            "`#[secret(store_ref = \"...\")]` field `{}` is missing its store_ref sibling",
                            leaf.label
                        )
                    })?;
                    entries.push(resolve(store_id, leaf.label, leaf.value));
                }
                SecretKind::StoreRef => {}
            }
        }
    }
    Ok(entries)
}

pub(crate) fn run_typed_preflight<C>(
    typed: &C,
    ctx: &ValidationContext,
    selected: Option<&str>,
) -> Result<(), String>
where
    C: AppConfigMeta,
{
    typed_secret_checks(typed, ctx)?;
    let scope = match selected {
        Some(name) => AdapterValidationScope::Selected(
            adapter_registry::get_adapter(name)
                .ok_or_else(|| format!("adapter `{name}` is not registered"))?,
        ),
        None => AdapterValidationScope::All,
    };
    run_adapter_typed_checks::<C>(ctx, scope)?;
    Ok(())
}

/// Typed-only adapter dispatch: feed each adapter the `#[secret]`
/// (`KeyInDefault` and `KeyInNamedStore` — `StoreRef` values are
/// runtime store ids, not flat-namespace candidates) so adapters
/// whose secret store has a flat-namespace constraint (Spin) can
/// detect within-secrets collisions.
fn run_adapter_typed_checks<C>(
    ctx: &ValidationContext,
    adapter_scope: AdapterValidationScope,
) -> Result<(), String>
where
    C: AppConfigMeta,
{
    let entries = build_typed_secret_entries::<C>(ctx)?;

    match adapter_scope {
        AdapterValidationScope::All => {
            for name in ctx.manifest().adapters.keys() {
                let Some(adapter) = adapter_registry::get_adapter(name) else {
                    continue;
                };
                adapter.validate_typed_secrets(&entries)?;
            }
        }
        AdapterValidationScope::Selected(adapter) => {
            adapter.validate_typed_secrets(&entries)?;
        }
    }
    Ok(())
}

// -------------------------------------------------------------------
// Typed secret checks
// -------------------------------------------------------------------

fn typed_secret_checks<C>(_typed: &C, ctx: &ValidationContext) -> Result<(), String>
where
    C: AppConfigMeta,
{
    for field in C::secret_fields() {
        for leaf in collect_secret_leaves(&ctx.raw_config, &field)? {
            let label = leaf.label;
            let value = leaf.value;
            if value.is_empty() {
                return Err(format!(
                    "{}: `#[secret]` field `{}` must be non-empty",
                    ctx.app_config_path().display(),
                    label
                ));
            }
            match field.kind {
                SecretKind::KeyInDefault => {
                    if ctx.manifest().stores.secrets.is_none() {
                        return Err(format!(
                            "{}: `#[secret]` field `{}` requires `[stores.secrets]` to be declared in {}",
                            ctx.app_config_path().display(),
                            label,
                            ctx.manifest_path().display()
                        ));
                    }
                }
                SecretKind::KeyInNamedStore { .. } => {
                    // The field value is a key within a named store; the named
                    // store is identified by the sibling `#[secret(store_ref)]`
                    // field. Verify the store section is at least declared.
                    if ctx.manifest().stores.secrets.is_none() {
                        return Err(format!(
                            "{}: `#[secret(store_ref = \"...\")]` field `{}` requires `[stores.secrets]` to be declared in {}",
                            ctx.app_config_path().display(),
                            label,
                            ctx.manifest_path().display()
                        ));
                    }
                }
                SecretKind::StoreRef => {
                    let secrets = ctx.manifest().stores.secrets.as_ref().ok_or_else(|| {
                        format!(
                            "{}: `#[secret(store_ref)]` field `{}` requires `[stores.secrets]` to be declared in {}",
                            ctx.app_config_path().display(),
                            label,
                            ctx.manifest_path().display()
                        )
                    })?;
                    if !secrets.ids.iter().any(|id| id == value) {
                        return Err(format!(
                            "{}: `#[secret(store_ref)]` field `{}` = {:?} is not in [stores.secrets].ids ({:?})",
                            ctx.app_config_path().display(),
                            label,
                            value,
                            secrets.ids
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

// -------------------------------------------------------------------
// flatten_keys — produces the dotted-path inventory each adapter
// trait method consumes. Lives here because it's the CLI's
// responsibility to walk the parsed TOML; adapters work with the
// already-flattened slice.
// -------------------------------------------------------------------

fn flatten_keys(table: &Table) -> Vec<String> {
    let mut out = Vec::new();
    flatten_keys_into(table, "", &mut out);
    out
}

fn flatten_keys_into(table: &Table, prefix: &str, out: &mut Vec<String>) {
    for (key, value) in table {
        let full = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        if let Some(nested) = value.as_table() {
            flatten_keys_into(nested, &full, out);
        } else {
            out.push(full);
        }
    }
}

// -------------------------------------------------------------------
// --strict checks
// -------------------------------------------------------------------

fn strict_capability_completeness(manifest: &Manifest) -> Result<(), String> {
    // Capability matrix, driven by each adapter crate's
    // `Adapter::single_store_kinds()` impl. Adapters not in the
    // registry (e.g. a feature-gated build that omitted some) are
    // skipped — we can't speak for what isn't linked.
    for adapter_name in manifest.adapters.keys() {
        enforce_single_store_capability(manifest, adapter_name)?;
    }
    Ok(())
}

/// Per-adapter capability check shared by `config validate --strict`
/// (which iterates over every declared adapter) and `provision` /
/// `config push` (which target a single adapter). Surfaces a clear
/// error when the manifest declares more ids for a store kind than
/// the adapter can model. An unregistered adapter is a no-op --
/// we can't speak for what isn't linked into this build.
pub(crate) fn enforce_single_store_capability(
    manifest: &Manifest,
    adapter_name: &str,
) -> Result<(), String> {
    let Some(adapter) = adapter_registry::get_adapter(adapter_name) else {
        return Ok(());
    };
    let single_kinds = adapter.single_store_kinds();
    if single_kinds.is_empty() {
        return Ok(());
    }
    for (kind, maybe_decl) in [
        ("kv", manifest.stores.kv.as_ref()),
        ("config", manifest.stores.config.as_ref()),
        ("secrets", manifest.stores.secrets.as_ref()),
    ] {
        let Some(declaration) = maybe_decl else {
            continue;
        };
        if declaration.ids.len() <= 1 {
            continue;
        }
        if single_kinds.contains(&kind) {
            return Err(format!(
                "adapter `{adapter_name}` is Single-capable for {kind} stores but [stores.{kind}].ids declares {} ids; pick one or drop the adapter",
                declaration.ids.len()
            ));
        }
    }
    Ok(())
}

pub(crate) fn strict_handler_paths(manifest: &Manifest) -> Result<(), String> {
    for trigger in &manifest.triggers.http {
        let Some(handler) = &trigger.handler else {
            continue;
        };
        if !is_valid_handler_path(handler) {
            return Err(format!(
                "trigger {} handler `{handler}` is not a well-formed Rust path (expected `crate::module::function`)",
                trigger.id.as_deref().unwrap_or(&trigger.path)
            ));
        }
    }
    Ok(())
}

fn is_valid_handler_path(handler: &str) -> bool {
    let segments: Vec<&str> = handler.split("::").collect();
    if segments.len() < 2 {
        return false;
    }
    segments.iter().all(|segment| is_rust_ident(segment))
}

fn is_rust_ident(segment: &str) -> bool {
    let mut chars = segment.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

// -------------------------------------------------------------------
// Error formatting
// -------------------------------------------------------------------

fn format_validation_error<C>(prefix: &str, errors: &validator::ValidationErrors) -> String
where
    C: AppConfigMeta,
{
    let report = ValidationReport::from_errors(errors, C::validation_diagnostics());
    let mut message = format!("{prefix}: {}", report.operator_message());
    if report.diagnostics().is_empty() {
        message.push_str(
            "; register matching diagnostics with #[app_config(diagnostics = ...)] to see field locations",
        );
    }
    message
}

fn format_app_config_error(err: &AppConfigError) -> String {
    err.to_string()
}

#[cfg(test)]
#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "keep test-only types and adapters beside their behavior cases"
)]
#[expect(
    clippy::missing_trait_methods,
    reason = "fixtures exercise the default-empty diagnostic metadata contract"
)]
mod tests {
    use super::*;
    use crate::args::OutputFormat;
    use crate::test_support::{EnvOverride, manifest_guard};
    use edgezero_adapter::registry::AdapterExecContext;
    #[cfg(unix)]
    use edgezero_core::test_env::PathPrepend;
    use serde::{Deserialize, Serialize};
    use std::borrow::Cow;
    use std::cell::RefCell;
    use std::fs;
    use tempfile::TempDir;
    use time::macros::datetime;

    #[test]
    fn generated_at_truncates_to_whole_utc_seconds() {
        assert_eq!(
            datetime!(2026-06-17 18:42:31.999_999_999 UTC)
                .format(GENERATED_AT)
                .unwrap(),
            "2026-06-17T18:42:31Z"
        );
    }

    struct FixedConfigKeyAdapter;

    #[expect(
        clippy::missing_trait_methods,
        reason = "the test adapter only customizes final config-key validation"
    )]
    impl adapter_registry::Adapter for FixedConfigKeyAdapter {
        fn provision(
            &self,
            _root: &Path,
            _manifest: Option<&str>,
            _component: Option<&str>,
            _stores: &edgezero_adapter::ProvisionStores<'_>,
            _deployed: Option<&edgezero_adapter::AdapterDeployedState>,
            _mode: edgezero_adapter::ProvisionMode,
            _dry_run: bool,
        ) -> Result<edgezero_adapter::ProvisionOutcome, String> {
            Ok(edgezero_adapter::ProvisionOutcome::default())
        }

        fn execute(
            &self,
            _action: adapter_registry::AdapterAction,
            _args: &[String],
            _ctx: &AdapterExecContext<'_>,
        ) -> Result<adapter_registry::ActionOutcome, String> {
            Ok(adapter_registry::ActionOutcome::Empty)
        }

        fn name(&self) -> &'static str {
            "fixed-key-test"
        }

        fn validate_config_key_for_target(
            &self,
            logical_store_id: &str,
            key: &str,
            _staging: bool,
            _local: bool,
        ) -> Result<(), String> {
            if key == logical_store_id {
                Ok(())
            } else {
                Err("fixed key required".to_owned())
            }
        }
    }

    static FIXED_CONFIG_KEY_ADAPTER: FixedConfigKeyAdapter = FixedConfigKeyAdapter;

    // ---------- config gc argument gating ----------

    /// A destructive `config gc --yes` MUST NOT invent the safety assertion: it
    /// requires an explicit `--older-than`. The check runs before any manifest
    /// or store access, so it is testable in isolation.
    #[test]
    fn config_gc_yes_requires_explicit_nonzero_age() {
        for (older_than, expected) in [
            (None, "requires an explicit"),
            (Some("0"), "resolves to 0 seconds"),
            (Some("0s"), "resolves to 0 seconds"),
            (Some("0d"), "resolves to 0 seconds"),
        ] {
            let args = ConfigGcArgs {
                adapter: "fastly".to_owned(),
                yes: true,
                older_than: older_than.map(str::to_owned),
                ..ConfigGcArgs::default()
            };
            let err = run_config_gc(&args).expect_err("destructive GC needs a nonzero age");
            assert!(err.contains(expected), "older_than={older_than:?}: {err}");
        }
    }

    /// The PUBLIC runner rejects `dry_run` + `yes` together, not only clap: a
    /// library caller that sets both fields must get an explicit error, never the
    /// wrong-threshold message or a silent preview.
    ///
    /// The conflict is checked FIRST, so it wins over EVERY `older_than` shape --
    /// missing, zero, malformed, or overflowing. If any of these produced the
    /// threshold error (or a preview) instead of the conflict error, the
    /// precedence would be wrong.
    #[test]
    fn config_gc_conflict_wins_over_every_threshold() {
        let overflow = format!("{}d", u64::MAX); // parses to a number, then overflows the *86400
        let thresholds = [
            None,
            Some("0"),
            Some("not-a-duration"),
            Some(overflow.as_str()),
            Some("7d"),
        ];
        for older_than in thresholds {
            let args = ConfigGcArgs {
                adapter: "fastly".to_owned(),
                dry_run: true,
                yes: true,
                older_than: older_than.map(str::to_owned),
                ..ConfigGcArgs::default()
            };
            let err = run_config_gc(&args).expect_err(&format!(
                "dry_run + yes must error, not preview (older_than={older_than:?})"
            ));
            assert!(
                err.contains("mutually exclusive"),
                "conflict must win over the threshold for older_than={older_than:?}: {err}"
            );
        }
    }

    /// Build a fake `fastly` that maps store name→id via `config-store list`
    /// (`store_list_json`), serves `entry_list_json` for `config-store-entry
    /// list`, and logs every `config-store-entry` invocation's argv to `oplog`
    /// (so a test can assert which store-id the resolved name flowed to, and any
    /// delete arguments).
    #[cfg(unix)]
    fn fake_fastly_gc_list(
        store_list_json: &str,
        entry_list_json: &str,
        oplog: &Path,
    ) -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let list_file = tmp.path().join("list.json");
        fs::write(&list_file, entry_list_json).expect("write entry list json");
        let script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"config-store\" ] && [ \"$2\" = \"list\" ]; then echo '{stores}'; exit 0; fi\n\
             case \"$2\" in\n  list) echo \"list $*\" >> '{log}'; cat '{list}'; exit 0;;\n  delete) echo \"delete $*\" >> '{log}'; exit 0;;\nesac\nexit 0\n",
            stores = store_list_json,
            list = list_file.display(),
            log = oplog.display(),
        );
        let script_path = tmp.path().join("fastly");
        fs::write(&script_path, &script).expect("write script");
        let mut perms = fs::metadata(&script_path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script_path, perms).expect("chmod");
        tmp
    }

    const GC_MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.fastly.adapter]
crate = "crates/demo-app-adapter-fastly"
manifest = "fastly.toml"

[adapters.fastly.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]
"#;

    const GC_MANIFEST_WITH_STORE_DEFAULT: &str = r#"
[app]
name = "demo-app"

[[environment.variables]]
name = "CONFIG_STORE"
env = "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME"
value = "manifest_config"
adapters = ["fastly"]

[adapters.fastly.adapter]
crate = "crates/demo-app-adapter-fastly"
manifest = "fastly.toml"

[adapters.fastly.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]
"#;

    /// COMMAND-LEVEL GC: a dry-run drives the whole wrapper — manifest load, store
    /// resolution, adapter-registry dispatch, listing, classification, and
    /// reporting — end to end. A store with only a live root and a foreign sibling
    /// has nothing to reclaim, so the command SUCCEEDS and deletes nothing.
    #[cfg(unix)]
    #[test]
    fn config_gc_command_dispatches_and_reports_nothing_to_reclaim() {
        use edgezero_core::blob_envelope::BlobEnvelope;
        use serde_json::json;

        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest, _) = setup_project(GC_MANIFEST, FIXTURE_APP_CONFIG);

        let live = serde_json::to_string(&BlobEnvelope::new(
            json!({ "greeting": "hi" }),
            "2026-01-01T00:00:00Z".to_owned(),
        ))
        .expect("envelope");
        let list = json!([
            { "item_key": "app_config", "item_value": live, "created_at": "2026-07-01T00:00:00Z" },
            { "item_key": "greeting", "item_value": "hello", "created_at": "2026-07-01T00:00:00Z" },
        ])
        .to_string();
        let oplog = dir.path().join("fastly-ops.log");
        let fake = fake_fastly_gc_list(
            &serde_json::json!([{"name": "app_config", "id": "store-1"}]).to_string(),
            &list,
            &oplog,
        );
        let _prepend = PathPrepend::new(fake.path());

        let args = ConfigGcArgs {
            adapter: "fastly".to_owned(),
            manifest,
            store: None,
            no_env: true,
            yes: false,
            older_than: None,
            ..ConfigGcArgs::default()
        };
        run_config_gc(&args).expect("a dry-run over a clean store must succeed end to end");
        let log = fs::read_to_string(&oplog).unwrap_or_default();
        assert!(
            !log.contains("delete "),
            "a dry-run (and a nothing-to-reclaim store) must delete nothing: {log}"
        );
    }

    /// COMMAND-LEVEL fail-closed regression: a store whose root claims an
    /// UNKNOWN/future `edgezero_kind` must abort the whole command (nothing
    /// deleted), driven through the real dispatch path, not just the internal
    /// classifier.
    #[cfg(unix)]
    #[test]
    fn config_gc_command_fails_closed_on_unknown_kind_root() {
        use serde_json::json;

        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest, _) = setup_project(GC_MANIFEST, FIXTURE_APP_CONFIG);

        let list = json!([
            {
                "item_key": "app_config",
                "item_value": &serde_json::json!({"edgezero_kind": "fastly_config_chunks_v2", "data": {}}).to_string(),
                "created_at": "2026-07-01T00:00:00Z"
            },
        ])
        .to_string();
        let oplog = dir.path().join("fastly-ops.log");
        let fake = fake_fastly_gc_list(
            &serde_json::json!([{"name": "app_config", "id": "store-1"}]).to_string(),
            &list,
            &oplog,
        );
        let _prepend = PathPrepend::new(fake.path());

        let args = ConfigGcArgs {
            adapter: "fastly".to_owned(),
            manifest,
            store: None,
            no_env: true,
            yes: false,
            older_than: None,
            ..ConfigGcArgs::default()
        };
        let err = run_config_gc(&args).expect_err("an unknown-kind root must fail closed");
        assert!(
            err.contains("refusing to reclaim") || err.contains("does not recognise"),
            "must fail closed on the unknown kind: {err}"
        );
        let log = fs::read_to_string(&oplog).unwrap_or_default();
        assert!(
            !log.contains("delete "),
            "a fail-closed run deletes nothing: {log}"
        );
    }

    /// COMMAND-LEVEL store routing: the ENV-derived platform name
    /// (`EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME`) must drive store selection.
    /// The gc resolves that name to a Fastly store id via `config-store list`,
    /// then lists entries under that id. The fake only knows the env name, so a
    /// wrong-store regression (ignoring the overlay) would fail resolution — and
    /// we assert the resolved id flowed through to the entry listing.
    #[cfg(unix)]
    #[test]
    fn config_gc_command_selects_the_env_derived_store() {
        use edgezero_core::blob_envelope::BlobEnvelope;
        use serde_json::json;

        let _lock = manifest_guard().lock().expect("manifest guard");
        let _env = EnvOverride::set(
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME",
            "shared_config",
        );
        let (dir, manifest, _) = setup_project(GC_MANIFEST, FIXTURE_APP_CONFIG);

        let live = serde_json::to_string(&BlobEnvelope::new(
            json!({ "greeting": "hi" }),
            "2026-01-01T00:00:00Z".to_owned(),
        ))
        .expect("envelope");
        let entries = json!([
            { "item_key": "app_config", "item_value": live, "created_at": "2026-07-01T00:00:00Z" },
        ])
        .to_string();
        // The store list is keyed ONLY on the ENV name -> a specific id. If the
        // overlay were ignored (logical "app_config" looked up), resolution fails.
        let stores = &serde_json::json!([{"name": "shared_config", "id": "store-42"}]).to_string();
        let oplog = dir.path().join("fastly-ops.log");
        let fake = fake_fastly_gc_list(stores, &entries, &oplog);
        let _prepend = PathPrepend::new(fake.path());

        let args = ConfigGcArgs {
            adapter: "fastly".to_owned(),
            manifest,
            store: None,
            no_env: false, // apply the EDGEZERO__* overlay
            yes: false,
            older_than: None,
            ..ConfigGcArgs::default()
        };
        run_config_gc(&args).expect("the env-derived store must resolve and list");
        let log = fs::read_to_string(&oplog).unwrap_or_default();
        assert!(
            log.contains("--store-id=store-42"),
            "the entry listing must run against the ENV-derived store id: {log}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn config_gc_command_selects_the_manifest_default_store() {
        use edgezero_core::blob_envelope::BlobEnvelope;
        use serde_json::json;

        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest, _) = setup_project(GC_MANIFEST_WITH_STORE_DEFAULT, FIXTURE_APP_CONFIG);
        let live = serde_json::to_string(&BlobEnvelope::new(
            json!({ "greeting": "hi" }),
            "2026-01-01T00:00:00Z".to_owned(),
        ))
        .expect("envelope");
        let entries = json!([
            { "item_key": "app_config", "item_value": live, "created_at": "2026-07-01T00:00:00Z" },
        ])
        .to_string();
        let oplog = dir.path().join("fastly-ops.log");
        let fake = fake_fastly_gc_list(
            r#"[{"name":"manifest_config","id":"store-default"}]"#,
            &entries,
            &oplog,
        );
        let _prepend = PathPrepend::new(fake.path());

        run_config_gc(&ConfigGcArgs {
            adapter: "fastly".to_owned(),
            manifest,
            store: None,
            no_env: false,
            yes: false,
            older_than: None,
            ..ConfigGcArgs::default()
        })
        .expect("manifest store default must be applied");

        let log = fs::read_to_string(&oplog).unwrap_or_default();
        assert!(
            log.contains("--store-id=store-default"),
            "gc must use the adapter-scoped manifest default: {log}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn config_gc_rejects_an_empty_store_selector_before_provider_io() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let _selector = EnvOverride::set("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME", "");
        let (dir, manifest, _) = setup_project(GC_MANIFEST, FIXTURE_APP_CONFIG);
        let oplog = dir.path().join("fastly-ops.log");
        let fake = fake_fastly_gc_list(
            r#"[{"name":"app_config","id":"store-logical"}]"#,
            "[]",
            &oplog,
        );
        let _prepend = PathPrepend::new(fake.path());

        let error = run_config_gc(&ConfigGcArgs {
            adapter: "fastly".to_owned(),
            manifest,
            store: None,
            no_env: false,
            yes: false,
            older_than: None,
            ..ConfigGcArgs::default()
        })
        .expect_err("an explicitly empty store selector must be rejected");

        assert!(
            error.contains("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME"),
            "error must identify the invalid selector without its value: {error}"
        );
        assert!(!oplog.exists(), "provider must not be called: {oplog:?}");
    }

    #[cfg(unix)]
    #[test]
    fn config_gc_no_env_ignores_manifest_and_parent_store_selectors() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let _selector = EnvOverride::set(
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME",
            "parent_config",
        );
        let (dir, manifest, _) = setup_project(GC_MANIFEST_WITH_STORE_DEFAULT, FIXTURE_APP_CONFIG);
        let oplog = dir.path().join("fastly-ops.log");
        let fake = fake_fastly_gc_list(
            r#"[{"name":"app_config","id":"store-logical"}]"#,
            "[]",
            &oplog,
        );
        let _prepend = PathPrepend::new(fake.path());

        run_config_gc(&ConfigGcArgs {
            adapter: "fastly".to_owned(),
            manifest,
            store: None,
            no_env: true,
            yes: false,
            older_than: None,
            ..ConfigGcArgs::default()
        })
        .expect("--no-env must select the logical store");

        let log = fs::read_to_string(&oplog).unwrap_or_default();
        assert!(
            log.contains("--store-id=store-logical"),
            "--no-env must suppress manifest and parent selectors: {log}"
        );
    }

    /// A dry-run (no `--yes`) is allowed without `--older-than`; it fails later,
    /// only because the fixture manifest/adapter is absent — NOT on the
    /// threshold gate. (Proves the gate does not fire for a dry-run.)
    #[test]
    fn config_gc_dry_run_allows_missing_older_than() {
        let args = ConfigGcArgs {
            adapter: "fastly".to_owned(),
            manifest: PathBuf::from("does-not-exist.toml"),
            yes: false,
            older_than: None,
            ..ConfigGcArgs::default()
        };
        let err = run_config_gc(&args).expect_err("no manifest here");
        assert!(
            !err.contains("requires an explicit"),
            "the threshold gate must not fire for a dry-run: {err}"
        );
    }

    // ---------- shared fixtures ----------

    const FIXTURE_APP_CONFIG: &str = r#"
api_token = "demo_api_token"
greeting = "hello"
vault = "default"

[service]
timeout_ms = 1500
"#;

    const VALID_APP_CONFIG: &str = r#"
api_token = "demo_api_token"
greeting = "hello"
"#;

    const VALID_MANIFEST: &str = r#"
[app]
name = "demo-app"
entry = "crates/demo-app-core"

[adapters.axum.adapter]
crate = "crates/demo-app-adapter-axum"

[adapters.axum.commands]
build = "cargo build"
deploy = "echo deploy"
serve = "cargo run"

[stores.secrets]
ids = ["default"]
"#;

    /// `[stores.config]` is required for push; the validate
    /// fixtures don't declare it. This fixture is push-shaped: axum
    /// adapter + a single config store id + a secrets section so
    /// the typed flow's `#[secret]` checks pass.
    const PUSH_MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-app-adapter-axum"

[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;

    const VALID_SPIN_TOML: &str = r#"
spin_manifest_version = 2

[application]
name = "demo-app"
version = "0.1.0"

[[trigger.http]]
route = "/..."
component = "demo"

[component.demo]
source = "target/wasm32-wasip2/release/demo.wasm"
"#;

    /// `AppDemoConfig`-shaped fixture: `greeting` + `api_token` (a
    /// `#[secret]`) + `vault` (a `#[secret(store_ref)]`) + nested
    /// `service`. Fields are read through Serialize (typed-push
    /// tests) and validator (`#[validate(...)]`), which is why this
    /// no longer needs a `dead_code` allow.
    #[derive(Debug, Deserialize, Serialize, Validate)]
    #[serde(deny_unknown_fields)]
    struct FixtureConfig {
        api_token: String,
        #[validate(length(min = 1_u64))]
        greeting: String,
        #[validate(nested)]
        service: FixtureServiceConfig,
        vault: String,
    }

    #[derive(Debug, Deserialize, Serialize, Validate)]
    #[serde(deny_unknown_fields)]
    struct FixtureServiceConfig {
        #[validate(range(min = 100_u32, max = 60_000_u32))]
        timeout_ms: u32,
    }

    impl AppConfigMeta for FixtureConfig {
        fn secret_fields() -> Vec<SecretField> {
            vec![
                SecretField {
                    kind: SecretKind::KeyInDefault,
                    path: vec![SecretPathSegment::Field(Cow::Borrowed("api_token"))],
                    optional: false,
                },
                SecretField {
                    kind: SecretKind::StoreRef,
                    path: vec![SecretPathSegment::Field(Cow::Borrowed("vault"))],
                    optional: false,
                },
            ]
        }
    }

    fn setup_project(manifest: &str, app_config: &str) -> (TempDir, PathBuf, PathBuf) {
        let dir = TempDir::new().expect("temp dir");
        let manifest_path = dir.path().join("edgezero.toml");
        let app_config_path = dir.path().join("demo-app.toml");
        fs::write(&manifest_path, manifest).expect("write manifest");
        fs::write(&app_config_path, app_config).expect("write app config");
        (dir, manifest_path, app_config_path)
    }

    fn args_for(manifest: &Path) -> ConfigValidateArgs {
        ConfigValidateArgs {
            app_config: None,
            format: OutputFormat::Text,
            adapter: None,
            store_bindings: None,
            manifest: manifest.to_path_buf(),
            no_env: true, // tests don't want env leakage
            strict: false,
        }
    }

    fn push_args(manifest: &Path, adapter: &str) -> ConfigPushArgs {
        ConfigPushArgs {
            adapter: adapter.to_owned(),
            app_config: None,
            store_bindings: None,
            dry_run: false,
            key: None,
            local: false,
            manifest: manifest.to_path_buf(),
            runtime_config: None,
            store: None,
            no_diff: false,
            no_env: true,
            staging: false,
            yes: false,
        }
    }

    #[test]
    fn runtime_config_adapter_validation_precedes_file_access() {
        let dir = TempDir::new().expect("temp dir");
        let manifest = dir.path().join("missing-manifest.toml");
        for adapter in [
            "axum",
            "AxUm",
            "cloudflare",
            "Cloudflare",
            "fastly",
            "FASTLY",
            "spn",
            "spin",
            "SpIn",
        ] {
            for explicit in [false, true] {
                for local in [false, true] {
                    let runtime_config = explicit.then(|| dir.path().join("missing-runtime.toml"));
                    let mut push = push_args(&manifest, adapter);
                    push.runtime_config = runtime_config.clone();
                    push.app_config = Some(dir.path().join("missing-app.toml"));
                    push.local = local;
                    for dry_run in [false, true] {
                        push.dry_run = dry_run;
                        let error = run_config_push_typed::<FixtureConfig>(&push)
                            .expect_err("missing files or invalid adapter option must fail");
                        assert_runtime_config_validation(&error, adapter, explicit);
                    }
                    let diff = ConfigDiffArgs {
                        adapter: adapter.to_owned(),
                        manifest: manifest.clone(),
                        app_config: push.app_config.clone(),
                        runtime_config,
                        local,
                        ..ConfigDiffArgs::default()
                    };
                    let error = run_config_diff_typed::<FixtureConfig>(&diff)
                        .expect_err("missing files or invalid adapter option must fail");
                    assert_runtime_config_validation(&error, adapter, explicit);
                }
            }
        }
    }

    fn assert_runtime_config_validation(error: &str, adapter: &str, explicit: bool) {
        if explicit && !adapter.eq_ignore_ascii_case("spin") {
            let expected = format!(
                "--runtime-config is only supported with --adapter spin (got `--adapter {adapter}`)"
            );
            assert!(error == expected, "unexpected runtime-config diagnostic");
        } else {
            assert!(
                (error.starts_with("failed to load ") || error.starts_with("inspect "))
                    && error.contains("missing-manifest.toml"),
                "expected normal manifest loading diagnostic"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn runtime_config_rejection_precedes_provider_activity() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        for adapter in ["axum", "cloudflare", "fastly"] {
            let (dir, manifest, _) =
                setup_project(&PUSH_MANIFEST.replace("axum", adapter), FIXTURE_APP_CONFIG);
            let oplog = dir.path().join("provider-ops.log");
            let fake = fake_fastly_logging(&oplog);
            // All provider executables fail and record calls; never invoke a real CLI.
            for name in ["wrangler", "spin"] {
                fs::copy(fake.path().join("fastly"), fake.path().join(name))
                    .expect("copy fake CLI");
            }
            let _prepend = PathPrepend::new(fake.path());
            let runtime = dir.path().join("runtime-config.toml");
            fs::write(&runtime, "invalid runtime TOML [").expect("write runtime config");
            let mut push = push_args(&manifest, adapter);
            push.runtime_config = Some(runtime.clone());
            push.yes = true;
            let error = run_config_push_typed::<FixtureConfig>(&push).expect_err("reject push");
            assert_runtime_config_validation(&error, adapter, true);
            let diff = ConfigDiffArgs {
                adapter: adapter.to_owned(),
                manifest,
                runtime_config: Some(runtime.clone()),
                no_env: true,
                ..ConfigDiffArgs::default()
            };
            let diff_error =
                run_config_diff_typed::<FixtureConfig>(&diff).expect_err("reject diff");
            assert_runtime_config_validation(&diff_error, adapter, true);
            assert_eq!(
                run_config_push_typed_with_hooks(&push, &RejectHook::Source, None).unwrap_err(),
                error
            );
            assert_eq!(
                run_config_diff_typed_with_hooks(&diff, &RejectHook::Source).unwrap_err(),
                diff_error
            );
            assert!(!oplog.exists(), "must reject before any provider shell-out");
            assert!(
                !dir.path().join(".edgezero").exists(),
                "must not write local provider state"
            );
            assert_eq!(
                fs::read_to_string(runtime).expect("runtime config"),
                "invalid runtime TOML ["
            );
        }
    }

    #[test]
    fn spin_runtime_config_paths_survive_typed_push_and_diff() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let spin_manifest = PUSH_MANIFEST.replace("axum", "spin").replace(
            "crate = \"crates/demo-app-adapter-spin\"",
            "crate = \"crates/demo-app-adapter-spin\"\nmanifest = \"crates/demo-app-adapter-spin/spin.toml\"",
        );
        for explicit in [false, true] {
            for local in [false, true] {
                let (dir, manifest, app_config) = setup_project(&spin_manifest, FIXTURE_APP_CONFIG);
                let adapter_dir = dir.path().join("crates/demo-app-adapter-spin");
                fs::create_dir_all(&adapter_dir).expect("adapter dir");
                fs::write(adapter_dir.join("spin.toml"), VALID_SPIN_TOML).expect("spin manifest");
                let runtime_dir = if explicit {
                    adapter_dir.join("custom")
                } else {
                    adapter_dir
                };
                fs::create_dir_all(&runtime_dir).expect("runtime dir");
                let runtime = runtime_dir.join("runtime-config.toml");
                fs::write(
                    &runtime,
                    "[key_value_store.app_config]\ntype = \"spin\"\npath = \"config.db\"\n",
                )
                .expect("runtime config");
                let custom_app_config = dir.path().join("payload.toml");
                fs::rename(app_config, &custom_app_config).expect("custom app-config path");
                let mut push = push_args(&manifest, "SpIn");
                push.app_config = Some(custom_app_config.clone());
                push.runtime_config = explicit.then_some(runtime);
                push.local = local;
                push.yes = true;
                run_config_push_typed::<FixtureConfig>(&push)
                    .expect("Spin push accepts runtime settings");
                assert!(
                    runtime_dir.join("config.db").exists(),
                    "SQLite path is relative to runtime config"
                );
                let diff = ConfigDiffArgs {
                    adapter: "SPIN".to_owned(),
                    manifest,
                    app_config: Some(custom_app_config),
                    runtime_config: push.runtime_config,
                    local,
                    no_env: true,
                    exit_code: true,
                    ..ConfigDiffArgs::default()
                };
                assert_eq!(
                    run_config_diff_typed::<FixtureConfig>(&diff)
                        .expect("Spin diff accepts runtime settings")
                        .code,
                    0_i32
                );
            }
        }
    }

    // ---------- raw flow ----------

    #[cfg(feature = "edgezero-adapter-axum")]
    const AWS_BINDINGS_FIXTURE: &str = r#"version = 1
[config.remote]
provider = "aws-appconfig-agent"
default_key = "main"
endpoint = "http://127.0.0.1:2772"
[config.remote.documents.main]
application = "demo-app"
environment = "production"
profile = "envelope"
"#;

    #[cfg(feature = "edgezero-adapter-axum")]
    #[test]
    fn record_bindings_validation_is_structural_without_runtime_preparation() {
        let manifest_text = r#"
[app]
name = "demo-app"
[adapters.axum.adapter]
crate = "crates/demo-axum"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"
[stores.kv]
ids = ["state"]
default = "state"
"#;
        let (dir, manifest, app_config) = setup_project(manifest_text, "not used");
        fs::remove_file(app_config).expect("structural record validation does not load app TOML");
        for (provider, settings) in [
            (
                "aws-dynamodb-records",
                "region='us-east-1'\ntable='record-fixture'\nnamespace='record-fixture'",
            ),
            (
                "celld-records",
                "endpoint='https://unreachable.invalid'\nstore='record-fixture'\n[kv.state.access]\nmode='authenticated'\ntoken_env='ABSENT_RECORD_TOKEN'",
            ),
        ] {
            let path = dir.path().join("record-bindings.toml");
            fs::write(
                &path,
                format!("version=1\n[kv.state]\nprovider='{provider}'\n{settings}"),
            )
            .expect("write explicit record binding");
            let args = ConfigValidateArgs {
                app_config: None,
                adapter: Some("axum".to_owned()),
                store_bindings: Some(path),
                format: OutputFormat::Text,
                manifest: manifest.clone(),
                no_env: false,
                strict: false,
            };
            run_config_validate(&args)
                .expect("record settings validate without tokens, SDKs or service I/O");
        }
    }

    #[cfg(feature = "edgezero-adapter-axum")]
    fn bindings_only_fixture() -> (TempDir, ConfigValidateArgs) {
        let manifest_text = r#"
[app]
name = "demo-app"
[adapters.axum.adapter]
crate = "crates/demo-axum"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"
[stores.config]
ids = ["remote"]
default = "remote"
"#;
        let (dir, manifest, app_config) = setup_project(manifest_text, "not used");
        fs::remove_file(&app_config).expect("remove local config");
        let bindings_path = dir.path().join("bindings.toml");
        fs::write(&bindings_path, AWS_BINDINGS_FIXTURE).expect("write native bindings");
        let args = ConfigValidateArgs {
            app_config: None,
            adapter: Some("axum".to_owned()),
            store_bindings: Some(bindings_path),
            format: OutputFormat::Text,
            manifest,
            no_env: false,
            strict: false,
        };
        (dir, args)
    }

    #[cfg(feature = "edgezero-adapter-axum")]
    #[test]
    fn bindings_only_validation_does_not_require_app_toml() {
        let (_dir, args) = bindings_only_fixture();
        run_config_validate(&args).expect("structural validation does not load app TOML");
        run_config_validate_typed::<FixtureConfig>(&args)
            .expect("typed CLI also skips app TOML in bindings-only mode");
        run_config_validate_typed_with_hooks(&args, &[], &RejectHook::Source)
            .expect("bindings-only mode must not call either app hook");
    }

    #[test]
    fn bindings_only_validation_rejects_app_config_flags() {
        let check = |flag: &str, args: &ConfigValidateArgs| {
            let expected = format!("`{flag}` cannot be used with bindings-only validation");
            assert_eq!(run_config_validate(args).unwrap_err(), expected);
            assert_eq!(
                run_config_validate_typed::<FixtureConfig>(args).unwrap_err(),
                expected
            );
        };
        let mut args = ConfigValidateArgs {
            adapter: Some("axum".to_owned()),
            store_bindings: Some(PathBuf::from("/unused/bindings.toml")),
            ..ConfigValidateArgs::default()
        };
        args.app_config = Some(PathBuf::from("unused.toml"));
        check("--app-config", &args);
        args.app_config = None;
        args.no_env = true;
        check("--no-env", &args);
        args.no_env = false;
        args.strict = true;
        check("--strict", &args);
    }

    #[cfg(feature = "edgezero-adapter-axum")]
    #[test]
    fn push_guard_rejects_only_the_selected_aws_config_id() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let manifest_text = PUSH_MANIFEST.replace(
            "ids = [\"app_config\"]",
            "ids = [\"app_config\", \"remote\"]\ndefault = \"app_config\"",
        );
        let (dir, manifest, app_config) = setup_project(&manifest_text, VALID_APP_CONFIG);
        fs::remove_file(app_config).expect("guard must not require local app TOML");
        let bindings_dir = tempfile::tempdir().expect("bindings directory");
        let bindings = bindings_dir.path().join("bindings.toml");
        fs::write(
            &bindings,
            AWS_BINDINGS_FIXTURE.replace("remote", "app_config"),
        )
        .expect("write bindings");
        let mut args = push_args(&manifest, "axum");
        let ambient_result = {
            let _ambient = EnvOverride::set("EDGEZERO__STORE_BINDINGS_FILE", bindings.as_os_str());
            reject_aws_bound_config_push(&args)
        };
        ambient_result.expect("push never reads ambient bindings");
        args.store_bindings = Some(bindings.clone());
        let error = reject_aws_bound_config_push(&args).expect_err("AWS-bound push is refused");
        assert!(error.contains("does not publish to AWS-bound"));
        for (local, dry_run) in [(false, false), (true, false), (false, true), (true, true)] {
            args.local = local;
            args.dry_run = dry_run;
            let push_error = run_config_push_typed::<FixtureConfig>(&args)
                .expect_err("public typed push refuses AWS before loading app TOML");
            assert!(push_error.contains("does not publish to AWS-bound"));
            assert!(
                !dir.path().join(".edgezero").exists(),
                "refusal performs no local write"
            );
        }

        fs::write(&bindings, AWS_BINDINGS_FIXTURE).expect("write unrelated AWS binding");
        reject_aws_bound_config_push(&args).expect("unrelated declared AWS binding is allowed");
        fs::write(&bindings, AWS_BINDINGS_FIXTURE.replace("remote", "unknown"))
            .expect("write typo");
        reject_aws_bound_config_push(&args)
            .expect_err("undeclared bindings are not a valid push selection");
    }

    #[cfg(feature = "edgezero-adapter-axum")]
    #[test]
    fn bindings_only_validation_and_push_share_structural_errors() {
        use std::io::ErrorKind;
        let _guard = manifest_guard().lock().unwrap();

        let (dir, manifest, app_config) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        fs::remove_file(app_config).expect("neither path needs app TOML for this rejection");
        let bindings = dir.path().join("bindings.toml");
        let mut validate = args_for(&manifest);
        validate.adapter = Some("axum".to_owned());
        validate.no_env = false;
        let mut push = push_args(&manifest, "axum");
        let mut check = |path: &Path, expected: &str| {
            validate.store_bindings = Some(path.to_path_buf());
            push.store_bindings = Some(path.to_path_buf());
            assert_eq!(
                run_config_validate(&validate).expect_err("invalid bindings"),
                expected
            );
            assert_eq!(
                run_config_push_typed::<FixtureConfig>(&push).expect_err("invalid bindings"),
                expected,
            );
            assert!(!dir.path().join(".edgezero").exists());
        };
        check(
            Path::new("relative-bindings.toml"),
            "`--store-bindings` must be an absolute path",
        );
        for path in [bindings.as_path(), dir.path()] {
            check(
                path,
                "failed to load `--store-bindings`: native bindings file unavailable",
            );
        }
        for (input, expected) in [
            (
                "private_input_sentinel = [",
                "failed to load `--store-bindings`: malformed native bindings",
            ),
            (
                "version = 2",
                "failed to load `--store-bindings`: invalid native bindings",
            ),
            (
                AWS_BINDINGS_FIXTURE,
                "invalid native store source selection: undeclared binding",
            ),
        ] {
            fs::write(&bindings, input).expect("write invalid bindings");
            check(&bindings, expected);
        }
        let oversized = NativeBindingsLimits::default()
            .max_file_bytes
            .saturating_add(1);
        fs::write(&bindings, vec![b'x'; oversized]).expect("write oversized bindings");
        check(
            &bindings,
            "failed to load `--store-bindings`: native bindings size limit",
        );
        fs::write(&bindings, "version = 1\n").expect("restore valid bindings");
        fs::remove_file(&manifest).expect("remove manifest");
        check(
            &bindings,
            &format!(
                "failed to load application manifest {}: {}",
                manifest.display(),
                ErrorKind::NotFound,
            ),
        );
        fs::write(&manifest, "private_manifest_sentinel = [").expect("write malformed manifest");
        check(
            &bindings,
            &format!(
                "failed to load application manifest {}: {}",
                manifest.display(),
                ErrorKind::InvalidData,
            ),
        );
    }

    #[cfg(feature = "edgezero-adapter-axum")]
    const CELLD_BINDINGS_FIXTURE: &str = r#"version = 1
[kv.state]
provider = "celld-kv"
endpoint = "https://127.0.0.1:7780"
store = "checkout-state"
[kv.state.access]
mode = "authenticated"
token_env = "CELLD_TEST_TOKEN_MUST_NOT_BE_RESOLVED"
"#;

    #[cfg(feature = "edgezero-adapter-axum")]
    const CELLD_MANIFEST_STORES: &str = "[stores.kv]\nids = [\"state\"]\ndefault = \"state\"\n";

    #[cfg(feature = "edgezero-adapter-axum")]
    #[test]
    fn celld_bindings_only_validation_does_not_resolve_tokens_features_or_endpoints() {
        use std::io::ErrorKind;
        use std::net::TcpListener;

        let manifest_text = format!("{PUSH_MANIFEST}{CELLD_MANIFEST_STORES}");
        let (dir, manifest, app_config) = setup_project(&manifest_text, VALID_APP_CONFIG);
        fs::remove_file(app_config).expect("structural validation needs no local app config");
        let listener = TcpListener::bind("127.0.0.1:0").expect("probe sentinel");
        listener
            .set_nonblocking(true)
            .expect("nonblocking sentinel");
        let endpoint = format!(
            "https://{}",
            listener.local_addr().expect("sentinel address")
        );
        let bindings = dir.path().join("celld.toml");
        fs::write(
            &bindings,
            CELLD_BINDINGS_FIXTURE.replace("https://127.0.0.1:7780", &endpoint),
        )
        .expect("write celld bindings");
        let mut args = args_for(&manifest);
        args.adapter = Some("axum".to_owned());
        args.store_bindings = Some(bindings);
        args.no_env = false;
        run_config_validate(&args).expect("valid structure has unknown target availability");
        assert!(matches!(listener.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock));
        assert!(!dir.path().join(".edgezero").exists());
    }

    #[cfg(feature = "edgezero-adapter-axum")]
    #[test]
    fn celld_validation_and_push_share_strict_structural_rejection() {
        let _guard = manifest_guard().lock().unwrap();
        let manifest_text = format!("{PUSH_MANIFEST}{CELLD_MANIFEST_STORES}");
        let (dir, manifest, app_config) = setup_project(&manifest_text, FIXTURE_APP_CONFIG);
        fs::remove_file(app_config).expect("structural errors need no app TOML");
        let bindings = dir.path().join("celld.toml");
        let mut validate = args_for(&manifest);
        validate.adapter = Some("axum".to_owned());
        validate.store_bindings = Some(bindings.clone());
        validate.no_env = false;
        let mut push = push_args(&manifest, "axum");
        push.store_bindings = Some(bindings.clone());
        for input in [
            CELLD_BINDINGS_FIXTURE.replace("[kv.state]", "[kv.undeclared]"),
            CELLD_BINDINGS_FIXTURE.replace("celld-kv", "celld-secret"),
            CELLD_BINDINGS_FIXTURE
                .replace("[kv.state]", "[config.app_config]")
                .replace("celld-kv", "celld-config"),
            CELLD_BINDINGS_FIXTURE.replace("checkout-state", "bad/store"),
            format!("{CELLD_BINDINGS_FIXTURE}\n[limits]"),
        ] {
            fs::write(&bindings, input).expect("invalid document");
            let validation = run_config_validate(&validate).expect_err("invalid bindings");
            assert_eq!(
                run_config_push_typed::<FixtureConfig>(&push).expect_err("invalid push bindings"),
                validation
            );
            assert!(!dir.path().join(".edgezero").exists());
        }
    }

    #[test]
    fn missing_config_push_manifest_has_no_filesystem_side_effects() {
        let _guard = manifest_guard().lock().unwrap();
        for existing_parent in [false, true] {
            for local in [false, true] {
                for dry_run in [false, true] {
                    let project = TempDir::new().unwrap();
                    let parent = project.path().join("typo");
                    if existing_parent {
                        fs::create_dir_all(&parent).unwrap();
                    }
                    let mut args = push_args(&parent.join("edgezero.toml"), "axum");
                    args.local = local;
                    args.dry_run = dry_run;
                    args.yes = true;
                    args.no_diff = true;
                    run_config_push_typed::<FixtureConfig>(&args)
                        .expect_err("a missing input manifest must fail before mutation");
                    assert!(
                        !parent.join(".edgezero").exists(),
                        "created a lock directory: local={local}, dry_run={dry_run}"
                    );
                    assert_eq!(parent.exists(), existing_parent);
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn config_push_rejects_a_manifest_linked_from_another_directory() {
        use std::os::unix::fs::symlink;
        let _guard = manifest_guard().lock().unwrap();
        let project = TempDir::new().unwrap();
        let (app, other) = (project.path().join("app"), project.path().join("other"));
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(app.join("edgezero.toml"), VALID_MANIFEST).unwrap();
        let link = other.join("edgezero.toml");
        symlink("../app/edgezero.toml", &link).unwrap();
        let mut args = push_args(&link, "axum");
        args.local = true;
        args.yes = true;
        args.no_diff = true;
        let error = run_config_push_typed::<FixtureConfig>(&args)
            .expect_err("a cross-directory manifest link must be refused");
        assert!(error.contains("another directory"), "{error}");
        assert!(!other.join(".edgezero").exists());
    }

    #[test]
    fn raw_validates_a_well_formed_project() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let (_dir, manifest, _) = setup_project(VALID_MANIFEST, VALID_APP_CONFIG);
        run_config_validate(&args_for(&manifest)).expect("valid project passes");
    }

    #[test]
    fn config_validation_rejects_options_owned_by_another_adapter() {
        let _guard = manifest_guard().lock().unwrap();
        for setting in ["cloud = false", "allowed_outbound_hosts = []"] {
            let raw = VALID_MANIFEST.replace(
                "[adapters.axum.adapter]",
                &format!("[adapters.axum.adapter]\n{setting}"),
            );
            let (_project, manifest, _) = setup_project(&raw, FIXTURE_APP_CONFIG);
            let args = args_for(&manifest);
            for error in [
                run_config_validate(&args).expect_err("raw validation rejects wrong ownership"),
                run_config_validate_typed::<FixtureConfig>(&args)
                    .expect_err("typed validation rejects wrong ownership"),
            ] {
                assert!(error.contains("not owned"), "{error}");
            }
        }
    }

    #[test]
    fn resolve_config_key_covers_key_and_staging_combinations() {
        let defaults = EnvConfig::default();
        let production_default = defaults.store_key("config", "app_config");
        // Production: the logical id, or an explicit --key verbatim.
        assert_eq!(
            resolve_config_key(None, &production_default, false).unwrap(),
            "app_config"
        );
        assert_eq!(
            resolve_config_key(Some("custom"), &production_default, false).unwrap(),
            "custom"
        );
        let selected =
            EnvConfig::from_vars([("EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY", "app_config")]);
        let selected_production_key = selected.store_key("config", "app_config");
        assert_eq!(
            resolve_config_key(None, &selected_production_key, false).unwrap(),
            selected_production_key,
            "production push and runtime selection must use the same explicit canonical KEY"
        );
        let selected_runtime_key = selected.store_key("config", "app_config");
        assert_eq!(
            resolve_config_key(None, &selected_runtime_key, true).unwrap(),
            selected_runtime_key,
            "staging push and runtime must select the same explicit canonical KEY"
        );

        // --key + --staging is refused because only the canonical environment KEY
        // can guarantee that the pushed entry is the one the deployed runtime
        // reads.
        let err = resolve_config_key(Some("custom"), &selected_runtime_key, true)
            .expect_err("--key with --staging must be rejected");
        assert!(
            err.contains("--staging")
                && err.contains("EDGEZERO__STORES__CONFIG__<ID>__KEY")
                && !err.contains("selector store"),
            "the error must explain canonical runtime-key selection without legacy selectors: {err}"
        );
    }

    #[test]
    fn config_target_rejects_present_invalid_selectors_before_fallback() {
        for (setting, value) in [("NAME", ""), ("NAME", "bad\nname"), ("KEY", "   ")] {
            let variable = format!("EDGEZERO__STORES__CONFIG__APP_CONFIG__{setting}");
            let env = EnvConfig::from_vars([(variable.as_str(), value)]);
            let error = resolve_config_store_and_key(
                &FIXED_CONFIG_KEY_ADAPTER,
                &env,
                "app_config",
                None,
                false,
                false,
            )
            .expect_err("present invalid selectors must fail instead of falling back");
            assert!(
                error.contains(&variable),
                "error must name {variable}: {error}"
            );
            assert!(
                value.is_empty() || !error.contains(value),
                "error must redact the invalid value: {error}"
            );
        }
    }

    #[test]
    fn config_target_validates_the_final_key_after_cli_precedence() {
        let env = EnvConfig::default();
        let (store, key) = resolve_config_store_and_key(
            &FIXED_CONFIG_KEY_ADAPTER,
            &env,
            "app_config",
            None,
            false,
            false,
        )
        .expect("the deterministic default is accepted");
        assert_eq!(store, ResolvedStoreId::from_logical("app_config"));
        assert_eq!(key, "app_config");

        let error = resolve_config_store_and_key(
            &FIXED_CONFIG_KEY_ADAPTER,
            &env,
            "app_config",
            Some("custom"),
            false,
            false,
        )
        .expect_err("adapter validation must see the explicit final key");
        assert_eq!(error, "fixed key required");

        let (_, staging_key) = resolve_config_store_and_key(
            &FIXED_CONFIG_KEY_ADAPTER,
            &env,
            "app_config",
            None,
            true,
            false,
        )
        .expect("staging uses the same logical key without target derivation");
        assert_eq!(staging_key, "app_config");

        let staging_env = EnvConfig::from_vars([(
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY",
            "app_config_staging",
        )]);
        let staging_error = resolve_config_store_and_key(
            &FIXED_CONFIG_KEY_ADAPTER,
            &staging_env,
            "app_config",
            None,
            true,
            false,
        )
        .expect_err("target-specific keys must not change runtime behavior");
        assert_eq!(staging_error, "fixed key required");
    }

    #[test]
    fn manifest_defaults_and_parent_select_the_same_store_and_key_as_deploy() {
        let manifest = ManifestLoader::load_from_str(
            r#"
[app]
name = "demo-app"

[[environment.variables]]
name = "CONFIG_NAME"
env = "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME"
value = "manifest-name"
adapters = ["fastly"]

[[environment.variables]]
name = "CONFIG_KEY"
env = "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY"
value = "manifest-key"
adapters = ["fastly"]

[[environment.variables]]
name = "OTHER_ADAPTER"
env = "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME"
value = "must-not-apply"
adapters = ["cloudflare"]

[adapters.fastly.adapter]
crate = "crates/demo-app-adapter-fastly"

[stores.config]
ids = ["app_config"]
"#,
        );
        let defaults = effective_manifest_environment(
            manifest.manifest(),
            "fastly",
            iter::empty::<(&str, &str)>(),
        );
        assert_eq!(defaults.store_name("config", "app_config"), "manifest-name");
        assert_eq!(defaults.store_key("config", "app_config"), "manifest-key");

        let parent = effective_manifest_environment(
            manifest.manifest(),
            "fastly",
            [
                ("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME", "parent-name"),
                ("EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY", "parent-key"),
            ],
        );
        assert_eq!(parent.store_name("config", "app_config"), "parent-name");
        assert_eq!(parent.store_key("config", "app_config"), "parent-key");

        let no_key = ManifestLoader::load_from_str(
            r#"
[app]
name = "demo-app"

[[environment.variables]]
name = "CONFIG_NAME"
env = "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME"
value = "manifest-name"
adapters = ["fastly"]

[adapters.fastly.adapter]
crate = "crates/demo-app-adapter-fastly"

[stores.config]
ids = ["app_config"]
"#,
        );
        let staging_without_key = effective_manifest_environment(
            no_key.manifest(),
            "fastly",
            iter::empty::<(&str, &str)>(),
        );
        assert_eq!(
            staging_without_key.store_key("config", "app_config"),
            "app_config"
        );
    }

    #[test]
    fn raw_errors_on_unknown_manifest_path() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let dir = TempDir::new().expect("temp dir");
        let bogus = dir.path().join("nope.toml");
        let err = run_config_validate(&args_for(&bogus)).expect_err("missing manifest must error");
        assert!(err.contains("nope.toml"), "error names the path: {err}");
    }

    #[test]
    fn raw_errors_on_bad_app_config_toml() {
        let (_dir, manifest, app_config) = setup_project(VALID_MANIFEST, "{not toml");
        let err = run_config_validate(&args_for(&manifest)).expect_err("bad toml must error");
        assert!(
            err.contains(&app_config.display().to_string()),
            "error names the bad file: {err}"
        );
    }

    #[test]
    fn raw_rejects_absolute_adapter_manifest_path_before_adapter_validators_run() {
        // Validation must check path safety before calling
        // `adapter.validate_adapter_manifest(manifest_root, path, ...)`
        // without first running `assert_provision_paths_safe`.
        // Spin's validator then reads
        // `manifest_root.join(adapter_manifest_path)` — an operator
        // who poisoned the manifest string with an absolute path
        // like `/etc/spin.toml` would surface that file's contents
        // as a validation error message. The path-safety guard now
        // fires per-adapter INSIDE `run_adapter_shared_checks`,
        // covering validate as well as push/diff.
        let _lock = manifest_guard().lock().expect("manifest guard");
        let manifest = r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "/etc/spin.toml"

[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"
"#;
        let (_dir, manifest_path, _) = setup_project(manifest, VALID_APP_CONFIG);
        let err = run_config_validate(&args_for(&manifest_path)).expect_err(
            "absolute [adapters.spin.adapter].manifest must be rejected before dispatch",
        );
        assert!(
            err.contains("must be a project-relative path"),
            "path-safety guard must fire before adapter.validate_adapter_manifest: {err}"
        );
    }

    #[test]
    fn raw_rejects_parent_traversal_adapter_manifest_before_adapter_validators_run() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let manifest = r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "../../../outside/spin.toml"

[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"
"#;
        let (_dir, manifest_path, _) = setup_project(manifest, VALID_APP_CONFIG);
        let err = run_config_validate(&args_for(&manifest_path))
            .expect_err("`..` traversal in manifest must be rejected before dispatch");
        assert!(
            err.contains("must not contain `..` traversal"),
            "path-safety guard must fire before adapter.validate_adapter_manifest: {err}"
        );
    }

    #[test]
    fn raw_errors_when_manifest_app_name_missing() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let manifest = r#"
[adapters.axum.adapter]
crate = "crates/demo"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"
"#;
        let (_dir, manifest_path, _) = setup_project(manifest, VALID_APP_CONFIG);
        let err = run_config_validate(&args_for(&manifest_path))
            .expect_err("missing [app].name must error");
        assert!(
            err.contains("`[app].name`"),
            "error names the missing field: {err}"
        );
    }

    // ---------- typed flow ----------

    fn setup_local_project(config: &str) -> (TempDir, PathBuf, PathBuf) {
        let manifest = PUSH_MANIFEST.replace(
            "[adapters.axum.adapter]",
            "[adapters.axum.adapter]\nmanifest = \"crates/demo-app-adapter-axum/axum.toml\"",
        );
        setup_project(&manifest, config)
    }

    #[test]
    fn typed_push_checks_finite_floats_after_environment_overrides() {
        #[derive(Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
        struct FloatConfig {
            ratio: f64,
        }

        let _lock = manifest_guard().lock().unwrap();
        let (dir, manifest, _) = setup_local_project("ratio = nan\n");
        let _overlay = EnvOverride::set("DEMO_APP__RATIO", "2.5");
        let mut push = push_args(&manifest, "axum");
        push.local = true;
        push.yes = true;
        let store = dir.path().join(".edgezero/local-config-app_config.json");

        // With --no-env the source NaN is still the effective value.
        let error = run_config_push_typed::<FloatConfig>(&push).unwrap_err();
        assert!(error.contains("non-finite f64"));
        assert!(!store.exists());

        push.no_env = false;
        run_config_push_typed::<FloatConfig>(&push)
            .map_err(|_error| "finite override must be accepted")
            .unwrap();
        let entries: BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(store).unwrap()).unwrap();
        let envelope: BlobEnvelope = serde_json::from_str(&entries["app_config"]).unwrap();
        envelope.verify().unwrap();
        assert_eq!(envelope.data["ratio"], 2.5_f64);
    }

    struct ReplacingHook<'fixture> {
        command: TypedConfigCommand,
        path: &'fixture Path,
        targets: &'fixture [String],
        no_env: bool,
        strict: bool,
        seen: RefCell<Vec<&'static str>>,
    }

    impl ReplacingHook<'_> {
        fn check(&self, source: &TypedConfigSourceContext<'_>) {
            assert_eq!(source.path, self.path);
            assert_eq!(source.raw_bytes, FIXTURE_APP_CONFIG.as_bytes());
            assert_eq!(source.app_name, "demo-app");
            assert_eq!(source.app_environment_prefix, "DEMO_APP__");
            assert_eq!(source.command, self.command);
            assert_eq!(source.adapters, self.targets);
            assert_eq!(source.no_env, self.no_env);
            assert_eq!(source.strict, self.strict);
        }
    }

    impl TypedConfigHooks<FixtureConfig> for ReplacingHook<'_> {
        fn validate_source(&self, source: &TypedConfigSourceContext<'_>) -> Result<(), String> {
            self.check(source);
            self.seen.borrow_mut().push("source");
            // Simulate another process replacing the file after the only read.
            fs::write(source.path, "invalid replacement").map_err(|err| err.to_string())
        }

        fn validate_command(
            &self,
            ctx: &TypedConfigCommandContext<'_, FixtureConfig>,
        ) -> Result<(), String> {
            self.check(&ctx.source);
            self.seen.borrow_mut().push("command");
            let expected = if self.no_env { "hello" } else { "overlaid" };
            if ctx.config.greeting != expected {
                return Err("unexpected effective greeting".to_owned());
            }
            Ok(())
        }
    }

    #[test]
    fn typed_config_hooks_validate_explicit_source_and_application_targets() {
        let _lock = manifest_guard().lock().unwrap();
        let (dir, manifest, default_path) = setup_project(VALID_MANIFEST, "wrong file");
        let path = dir.path().join("operator.toml");
        let _overlay = EnvOverride::set("DEMO_APP__GREETING", "overlaid");
        let mut args = args_for(&manifest);
        args.app_config = Some(path.clone());
        args.strict = true;
        for targets in [vec![], vec!["axum".to_owned(), "spin".to_owned()]] {
            fs::write(&path, FIXTURE_APP_CONFIG).unwrap();
            let hook = ReplacingHook {
                command: TypedConfigCommand::Validate,
                path: &path,
                targets: &targets,
                no_env: true,
                strict: true,
                seen: RefCell::default(),
            };
            run_config_validate_typed_with_hooks(&args, &targets, &hook).unwrap();
            assert_eq!(*hook.seen.borrow(), ["source", "command"]);
        }
        assert_eq!(fs::read_to_string(default_path).unwrap(), "wrong file");
    }

    #[test]
    fn typed_config_hooks_push_and_diff_share_the_validated_value_despite_replacement() {
        let _lock = manifest_guard().lock().unwrap();
        let (dir, manifest, path) = setup_local_project(FIXTURE_APP_CONFIG);
        let _overlay = EnvOverride::set("DEMO_APP__GREETING", "overlaid");
        let hook = ReplacingHook {
            command: TypedConfigCommand::Push,
            path: &path,
            targets: &["axum".to_owned()],
            no_env: false,
            strict: true,
            seen: RefCell::default(),
        };
        // Hooks must get the canonical adapter name, not the operator's spelling.
        let mut push = push_args(&manifest, "AxUm");
        push.local = true;
        push.yes = true;
        push.no_env = false;
        let store = dir.path().join(".edgezero/local-config-app_config.json");
        let mut events = edgezero_adapter::EventConfigProjection {
            store_alias: "app_config",
            project: |data| Err(format!("projected {}", data["greeting"])),
        };
        assert_eq!(
            run_config_push_typed_with_hooks(&push, &hook, Some(events)).unwrap_err(),
            "projected \"overlaid\""
        );
        assert_eq!(*hook.seen.borrow(), ["source", "command"]);
        assert!(!store.exists());

        fs::write(&path, FIXTURE_APP_CONFIG).unwrap();
        events.project = |_| Ok(Vec::new());
        run_config_push_typed_with_hooks(&push, &hook, Some(events)).unwrap();
        assert_eq!(
            *hook.seen.borrow(),
            ["source", "command", "source", "command"]
        );

        let saved = fs::read(&store).unwrap();
        let entries: BTreeMap<String, String> = serde_json::from_slice(&saved).unwrap();
        let envelope: BlobEnvelope = serde_json::from_str(&entries["app_config"]).unwrap();
        envelope.verify().unwrap();
        assert_eq!(envelope.data["greeting"], "overlaid");
        assert_eq!(envelope.data["api_token"], "demo_api_token");

        fs::write(&path, FIXTURE_APP_CONFIG).unwrap();
        let diff = ConfigDiffArgs {
            adapter: "AXUM".to_owned(),
            exit_code: true,
            local: true,
            manifest,
            no_env: false,
            ..ConfigDiffArgs::default()
        };
        let diff_hook = ReplacingHook {
            command: TypedConfigCommand::Diff,
            strict: false,
            seen: RefCell::default(),
            ..hook
        };
        let exit = run_config_diff_typed_with_hooks(&diff, &diff_hook).unwrap();
        assert_eq!(exit.code, 0_i32, "must match the verified push");
        assert_eq!(*diff_hook.seen.borrow(), ["source", "command"]);
        assert_eq!(fs::read(store).unwrap(), saved);
    }

    #[test]
    fn typed_config_hooks_validate_json() {
        use std::process::Command;

        const CHILD: &str = "EDGEZERO_TYPED_VALIDATE_CASE";
        if let Ok(case) = env::var(CHILD) {
            crate::init_cli_logger();
            let (_dir, mut args) = match case.as_str() {
                #[cfg(feature = "edgezero-adapter-axum")]
                "bindings" => bindings_only_fixture(),
                _ => {
                    let (dir, manifest, _) = setup_project(VALID_MANIFEST, FIXTURE_APP_CONFIG);
                    let mut args = args_for(&manifest);
                    args.strict = true;
                    (dir, args)
                }
            };
            args.format = OutputFormat::Json;
            // Delimit actual command stdout inside libtest. Both markers must
            // reach stdout, while the validation summary must go to stderr.
            log::info!("begin validate");
            let result = match case.as_str() {
                "legacy" => run_config_validate_typed::<FixtureConfig>(&args),
                "success" => run_config_validate_typed_with_hooks::<FixtureConfig>(
                    &args,
                    &[],
                    &NoopTypedConfigHooks,
                ),
                "command" => run_config_validate_typed_with_hooks(&args, &[], &RejectHook::Command),
                "bindings" | "source" => {
                    run_config_validate_typed_with_hooks(&args, &[], &RejectHook::Source)
                }
                _ => panic!("unexpected validation case"),
            };
            log::info!("end validate");
            assert_eq!(
                result.is_ok(),
                matches!(case.as_str(), "legacy" | "success" | "bindings")
            );
            return;
        }

        let _lock = manifest_guard().lock().unwrap();
        for (case, rejection) in [
            #[cfg(feature = "edgezero-adapter-axum")]
            ("bindings", None),
            ("legacy", None),
            ("success", None),
            ("source", Some(SOURCE_REJECTED)),
            ("command", Some(COMMAND_REJECTED)),
        ] {
            let output = Command::new(env::current_exe().unwrap())
                .args(["--exact", "config::tests::typed_config_hooks_validate_json"])
                .env(CHILD, case)
                .output()
                .unwrap();
            assert!(output.status.success(), "{case} child failed");
            let stdout = String::from_utf8(output.stdout).unwrap();
            let (_, after_marker) = stdout.split_once("begin validate").unwrap();
            let (body, _) = after_marker.split_once("end validate").unwrap();
            let json: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(json["command"], "config validate");
            assert_eq!(json["schema_version"], 1_u32);
            assert_eq!(json["ok"], rejection.is_none());
            if let Some(message) = rejection {
                assert_eq!(json["result"], serde_json::Value::Null);
                assert_eq!(json["error"]["message"], message);
            } else if case == "bindings" {
                assert_eq!(json["result"]["mode"], "bindings");
                assert_eq!(json["result"]["app_config"], serde_json::Value::Null);
            } else {
                assert_eq!(json["result"]["mode"], "typed");
                assert_eq!(json["result"]["app_name"], "demo-app");
                assert_eq!(json["result"]["strict"], true);
                assert!(
                    String::from_utf8(output.stderr)
                        .unwrap()
                        .contains("config validate (typed)")
                );
            }
        }
    }

    const SOURCE_REJECTED: &str = "application source validation failed: source rejected";
    const COMMAND_REJECTED: &str = "application command validation failed: command rejected";

    enum RejectHook {
        Source,
        Command,
    }

    impl TypedConfigHooks<FixtureConfig> for RejectHook {
        fn validate_source(&self, _: &TypedConfigSourceContext<'_>) -> Result<(), String> {
            match self {
                Self::Source => Err("source rejected".to_owned()),
                Self::Command => Ok(()),
            }
        }

        fn validate_command(
            &self,
            _: &TypedConfigCommandContext<'_, FixtureConfig>,
        ) -> Result<(), String> {
            Err("command rejected".to_owned())
        }
    }

    #[test]
    fn typed_config_hooks_reject_before_parse_overlay_and_local_publication() {
        let _lock = manifest_guard().lock().unwrap();
        let (dir, manifest, path) = setup_local_project("not = [valid");
        let mut push = push_args(&manifest, "axum");
        push.local = true;
        push.yes = true;
        push.no_env = false;
        let store = dir.path().join(".edgezero/local-config-app_config.json");
        let reject = |hook: &RejectHook, expected: &str| {
            assert_eq!(
                run_config_push_typed_with_hooks(&push, hook, None).unwrap_err(),
                expected
            );
            assert!(!store.exists());
        };
        reject(&RejectHook::Source, SOURCE_REJECTED);
        fs::write(&path, [0xff_u8]).unwrap();
        reject(&RejectHook::Source, SOURCE_REJECTED);
        assert!(
            run_config_push_typed::<FixtureConfig>(&push)
                .unwrap_err()
                .contains("valid UTF-8")
        );
        fs::write(path, FIXTURE_APP_CONFIG).unwrap();
        let bad_overlay = EnvOverride::set("DEMO_APP__SERVICE__TIMEOUT_MS", "not-an-integer");
        reject(&RejectHook::Source, SOURCE_REJECTED);
        assert!(
            run_config_push_typed::<FixtureConfig>(&push)
                .unwrap_err()
                .contains("env overlay")
        );
        drop(bad_overlay);

        let bad_store = EnvOverride::set("DEMO_APP__VAULT", "undeclared");
        let error =
            run_config_push_typed_with_hooks(&push, &RejectHook::Command, None).unwrap_err();
        assert!(error.contains("not in [stores.secrets].ids"));
        assert!(!store.exists());
        drop(bad_store);
        reject(&RejectHook::Command, COMMAND_REJECTED);
    }

    #[cfg(unix)]
    #[test]
    fn typed_config_hooks_reject_before_any_fastly_read_or_write() {
        let _lock = manifest_guard().lock().unwrap();
        let (dir, manifest, _) =
            setup_project(&PUSH_MANIFEST.replace("axum", "fastly"), FIXTURE_APP_CONFIG);
        let oplog = dir.path().join("fastly-ops.log");
        let fake = fake_fastly_logging(&oplog);
        let _prepend = PathPrepend::new(fake.path());
        let mut push = push_args(&manifest, "fastly");
        push.yes = true;
        let diff = ConfigDiffArgs {
            adapter: "fastly".to_owned(),
            manifest,
            no_env: true,
            ..ConfigDiffArgs::default()
        };
        let events = edgezero_adapter::EventConfigProjection {
            store_alias: "app_config",
            project: |_| Err("projection must not run".to_owned()),
        };
        for (hook, error) in [
            (RejectHook::Source, SOURCE_REJECTED),
            (RejectHook::Command, COMMAND_REJECTED),
        ] {
            assert_eq!(
                run_config_diff_typed_with_hooks(&diff, &hook).unwrap_err(),
                error
            );
            assert_eq!(
                run_config_push_typed_with_hooks(&push, &hook, Some(events)).unwrap_err(),
                error
            );
            assert!(!oplog.exists(), "rejection must precede provider I/O");
        }
        // Control: with no rejection the same fixture reaches the fake CLI.
        run_config_diff_typed::<FixtureConfig>(&diff).expect_err("fake Fastly refuses");
        assert!(oplog.exists());
    }

    #[test]
    fn typed_validates_a_well_formed_project() {
        let (_dir, manifest, _) = setup_project(VALID_MANIFEST, FIXTURE_APP_CONFIG);
        run_config_validate_typed::<FixtureConfig>(&args_for(&manifest))
            .expect("valid typed project passes");
    }

    #[test]
    fn typed_commands_share_approved_diagnostics_and_redact_validator_values() {
        use edgezero_core::config_diagnostics::{ApprovedDiagnostic, ValidationPathSegment};
        use std::borrow::Cow;
        const RULES: &[ApprovedDiagnostic] = &[ApprovedDiagnostic {
            path: &[ValidationPathSegment::Field("implementation")],
            code: "implementation_unavailable",
            explanation: "Enable feature bidder-x and rebuild both CLI and serving guest.",
        }];
        #[derive(Deserialize, Serialize, edgezero_core::AppConfig)]
        #[app_config(diagnostics = RULES)]
        struct RefusedConfig {
            implementation: String,
        }
        impl Validate for RefusedConfig {
            fn validate(&self) -> Result<(), validator::ValidationErrors> {
                let code = if self.implementation == "unapproved" {
                    "unknown"
                } else {
                    "implementation_unavailable"
                };
                let mut error = validator::ValidationError::new(code);
                error.message = Some(Cow::Borrowed("UNTRUSTED_CUSTOM_MESSAGE_CANARY"));
                error.add_param(Cow::Borrowed("value"), &"REJECTED_URL_SECRET_CANARY");
                let mut errors = validator::ValidationErrors::new();
                errors.add("implementation", error);
                Err(errors)
            }
        }
        for selection in ["bidder-x", "unapproved"] {
            let (dir, manifest, _) =
                setup_project(PUSH_MANIFEST, &format!("implementation = {selection:?}\n"));
            let diff = ConfigDiffArgs {
                adapter: "axum".to_owned(),
                app_config: None,
                exit_code: false,
                format: DiffFormat::Unified,
                key: None,
                local: false,
                manifest: manifest.clone(),
                no_env: true,
                runtime_config: None,
                store: None,
                staging: false,
            };
            let errors = [
                run_config_validate_typed::<RefusedConfig>(&args_for(&manifest))
                    .expect_err("refused validate"),
                run_config_push_typed::<RefusedConfig>(&push_args(&manifest, "axum"))
                    .expect_err("refused push"),
                run_config_diff_typed::<RefusedConfig>(&diff).expect_err("refused diff"),
            ];
            for error in errors {
                assert!(error.contains("validation"));
                assert_eq!(
                    error.contains(
                        "register matching diagnostics with #[app_config(diagnostics = ...)]"
                    ),
                    selection == "unapproved",
                    "matching-registration hint must reflect diagnostic registration"
                );
                assert_eq!(
                    error.contains(RULES[0].explanation),
                    selection == "bidder-x"
                );
                for canary in [
                    "UNTRUSTED_CUSTOM_MESSAGE_CANARY",
                    "REJECTED_URL_SECRET_CANARY",
                ] {
                    assert!(
                        !error.contains(canary),
                        "validator output must omit untrusted messages and rejected values"
                    );
                }
            }
            let state_files: Vec<_> = fs::read_dir(dir.path().join(".edgezero"))
                .expect("read project state")
                .map(|entry| entry.expect("read project state entry").file_name())
                .collect();
            assert_eq!(
                state_files,
                ["provision.lock"],
                "failed validation must leave only the provision lock"
            );
        }
    }

    #[test]
    fn typed_errors_on_validator_rule_failure() {
        use edgezero_core::config_diagnostics::{ApprovedDiagnostic, ValidationPathSegment};
        const RULES: &[ApprovedDiagnostic] = &[ApprovedDiagnostic {
            path: &[
                ValidationPathSegment::Field("service"),
                ValidationPathSegment::Field("timeout_ms"),
            ],
            code: "range",
            explanation: "Set timeout_ms between 100 and 60000.",
        }];
        #[derive(Deserialize)]
        #[serde(transparent)]
        struct RegisteredConfig(FixtureConfig);
        impl Validate for RegisteredConfig {
            fn validate(&self) -> Result<(), validator::ValidationErrors> {
                self.0.validate()
            }
        }
        impl AppConfigMeta for RegisteredConfig {
            fn secret_fields() -> Vec<SecretField> {
                FixtureConfig::secret_fields()
            }
            fn validation_diagnostics() -> &'static [ApprovedDiagnostic] {
                RULES
            }
        }
        let app_config = r#"
api_token = "x"
greeting = "hi"
vault = "default"

[service]
timeout_ms = 50
"#;
        let (_dir, manifest, _) = setup_project(VALID_MANIFEST, app_config);
        let err = run_config_validate_typed::<FixtureConfig>(&args_for(&manifest))
            .expect_err("validator rule must error");
        assert!(
            err.contains("register matching diagnostics with #[app_config(diagnostics = ...)]"),
            "unregistered validator failures must explain diagnostic registration"
        );
        assert!(
            !err.contains("service.timeout_ms"),
            "unregistered validator paths must remain private"
        );

        let approved = run_config_validate_typed::<RegisteredConfig>(&args_for(&manifest))
            .expect_err("registered rule still rejects invalid config");
        assert!(
            approved.contains("service.timeout_ms [range]: Set timeout_ms between 100 and 60000."),
            "registered validator failures must include the approved diagnostic"
        );
        assert!(
            !approved.contains("<redacted>"),
            "approved diagnostics must preserve their registered paths"
        );
        assert!(
            !approved.contains("register matching diagnostics"),
            "registered validator failures must omit the registration hint"
        );
    }

    #[test]
    fn typed_validation_error_cases() {
        struct Case {
            label: &'static str,
            manifest: &'static str,
            app_config: String,
            matches_error: fn(&str) -> bool,
        }

        let manifest_without_secrets = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"
"#;
        for case in [
            Case {
                label: "unknown field",
                manifest: VALID_MANIFEST,
                app_config: format!("extra_unknown = \"rejected\"\n{FIXTURE_APP_CONFIG}"),
                matches_error: |err| {
                    err.contains("extra_unknown") || err.to_lowercase().contains("unknown")
                },
            },
            Case {
                label: "validator rule failure",
                manifest: VALID_MANIFEST,
                app_config: FIXTURE_APP_CONFIG.replace("timeout_ms = 1500", "timeout_ms = 50"),
                matches_error: |err| err.to_lowercase().contains("validation"),
            },
            Case {
                label: "empty secret field",
                manifest: VALID_MANIFEST,
                app_config: FIXTURE_APP_CONFIG.replace("demo_api_token", ""),
                matches_error: |err| err.contains("api_token") && err.contains("non-empty"),
            },
            Case {
                label: "store ref not in ids",
                manifest: VALID_MANIFEST,
                app_config: FIXTURE_APP_CONFIG
                    .replace("vault = \"default\"", "vault = \"missing-id\""),
                matches_error: |err| err.contains("vault") && err.contains("missing-id"),
            },
            Case {
                label: "default secret lacks [stores.secrets]",
                manifest: manifest_without_secrets,
                app_config: FIXTURE_APP_CONFIG.to_owned(),
                matches_error: |err| err.contains("[stores.secrets]"),
            },
        ] {
            let (_dir, manifest, _) = setup_project(case.manifest, &case.app_config);
            let err = run_config_validate_typed::<FixtureConfig>(&args_for(&manifest))
                .expect_err(&format!("{}: typed validation must fail", case.label));
            // Report the case, not the error text: validation errors can carry secret values.
            assert!(
                (case.matches_error)(&err),
                "{}: unexpected typed validation error",
                case.label
            );
        }
    }

    /// Typed validate uses `validate_excluding_secrets`,
    /// so a `#[secret]` field annotated with `length(min = 32)` must NOT
    /// reject a short key name like `"short_key"` (9 bytes).  The runtime
    /// resolves it to the real secret value and runs the full validator there.
    #[test]
    fn validate_typed_skips_secret_field_validators() {
        #[derive(Debug, Deserialize, Serialize, Validate)]
        #[serde(deny_unknown_fields)]
        struct SecretValidatorConfig {
            #[validate(length(min = 32_u64))]
            api_token: String,
            #[validate(length(min = 1_u64))]
            greeting: String,
        }
        impl AppConfigMeta for SecretValidatorConfig {
            fn secret_fields() -> Vec<SecretField> {
                vec![SecretField {
                    kind: SecretKind::KeyInDefault,
                    path: vec![SecretPathSegment::Field(Cow::Borrowed("api_token"))],
                    optional: false,
                }]
            }
        }

        let app_config = r#"
api_token = "short_key"
greeting = "hello"
"#;
        let manifest = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.secrets]
ids = ["default"]
"#;
        let (_dir, manifest_path, _) = setup_project(manifest, app_config);
        // "short_key" is 9 chars — would fail length(min=32) on the old full-validate
        // path but MUST PASS with validate_excluding_secrets.
        run_config_validate_typed::<SecretValidatorConfig>(&args_for(&manifest_path))
            .expect("secret-field validator must be skipped on typed validate");
    }

    // ---------- path-aware nested / array secret reflection ----------

    // Real nested derive: integrations.datadome.server_side_key (KeyInDefault),
    // partners[*].api_key (KeyInDefault).
    #[derive(Debug, Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
    #[serde(deny_unknown_fields)]
    struct DataDome {
        #[secret]
        server_side_key: String,
    }
    #[derive(Debug, Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
    #[serde(deny_unknown_fields)]
    struct Integrations {
        #[app_config(nested)]
        #[validate(nested)]
        datadome: DataDome,
    }
    #[derive(Debug, Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
    #[serde(deny_unknown_fields)]
    struct Partner {
        #[secret]
        api_key: String,
    }
    #[derive(Debug, Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
    #[serde(deny_unknown_fields)]
    struct NestedCliConfig {
        #[app_config(nested)]
        #[validate(nested)]
        integrations: Integrations,
        #[app_config(nested)]
        #[validate(nested)]
        partners: Vec<Partner>,
    }

    const NESTED_MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;

    #[test]
    fn validate_typed_accepts_well_formed_nested_and_array_secrets() {
        let app_config = r#"
[integrations.datadome]
server_side_key = "dd_key"

[[partners]]
api_key = "p0"

[[partners]]
api_key = "p1"
"#;
        let (_dir, manifest_path, _) = setup_project(NESTED_MANIFEST, app_config);
        run_config_validate_typed::<NestedCliConfig>(&args_for(&manifest_path))
            .expect("well-formed nested + array secret config validates");
    }

    #[test]
    fn validate_typed_reports_dotted_path_for_empty_array_secret() {
        // partners[1].api_key is empty -> typed_secret_checks must reject it and
        // name the INDEXED dotted path.
        let app_config = r#"
[integrations.datadome]
server_side_key = "dd_key"

[[partners]]
api_key = "p0"

[[partners]]
api_key = ""
"#;
        let (_dir, manifest_path, _) = setup_project(NESTED_MANIFEST, app_config);
        let err = run_config_validate_typed::<NestedCliConfig>(&args_for(&manifest_path))
            .expect_err("empty array secret must be rejected");
        assert!(
            err.contains("partners[1].api_key"),
            "error names the indexed dotted path: {err}"
        );
    }

    #[test]
    fn validate_typed_rejects_missing_required_nested_leaf_at_deserialize() {
        // A MISSING required nested leaf fails serde DESERIALIZATION
        // before `typed_secret_checks`/`run_adapter_typed_checks` ever run — so
        // this is deserialize-path coverage, NOT proof of the path-aware
        // collector. The direct collector test below covers that.
        let app_config = r#"
[integrations.datadome]

[[partners]]
api_key = "p0"
"#;
        let (_dir, manifest_path, _) = setup_project(NESTED_MANIFEST, app_config);
        let err = run_config_validate_typed::<NestedCliConfig>(&args_for(&manifest_path))
            .expect_err("missing nested leaf must be rejected");
        assert!(
            err.contains("server_side_key"),
            "error names the missing nested leaf: {err}"
        );
    }

    // Direct coverage of the path-aware TOML collector (the new logic).
    // Bypasses `run_config_validate_typed` so deserialization does not preempt
    // it — proves the collector itself resolves array indices and reports the
    // dotted label for a present-but-invalid / missing leaf.
    #[test]
    fn collect_secret_leaves_resolves_array_indices_and_dotted_labels() {
        let raw: Value = toml::from_str(
            r#"
[[partners]]
api_key = "p0"

[[partners]]
api_key = "p1"
"#,
        )
        .expect("toml");

        let field = SecretField {
            kind: SecretKind::KeyInDefault,
            path: vec![
                SecretPathSegment::Field(Cow::Borrowed("partners")),
                SecretPathSegment::ArrayEach,
                SecretPathSegment::Field(Cow::Borrowed("api_key")),
            ],
            optional: false,
        };
        let leaves = collect_secret_leaves(&raw, &field).expect("collect");
        let labels: Vec<&str> = leaves.iter().map(|leaf| leaf.label.as_str()).collect();
        assert_eq!(labels, vec!["partners[0].api_key", "partners[1].api_key"]);
        let values: Vec<&str> = leaves.iter().map(|leaf| leaf.value).collect();
        assert_eq!(values, vec!["p0", "p1"]);
    }

    #[test]
    fn collect_secret_leaves_errors_on_missing_required_leaf_with_dotted_label() {
        let raw: Value = toml::from_str(
            r#"
[integrations.datadome]
other = "x"
"#,
        )
        .expect("toml");

        let field = SecretField {
            kind: SecretKind::KeyInDefault,
            path: vec![
                SecretPathSegment::Field(Cow::Borrowed("integrations")),
                SecretPathSegment::Field(Cow::Borrowed("datadome")),
                SecretPathSegment::Field(Cow::Borrowed("server_side_key")),
            ],
            optional: false,
        };
        let err = collect_secret_leaves(&raw, &field).expect_err("missing required leaf");
        assert!(
            err.contains("integrations.datadome.server_side_key"),
            "collector error names the dotted path: {err}"
        );
    }

    #[test]
    fn collect_secret_leaves_skips_absent_optional_leaf() {
        // An optional (`Option<String>`) secret leaf that's absent from the TOML
        // yields nothing — no error. The parent table exists; only the leaf key
        // is missing.
        let raw: Value = toml::from_str("[integrations.datadome]\nother = \"x\"\n").expect("toml");
        let field = SecretField {
            kind: SecretKind::KeyInDefault,
            path: vec![
                SecretPathSegment::Field(Cow::Borrowed("integrations")),
                SecretPathSegment::Field(Cow::Borrowed("datadome")),
                SecretPathSegment::Field(Cow::Borrowed("webhook_key")),
            ],
            optional: true,
        };
        let leaves = collect_secret_leaves(&raw, &field).expect("absent optional leaf is ok");
        assert!(leaves.is_empty(), "absent optional leaf yields nothing");
    }

    #[test]
    fn collect_secret_leaves_skips_absent_optional_intermediate() {
        let raw: Value = toml::from_str("[integrations]\n").expect("toml");
        let field = SecretField {
            kind: SecretKind::KeyInDefault,
            path: vec![
                SecretPathSegment::Field(Cow::Borrowed("integrations")),
                SecretPathSegment::OptionalField(Cow::Borrowed("datadome")),
                SecretPathSegment::Field(Cow::Borrowed("webhook_key")),
            ],
            optional: true,
        };
        let leaves = collect_secret_leaves(&raw, &field)
            .expect("absent optional intermediate should be skipped");
        assert!(
            leaves.is_empty(),
            "absent optional intermediate yields nothing"
        );
    }

    #[test]
    fn collect_secret_leaves_rejects_scalar_parent_of_optional_intermediate() {
        let raw: Value = toml::from_str("integrations = \"not-a-table\"\n").expect("toml");
        let field = SecretField {
            kind: SecretKind::KeyInDefault,
            path: vec![
                SecretPathSegment::Field(Cow::Borrowed("integrations")),
                SecretPathSegment::OptionalField(Cow::Borrowed("datadome")),
                SecretPathSegment::Field(Cow::Borrowed("webhook_key")),
            ],
            optional: true,
        };

        let err = collect_secret_leaves(&raw, &field)
            .expect_err("a present optional intermediate must have a table parent");
        assert!(
            err.contains("integrations"),
            "collector error names the malformed parent: {err}"
        );
    }

    #[test]
    fn collect_secret_leaves_errors_on_missing_required_intermediate() {
        let raw: Value = toml::from_str("other = \"x\"\n").expect("toml");
        let field = SecretField {
            kind: SecretKind::KeyInDefault,
            path: vec![
                SecretPathSegment::Field(Cow::Borrowed("integrations")),
                SecretPathSegment::Field(Cow::Borrowed("datadome")),
                SecretPathSegment::Field(Cow::Borrowed("webhook_key")),
            ],
            optional: true,
        };
        let err = collect_secret_leaves(&raw, &field).expect_err("missing required intermediate");
        assert!(
            err.contains("integrations"),
            "collector error names the missing intermediate: {err}"
        );
    }

    #[derive(Debug, Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
    #[serde(deny_unknown_fields)]
    struct Vaulted {
        #[secret(store_ref = "vault")]
        token: String,
        #[secret(store_ref)]
        vault: String,
    }
    #[derive(Debug, Deserialize, Serialize, Validate, edgezero_core::AppConfig)]
    #[serde(deny_unknown_fields)]
    struct NamedStoreCliConfig {
        #[app_config(nested)]
        #[validate(nested)]
        vaulted: Vaulted,
    }

    #[test]
    fn validate_typed_accepts_nested_named_store_with_sibling() {
        let manifest = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default", "named"]
default = "default"
"#;
        let app_config = r#"
[vaulted]
token = "tok_key"
vault = "named"
"#;
        let (_dir, manifest_path, _) = setup_project(manifest, app_config);
        run_config_validate_typed::<NamedStoreCliConfig>(&args_for(&manifest_path))
            .expect("nested named-store secret with a declared store validates");
    }

    // ---------- Spin checks ----------

    fn spin_manifest(extra_section: &str) -> String {
        format!(
            r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "spin.toml"

[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.secrets]
ids = ["default"]
{extra_section}
"#
        )
    }

    fn write_spin_toml(dir: &Path, contents: &str) {
        fs::write(dir.join("spin.toml"), contents).expect("write spin.toml");
    }

    #[test]
    fn spin_logical_id_collision_across_kv_and_config_is_rejected() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        // Spin merges KV + Config into one `key_value::Store` per
        // label. Declaring `sessions` under BOTH kinds resolves to
        // one underlying store; the runtime would silently share
        // writes between `kv_store("sessions")` and
        // `config_store("sessions")`. Validator catches.
        let manifest_str = r#"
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
ids = ["sessions"]

[stores.secrets]
ids = ["default"]
"#;
        let (dir, manifest, _) = setup_project(manifest_str, VALID_APP_CONFIG);
        write_spin_toml(dir.path(), VALID_SPIN_TOML);
        let err = run_config_validate(&args_for(&manifest))
            .expect_err("merged-kind id collision must error");
        assert!(
            err.contains("sessions")
                && err.contains("[stores.kv]")
                && err.contains("[stores.config]"),
            "error names the colliding id + both kinds: {err}"
        );
    }

    #[test]
    fn spin_distinct_logical_ids_collide_when_env_overlay_resolves_to_same_platform_label() {
        // Distinct logical ids `sessions` (KV) and `app_config`
        // (Config) BOTH map to the same Spin KV label via the env
        // overlay. The runtime opens one underlying store for both
        // -- silent shared writes. The merged-id check must catch
        // this even though the logical ids differ.
        let manifest_str = r#"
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
        let (dir, manifest, _) = setup_project(manifest_str, VALID_APP_CONFIG);
        write_spin_toml(dir.path(), VALID_SPIN_TOML);

        // Serialise tests that touch process-global env state per
        // `crate::test_support` docs.
        let _lock = manifest_guard().lock().expect("manifest guard");
        // Both stores forced onto the platform label `shared`.
        let _kv_override = EnvOverride::set("EDGEZERO__STORES__KV__SESSIONS__NAME", "shared");
        let _config_override =
            EnvOverride::set("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME", "shared");

        let mut args = args_for(&manifest);
        args.no_env = false; // we WANT the env overlay here
        let err = run_config_validate(&args)
            .expect_err("platform-label collision via env overlay must fail validation");
        assert!(
            err.contains("`shared`")
                && err.contains("[stores.kv].sessions")
                && err.contains("[stores.config].app_config"),
            "error names the resolved platform label + both logical ids: {err}"
        );
    }

    #[test]
    fn spin_distinct_logical_ids_across_kv_and_config_validate_cleanly() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        // Sanity: distinct ids across the merged kinds are fine.
        let manifest_str = r#"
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
        let (dir, manifest, _) = setup_project(manifest_str, VALID_APP_CONFIG);
        write_spin_toml(dir.path(), VALID_SPIN_TOML);
        run_config_validate(&args_for(&manifest))
            .expect("distinct ids across kinds must validate cleanly");
    }

    #[test]
    fn spin_component_discovery_errors_on_zero_components() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let spin_toml = r#"
spin_manifest_version = 2

[application]
name = "demo-app"
version = "0.1.0"
"#;
        let (dir, manifest, _) = setup_project(&spin_manifest(""), VALID_APP_CONFIG);
        write_spin_toml(dir.path(), spin_toml);
        let err =
            run_config_validate(&args_for(&manifest)).expect_err("no [component.*] must error");
        assert!(
            err.contains("no [component.*]"),
            "error explains the absence: {err}"
        );
    }

    #[test]
    fn spin_component_discovery_errors_when_multi_unselected() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let spin_toml = r#"
spin_manifest_version = 2
[application]
name = "demo-app"
version = "0.1.0"
[component.alpha]
source = "a.wasm"
[component.beta]
source = "b.wasm"
"#;
        let (dir, manifest, _) = setup_project(&spin_manifest(""), VALID_APP_CONFIG);
        write_spin_toml(dir.path(), spin_toml);
        let err = run_config_validate(&args_for(&manifest))
            .expect_err("multi-component without selector must error");
        assert!(
            err.contains("alpha") && err.contains("beta") && err.contains("component"),
            "error lists the candidates: {err}"
        );
    }

    #[test]
    fn spin_component_discovery_rejects_bad_selector_against_single_component() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        // `config validate` is a STATIC check and stays strict: a
        // selector that matches no component is reported as the
        // inconsistency it is. (provision's pre-flight passes
        // `allow_component_refresh = true` and renames the sole
        // component instead -- that transition is provision-specific,
        // not part of the static validate contract.)
        let spin_toml = r#"
spin_manifest_version = 2
[application]
name = "demo-app"
version = "0.1.0"
[component.actual]
source = "a.wasm"
"#;
        let manifest_str = r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "spin.toml"
component = "typo"

[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.secrets]
ids = ["default"]
"#;
        let (dir, manifest, _) = setup_project(manifest_str, VALID_APP_CONFIG);
        write_spin_toml(dir.path(), spin_toml);
        let err = run_config_validate(&args_for(&manifest))
            .expect_err("strict config validate must reject a selector mismatch");
        assert!(
            err.contains("typo") && err.contains("actual"),
            "error names both the bad selector and the available id: {err}"
        );
    }

    #[test]
    fn spin_component_discovery_accepts_explicit_selector() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let spin_toml = r#"
spin_manifest_version = 2
[application]
name = "demo-app"
version = "0.1.0"
[component.alpha]
source = "a.wasm"
[component.beta]
source = "b.wasm"
"#;
        let manifest_str = r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "spin.toml"
component = "alpha"

[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.secrets]
ids = ["default"]
"#;
        let (dir, manifest, _) = setup_project(manifest_str, VALID_APP_CONFIG);
        write_spin_toml(dir.path(), spin_toml);
        run_config_validate(&args_for(&manifest))
            .expect("explicit selector matching a declared component passes");
    }

    #[test]
    fn spin_config_secret_collision_ignores_store_ref_values() {
        // Regression: `#[secret(store_ref)]` values are logical
        // store ids (resolved at runtime), not Spin variable names —
        // they must not enter the Spin collision set. Earlier the
        // walker treated every secret_fields() entry as a potential
        // Spin var, so a perfectly valid `vault = "default"` plus a
        // config key whose flattened name happened to be `default`
        // would falsely trip a collision.
        //
        // We exercise the path the typed flow takes when a
        // `store_ref` value coincides with a real config key. The
        // raw flow already tolerated it; the typed flow used to
        // reject and should now pass.

        // Reuse the FixtureConfig shape but allow the extra `default`
        // key via a dedicated struct — the regression is about the
        // Spin walker, not about deserialisation. Items must precede
        // the test-local `let` bindings (clippy::items_after_statements).
        #[derive(Debug, Deserialize, Validate)]
        #[expect(dead_code, reason = "fields are read by serde/validator only")]
        struct StoreRefRegressionConfig {
            api_token: String,
            default: String,
            #[validate(length(min = 1_u64))]
            greeting: String,
            #[validate(nested)]
            service: FixtureServiceConfig,
            vault: String,
        }
        impl AppConfigMeta for StoreRefRegressionConfig {
            fn secret_fields() -> Vec<SecretField> {
                vec![
                    SecretField {
                        kind: SecretKind::KeyInDefault,
                        path: vec![SecretPathSegment::Field(Cow::Borrowed("api_token"))],
                        optional: false,
                    },
                    SecretField {
                        kind: SecretKind::StoreRef,
                        path: vec![SecretPathSegment::Field(Cow::Borrowed("vault"))],
                        optional: false,
                    },
                ]
            }
        }

        let manifest = r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "spin.toml"

[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.secrets]
ids = ["default"]
"#;
        let app_config = r#"
api_token = "demo_api_token"
default = "shared-name"
greeting = "hi"
vault = "default"

[service]
timeout_ms = 1500
"#;
        let (dir, manifest_path, _) = setup_project(manifest, app_config);
        write_spin_toml(dir.path(), VALID_SPIN_TOML);
        run_config_validate_typed::<StoreRefRegressionConfig>(&args_for(&manifest_path))
            .expect("store_ref value coinciding with a config key must not collide");
    }

    // ---------- --strict checks ----------

    #[test]
    fn strict_capability_completeness_rejects_single_adapter_with_multi_ids() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        // Spin's secrets capability is Single — declaring two ids
        // breaks the contract under --strict.
        let manifest = r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "spin.toml"

[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.secrets]
ids = ["alpha", "beta"]
default = "alpha"
"#;
        let (dir, manifest_path, _) = setup_project(manifest, VALID_APP_CONFIG);
        write_spin_toml(dir.path(), VALID_SPIN_TOML);
        let mut args = args_for(&manifest_path);
        args.strict = true;
        let err = run_config_validate(&args)
            .expect_err("Single-capable adapter with multi-id store must error");
        assert!(
            err.contains("spin") && err.contains("Single") && err.contains("secrets"),
            "error names adapter + capability: {err}"
        );
    }

    #[cfg(feature = "edgezero-adapter-axum")]
    #[test]
    fn axum_bindings_validation_rejects_two_implicit_secret_ids_without_blocking_local_push() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let manifest_text = PUSH_MANIFEST.replace(
            "ids = [\"default\"]",
            "ids = [\"default\", \"extra\"]\ndefault = \"default\"",
        );
        let (dir, manifest, _) = setup_project(&manifest_text, FIXTURE_APP_CONFIG);
        let mut args = args_for(&manifest);
        args.strict = true;
        run_config_validate(&args).expect("Axum accepts multiple secret IDs");
        run_config_validate_typed::<FixtureConfig>(&args)
            .expect("typed Axum validation accepts multiple secret IDs");

        let bindings = dir.path().join("bindings.toml");
        fs::write(&bindings, "version = 1\n").expect("write empty bindings");
        args.adapter = Some("axum".to_owned());
        args.store_bindings = Some(bindings.clone());
        args.no_env = false;
        args.strict = false;
        assert_eq!(
            run_config_validate(&args).expect_err("both secret IDs would use the process env"),
            "invalid native store source selection: only one implicit environment-backed secret store is supported"
        );

        let mut push = push_args(&manifest, "axum");
        push.store_bindings = Some(bindings.clone());
        push.yes = true;
        run_config_push_typed::<FixtureConfig>(&push)
            .expect("local push does not decide how the app supplies its secret stores");

        fs::write(
            &bindings,
            r#"version = 1
[secrets.extra]
provider = "aws-secrets-manager"
region = "us-east-1"
[secrets.extra.entries.api_token]
secret_id = "arn:aws:secretsmanager:us-east-1:111122223333:secret:cli-proof-AbCdEf"
"#,
        )
        .expect("write explicit remote secret source");
        run_config_validate(&args).expect("one implicit local and one AWS-backed ID are valid");
        let raw = fs::read_to_string(dir.path().join(".edgezero/local-config-app_config.json"))
            .expect("push wrote the local snapshot");
        let entries: BTreeMap<String, String> = serde_json::from_str(&raw).expect("snapshot map");
        let envelope: BlobEnvelope =
            serde_json::from_str(&entries["app_config"]).expect("complete envelope");
        assert_eq!(envelope.data["greeting"], "hello");
        assert_eq!(envelope.data["api_token"], "demo_api_token");
    }

    #[test]
    fn strict_handler_paths_rejects_malformed_handler() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let manifest = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[[triggers.http]]
id = "root"
path = "/"
methods = ["GET"]
handler = "not_a_path"

[stores.secrets]
ids = ["default"]
"#;
        let (_dir, manifest_path, _) = setup_project(manifest, VALID_APP_CONFIG);
        let mut args = args_for(&manifest_path);
        args.strict = true;
        let err =
            run_config_validate(&args).expect_err("malformed handler must error under --strict");
        assert!(
            err.contains("not_a_path") && err.contains("Rust path"),
            "error names the bad handler: {err}"
        );
    }

    // ---------- helpers ----------

    #[test]
    fn flatten_keys_walks_nested_tables_in_dotted_form() {
        let table: Table = toml::from_str(
            r#"
greeting = "hi"

[service]
timeout_ms = 1500

[service.inner]
deep = true
"#,
        )
        .expect("parse fixture");
        let mut keys = flatten_keys(&table);
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "greeting".to_owned(),
                "service.inner.deep".to_owned(),
                "service.timeout_ms".to_owned(),
            ]
        );
    }

    #[test]
    fn is_valid_handler_path_accepts_rust_path_shape() {
        assert!(is_valid_handler_path("app_demo_core::handlers::root"));
        assert!(is_valid_handler_path("crate::handler"));
        assert!(!is_valid_handler_path("not_a_path"));
        assert!(!is_valid_handler_path(""));
        assert!(!is_valid_handler_path("foo::1bar"));
    }

    // -------------------------------------------------------------------
    // config push (raw + typed)
    // -------------------------------------------------------------------

    // ---------- raw push (stub-pointer) ----------

    /// `config push` on the bundled `edgezero` binary is a
    /// stub-pointer. The blob app-config rewrite requires a typed downstream
    /// CLI; the bundled binary has no `AppConfig<C>` in scope. The subcommand
    /// must always return `Err(...)` with a pointer to the typed downstream CLI.
    #[test]
    fn run_config_push_is_stub_pointer_in_bundled_binary() {
        let (_dir, manifest, _) = setup_project(PUSH_MANIFEST, VALID_APP_CONFIG);
        let err = run_config_push(&push_args(&manifest, "axum")).expect_err(
            "bundled run_config_push must always error (spec \u{a7}3.2.1 stub-pointer)",
        );
        assert!(
            err.contains("not supported") && err.contains("typed downstream CLI"),
            "error must be the \u{a7}3.2.1 stub-pointer message: {err}"
        );
        assert!(
            err.contains("\u{a7}3.2.1") || err.contains("3.2.1"),
            "error must reference the spec section: {err}"
        );
    }

    // ---------- typed push ----------

    /// A corrupt local prior value must not block `config push --local`: the
    /// diff read degrades to `Unsupported`, and the shared handler must route a
    /// LOCAL `Unsupported` through the normal consent path (reaching the writer)
    /// rather than the Spin-Cloud dry-run rejection. Exercises the real
    /// orchestration end-to-end, not the adapter methods in isolation.
    #[test]
    fn local_dry_run_over_corrupt_prior_reaches_the_writer() {
        const FASTLY_ONLY_MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.fastly.adapter]
crate = "crates/demo-app-adapter-fastly"
manifest = "crates/demo-app-adapter-fastly/fastly.toml"

[adapters.fastly.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        let _lock = manifest_guard().lock().expect("manifest guard");

        // A corrupt-but-PARSING prior STATE must let a local dry-run reach the
        // writer's degrading orphan count rather than hitting the Spin-Cloud
        // rejection: a corrupt-but-parsing pointer, and a non-string root. Both
        // keep a valid `[local_server.config_stores.app_config.contents]` table
        // (the store IS provisioned) with unusable CONTENT.
        //
        // A wholly MALFORMED `fastly.toml` (unparseable) is deliberately NOT in
        // this set: the local dry-run models the real push, which refuses when
        // the manifest can't be parsed -- covered by
        // `local_real_push_over_malformed_toml_still_fails`.
        let sha = "a".repeat(64);
        let corrupt_pointer = format!(
            "app_config = {}",
            toml_string_literal(&serde_json::json!({
                "edgezero_kind": "fastly_config_chunks",
                "version": 1_u32,
                "chunks": [{"key": format!("app_config.__edgezero_chunks.{sha}.0"), "len": 10_u32, "sha256": "x"}],
                "data_sha256": "",
                "envelope_len": 10_u32,
                "envelope_sha256": sha,
            }).to_string()),
        );
        let cases = [
            (
                "corrupt pointer",
                format!("[local_server.config_stores.app_config.contents]\n{corrupt_pointer}\n"),
            ),
            (
                "non-string root",
                "[local_server.config_stores.app_config.contents]\napp_config = 42\n".to_owned(),
            ),
        ];

        for (label, fastly_toml) in cases {
            let (dir, manifest, _) = setup_project(FASTLY_ONLY_MANIFEST, FIXTURE_APP_CONFIG);
            // The manifest must resolve INSIDE the adapter crate dir (the
            // strict-local containment rule), so the local `fastly.toml` lives
            // under `crates/demo-app-adapter-fastly/`, not the project root.
            let fastly_path = dir
                .path()
                .join("crates/demo-app-adapter-fastly/fastly.toml");
            fs::create_dir_all(fastly_path.parent().expect("crate dir parent"))
                .expect("create adapter crate dir");
            fs::write(&fastly_path, &fastly_toml).expect("write fastly.toml");

            let mut args = push_args(&manifest, "fastly");
            args.local = true;
            args.dry_run = true;
            args.app_config = Some(dir.path().join("demo-app.toml"));

            run_config_push_typed::<FixtureConfig>(&args).unwrap_or_else(|err| {
                panic!("a local dry-run over {label} must reach the writer, not be rejected: {err}")
            });
        }
    }

    /// A targeted Fastly push validates the selected adapter only. The
    /// application manifest may declare Spin for a different publisher without
    /// making `spin.toml` part of the Fastly deployment input.
    #[test]
    fn fastly_push_does_not_require_unselected_spin_manifest() {
        const MULTI_ADAPTER_MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.fastly.adapter]
crate = "crates/demo-app-adapter-fastly"
manifest = "crates/demo-app-adapter-fastly/fastly.toml"

[adapters.fastly.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[adapters.spin.adapter]
crate = "crates/demo-app-adapter-spin"
manifest = "crates/demo-app-adapter-spin/spin.toml"

[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest, _) = setup_project(MULTI_ADAPTER_MANIFEST, FIXTURE_APP_CONFIG);
        fs::create_dir_all(dir.path().join("crates/demo-app-adapter-fastly"))
            .expect("adapter crate");
        fs::write(
            dir.path()
                .join("crates/demo-app-adapter-fastly/fastly.toml"),
            "manifest_version = 3\nname = \"demo-app\"\nlanguage = \"rust\"\n",
        )
        .expect("write fastly.toml");
        assert!(
            !dir.path().join("spin.toml").exists(),
            "the unselected adapter manifest must be absent for this regression"
        );

        let mut args = push_args(&manifest, "fastly");
        args.local = true;
        args.dry_run = true;
        args.app_config = Some(dir.path().join("demo-app.toml"));

        run_config_push_typed::<FixtureConfig>(&args)
            .expect("a Fastly push must not load the unselected Spin manifest");
    }

    /// The dry-run degradation does NOT weaken the real push: a real
    /// `config push --local` over malformed TOML still fails fatally at the
    /// writer (which cannot parse the file to write into it).
    #[test]
    fn local_real_push_over_malformed_toml_still_fails() {
        const FASTLY_ONLY_MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.fastly.adapter]
crate = "crates/demo-app-adapter-fastly"
manifest = "crates/demo-app-adapter-fastly/fastly.toml"

[adapters.fastly.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest, _) = setup_project(FASTLY_ONLY_MANIFEST, FIXTURE_APP_CONFIG);
        // Manifest must resolve inside the adapter crate dir (strict-local
        // containment), so write the local `fastly.toml` there, not at root.
        let fastly_path = dir
            .path()
            .join("crates/demo-app-adapter-fastly/fastly.toml");
        fs::create_dir_all(fastly_path.parent().expect("crate dir parent"))
            .expect("create adapter crate dir");
        fs::write(&fastly_path, "this is not = = valid toml").expect("write fastly.toml");

        let mut args = push_args(&manifest, "fastly");
        args.local = true;
        args.yes = true; // real write, non-interactive
        args.app_config = Some(dir.path().join("demo-app.toml"));

        run_config_push_typed::<FixtureConfig>(&args)
            .expect_err("a real push over malformed TOML must fail at the writer");
    }

    /// Fastly's deterministic-key policy runs before any remote I/O. A custom
    /// `--key` fails locally rather than reaching a provider read or write.
    #[test]
    fn fastly_push_rejects_custom_key_before_remote_io() {
        const FASTLY_ONLY_MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.fastly.adapter]
crate = "crates/demo-app-adapter-fastly"
manifest = "fastly.toml"

[adapters.fastly.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest, _) = setup_project(FASTLY_ONLY_MANIFEST, FIXTURE_APP_CONFIG);
        // A fake `fastly` on PATH records any invocation, so an ordering
        // regression shows up as a logged call rather than a real shell-out.
        let oplog = dir.path().join("fastly-ops.log");
        let fake = fake_fastly_logging(&oplog);
        let _prepend = PathPrepend::new(fake.path());

        let mut args = push_args(&manifest, "fastly");
        // Fastly derives the production key from the logical store ID.
        args.key = Some("app_config.__edgezero_chunks.deadbeef.0".to_owned());
        args.yes = true;
        args.app_config = Some(dir.path().join("demo-app.toml"));

        let err = run_config_push_typed::<FixtureConfig>(&args)
            .expect_err("a custom Fastly --key must be rejected");
        assert!(
            err.contains("logical config key `app_config`"),
            "must fail at Fastly key validation before any remote read: {err}"
        );
        assert!(
            !oplog.exists(),
            "preflight must reject BEFORE any `fastly` invocation; log: {:?}",
            fs::read_to_string(&oplog).unwrap_or_default()
        );
    }

    /// An explicitly exported but empty canonical selector must fail while the
    /// push context is being resolved. It must never fall back to the logical
    /// store or key and reach the provider.
    #[test]
    fn fastly_push_rejects_empty_selectors_before_remote_io() {
        const FASTLY_ONLY_MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.fastly.adapter]
crate = "crates/demo-app-adapter-fastly"
manifest = "fastly.toml"

[adapters.fastly.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]
"#;
        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest, _) = setup_project(FASTLY_ONLY_MANIFEST, FIXTURE_APP_CONFIG);
        let oplog = dir.path().join("fastly-ops.log");
        let fake = fake_fastly_logging(&oplog);
        let _prepend = PathPrepend::new(fake.path());

        let mut args = push_args(&manifest, "fastly");
        args.yes = true;
        args.app_config = Some(dir.path().join("demo-app.toml"));

        for variable in [
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME",
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY",
        ] {
            let selector = EnvOverride::set(variable, "");
            let error = run_config_push_typed::<FixtureConfig>(&args)
                .expect_err("an exported empty selector must fail before provider I/O");
            assert!(
                error.contains(variable),
                "error must identify the invalid canonical selector: {error}"
            );
            assert!(
                !oplog.exists(),
                "selector validation must reject before any `fastly` invocation"
            );
            drop(selector);
        }
    }

    /// Stronger ordering proof: the generic push runs the FULL body-aware
    /// preflight offline before ANY remote I/O. Unlike a reserved key (rejectable
    /// by key SHAPE alone), a DERIVED-key overflow is only detectable by actually
    /// expanding the envelope into chunks — a ~200-char root key is itself valid,
    /// but once the >8 000-byte body chunks, the derived `<root>.__edgezero_chunks.
    /// <64-char-sha>.<index>` key exceeds the 255-char store limit. If preflight
    /// ran AFTER `read_remote`, the error would be a `fastly`-not-found shell-out
    /// (no CLI on PATH in tests), never the key-limit message — so this pins that
    /// the generic path performs no list/describe/update/delete before the offline
    /// feasibility check has passed.
    #[test]
    fn fastly_push_preflight_rejects_derived_key_overflow_before_remote_io() {
        const FASTLY_ONLY_MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.fastly.adapter]
crate = "crates/demo-app-adapter-fastly"
manifest = "fastly.toml"

[adapters.fastly.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        let _lock = manifest_guard().lock().expect("manifest guard");
        let logical = "r".repeat(200);
        let long_id_manifest = FASTLY_ONLY_MANIFEST.replace("app_config", &logical);
        let (dir, manifest, _) = setup_project(&long_id_manifest, FIXTURE_APP_CONFIG);
        // A fake `fastly` on PATH records any invocation, so an ordering
        // regression shows up as a logged call rather than a real shell-out
        // against the developer's authenticated CLI.
        let oplog = dir.path().join("fastly-ops.log");
        let fake = fake_fastly_logging(&oplog);
        let _prepend = PathPrepend::new(fake.path());
        // A body large enough to force chunking (envelope > 8 000 bytes). The
        // huge `greeting` passes `#[validate(length(min = 1))]`.
        let big_app_config = format!(
            "api_token = \"demo_api_token\"\ngreeting = \"{}\"\nvault = \"default\"\n\n[service]\ntimeout_ms = 1500\n",
            "x".repeat(9_000)
        );
        fs::write(dir.path().join("demo-app.toml"), big_app_config).expect("write big app config");

        let mut args = push_args(&manifest, "fastly");
        // A valid logical root key (<= 255 chars, no reserved infix) whose
        // derived chunk key (+~85 chars) exceeds Fastly's 255-char limit.
        args.store = Some(logical);
        args.yes = true;
        args.app_config = Some(dir.path().join("demo-app.toml"));

        let err = run_config_push_typed::<FixtureConfig>(&args)
            .expect_err("a derived-key overflow must be rejected");
        assert!(
            err.contains("character limit"),
            "must fail at the offline body-aware preflight (before any remote read), not on a \
             shell-out: {err}"
        );
        // The decisive assertion: NO list/describe/update/delete was attempted.
        assert!(
            !oplog.exists(),
            "the body-aware preflight must reject BEFORE any `fastly` invocation; log: {:?}",
            fs::read_to_string(&oplog).unwrap_or_default()
        );
    }

    #[cfg(unix)]
    #[test]
    fn payload_write_errors_reach_command_results() {
        use std::env;
        use std::process::{Command, Stdio};
        use std::thread;
        use std::time::{Duration, Instant};
        const CHILD: &str = "EDGEZERO_OUTPUT_ERROR_CHILD";
        if let Some(child_root) = env::var_os(CHILD) {
            let root = Path::new(&child_root);
            fs::write(root.join("ready"), "").unwrap();
            while !root.join("release").exists() {
                thread::sleep(Duration::from_millis(5));
            }
            let local = BlobEnvelope::new(
                serde_json::json!({"key":"value"}),
                "2026-01-01T00:00:00Z".to_owned(),
            );
            let format = env::var("EDGEZERO_OUTPUT_ERROR_FORMAT").unwrap();
            let failed = if format == "push" {
                render_first_read_diff(
                    &ReadConfigEntry::MissingKey,
                    "settings",
                    &local,
                    &local.sha256,
                    false,
                )
                .is_err()
            } else {
                let args = ConfigDiffArgs {
                    format: match format.as_str() {
                        "json" => DiffFormat::Json,
                        "structured" => DiffFormat::Structured,
                        _ => DiffFormat::Unified,
                    },
                    ..ConfigDiffArgs::default()
                };
                render_diff_for_remote_entry(
                    &ReadConfigEntry::MissingKey,
                    &local,
                    &local.sha256,
                    "settings",
                    &args,
                )
                .is_err()
            };
            fs::write(
                root.join("outcome"),
                if failed { "error" } else { "success" },
            )
            .unwrap();
            return;
        }
        let _lock = manifest_guard().lock().unwrap();
        let mut results = Vec::new();
        for format in ["json", "structured", "unified", "push"] {
            let dir = TempDir::new().unwrap();
            #[expect(
                clippy::disallowed_methods,
                reason = "stdout is piped and stderr is null, so the child never writes to our stdout"
            )]
            let mut child = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "config::tests::payload_write_errors_reach_command_results",
                ])
                .env(CHILD, dir.path())
                .env("EDGEZERO_OUTPUT_ERROR_FORMAT", format)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let started = Instant::now();
            while !dir.path().join("ready").exists() {
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "output child did not start"
                );
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "output child exited before ready"
                );
                thread::sleep(Duration::from_millis(5));
            }
            drop(child.stdout.take());
            fs::write(dir.path().join("release"), "").unwrap();
            let _status = child.wait().unwrap();
            results.push((
                format,
                fs::read_to_string(dir.path().join("outcome")).unwrap(),
            ));
        }
        assert!(
            results.iter().all(|(_, outcome)| outcome == "error"),
            "output errors must propagate: {results:?}"
        );
    }

    /// A CORRUPT remote (the value exists but does not resolve) must let the push
    /// PROCEED to overwrite — the in-band repair contract. `render_first_read_diff`
    /// returns `ProceedFromMissingOrUnsupported`, and the consent gate takes the
    /// normal `--yes` path (not the Spin-Cloud Unsupported branch).
    #[test]
    fn corrupt_remote_proceeds_to_overwrite_not_abort() {
        use edgezero_core::blob_envelope::BlobEnvelope;
        use serde_json::json;

        let local = BlobEnvelope::new(json!({ "k": "v" }), "2026-01-01T00:00:00Z".to_owned());
        let outcome = render_first_read_diff(
            &ReadConfigEntry::Corrupt("corrupt or incomplete chunk state"),
            "app_config",
            &local,
            &local.sha256,
            true,
        )
        .expect("a corrupt remote must not error the diff read");
        assert!(
            matches!(outcome, FirstReadOutcome::ProceedFromMissingOrUnsupported),
            "a corrupt remote must proceed to overwrite, not abort"
        );

        // Consent: with --yes the push proceeds (repair), and it does NOT take the
        // Spin-Cloud Unsupported branch (which would mis-message a fastly repair).
        let mut args = push_args(Path::new("unused.toml"), "fastly");
        args.yes = true;
        handle_consent(&args, &ReadConfigEntry::Corrupt("corrupt")).expect("--yes must proceed");
    }

    /// A read-only `config diff` against a CORRUPT remote must NOT read as a
    /// clean/absent comparison: it exits 2 ("could not compare") regardless of
    /// `--exit-code`, distinct from `NoChanges` (0) and `RemoteAbsent`/`DiffPresent`.
    #[test]
    fn corrupt_remote_diff_exits_could_not_compare() {
        assert_eq!(
            apply_exit_code(false, DiffOutcome::CorruptRemote).code,
            2_i32
        );
        assert_eq!(
            apply_exit_code(true, DiffOutcome::CorruptRemote).code,
            2_i32
        );
        // For contrast: a clean match is 0, and an absent remote with --exit-code
        // signals a change (1) -- neither is what a corrupt remote reports.
        assert_eq!(apply_exit_code(false, DiffOutcome::NoChanges).code, 0_i32);
        assert_eq!(apply_exit_code(true, DiffOutcome::RemoteAbsent).code, 1_i32);
    }

    /// The repair contract is GENERIC, not Fastly-only: any adapter that returns a
    /// malformed value as `Present` still gets the overwrite-to-repair behavior
    /// (the generic layer classifies it), while a FUTURE envelope version is a
    /// hard error the push refuses.
    #[test]
    fn present_body_classification_drives_generic_repair() {
        use edgezero_core::blob_envelope::BlobEnvelope;
        use serde_json::json;

        let valid = serde_json::to_string(&BlobEnvelope::new(
            json!({ "k": "v" }),
            "2026-01-01T00:00:00Z".to_owned(),
        ))
        .unwrap();
        assert!(matches!(
            classify_present_body(&valid),
            Ok(PresentBody::Valid(_))
        ));

        // A malformed value returned as Present (axum/cloudflare/spin path) is
        // repairable Corrupt -> the push overwrites it, on ANY adapter.
        assert!(matches!(
            classify_present_body("not an envelope"),
            Ok(PresentBody::Corrupt)
        ));
        let mut bad_sha: serde_json::Value = serde_json::from_str(&valid).unwrap();
        bad_sha["sha256"] = json!("0".repeat(64));
        assert!(matches!(
            classify_present_body(&bad_sha.to_string()),
            Ok(PresentBody::Corrupt)
        ));

        // A future envelope VERSION is a hard error -- never overwritten.
        let mut v2: serde_json::Value = serde_json::from_str(&valid).unwrap();
        v2["version"] = json!(2_u32);
        assert!(
            classify_present_body(&v2.to_string()).is_err_and(|err| err.contains("UPGRADE")),
            "a future envelope version must refuse the push"
        );

        // A future envelope whose SCHEMA also changed (so it no longer
        // deserializes as the exact v1 `BlobEnvelope`) is STILL refused: version
        // detection runs BEFORE v1 deserialization, so it never falls through to
        // repairable Corrupt and gets overwritten by a downgrade push.
        let future_schema = json!({
            "version": 2_u32,
            "data": { "k": "v" },
            "generated_at": "2026-01-01T00:00:00Z",
            "sha256": 12_u32, // a NUMBER: v1 expects a string, so v1 deserialize fails
        });
        assert!(
            classify_present_body(&future_schema.to_string())
                .is_err_and(|err| err.contains("UPGRADE")),
            "a future envelope that fails v1 deserialize must still refuse the push"
        );

        // An UNKNOWN `edgezero_kind` on a v1-SHAPED envelope must be refused, not
        // overwritten: serde ignores the extra field and would otherwise accept it
        // as a valid v1 envelope. Non-Fastly adapters return raw Present values, so
        // this generic guard is the only thing standing between them and a
        // downgrade overwrite of a newer discriminated format.
        let mut kinded: serde_json::Value = serde_json::from_str(&valid).unwrap();
        kinded["edgezero_kind"] = json!("new_format");
        assert!(
            classify_present_body(&kinded.to_string()).is_err_and(|err| err.contains("UPGRADE")),
            "a v1-shaped envelope carrying an unknown edgezero_kind must refuse the push"
        );

        // And the first-read-diff flow proceeds to overwrite on a corrupt Present.
        let local = BlobEnvelope::new(json!({ "k": "v2" }), "2026-01-01T00:00:00Z".to_owned());
        let outcome = render_first_read_diff(
            &ReadConfigEntry::Present("garbage".to_owned()),
            "app_config",
            &local,
            &local.sha256,
            true,
        )
        .expect("a corrupt Present must not abort the push");
        assert!(matches!(
            outcome,
            FirstReadOutcome::ProceedFromMissingOrUnsupported
        ));
    }

    /// Serialise a string as a TOML basic-string literal (test helper).
    fn toml_string_literal(value: &str) -> String {
        let mut out = String::from('"');
        for ch in value.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                other => out.push(other),
            }
        }
        out.push('"');
        out
    }

    #[test]
    fn typed_push_rejects_event_projection_errors_and_wrong_store_before_writing() {
        let _guard = manifest_guard().lock().unwrap();
        let (dir, manifest, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.app_config = Some(dir.path().join("demo-app.toml"));
        args.yes = true;
        let mut projection = edgezero_adapter::EventConfigProjection {
            store_alias: "different_store",
            project: |data| {
                assert_eq!(data["greeting"], "hello");
                assert_eq!(data["api_token"], "demo_api_token");
                Ok(vec!["warehouse".to_owned()])
            },
        };
        let push = |events| run_config_push_with_events::<FixtureConfig>(&args, Some(events));
        assert!(push(projection).unwrap_err().contains("different_store"));
        projection.project = |_| Err("invalid selection".to_owned());
        assert_eq!(push(projection).unwrap_err(), "invalid selection");
        assert!(
            !dir.path()
                .join(".edgezero/local-config-app_config.json")
                .exists()
        );
        projection.project = |_| Ok(Vec::new());
        push(projection).expect("inactive requirements do not restrict store selection");
    }

    #[test]
    fn typed_push_writes_blob_envelope_to_local_config_file() {
        use edgezero_core::blob_envelope::{BlobEnvelope, ENVELOPE_VERSION_V1};
        let _guard = manifest_guard().lock().unwrap();

        let (dir, manifest, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.app_config = Some(dir.path().join("demo-app.toml"));
        // --yes bypasses the non-TTY consent gate (CI has no TTY and the
        // local store file doesn't exist yet → MissingStore → consent needed).
        args.yes = true;
        run_config_push_typed::<FixtureConfig>(&args).expect("typed push succeeds");

        // Axum writes { "app_config": "<envelope_json>" } — the key is
        // the logical store id and the value is the serialised BlobEnvelope.
        let raw = fs::read_to_string(dir.path().join(".edgezero/local-config-app_config.json"))
            .expect("read written file");
        let outer: serde_json::Value = serde_json::from_str(&raw).expect("valid outer JSON");
        let envelope_str = outer["app_config"]
            .as_str()
            .expect("outer key must be the logical store id");
        let envelope: BlobEnvelope =
            serde_json::from_str(envelope_str).expect("envelope JSON must parse");

        // Envelope integrity
        envelope.verify().expect("envelope SHA must verify");
        assert_eq!(envelope.version, ENVELOPE_VERSION_V1);

        // FixtureConfig: ALL fields — including `api_token` (#[secret]) and
        // `vault` (#[secret(store_ref)]) — must be PRESENT in envelope.data.
        // Their value at rest is the operator-supplied key NAME, not the
        // resolved secret value. The runtime extractor (`secret_walk`) reads
        // those key names and swaps them for the resolved secret.
        let data = &envelope.data;
        assert_eq!(
            data.get("api_token").and_then(|val| val.as_str()),
            Some("demo_api_token"),
            "#[secret] field must be preserved in envelope.data as the key name: {data}"
        );
        assert_eq!(
            data.get("vault").and_then(|val| val.as_str()),
            Some("default"),
            "#[secret(store_ref)] field must be preserved in envelope.data: {data}"
        );
        // Non-secret fields also survive.
        assert_eq!(data["greeting"], "hello");
        // Nested struct serialises as a JSON object (not flattened).
        assert_eq!(data["service"]["timeout_ms"], 1500_i32);
    }

    #[test]
    fn typed_push_envelope_sha_matches_hand_computed_hash() {
        use edgezero_core::blob_envelope::BlobEnvelope;
        use edgezero_core::canonical_form::canonical_data_sha256;
        let _guard = manifest_guard().lock().unwrap();

        // Prove that the SHA embedded in the pushed envelope matches
        // the canonical-form SHA for the same data, computed via the
        // public `canonical_data_sha256` function.  Uses a minimal
        // FixtureConfig with known field values so the expected JSON
        // object is deterministic.

        // All fields are present verbatim — secret key names included.
        // Secret-field VALUES at rest are the operator-supplied
        // key NAMEs (not the resolved secret values).
        let data = serde_json::json!({
            "api_token": "demo_api_token",
            "greeting": "hello",
            "service": { "timeout_ms": 1500_i32 },
            "vault": "default"
        });
        let expected_sha = canonical_data_sha256(&data);

        let (dir, manifest, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.app_config = Some(dir.path().join("demo-app.toml"));
        // --yes bypasses the non-TTY consent gate in CI.
        args.yes = true;
        run_config_push_typed::<FixtureConfig>(&args).expect("typed push succeeds");

        let raw = fs::read_to_string(dir.path().join(".edgezero/local-config-app_config.json"))
            .expect("read written file");
        let outer: serde_json::Value = serde_json::from_str(&raw).expect("valid outer JSON");
        let envelope_str = outer["app_config"].as_str().expect("outer key");
        let envelope: BlobEnvelope = serde_json::from_str(envelope_str).expect("envelope parses");

        assert_eq!(
            envelope.sha256, expected_sha,
            "envelope SHA must match hand-computed canonical-form hash"
        );
    }

    /// The blob MUST carry the secret key NAME verbatim.
    /// The runtime extractor (`secret_walk`) reads that name to look up
    /// the resolved value in the secret store. Stripping the field would
    /// cause `ConfigOutOfDate` on every request after a push.
    #[test]
    fn build_config_envelope_preserves_nested_and_array_secret_names() {
        use edgezero_core::blob_envelope::BlobEnvelope;

        // Push serialises the typed struct verbatim, so nested + array secret
        // KEY NAMES must survive into envelope.data at their full path — the
        // runtime walk reads them there. (`build_config_envelope` only needs
        // `Serialize`.)
        #[derive(Debug, Serialize)]
        struct DataDome {
            server_side_key: String,
        }
        #[derive(Debug, Serialize)]
        struct Integrations {
            datadome: DataDome,
        }
        #[derive(Debug, Serialize)]
        struct Partner {
            api_key: String,
        }
        #[derive(Debug, Serialize)]
        struct NestedPushConfig {
            integrations: Integrations,
            partners: Vec<Partner>,
        }

        let typed = NestedPushConfig {
            integrations: Integrations {
                datadome: DataDome {
                    server_side_key: "dd_key".to_owned(),
                },
            },
            partners: vec![
                Partner {
                    api_key: "p0".to_owned(),
                },
                Partner {
                    api_key: "p1".to_owned(),
                },
            ],
        };

        let json = build_config_envelope(&typed).expect("envelope serialises");
        let envelope: BlobEnvelope = serde_json::from_str(&json).expect("envelope parses");
        assert_eq!(
            envelope.data["integrations"]["datadome"]["server_side_key"].as_str(),
            Some("dd_key"),
            "nested secret key name must survive at its path: {:?}",
            envelope.data
        );
        assert_eq!(
            envelope.data["partners"][0]["api_key"].as_str(),
            Some("p0"),
            "array secret key name (element 0) must survive: {:?}",
            envelope.data
        );
        assert_eq!(
            envelope.data["partners"][1]["api_key"].as_str(),
            Some("p1"),
            "array secret key name (element 1) must survive: {:?}",
            envelope.data
        );
    }

    #[test]
    fn build_config_envelope_preserves_secret_field_values() {
        use edgezero_core::blob_envelope::BlobEnvelope;

        #[derive(Debug, Serialize, Validate)]
        struct SimpleSecret {
            api_token: String,
            greeting: String,
        }

        let typed = SimpleSecret {
            api_token: "demo_api_token".to_owned(),
            greeting: "hello".to_owned(),
        };
        let json = build_config_envelope(&typed).expect("envelope serialises");
        let envelope: BlobEnvelope = serde_json::from_str(&json).expect("envelope parses");
        assert_eq!(
            envelope.data.get("api_token").and_then(|val| val.as_str()),
            Some("demo_api_token"),
            "secret field key name must be preserved in envelope.data: {:?}",
            envelope.data
        );
        assert_eq!(
            envelope.data.get("greeting").and_then(|val| val.as_str()),
            Some("hello"),
            "non-secret field must survive in envelope.data"
        );
    }

    #[test]
    fn typed_push_runs_validator_and_errors_on_bad_config() {
        let _guard = manifest_guard().lock().unwrap();
        let bad_config = r#"
api_token = "demo"
greeting = "hi"
vault = "default"

[service]
timeout_ms = 50
"#;
        let (_dir, manifest, _) = setup_project(PUSH_MANIFEST, bad_config);
        let err = run_config_push_typed::<FixtureConfig>(&push_args(&manifest, "axum"))
            .expect_err("validator failure must abort push");
        assert!(
            err.to_lowercase().contains("validation"),
            "error names validation: {err}"
        );
    }

    #[test]
    fn typed_push_dry_run_does_not_write() {
        let _guard = manifest_guard().lock().unwrap();
        let (dir, manifest, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.dry_run = true;
        run_config_push_typed::<FixtureConfig>(&args).expect("dry-run succeeds");
        assert!(
            !dir.path().join(".edgezero").exists(),
            ".edgezero must not be created in dry-run"
        );
    }

    /// `--key` overrides the default logical store id used as the
    /// blob key. Without `--key`, the written file is keyed by the
    /// manifest's `[stores.config]` id (`"app_config"`). With
    /// `--key staging`, the blob must appear under "staging" instead.
    #[test]
    fn push_typed_honours_key_override() {
        let _guard = manifest_guard().lock().unwrap();
        // --- Without --key: key == store.logical ("app_config") ---
        let (dir, manifest, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.yes = true;
        run_config_push_typed::<FixtureConfig>(&args).expect("default key push succeeds");
        let default_file = dir.path().join(".edgezero/local-config-app_config.json");
        assert!(
            default_file.exists(),
            "default key write must land in app_config file: {default_file:?}"
        );
        let raw = fs::read_to_string(&default_file).expect("read default key file");
        let outer: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
        assert!(
            outer.get("app_config").is_some(),
            "default key must be app_config: {outer}"
        );

        // --- With --key staging: key == "staging" ---
        let (dir2, manifest2, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args2 = push_args(&manifest2, "axum");
        args2.yes = true;
        args2.key = Some("staging".to_owned());
        run_config_push_typed::<FixtureConfig>(&args2).expect("--key staging push succeeds");
        let staging_file = dir2.path().join(".edgezero/local-config-app_config.json");
        let raw2 = fs::read_to_string(&staging_file).expect("read staging file");
        let outer2: serde_json::Value = serde_json::from_str(&raw2).expect("valid JSON");
        assert!(
            outer2.get("staging").is_some(),
            "--key staging must write under 'staging' key: {outer2}"
        );
        assert!(
            outer2.get("app_config").is_none(),
            "--key staging must NOT write under the default 'app_config' key: {outer2}"
        );
        drop(dir);
        drop(dir2);
    }

    // ---------- push runs the strict preflight (regression) ----------

    /// Push must run the same shared adapter checks `config
    /// validate` runs (strict pre-flight). Pre-fix,
    /// `load_push_context` synthesised `ConfigValidateArgs { strict:
    /// false }` and `run_config_push*` never called
    /// `run_shared_checks`, so an adapter-specific shape error
    /// only surfaced inside `Adapter::push_config_entries` —
    /// risking a partial mutation in any future adapter without
    /// the same belt-and-braces guard. We probe via Spin's
    /// `validate_adapter_manifest`, which fails when the
    /// referenced spin.toml has no `[component.*]` declarations.
    #[test]
    fn typed_push_runs_spin_adapter_manifest_check_before_push() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let app_config = r#"
api_token = "x"
greeting = "hi"
vault = "default"

[service]
timeout_ms = 1500
"#;
        let manifest_spin = r#"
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

[stores.secrets]
ids = ["default"]
"#;
        let (dir, manifest, _) = setup_project(manifest_spin, app_config);
        // spin.toml with ZERO components — Spin's
        // validate_adapter_manifest must reject before the per-
        // adapter push gets a chance to mutate anything.
        fs::write(
            dir.path().join("spin.toml"),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n",
        )
        .expect("write spin.toml");
        let err = run_config_push_typed::<FixtureConfig>(&push_args(&manifest, "spin"))
            .expect_err("missing [component.*] must fail Spin's shared-check preflight");
        assert!(
            err.contains("no [component.*]") || err.contains("component"),
            "error must come from Spin's shared validate_adapter_manifest: {err}"
        );
    }

    #[test]
    fn typed_push_runs_strict_capability_completeness_before_push() {
        let _guard = manifest_guard().lock().unwrap();
        // Spin is Single-capable for `[stores.secrets]`;
        // declaring two ids is a `--strict` capability violation
        // that the typed push must catch before invoking the
        // adapter.
        let manifest_strict_violation = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "spin.toml"
[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["one", "two"]
default = "one"
"#;
        let (dir, manifest, _) = setup_project(manifest_strict_violation, FIXTURE_APP_CONFIG);
        fs::write(
            dir.path().join("spin.toml"),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"a.wasm\"\n",
        )
        .expect("write spin.toml");
        // Only the selected adapter's capability check rejects the push.
        let err = run_config_push_typed::<FixtureConfig>(&push_args(&manifest, "spin"))
            .expect_err("Single-capable adapter with multi-id store must fail preflight");
        assert!(
            err.contains("spin") && err.contains("Single") && err.contains("secrets"),
            "error must come from --strict capability check: {err}"
        );
    }

    // ---------- push --local path containment ----------

    #[test]
    fn config_push_local_rejects_parent_traversal_in_adapter_manifest() {
        let _guard = manifest_guard().lock().unwrap();
        let manifest_bad = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"
manifest = "../outside/axum.toml"

[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        let (_dir, manifest, _) = setup_project(manifest_bad, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.local = true;
        let err = run_config_push_typed::<FixtureConfig>(&args)
            .expect_err("parent traversal in adapter manifest must be rejected");
        assert!(
            err.contains("must not contain `..` traversal"),
            "error must name the traversal violation: {err}"
        );
        let diff = ConfigDiffArgs {
            adapter: args.adapter.clone(),
            manifest,
            local: true,
            ..ConfigDiffArgs::default()
        };
        assert_eq!(
            run_config_diff_typed_with_hooks(&diff, &RejectHook::Source).unwrap_err(),
            err
        );
        assert_eq!(
            run_config_push_typed_with_hooks(&args, &RejectHook::Source, None).unwrap_err(),
            err
        );
    }

    #[test]
    fn config_push_local_rejects_absolute_adapter_manifest() {
        let _guard = manifest_guard().lock().unwrap();
        let manifest_bad = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"
manifest = "/tmp/some.toml"

[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        let (_dir, manifest, _) = setup_project(manifest_bad, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.local = true;
        let err = run_config_push_typed::<FixtureConfig>(&args)
            .expect_err("absolute adapter manifest path must be rejected");
        assert!(
            err.contains("must be a project-relative path"),
            "error must name the absolute-path violation: {err}"
        );
    }

    /// Regression: the containment guard MUST fire before
    /// `run_shared_checks`, which iterates every declared adapter and
    /// calls `validate_adapter_manifest`. Spin's implementation does
    /// `fs::read_to_string(manifest_root.join(rel))` — an ordering bug
    /// would surface as a Spin "failed to read spin manifest" error
    /// rather than the containment error. This test declares the
    /// pushed adapter as axum but adds a poisoned `[adapters.spin]`
    /// entry with a traversal path, and asserts the error names the
    /// containment violation (proving the guard fired first).
    #[test]
    fn config_push_local_ignores_unselected_sibling_paths() {
        let _guard = manifest_guard().lock().unwrap();
        let manifest_bad = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"
manifest = "crates/demo-axum/axum.toml"

[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "../outside/spin.toml"
component = "demo"

[adapters.spin.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        let (_dir, manifest, _) = setup_project(manifest_bad, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.local = true;
        args.yes = true;
        run_config_push_typed::<FixtureConfig>(&args)
            .expect("unselected adapter paths must not be read or validated");
    }

    // -------------------------------------------------------------------
    // run_config_push_typed — consent rules + diff
    // -------------------------------------------------------------------

    /// Build a valid `BlobEnvelope` JSON string for the given data, suitable
    /// for writing into axum's `.edgezero/local-config-<id>.json` as the
    /// "remote" state. The SHA is computed over the canonical-form data
    /// exactly as `build_config_envelope` does — every field (including
    /// `#[secret]` key NAMES per Model A) is preserved verbatim.
    fn make_envelope_json(data: serde_json::Value) -> String {
        use edgezero_core::blob_envelope::BlobEnvelope;
        let env = BlobEnvelope::new(data, "2026-01-01T00:00:00Z".to_owned());
        serde_json::to_string(&env).expect("envelope serialises")
    }

    /// Write a pre-existing "remote" envelope for the axum adapter's
    /// local store file so that `read_config_entry` returns `Present`.
    fn write_remote_envelope(dir: &Path, logical_store_id: &str, envelope_json: &str) {
        let edgezero_dir = dir.join(".edgezero");
        fs::create_dir_all(&edgezero_dir).expect("create .edgezero");
        let map = serde_json::json!({ logical_store_id: envelope_json });
        fs::write(
            edgezero_dir.join(format!("local-config-{logical_store_id}.json")),
            serde_json::to_string(&map).expect("serialize"),
        )
        .expect("write remote envelope file");
    }

    // ---------- deserialise + validate_excluding_secrets ----------

    /// A `#[secret]` field's VALUE is a key name like
    /// "my-prod-api-key", which may be shorter than a `length(min = 32)`
    /// rule intended for the resolved runtime value. The old
    /// `load_app_config_with_options` path validated the key name against
    /// that rule and rejected the push. The new path uses
    /// `deserialize_app_config_with_options` + `validate_excluding_secrets`
    /// and skips secret-field validators, so the push SUCCEEDS here.
    #[test]
    fn c4_secret_validator_skipped_on_typed_push() {
        // A config type where `api_token` is `#[secret]` AND has a
        // `length(min = 32)` rule. The fixture value "short_key" is 9
        // bytes — it would fail the old path but must pass the new path.
        #[derive(Debug, Deserialize, Serialize, Validate)]
        #[serde(deny_unknown_fields)]
        struct SecretValidatorConfig {
            #[validate(length(min = 32_u64))]
            api_token: String,
            #[validate(length(min = 1_u64))]
            greeting: String,
        }
        impl AppConfigMeta for SecretValidatorConfig {
            fn secret_fields() -> Vec<SecretField> {
                vec![SecretField {
                    kind: SecretKind::KeyInDefault,
                    path: vec![SecretPathSegment::Field(Cow::Borrowed("api_token"))],
                    optional: false,
                }]
            }
        }

        let app_config = r#"
api_token = "short_key"
greeting = "hello"
"#;
        let manifest = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        let (_dir, manifest_path, _) = setup_project(manifest, app_config);
        let mut args = push_args(&manifest_path, "axum");
        // --yes bypasses the non-TTY consent error in CI.
        args.yes = true;
        // The push must SUCCEED — secret validators are skipped.
        run_config_push_typed::<SecretValidatorConfig>(&args)
            .expect("secret-field validator must be skipped on typed push");
    }

    // ---------- skip-on-equal (sha match) ----------

    #[test]
    fn c4_skip_on_equal_exits_early_when_sha_matches() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.app_config = Some(dir.path().join("demo-app.toml"));
        args.yes = true;

        // First push to get the canonical envelope on disk.
        run_config_push_typed::<FixtureConfig>(&args).expect("first push succeeds");

        // Second push: same config, so SHA matches. The function must
        // return Ok(()) early (skip-on-equal) without overwriting anything.
        // We verify by checking mtime would be the same — but simpler:
        // just assert it returns Ok(()) with no error.
        run_config_push_typed::<FixtureConfig>(&args)
            .expect("second push with same content must exit Ok via skip-on-equal");
    }

    // ---------- consent gate ----------

    #[test]
    fn c4_non_tty_without_yes_errors_on_consent() {
        // CI runs without a TTY. Without --yes, require_consent should
        // return an error explaining the non-interactive constraint.
        let (dir, manifest, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.app_config = Some(dir.path().join("demo-app.toml"));
        // Write a DIFFERENT remote envelope so skip-on-equal doesn't fire
        // and we reach the consent gate.
        let other_data = serde_json::json!({ "greeting": "different" });
        let other_env = make_envelope_json(other_data);
        write_remote_envelope(dir.path(), "app_config", &other_env);

        // No --yes flag; non-TTY context (CI); must error at consent.
        let err = run_config_push_typed::<FixtureConfig>(&args)
            .expect_err("non-TTY without --yes must error at consent");
        assert!(
            err.contains("--yes") || err.contains("non-interactive"),
            "error must explain non-interactive constraint: {err}"
        );
    }

    #[test]
    fn c4_yes_flag_bypasses_consent_and_writes() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.app_config = Some(dir.path().join("demo-app.toml"));
        // Write a DIFFERENT remote so skip-on-equal doesn't fire.
        let other_data = serde_json::json!({ "greeting": "old-value" });
        let other_env = make_envelope_json(other_data);
        write_remote_envelope(dir.path(), "app_config", &other_env);

        args.yes = true;
        // With --yes, must proceed past consent and write successfully.
        run_config_push_typed::<FixtureConfig>(&args).expect("--yes must bypass consent and write");

        // Verify the file was updated (the new envelope contains "hello").
        let raw = fs::read_to_string(dir.path().join(".edgezero/local-config-app_config.json"))
            .expect("file written");
        assert!(
            raw.contains("greeting"),
            "written envelope contains greeting field: {raw}"
        );
    }

    #[test]
    fn c4_dry_run_does_not_write_and_bypasses_consent() {
        let (dir, manifest, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.app_config = Some(dir.path().join("demo-app.toml"));
        args.dry_run = true;

        // dry_run=true: require_consent passes (dry-run bypass), no write.
        run_config_push_typed::<FixtureConfig>(&args).expect("dry-run typed push must succeed");
        assert!(
            !dir.path().join(".edgezero").exists(),
            ".edgezero must not be created in dry-run"
        );
    }

    #[test]
    fn c4_no_diff_flag_suppresses_diff_render() {
        // With --no-diff + --yes, the push succeeds with no diff rendered
        // (we can't capture stdout here, but the test verifies the
        // function path doesn't error when --no-diff is set).
        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.app_config = Some(dir.path().join("demo-app.toml"));
        // Pre-write a different remote so skip-on-equal doesn't short-circuit.
        let other_data = serde_json::json!({ "greeting": "old" });
        write_remote_envelope(dir.path(), "app_config", &make_envelope_json(other_data));

        args.no_diff = true;
        args.yes = true;
        run_config_push_typed::<FixtureConfig>(&args)
            .expect("--no-diff --yes typed push must succeed");
    }

    // ---------- Spin Cloud Unsupported four-branch UX ----------
    //
    // The Spin adapter returns ReadConfigEntry::Unsupported when the
    // deploy command targets Fermyon Cloud ("spin deploy" / "spin cloud
    // deploy"). We use that to exercise the four-branch Unsupported
    // UX. The manifest uses `deploy = "spin deploy"` to trigger
    // the Fermyon Cloud detection path inside `read_config_entry`.

    // --- PATH-mutation helpers (mirrors Cloudflare adapter test pattern) ---

    /// Build a tempdir containing a `fastly` script that APPENDS every
    /// invocation to `oplog` and fails. Injected via PATH so an ordering
    /// regression is caught as a recorded invocation instead of silently
    /// shelling out to the developer's real, authenticated Fastly CLI.
    #[cfg(unix)]
    fn fake_fastly_logging(oplog: &Path) -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let script_path = tmp.path().join("fastly");
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{log}'\necho 'fake fastly: refusing' >&2\nexit 1\n",
            log = oplog.display(),
        );
        fs::write(&script_path, &script).expect("write fastly script");
        let mut perms = fs::metadata(&script_path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script_path, perms).expect("chmod +x");
        tmp
    }

    /// Build a tempdir containing a `spin` script that emits fixed
    /// stdout/stderr and exits with the given code. Payloads are written
    /// to sidecar files so shell-active chars are never re-interpreted.
    #[cfg(unix)]
    fn fake_spin_returning(
        stdout_body: &str,
        stderr_body: &str,
        exit_code: i32,
    ) -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let script_path = tmp.path().join("spin");
        let stdout_file = tmp.path().join("stdout_payload.txt");
        let stderr_file = tmp.path().join("stderr_payload.txt");
        fs::write(&stdout_file, stdout_body).expect("write stdout payload");
        fs::write(&stderr_file, stderr_body).expect("write stderr payload");
        let script = format!(
            "#!/bin/sh\ncat '{stdout}'\ncat '{stderr}' >&2\nexit {code}\n",
            stdout = stdout_file.display(),
            stderr = stderr_file.display(),
            code = exit_code,
        );
        fs::write(&script_path, &script).expect("write spin script");
        let mut perms = fs::metadata(&script_path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script_path, perms).expect("chmod +x");
        tmp
    }

    /// Manifest fixture for the Unsupported tests: Spin adapter with a Fermyon
    /// Cloud deploy command so `read_config_entry` returns `Unsupported`.
    fn spin_cloud_manifest() -> String {
        // `cloud = true` is the SOLE Fermyon Cloud selector.
        r#"
[app]
name = "demo-app"

[adapters.spin.adapter]
crate = "crates/demo-spin"
manifest = "spin.toml"
cloud = true

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#
        .to_owned()
    }

    /// Write the minimal `spin.toml` needed to pass `validate_adapter_manifest`.
    fn write_minimal_spin_toml(dir: &Path) {
        fs::write(
            dir.join("spin.toml"),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        )
        .expect("write spin.toml");
    }

    /// Non-TTY + no --yes + Spin Cloud (Unsupported) must error with the
    /// non-interactive message. CI has no TTY; no --yes is passed.
    #[test]
    fn c4_unsupported_non_tty_without_yes_errors() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest_path, _) = setup_project(&spin_cloud_manifest(), FIXTURE_APP_CONFIG);
        write_minimal_spin_toml(dir.path());
        let args = push_args(&manifest_path, "spin");
        // No --yes, no TTY: must error with the non-interactive error.
        let err = run_config_push_typed::<FixtureConfig>(&args)
            .expect_err("Unsupported + non-TTY + no --yes must error");
        assert!(
            err.contains("--yes") || err.contains("non-interactive") || err.contains("unsupported"),
            "error must mention the constraint: {err}"
        );
    }

    /// `--dry-run` against Spin Cloud (Unsupported) must error immediately
    /// with the dry-run message — the flag's contract is "show the
    /// diff", which is structurally impossible without a remote read-back.
    #[test]
    fn c4_unsupported_dry_run_errors_with_spin_cloud_message() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest_path, _) = setup_project(&spin_cloud_manifest(), FIXTURE_APP_CONFIG);
        write_minimal_spin_toml(dir.path());
        let mut args = push_args(&manifest_path, "spin");
        args.dry_run = true;
        let err = run_config_push_typed::<FixtureConfig>(&args)
            .expect_err("Unsupported + --dry-run must error");
        assert!(
            err.contains("dry-run") && err.contains("unsupported"),
            "error must name both dry-run and unsupported: {err}"
        );
    }

    /// `--yes` against Spin Cloud (Unsupported) skips consent and re-fetch,
    /// writing unconditionally. The write itself will fail because the fake
    /// `spin` binary returns exit 1. The error must come from the write
    /// step, not from the consent gate.
    ///
    /// A fake `spin` binary is injected via PATH so the test is hermetic
    /// whether or not real `spin` is on the developer's machine.
    #[cfg(unix)]
    #[test]
    fn c4_unsupported_yes_flag_passes_consent_reaches_write() {
        let _manifest = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest_path, _) = setup_project(&spin_cloud_manifest(), FIXTURE_APP_CONFIG);
        write_minimal_spin_toml(dir.path());
        // Inject a fake `spin` that returns exit 1 immediately so the
        // write step errors in a controlled, deterministic way without
        // stalling when real `spin` is on PATH.
        let fake = fake_spin_returning("", "Error: fake spin in test", 1);
        let _prepend = PathPrepend::new(fake.path());
        let mut args = push_args(&manifest_path, "spin");
        args.yes = true;
        // With --yes, the push must reach the write step. The fake
        // `spin` returns exit 1, so push_config_entries errors.
        // The error must NOT be the consent message.
        let err = run_config_push_typed::<FixtureConfig>(&args)
            .expect_err("Unsupported + --yes must reach the write step");
        assert!(
            !err.contains("non-interactive") && !err.contains("aborted by operator"),
            "error must come from the write step, not consent: {err}"
        );
    }

    // ---------- unified diff renderer ----------

    #[test]
    fn print_unified_diff_inline_emits_similar_format() {
        use crate::config::print_unified_diff_to_writer;
        use serde_json::json;
        let remote = json!({
            "feature": { "new_checkout": false },
            "greeting": "hello",
            "service": { "timeout_ms": 1500_i32 },
        });
        let local = json!({
            "feature": { "new_checkout": true },
            "greeting": "hello",
            "service": { "timeout_ms": 2000_i32 },
        });
        let mut buf = Vec::new();
        print_unified_diff_to_writer(&remote, &local, "aaaaaaaaXX", "bbbbbbbbXX", &mut buf)
            .unwrap();
        let output = String::from_utf8(buf).unwrap();
        // Headers carry the short SHA refs (8-char truncation).
        assert!(
            output.contains("--- remote (sha256: aaaaaaaa)"),
            "missing remote header: {output}"
        );
        assert!(
            output.contains("+++ local  (sha256: bbbbbbbb)"),
            "missing local header: {output}"
        );
        // Hunk header — git-style `@@ -<old_start>,<old_len> +<new_start>,<new_len> @@`.
        assert!(output.contains("@@ "), "missing hunk header: {output}");
        // Changed JSON lines — `-` / `+` carry the full pretty-printed line.
        assert!(
            output.contains("-    \"new_checkout\": false"),
            "missing removed line: {output}"
        );
        assert!(
            output.contains("+    \"new_checkout\": true"),
            "missing added line: {output}"
        );
        assert!(
            output.contains("-    \"timeout_ms\": 1500"),
            "missing removed timeout_ms: {output}"
        );
        assert!(
            output.contains("+    \"timeout_ms\": 2000"),
            "missing added timeout_ms: {output}"
        );
        // Unchanged context — unified-diff prefixes a space.
        assert!(
            output
                .lines()
                .any(|line| line.starts_with("   \"greeting\":")),
            "missing context line for greeting: {output}"
        );
        // Key ordering — render_for_diff sorts keys recursively so
        // `feature` < `greeting` < `service` in the output.
        let feature_pos = output.find("\"feature\"").expect("feature present");
        let greeting_pos = output.find("\"greeting\"").expect("greeting present");
        let service_pos = output.find("\"service\"").expect("service present");
        assert!(feature_pos < greeting_pos, "feature must precede greeting");
        assert!(greeting_pos < service_pos, "greeting must precede service");
    }

    #[test]
    fn print_unified_diff_inline_added_subtree_emits_multiline_block() {
        use crate::config::print_unified_diff_to_writer;
        use serde_json::json;
        // An added subtree shows as a multi-line `+` block, NOT as N
        // per-leaf `(added)` lines — the switch to `similar` over
        // hand-rolled walkers gives the multi-line block format.
        let remote = json!({ "greeting": "hello" });
        let local = json!({
            "greeting": "hello",
            "nested": { "alpha": 1_i32, "beta": 2_i32 },
        });
        let mut buf = Vec::new();
        print_unified_diff_to_writer(&remote, &local, "aa", "bb", &mut buf).unwrap();
        let output = String::from_utf8(buf).unwrap();
        // The added subtree shows as ≥ 3 `+`-prefixed lines covering the
        // opening brace, `"alpha"`, `"beta"`, and closing brace.
        let plus_lines: Vec<&str> = output
            .lines()
            .filter(|line| line.starts_with('+') && !line.starts_with("+++"))
            .collect();
        assert!(
            plus_lines.len() >= 3,
            "expected ≥ 3 added lines for the new subtree, got {plus_lines:?}"
        );
        assert!(
            plus_lines.iter().any(|line| line.contains("\"nested\"")),
            "added lines must include nested key: {plus_lines:?}"
        );
        assert!(
            plus_lines.iter().any(|line| line.contains("\"alpha\"")),
            "added lines must include alpha: {plus_lines:?}"
        );
        assert!(
            plus_lines.iter().any(|line| line.contains("\"beta\"")),
            "added lines must include beta: {plus_lines:?}"
        );
    }

    // ---------- pre-write re-fetch — file-system simulations ----------

    /// Skip-on-equal: first push writes the envelope; second push reads
    /// same envelope and exits early. The axum adapter's re-fetch reads
    /// the same on-disk file (no race), so the second read returns the
    /// same envelope as the first, triggering the concurrent-same-state
    /// skip. This covers the `c4_concurrent_push_with_same_data_skips_write`
    /// scenario using the real axum adapter.
    #[test]
    fn c4_re_fetch_skips_write_when_second_read_matches_local() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.app_config = Some(dir.path().join("demo-app.toml"));
        args.yes = true;

        // First push: MissingStore → writes. Second push: Present(same SHA).
        // On the second push: first read = Present(same SHA) → skip-on-equal
        // exits in the first match arm, BEFORE the re-fetch, so the adapter
        // write is not called a second time.
        run_config_push_typed::<FixtureConfig>(&args).expect("first push");
        run_config_push_typed::<FixtureConfig>(&args)
            .expect("second push must exit early via skip-on-equal (same SHA)");
    }

    /// When the remote has DIFFERENT content from local, --yes causes
    /// the re-fetch to read the same different content (no real race),
    /// emit the "remote changed between diff and write" warning (because
    /// `approved_remote_sha` != re-fetched SHA), and proceed to write.
    /// This verifies the re-fetch path doesn't block a legitimate write.
    #[test]
    fn c4_re_fetch_warns_and_writes_when_remote_has_different_sha() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let (dir, manifest, _) = setup_project(PUSH_MANIFEST, FIXTURE_APP_CONFIG);
        let mut args = push_args(&manifest, "axum");
        args.app_config = Some(dir.path().join("demo-app.toml"));
        args.yes = true;

        // Pre-write an envelope with different content so first read
        // returns Present with a SHA != local.
        let other_data = serde_json::json!({ "greeting": "old-state" });
        write_remote_envelope(dir.path(), "app_config", &make_envelope_json(other_data));

        // Push must succeed: re-fetch sees same different content,
        // approved_remote_sha != re-fetched SHA, so warning is emitted
        // then write proceeds.
        run_config_push_typed::<FixtureConfig>(&args)
            .expect("re-fetch with different SHA must warn and write");

        // Verify write happened (file updated with new envelope).
        let raw = fs::read_to_string(dir.path().join(".edgezero/local-config-app_config.json"))
            .expect("file must exist after write");
        assert!(
            raw.contains("greeting"),
            "written envelope has greeting: {raw}"
        );
    }

    // -------------------------------------------------------------------
    // diff runs run_shared_checks (adapter manifest + collision)
    // -------------------------------------------------------------------

    /// `run_config_diff_typed` must run
    /// `run_shared_checks` (which includes `validate_adapter_manifest`)
    /// before reaching the remote-read step.  A broken Spin
    /// `spin.toml` (no `[component.*]` sections) triggers
    /// `validate_adapter_manifest` inside `run_adapter_shared_checks`,
    /// which must be caught even on a read-only diff.
    #[test]
    fn diff_typed_runs_shared_checks() {
        let _lock = manifest_guard().lock().expect("manifest guard");
        let manifest_spin = r#"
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

[stores.secrets]
ids = ["default"]
"#;
        let (dir, manifest_path, _) = setup_project(manifest_spin, FIXTURE_APP_CONFIG);
        // spin.toml with ZERO components — Spin's validate_adapter_manifest
        // must reject before the function reaches the remote-read step.
        fs::write(
            dir.path().join("spin.toml"),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n",
        )
        .expect("write spin.toml");
        let diff_args = ConfigDiffArgs {
            adapter: "spin".to_owned(),
            app_config: None,
            exit_code: false,
            format: DiffFormat::Unified,
            key: None,
            local: false,
            manifest: manifest_path.clone(),
            no_env: true,
            runtime_config: None,
            store: None,
            staging: false,
        };
        let err = run_config_diff_typed::<FixtureConfig>(&diff_args)
            .expect_err("missing [component.*] must fail Spin's shared-check preflight in diff");
        assert!(
            err.contains("no [component.*]") || err.contains("component"),
            "error must come from Spin's shared validate_adapter_manifest: {err}"
        );
    }

    // -------------------------------------------------------------------
    // diff runs typed_secret_checks + adapter_typed_checks
    // -------------------------------------------------------------------

    /// A NESTED `#[secret]` that is present but empty must be caught by the
    /// path-aware `typed_secret_checks` on `diff` — before any remote read —
    /// and the error must name the dotted path.
    #[test]
    fn diff_typed_rejects_empty_nested_secret() {
        #[derive(Debug, Deserialize, Serialize, Validate)]
        #[serde(deny_unknown_fields)]
        struct DiffInner {
            server_side_key: String,
        }
        #[derive(Debug, Deserialize, Serialize, Validate)]
        #[serde(deny_unknown_fields)]
        struct DiffNestedConfig {
            greeting: String,
            #[validate(nested)]
            integrations: DiffInner,
        }
        impl AppConfigMeta for DiffNestedConfig {
            fn secret_fields() -> Vec<SecretField> {
                vec![SecretField {
                    kind: SecretKind::KeyInDefault,
                    path: vec![
                        SecretPathSegment::Field(Cow::Borrowed("integrations")),
                        SecretPathSegment::Field(Cow::Borrowed("server_side_key")),
                    ],
                    optional: false,
                }]
            }
        }

        let app_config = r#"
greeting = "hello"

[integrations]
server_side_key = ""
"#;
        let manifest = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        let (_dir, manifest_path, _) = setup_project(manifest, app_config);
        let diff_args = ConfigDiffArgs {
            adapter: "axum".to_owned(),
            app_config: None,
            exit_code: false,
            format: DiffFormat::Unified,
            key: None,
            local: false,
            manifest: manifest_path.clone(),
            no_env: true,
            runtime_config: None,
            store: None,
            staging: false,
        };
        // The nested empty secret must be rejected by the path-aware
        // typed_secret_checks before the remote-read step, naming the path.
        let err = run_config_diff_typed::<DiffNestedConfig>(&diff_args)
            .expect_err("empty nested #[secret] must be rejected by diff typed_secret_checks");
        assert!(
            err.contains("integrations.server_side_key") && err.contains("non-empty"),
            "error names the nested dotted secret path: {err}"
        );
    }

    /// `run_config_diff_typed` must run the same
    /// structural checks as push, including `typed_secret_checks`.  A
    /// `#[secret]` field that is present but empty must be rejected even
    /// on a read-only diff operation.
    #[test]
    fn diff_typed_rejects_typed_secret_collision() {
        // Fixture config with a `#[secret]` field.  An EMPTY api_token
        // triggers `typed_secret_checks`' non-empty guard — this is the
        // simplest structural error that passes `validate_excluding_secrets`
        // but must be caught by `typed_secret_checks`.
        #[derive(Debug, Deserialize, Serialize, Validate)]
        #[serde(deny_unknown_fields)]
        struct DiffSecretConfig {
            api_token: String,
            #[validate(length(min = 1_u64))]
            greeting: String,
        }
        impl AppConfigMeta for DiffSecretConfig {
            fn secret_fields() -> Vec<SecretField> {
                vec![SecretField {
                    kind: SecretKind::KeyInDefault,
                    path: vec![SecretPathSegment::Field(Cow::Borrowed("api_token"))],
                    optional: false,
                }]
            }
        }

        let app_config_empty_secret = r#"
api_token = ""
greeting = "hello"
"#;
        let manifest = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"
[adapters.axum.commands]
build = "echo"
deploy = "echo"
serve = "echo"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        let (_dir, manifest_path, _) = setup_project(manifest, app_config_empty_secret);
        let diff_args = ConfigDiffArgs {
            adapter: "axum".to_owned(),
            app_config: None,
            exit_code: false,
            format: DiffFormat::Unified,
            key: None,
            local: false,
            manifest: manifest_path.clone(),
            no_env: true,
            runtime_config: None,
            store: None,
            staging: false,
        };
        // typed_secret_checks must catch the empty `#[secret]` field
        // before the function reaches the remote-read step.
        let err = run_config_diff_typed::<DiffSecretConfig>(&diff_args)
            .expect_err("empty #[secret] field must be rejected by diff typed_secret_checks");
        assert!(
            err.contains("api_token") && err.contains("non-empty"),
            "error names the empty secret field: {err}"
        );
    }

    #[test]
    fn run_typed_preflight_smoke_passes_for_valid_typed_config() {
        let _lock = manifest_guard().lock().unwrap();
        let (_dir, manifest, _) = setup_project(VALID_MANIFEST, FIXTURE_APP_CONFIG);
        let ctx = load_validation_context_with_options(&manifest, None, false, false).unwrap();
        let load_opts = {
            let mut load_opts = AppConfigLoadOptions::default();
            load_opts.env_overlay = false;
            load_opts
        };
        let typed: FixtureConfig = app_config::deserialize_app_config_with_options(
            ctx.app_config_path(),
            ctx.app_name(),
            &load_opts,
        )
        .unwrap();
        run_typed_preflight(&typed, &ctx, None).unwrap();
    }
}
