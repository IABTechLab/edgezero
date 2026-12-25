use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, PoisonError, RwLock};

#[cfg(feature = "cli")]
use crate::local::{AdapterLocalContext, AdapterLocalLayout};
use edgezero_core::manifest::Manifest;
use edgezero_core::{Capability, CapabilitySupport, PlatformMetadata};

static REGISTRY: LazyLock<RwLock<HashMap<String, &'static dyn Adapter>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Select the physical event endpoints used by an application from a verified
/// config envelope's data. The projection must not resolve or report secrets.
/// A failed projection is not equivalent to an inactive selection.
#[cfg(feature = "cli")]
#[derive(Clone, Copy, Debug)]
pub struct EventConfigProjection {
    /// Resolve only active destinations, preserving per-stream validation.
    pub project: fn(&serde_json::Value) -> Result<Vec<String>, String>,
    /// Logical store link used by the deployed application.
    pub store_alias: &'static str,
}

/// Actions the `EdgeZero` CLI can request from an adapter implementation.
///
/// `AuthLogin` / `AuthLogout` / `AuthStatus` dispatch the platform's
/// native sign-in flow (`wrangler login`, `fastly profile create`,
/// `spin cloud login`, …). The adapter chooses whether to shell out
/// to a CLI, call an HTTP API, or no-op — the CLI doesn't care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AdapterAction {
    AuthLogin,
    AuthLogout,
    AuthStatus,
    Build,
    Deploy,
    /// Stage a draft platform version without activating it. Fastly
    /// clones the active service version, uploads the built package
    /// to it, then marks it staged; other adapters return an
    /// "unsupported" error. Part of the Fastly staging lifecycle.
    DeployStaging,
    /// Report the active platform version, which the CLI emits as
    /// `version=<N>` so a CI action can capture it. Fastly resolves the
    /// active service version; other adapters return "unsupported".
    /// Companion to `Deploy` for the staging lifecycle.
    EmitVersion,
    /// Probe a deployed version's health. The outcome carries a `failure`
    /// when unhealthy after retries, which the CLI turns into a non-zero
    /// exit. Fastly curls the domain (or its staging IP resolved from the
    /// Fastly API); other adapters return "unsupported".
    Healthcheck,
    /// Roll a service back: production activates the previous version,
    /// staging deactivates the staged version. Fastly-only; other
    /// adapters return "unsupported".
    Rollback,
    Serve,
}

/// What an [`Adapter::execute`], [`Adapter::deploy`] or
/// [`Adapter::finalize_deploy`] call produced. The CLI renders it as the
/// pre-existing text output or, under `--format json`, as a JSON result, so
/// adapters report data here instead of printing it.
///
/// A negative result the action still measured is an `Ok` outcome that says
/// so: an unhealthy probe or a deploy that failed after creating a version
/// carries a `failure` message, and an unauthenticated session is
/// [`AuthState::Unauthenticated`]. The CLI turns these into a non-zero exit.
/// `Err` is reserved for "no result could be determined".
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ActionOutcome {
    ActiveVersion(ActiveVersionOutcome),
    AuthStatus(AuthStatusOutcome),
    Build(BuildOutcome),
    Deploy(DeployOutcome),
    /// Nothing structured to report (login, logout, serve, a manifest
    /// command override, or a legacy Fastly production deploy before
    /// `finalize_deploy` resolves its version).
    Empty,
    Healthcheck(HealthcheckOutcome),
    Rollback(RollbackOutcome),
}

/// Result of [`AdapterAction::EmitVersion`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActiveVersionOutcome {
    pub service_id: String,
    /// `None` when the service has no active version yet.
    pub version: Option<u64>,
}

/// Result of [`AdapterAction::AuthStatus`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthStatusOutcome {
    pub state: AuthState,
}

/// Session state reported by `auth status`.
///
/// Deliberately exhaustive (like [`ProvisionAction`] and [`StoreKind`]): the
/// CLI maps each variant onto its versioned JSON schema, so a new variant must
/// fail to compile there until the schema covers it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthState {
    Authenticated,
    /// The adapter has no remote auth surface (axum).
    NotApplicable,
    Unauthenticated {
        /// Why the session is not authenticated.
        reason: String,
    },
}

/// Result of [`AdapterAction::Build`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildOutcome {
    /// The built artifact, when the adapter knows it.
    pub artifact: Option<PathBuf>,
}

/// Result of [`Adapter::deploy`] or [`Adapter::finalize_deploy`].
///
/// A deploy that fails after creating a platform version still reports it,
/// with `failure` set, so a caller can inspect or recover that version.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DeployOutcome {
    /// `None` when the deploy succeeded; why it failed otherwise.
    pub failure: Option<String>,
    /// SHA-256 of the deployed package, when the adapter verified one.
    pub package_sha256: Option<String>,
    /// The service the deploy targeted, when the adapter resolved one.
    pub service_id: Option<String>,
    /// The platform version the deploy created, staged or activated, when known.
    pub version: Option<DeployedVersion>,
}

/// A platform version a deploy created, and what happened to it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeployedVersion {
    pub number: u64,
    pub state: DeployedVersionState,
}

/// What a deploy did with a [`DeployedVersion`].
///
/// Deliberately exhaustive: the CLI maps each variant onto its versioned JSON
/// schema.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeployedVersionState {
    /// The deploy's target draft, which the platform still shows as unlocked,
    /// inactive and not staged.
    Draft,
    /// Live on the deploy's target: activated for production, the active
    /// staging version for a staging deploy.
    Published,
    /// Not confirmed either way: a publish was attempted, or the readback
    /// showed it locked, published only to the other target, not listed, or
    /// failed, or a reported version could not be verified active.
    Unknown,
}

/// Result of [`AdapterAction::Healthcheck`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HealthcheckOutcome {
    /// Probes actually made.
    pub attempts: u32,
    pub domain: String,
    /// `None` when healthy; why the probe is unhealthy otherwise.
    pub failure: Option<String>,
    pub path: String,
    pub service_id: String,
    pub staging: bool,
    pub staging_ip: Option<String>,
    /// The last HTTP status observed, if any probe got a response. curl's
    /// `000` (no HTTP response) is `Some(0)`; the CLI's JSON result reports
    /// it as `null`.
    pub status_code: Option<u16>,
    pub version: u64,
    /// Whether `version` was verified ACTIVE before and after the probe.
    pub version_verified: bool,
}

impl HealthcheckOutcome {
    /// Whether the probe came back healthy.
    #[inline]
    #[must_use]
    pub const fn healthy(&self) -> bool {
        self.failure.is_none()
    }
}

/// Result of [`AdapterAction::Rollback`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RollbackOutcome {
    /// The re-activated version (`None` for a staging rollback).
    pub rolled_back_to: Option<u64>,
    pub service_id: String,
    pub staging: bool,
    /// The version rolled back from, or the staged version deactivated.
    pub version: u64,
}

/// Provision dispatch mode. `Cloud` keeps today's cloud-CLI shell-out
/// behaviour; `Local` writes adapter-local emulator state (no cloud
/// calls). Threaded through `Adapter::provision` so each adapter
/// branches once at the top of its impl. See spec §"CLI / trait
/// surface".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProvisionMode {
    Cloud,
    Local,
}

/// Adapter-emitted deployed identifiers. Kept neutral (string-keyed
/// maps only) so `edgezero-adapter` stays dep-free of
/// `edgezero-core` -- the CLI maps this into the strongly typed
/// `ManifestAdapterDeployed` shape when writing `edgezero.toml`.
/// See spec §"Writeback ownership".
#[derive(Debug, Default, Clone)]
#[non_exhaustive]
pub struct AdapterDeployedState {
    pub fields: BTreeMap<String, String>,
    pub sub_tables: BTreeMap<String, BTreeMap<String, String>>,
}

/// Return value of `Adapter::provision` (and `provision_typed`).
/// `entries` say what provision did, one per status line, in order: the
/// text output prints their messages and `--format json` reports them.
/// `deployed`, when `Some`, records the cloud-returned identifiers the CLI
/// persists into `edgezero.toml`'s `[adapters.<name>.deployed]` block. Local
/// provision returns `deployed: None`.
#[derive(Debug, Default, Clone)]
#[non_exhaustive]
pub struct ProvisionOutcome {
    pub deployed: Option<AdapterDeployedState>,
    /// What provision did, in order. Each entry's `message` is one line of
    /// the text output.
    pub entries: Vec<ProvisionEntry>,
    /// A partial-failure error. When `Some`, provision did NOT fully
    /// succeed, but `deployed` still carries the DURABLE identifiers
    /// created before the failure (e.g. Cloudflare namespaces already
    /// created via `wrangler kv namespace create`). The CLI persists
    /// `deployed` FIRST -- so a partially-created set is checkpointed
    /// into tracked `edgezero.toml` and not lost -- THEN propagates
    /// this error. Adapters that fully succeed leave it `None`.
    pub error: Option<String>,
}

impl ProvisionOutcome {
    /// Construct from typed entries, with no deployed writeback.
    #[inline]
    #[must_use]
    pub fn from_entries(entries: Vec<ProvisionEntry>) -> Self {
        Self {
            deployed: None,
            entries,
            error: None,
        }
    }

    /// Construct with status lines and no deployed writeback; each line
    /// becomes a [`ProvisionAction::Note`]. This is the common case for
    /// local-mode provision (spec §"Writeback ownership": local returns
    /// `deployed: None`).
    #[inline]
    #[must_use]
    pub fn from_status_lines(status_lines: Vec<String>) -> Self {
        Self::from_entries(status_lines.into_iter().map(ProvisionEntry::note).collect())
    }

    /// The text output's lines: each entry's message, in order.
    #[inline]
    #[must_use]
    pub fn status_lines(&self) -> Vec<&str> {
        self.entries
            .iter()
            .map(|entry| entry.message.as_str())
            .collect()
    }

    /// Attach cloud-returned deployed identifiers to persist into
    /// `edgezero.toml`.
    #[inline]
    #[must_use]
    pub fn with_deployed(mut self, deployed: AdapterDeployedState) -> Self {
        self.deployed = Some(deployed);
        self
    }

    /// Attach a partial-failure error while keeping the durable
    /// `deployed` identifiers already produced. See [`Self::error`].
    #[inline]
    #[must_use]
    pub fn with_error(mut self, error: String) -> Self {
        self.error = Some(error);
        self
    }
}

/// Canonical application target selected by the CLI before adapter dispatch.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct AdapterExecutionTarget {
    adapter_crate: Option<PathBuf>,
    app_root: PathBuf,
    component: Option<String>,
    environment_defaults: Vec<(String, String)>,
    platform_manifest: Option<PathBuf>,
}

impl AdapterExecutionTarget {
    /// Validated Cargo crate directory for the selected adapter.
    #[must_use]
    #[inline]
    pub fn adapter_crate(&self) -> Option<&Path> {
        self.adapter_crate.as_deref()
    }

    /// Canonical application root used for this action.
    #[must_use]
    #[inline]
    pub fn app_root(&self) -> &Path {
        &self.app_root
    }

    /// Optional platform component selected by the manifest.
    #[must_use]
    #[inline]
    pub fn component(&self) -> Option<&str> {
        self.component.as_deref()
    }

    /// Selected-manifest defaults not already supplied by the parent environment.
    /// Declaration order is retained; child commands apply the last applicable value.
    #[must_use]
    #[inline]
    pub fn environment_defaults(&self) -> &[(String, String)] {
        &self.environment_defaults
    }

    /// Construct a target after the caller has canonicalized and validated it.
    #[must_use]
    #[inline]
    pub fn new(
        app_root: PathBuf,
        component: Option<String>,
        platform_manifest: Option<PathBuf>,
    ) -> Self {
        Self {
            app_root,
            component,
            adapter_crate: None,
            environment_defaults: Vec::new(),
            platform_manifest,
        }
    }

    /// Canonical platform manifest selected for this action, when applicable.
    #[must_use]
    #[inline]
    pub fn platform_manifest(&self) -> Option<&Path> {
        self.platform_manifest.as_deref()
    }

    /// Carry the selected crate without rediscovering it from the working directory.
    #[must_use]
    #[inline]
    pub fn with_adapter_crate(mut self, path: PathBuf) -> Self {
        self.adapter_crate = Some(path);
        self
    }

    /// Carry filtered runtime defaults to the adapter without mutating process state.
    #[must_use]
    #[inline]
    pub fn with_environment_defaults(mut self, defaults: Vec<(String, String)>) -> Self {
        self.environment_defaults = defaults;
        self
    }
}

/// Logical store ids declared by the application manifest for a deploy.
///
/// This stays platform-neutral: each adapter decides whether and how its
/// runtime needs these declarations materialized.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DeployStoreIds {
    pub config: Vec<String>,
    pub kv: Vec<String>,
    pub secrets: Vec<String>,
}

impl DeployStoreIds {
    /// Whether the application declares no runtime stores of any kind.
    #[must_use]
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.config.is_empty() && self.kv.is_empty() && self.secrets.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DeployOwnership {
    AdapterManaged,
    #[default]
    ManifestCommand,
}

/// Structured application context for an adapter deploy.
///
/// Native-CLI passthrough remains in the separate `args` slice. EdgeZero-owned
/// deployment data belongs here so it cannot collide with provider CLI flags.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AdapterDeployContext {
    pub adapter_manifest_path: Option<PathBuf>,
    /// Exact application manifest loaded by the generic CLI.
    pub application_manifest_path: Option<PathBuf>,
    /// Canonical root of an extracted immutable application release.
    pub application_release_root: Option<PathBuf>,
    /// Pinned runtime target; deployment must not rediscover source from cwd.
    pub execution_target: Option<AdapterExecutionTarget>,
    /// Set under `--format json`, the only output that shows a failed deploy's
    /// `version_state`. Adapters may skip a provider readback when unset.
    pub report_version_state: bool,
    pub service_id: Option<String>,
    pub staging: bool,
    pub stores: DeployStoreIds,
    pub variable_defaults: BTreeMap<String, String>,
}

/// A declared logical store id paired with the selected provider resource name.
///
/// The CLI resolves `EDGEZERO__STORES__<KIND>__<ID>__NAME` once before a
/// provider operation. Adapters decide how the selected resource is exposed to
/// package code: some runtimes open the selected platform binding directly,
/// while Fastly links the selected physical resource under the logical id.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedStoreId {
    /// The logical id declared in `[stores.<kind>].ids`. Used for
    /// human-facing messages and for the validate/strict checks.
    pub logical: String,
    /// The provider resource or binding selected by
    /// `EDGEZERO__STORES__<KIND>__<LOGICAL>__NAME`, falling back to the logical
    /// id when unset. This is not necessarily the alias opened by package code.
    pub platform: String,
}

impl ResolvedStoreId {
    /// Shorthand for the common case where the platform name
    /// equals the logical id (no env override applied).
    #[must_use]
    #[inline]
    pub fn from_logical<S>(logical: S) -> Self
    where
        S: Into<String>,
    {
        let logical_str = logical.into();
        Self {
            platform: logical_str.clone(),
            logical: logical_str,
        }
    }

    /// Test helper: collect a slice of logical ids into a
    /// `Vec<ResolvedStoreId>` with platform names defaulted to the
    /// logical ids themselves (no env overlay). Keeps the
    /// per-adapter test fixtures terse.
    #[must_use]
    #[inline]
    pub fn from_logicals(logicals: &[&str]) -> Vec<Self> {
        logicals.iter().copied().map(Self::from_logical).collect()
    }

    /// Construct a resolved id with explicit logical and platform
    /// names. Useful for tests that exercise the env-overlay
    /// case + for the CLI's manual `resolve_kind` helper.
    #[must_use]
    #[inline]
    pub fn new<L, P>(logical: L, platform: P) -> Self
    where
        L: Into<String>,
        P: Into<String>,
    {
        Self {
            logical: logical.into(),
            platform: platform.into(),
        }
    }
}

/// Per-kind store ids extracted from `[stores.<kind>].ids` in the
/// manifest, with each id paired against its env-resolved platform
/// name (`EDGEZERO__STORES__<KIND>__<ID>__NAME` or the id itself).
/// Handed to [`Adapter::provision`] so the adapter writes the
/// PLATFORM name into the per-platform manifest -- not the
/// logical id, which the runtime would never look up.
///
/// Empty slices mean the user didn't declare that store kind.
#[derive(Clone, Copy, Debug)]
pub struct ProvisionStores<'stores> {
    pub config: &'stores [ResolvedStoreId],
    pub kv: &'stores [ResolvedStoreId],
    pub secrets: &'stores [ResolvedStoreId],
}

/// One provision step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProvisionEntry {
    pub action: ProvisionAction,
    /// The exact line the text output prints (may span several lines).
    pub message: String,
    /// The store the step concerns; `None` for adapter-level notes.
    pub store: Option<ProvisionStoreRef>,
}

impl ProvisionEntry {
    /// An entry about one declared store.
    #[inline]
    #[must_use]
    pub fn for_store(
        action: ProvisionAction,
        kind: StoreKind,
        store: &ResolvedStoreId,
        message: String,
    ) -> Self {
        Self {
            action,
            message,
            store: Some(ProvisionStoreRef {
                kind,
                logical: store.logical.clone(),
                platform: store.platform.clone(),
            }),
        }
    }

    /// An adapter-level note that concerns no single store.
    #[inline]
    #[must_use]
    pub fn note(message: String) -> Self {
        Self {
            action: ProvisionAction::Note,
            message,
            store: None,
        }
    }
}

/// What a provision step did (or would do, under `dry_run`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProvisionAction {
    AlreadyPresent,
    Created,
    /// Provision has nothing to do for this store: the platform manages it,
    /// or it needs manual setup the entry's message describes.
    NotApplicable,
    Note,
    WouldCreate,
}

/// The store a [`ProvisionEntry`] concerns.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProvisionStoreRef {
    pub kind: StoreKind,
    /// The declared logical id.
    pub logical: String,
    pub platform: String,
}

/// A `[stores.<kind>]` kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoreKind {
    Config,
    Kv,
    Secrets,
}

/// What [`Adapter::gc_config_entries`] found and did.
///
/// A run whose deletes partly failed is still `Ok`: `failure` describes what
/// failed, and the CLI turns it into a non-zero exit.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GcReport {
    /// Entries deleted; `None` on a dry run.
    pub deleted: Option<usize>,
    /// Entries in the store.
    pub entries: usize,
    /// `None` unless a delete failed.
    pub failure: Option<GcFailure>,
    pub generations_planned: usize,
    pub kept_roots: Vec<String>,
    /// Orphan chunks planned for deletion, with their ages.
    pub planned: Vec<GcCandidate>,
    pub referenced_chunks: usize,
    /// Orphans too recent for the `older_than` window.
    pub retained_recent: usize,
    pub roots: usize,
    /// The platform's id for the swept store, when resolved.
    pub store_id: Option<String>,
    /// The human-readable report, rendered only by the text output.
    pub text_lines: Vec<String>,
    /// Chunk-shaped entries left untouched because they could not be proved.
    pub unprovable: usize,
    pub warnings: Vec<String>,
}

/// The deletes a `config gc` run could not complete.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GcFailure {
    /// The operator-facing report and recovery text.
    pub diagnostic: String,
    /// Keys whose delete failed (never empty).
    pub failed: Vec<String>,
    /// Keys left in a generation that lost a sibling to a confirmed delete.
    pub stranded: Vec<String>,
    /// Keys whose generation's only failure has an unknown outcome.
    pub uncertain: Vec<String>,
}

/// One orphan chunk `config gc` would delete.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GcCandidate {
    pub age_secs: u64,
    pub key: String,
}

impl ProvisionStores<'_> {
    /// Reject two logical ids of the same kind that differ only by
    /// ASCII case.
    ///
    /// Adapters that write line-oriented local files (Cloudflare's
    /// `.dev.vars`, Fastly's `.env`) emit one
    /// `EDGEZERO__STORES__<KIND>__<LOGICAL>__NAME="<platform>"` line
    /// per store, upper-casing the logical id. That derivation is
    /// lossy: `[stores.kv.myStore]` and `[stores.kv.MYSTORE]` are two
    /// distinct manifest entries (TOML keys are case-sensitive) that
    /// both emit `EDGEZERO__STORES__KV__MYSTORE__NAME`. `env_file`'s
    /// key-normalised dedup then keeps the FIRST line and silently
    /// drops the second, so the second store resolves to the first
    /// store's platform name at runtime -- reads and writes land in
    /// the wrong store with no error anywhere.
    ///
    /// Kind is part of the env name, so ids only collide within a
    /// kind: a `config` and a `kv` store may share a logical id.
    ///
    /// # Errors
    /// Returns an error naming both colliding ids and their kind.
    #[inline]
    pub fn reject_case_colliding_logical_ids(&self) -> Result<(), String> {
        for (kind, stores) in [
            ("CONFIG", self.config),
            ("KV", self.kv),
            ("SECRETS", self.secrets),
        ] {
            let mut seen: BTreeMap<String, &str> = BTreeMap::new();
            for store in stores {
                let upper = store.logical.to_ascii_uppercase();
                if let Some(prev) = seen.insert(upper.clone(), store.logical.as_str())
                    && prev != store.logical
                {
                    return Err(format!(
                        "[stores.{kind_lower}] declares both `{prev}` and `{this}`, which differ \
                         only by case. `provision --local` writes one \
                         `EDGEZERO__STORES__{kind}__{upper}__NAME` line per store, upper-casing \
                         the logical id, so both would target the same variable and one store \
                         would silently resolve to the other's platform name. Rename one so the \
                         ids differ by more than case.",
                        kind_lower = kind.to_ascii_lowercase(),
                        this = store.logical,
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Execution context passed to [`Adapter::execute`] carrying the
/// manifest-derived working directory and child environment.
///
/// Exists because the CLI has two dispatch paths for
/// `build` / `deploy` / `serve` / `auth`:
///
/// * `[adapters.<name>.commands].<action>` is set -> the CLI spawns
///   that shell command itself, applying the manifest root as cwd and
///   the resolved environment (bind hints, `[environment.variables]`,
///   the provision-written `.env` overlay) to the child.
/// * the command is unset -> the CLI falls back to the registered
///   adapter's `execute`, which spawns its own vendor CLI.
///
/// The fallback used to receive only the action and passthrough args,
/// so everything the first path applies was silently dropped: a
/// `serve` would start the app with none of the secrets from its
/// `.env` file and resolve its manifest from the process cwd rather
/// than the project root. This
/// struct is how the second path receives the same context as the
/// first.
///
/// The env pairs are fully resolved by the CLI -- precedence between
/// parent env, manifest variables, bind hints and the `.env` overlay
/// is already applied, and entries the parent process already exports
/// are already dropped. Adapters MUST apply them verbatim
/// (`cmd.envs(ctx.env())`) rather than re-deriving precedence.
///
/// Built via [`Self::new`] + the `with_*` setters; `#[non_exhaustive]`
/// keeps construction inside the builder so future fields don't break
/// out-of-tree adapters that only RECEIVE it.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct AdapterExecContext<'ctx> {
    adapter_component: Option<&'ctx str>,
    adapter_crate: Option<&'ctx Path>,
    adapter_manifest: Option<&'ctx Path>,
    cwd: Option<&'ctx Path>,
    env: &'ctx [(String, String)],
    #[cfg(feature = "cli")]
    event_config: Option<EventConfigProjection>,
}

#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "group context construction and fluent setters before the matching accessors"
)]
impl<'ctx> AdapterExecContext<'ctx> {
    /// Borrow a target already selected and validated by the shared CLI.
    #[must_use]
    #[inline]
    pub fn from_target(target: &'ctx AdapterExecutionTarget) -> Self {
        let mut context = Self::new()
            .with_cwd(target.app_root())
            .with_env(target.environment_defaults());
        if let Some(path) = target.platform_manifest() {
            context = context.with_adapter_manifest(path);
        }
        if let Some(path) = target.adapter_crate() {
            context = context.with_adapter_crate(path);
        }
        if let Some(component) = target.component() {
            context = context.with_adapter_component(component);
        }
        context
    }

    /// Empty context: no cwd override, no env overrides. Adapters
    /// behave exactly as they did before the context existed.
    #[must_use]
    #[inline]
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "cli")]
            event_config: None,
            cwd: None,
            env: &[],
            adapter_manifest: None,
            adapter_crate: None,
            adapter_component: None,
        }
    }

    /// Attach the application's projection for version-specific publication checks.
    #[cfg(feature = "cli")]
    #[must_use]
    #[inline]
    pub fn with_event_config(mut self, projection: EventConfigProjection) -> Self {
        self.event_config = Some(projection);
        self
    }

    /// Application-specific selection for the config linked to a deployment or rollback.
    #[cfg(feature = "cli")]
    #[must_use]
    #[inline]
    pub fn event_config(&self) -> Option<EventConfigProjection> {
        self.event_config
    }

    /// Directory the adapter's spawned CLI should run in -- the
    /// manifest root, NOT the process cwd.
    #[must_use]
    #[inline]
    pub fn with_cwd(mut self, cwd: &'ctx Path) -> Self {
        self.cwd = Some(cwd);
        self
    }

    /// The manifest-declared, project-root-resolved
    /// `[adapters.<name>.adapter].manifest` path. When set, an adapter
    /// MUST use it verbatim instead of scanning the workspace for its
    /// per-platform manifest -- ambient discovery can pick the wrong
    /// manifest in a nested / multi-app layout, or follow a symlink off
    /// the validated tree.
    #[must_use]
    #[inline]
    pub fn with_adapter_manifest(mut self, adapter_manifest: &'ctx Path) -> Self {
        self.adapter_manifest = Some(adapter_manifest);
        self
    }

    /// The manifest-declared, project-root-resolved
    /// `[adapters.<name>.adapter].crate` directory -- the crate root
    /// holding `Cargo.toml`.
    ///
    /// Adapters MUST NOT assume `Cargo.toml` sits beside the platform
    /// manifest: a declared nested manifest such as
    /// `crates/server/config/spin.toml` would resolve
    /// `crates/server/config/Cargo.toml`, which does not exist. When
    /// this is set it names the real crate root; the manifest's parent
    /// is only a fallback for standalone (no-context) invocations.
    #[must_use]
    #[inline]
    pub fn with_adapter_crate(mut self, adapter_crate: &'ctx Path) -> Self {
        self.adapter_crate = Some(adapter_crate);
        self
    }

    /// The manifest-declared `[adapters.<name>.adapter].component` selector,
    /// naming WHICH `[component.*]` this build targets in a multi-component
    /// `spin.toml`. Adapters use it to refresh the SELECTED component's module
    /// (not one matched by source basename, which skips a custom filename and
    /// clobbers siblings sharing the crate basename).
    #[must_use]
    #[inline]
    pub fn with_adapter_component(mut self, adapter_component: &'ctx str) -> Self {
        self.adapter_component = Some(adapter_component);
        self
    }

    /// Fully-resolved `(key, value)` pairs to set on the child.
    #[must_use]
    #[inline]
    pub fn with_env(mut self, env: &'ctx [(String, String)]) -> Self {
        self.env = env;
        self
    }

    /// The manifest root, when the CLI resolved one. `None` means the
    /// adapter should keep its existing cwd behaviour.
    #[must_use]
    #[inline]
    pub fn cwd(&self) -> Option<&'ctx Path> {
        self.cwd
    }

    /// Resolved child-env pairs. Apply verbatim; see the type docs.
    #[must_use]
    #[inline]
    pub fn env(&self) -> &'ctx [(String, String)] {
        self.env
    }

    /// The declared adapter-manifest path, when the CLI loaded a
    /// manifest. `Some` means the adapter must NOT run ambient
    /// discovery -- see [`Self::with_adapter_manifest`].
    #[must_use]
    #[inline]
    pub fn adapter_manifest(&self) -> Option<&'ctx Path> {
        self.adapter_manifest
    }

    /// The declared adapter crate root, when the CLI loaded a manifest.
    /// `Some` means `Cargo.toml` lives HERE, not necessarily beside the
    /// platform manifest -- see [`Self::with_adapter_crate`].
    #[must_use]
    #[inline]
    pub fn adapter_crate(&self) -> Option<&'ctx Path> {
        self.adapter_crate
    }

    /// The declared `[adapters.<name>.adapter].component` selector, when set.
    #[must_use]
    #[inline]
    pub fn adapter_component(&self) -> Option<&'ctx str> {
        self.adapter_component
    }

    /// Apply this context to a [`Command`] the adapter is about to
    /// spawn. Adapters should prefer this over reading the accessors
    /// so cwd/env handling stays identical across every adapter.
    #[inline]
    pub fn apply(&self, command: &mut Command) {
        if let Some(cwd) = self.cwd {
            command.current_dir(cwd);
        }
        for (key, value) in self.env {
            command.env(key, value);
        }
    }
}

/// Context passed to [`Adapter::push_config_entries`] and
/// [`Adapter::push_config_entries_local`] carrying already-resolved
/// `config push` overlay values.
///
/// The CLI's `dispatch_push` builds this via the builder API
/// ([`Self::new`] + the `with_*` setters) so future fields can be
/// added without breaking out-of-tree adapters that just RECEIVE
/// it via the trait method. `#[non_exhaustive]` enforces that
/// downstream construction stays inside the builder.
///
/// Lifetime: borrows the resolved strings from the CLI's owned
/// `PushContext` (config.rs) so adapters see `Option<&_>` without
/// any extra cloning.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct AdapterPushContext<'ctx> {
    /// `true` when `[adapters.<name>.adapter].cloud = true` -- the SOLE
    /// signal that config `push`/`diff` should target the platform CLOUD
    /// store (Spin's Fermyon Cloud KV). There is no deploy-command heuristic
    /// and no backward-compatibility fallback: a project reaches cloud only
    /// when it sets this flag explicitly.
    pub cloud_target: bool,
    /// Active physical destinations resolved from the exact document being pushed.
    pub event_endpoints: &'ctx [String],
    /// `true` when the operator passed `--local`. Adapters that
    /// have a separate local-emulator path use this to pick the
    /// right writeback target; adapters where local == default
    /// can ignore it.
    pub local: bool,
    /// Already-resolved path to the adapter's runtime configuration
    /// file (e.g. Spin's `runtime-config.toml`, which declares the
    /// `[key_value_store.<label>]` backends `config push --adapter
    /// spin` dispatches into). `None` means the operator did not
    /// pass `--runtime-config`; the adapter resolves a default
    /// location (typically next to the adapter manifest).
    pub runtime_config_path: Option<&'ctx Path>,
    /// Verify the staged consumer rather than the production one.
    pub staging: bool,
}

#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "keep the local-mode builder adjacent to construction, followed by target-specific options"
)]
impl<'ctx> AdapterPushContext<'ctx> {
    /// Construct a default context: no runtime-config path, prod
    /// (not local). Rust rejects struct-literal construction of
    /// `#[non_exhaustive]` types from outside the defining crate, so
    /// the CLI MUST build via this constructor and the `with_*`
    /// setters below.
    #[must_use]
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach the destinations selected in the proposed config, not the previous blob.
    #[must_use]
    #[inline]
    pub fn with_event_endpoints(mut self, endpoints: &'ctx [String], staging: bool) -> Self {
        self.event_endpoints = endpoints;
        self.staging = staging;
        self
    }

    /// Set the `--local` flag.
    #[must_use]
    #[inline]
    pub fn with_local(mut self, local: bool) -> Self {
        self.local = local;
        self
    }

    /// Set the explicit cloud-target flag (`[adapters.<name>.adapter].cloud`).
    #[must_use]
    #[inline]
    pub fn with_cloud_target(mut self, cloud: bool) -> Self {
        self.cloud_target = cloud;
        self
    }

    /// Set the runtime-config path.
    #[must_use]
    #[inline]
    pub fn with_runtime_config_path(mut self, path: &'ctx Path) -> Self {
        self.runtime_config_path = Some(path);
        self
    }
}

/// Per-secret-key entry passed to
/// [`Adapter::validate_typed_secrets`]. `#[non_exhaustive]` for
/// v2 source-compat; construction goes through `new`.
#[non_exhaustive]
pub struct TypedSecretEntry<'entry> {
    /// Dotted secret-field path label (e.g. `"partners[3].api_key"`).
    pub field_name: String,
    /// Blob value — i.e. the secret-store KEY NAME.
    pub key_value: &'entry str,
    /// Selected provider resource name after the logical store's env override.
    /// Each adapter decides how that selection is exposed at runtime; Fastly
    /// retains the logical alias while selecting physical cloud resources.
    pub platform: String,
    /// Logical secret-store id this key targets (the id declared in
    /// `[stores.secrets].ids`). Used for human-facing wording and the
    /// flat-namespace collision checks.
    pub store_id: &'entry str,
}

impl<'entry> TypedSecretEntry<'entry> {
    /// Construct an entry whose platform name equals its logical id
    /// (no env override). This is the right constructor for tests and
    /// for adapters whose secret stores have no name-override path.
    #[must_use]
    #[inline]
    pub fn new<Name>(store_id: &'entry str, field_name: Name, key_value: &'entry str) -> Self
    where
        Name: Into<String>,
    {
        Self {
            field_name: field_name.into(),
            key_value,
            store_id,
            platform: store_id.to_owned(),
        }
    }

    /// Override the resolved platform store name — the CLI applies the
    /// `EDGEZERO__STORES__SECRETS__<ID>__NAME` overlay and threads the
    /// result in so adapters seed the store the runtime will open.
    #[must_use]
    #[inline]
    pub fn with_platform<P>(mut self, platform: P) -> Self
    where
        P: Into<String>,
    {
        self.platform = platform.into();
        self
    }
}

/// Outcome of a single-key read.
#[non_exhaustive]
pub enum ReadConfigEntry {
    /// The entry EXISTS but its stored value is PROVABLY unusable, AND that was
    /// established without an incomplete read — a hash mismatch, a malformed/foreign
    /// pointer that resolves to a non-envelope, or a referenced chunk CONFIRMED
    /// absent by an authoritative complete listing (persistent loss the blob spec
    /// repairs by re-pushing). Distinct from a read/IO failure (which still
    /// errors): a `config push` can safely overwrite it. This is the runtime's
    /// "re-run config push to repair" contract made real — the push treats it like
    /// an absent remote (proceeds to write) rather than aborting, so a broken
    /// generation is recoverable in-band. The `&'static str` carries a redacted,
    /// human-readable reason.
    ///
    /// The critical qualifier is CONFIRMED. An absence inferred from a single
    /// not-found/404 response is NOT `Corrupt`: a proxy/endpoint or auth failure
    /// returns the same shape, so trusting it could clobber a healthy generation
    /// on an incomplete read. An adapter reports a missing chunk as `Corrupt` ONLY
    /// when a complete, unpaginated listing of the store omits it; otherwise it
    /// fails closed (a hard read error the operator retries). A NEWER format (an
    /// unknown `edgezero_kind`, or a bumped envelope/pointer version) is likewise
    /// NOT `Corrupt`: it is refused with an upgrade error and never overwritten.
    ///
    /// Adapters MAY, but need not, produce this: an adapter that returns a
    /// corrupt value as `Present` still gets the same repair behaviour, because
    /// the generic push layer classifies a `Present` body that does not verify as
    /// an envelope and overwrites it (while a NEWER envelope version is refused
    /// with an upgrade error, never overwritten). So the repair contract holds
    /// for every adapter, and `Corrupt` is an optional precision an adapter adds
    /// when it can cheaply tell corruption from a plain read.
    Corrupt(&'static str),
    /// The store exists but the key is absent (operator hasn't pushed yet,
    /// or pushed under a different key).
    MissingKey,
    /// The store itself is absent — wrangler.toml has no matching binding,
    /// fastly.toml has no setup table, axum's `local-config-<id>.json` file
    /// doesn't exist yet.
    MissingStore,
    /// The remote held the key; the body is the serialised envelope JSON.
    Present(String),
    /// The adapter cannot query the backend for this entry — e.g. Spin
    /// Cloud's CLI exposes no `get`. `&'static str` carries the human-
    /// readable reason. See the four-branch UX.
    Unsupported(&'static str),
}

/// Interface implemented by adapter crates to integrate with the `EdgeZero` CLI.
///
/// The non-`execute` methods carry the adapter's `config validate`
/// rules. Defaults are no-ops; adapters override what they actually need.
pub trait Adapter: Sync + Send {
    /// Report this adapter's support for an application capability.
    ///
    /// The fail-closed default prevents an adapter from accidentally claiming
    /// support merely because a new capability was added to core.
    #[must_use]
    #[inline]
    fn capability(&self, _capability: Capability) -> CapabilitySupport {
        CapabilitySupport::Unsupported
    }

    /// Deploy with EdgeZero-owned inputs carried as typed context and only
    /// provider-native passthrough in `args`.
    ///
    /// Adapters that do not need structured deploy data can use the default
    /// dispatch to their pinned `execute_target` implementation. Report what
    /// the deploy produced (an [`ActionOutcome::Deploy`]) or
    /// [`ActionOutcome::Empty`].
    ///
    /// # Errors
    /// Returns an error string when the deploy fails with no version to
    /// report. A deploy that fails after creating a platform version is not
    /// an `Err`: it returns `Ok(`[`ActionOutcome::Deploy`]`)` with `failure`
    /// set, so the caller still sees the version.
    #[inline]
    fn deploy(
        &self,
        context: &AdapterDeployContext,
        args: &[String],
        exec: &AdapterExecContext<'_>,
    ) -> Result<ActionOutcome, String> {
        let action = if context.staging {
            AdapterAction::DeployStaging
        } else {
            AdapterAction::Deploy
        };
        let target = context
            .execution_target
            .as_ref()
            .ok_or_else(|| "adapter deployment requires a pinned execution target".to_owned())?;
        let selected = target
            .clone()
            .with_environment_defaults(exec.env().to_vec());
        self.execute_target(action, &selected, args)
    }
    /// Names of the `ManifestAdapterDeployed` fields this adapter
    /// reads at provision time. Manifest-level cross-check
    /// (`validate_deployed_field_ownership` in the CLI) rejects
    /// `[adapters.<name>.deployed]` blocks whose populated fields
    /// aren't in this list — catching operator typos and writeback
    /// bugs before they corrupt the deployed state at next provision.
    ///
    /// Default is `&[]` — adapters that don't persist deployed state
    /// (spin, axum today) inherit it.
    #[inline]
    fn deployed_fields(&self) -> &'static [&'static str] {
        &[]
    }

    /// Execute the requested action with optional adapter-specific args.
    ///
    /// `args` is a stringly-typed pass-through for arguments meant
    /// for the underlying native CLI (`wrangler` / `fastly` / `spin`):
    /// `edgezero build --adapter cloudflare -- --foo bar` forwards
    /// `["--foo", "bar"]` here. The loose typing is deliberate for
    /// passthrough but stands out against the typed `provision` /
    /// `push_config_entries` parameters below. A future cleanup
    /// could replace the enum + string-vec pair with per-action
    /// typed parameter structs (e.g. `BuildArgs { manifest_root,
    /// extra_args }`) mirroring the rest of the trait.
    ///
    /// Returns what the action produced (see [`ActionOutcome`]); the CLI
    /// owns rendering it, so adapters report data here rather than logging it.
    ///
    /// `ctx` carries the manifest root and the fully-resolved child
    /// environment. Adapters that spawn a vendor CLI MUST apply it
    /// (`ctx.apply(&mut cmd)`) so the registry-fallback dispatch
    /// behaves like the `[adapters.<name>.commands]` shell path --
    /// see [`AdapterExecContext`]. Actions with no working-directory
    /// or environment component (the `auth` arms shell out to a
    /// globally-scoped vendor login) may ignore it.
    ///
    /// # Errors
    /// Returns an error string if the requested adapter action fails.
    fn execute(
        &self,
        action: AdapterAction,
        args: &[String],
        ctx: &AdapterExecContext<'_>,
    ) -> Result<ActionOutcome, String>;

    /// Execute against a target already selected and validated by the CLI.
    ///
    /// The default refuses rather than falling back to [`Self::execute`], which
    /// could rediscover a different project from the process working directory.
    ///
    /// # Errors
    /// Returns an explicit unsupported error unless the adapter implements
    /// pinned-target dispatch.
    #[inline]
    fn execute_target(
        &self,
        _action: AdapterAction,
        _target: &AdapterExecutionTarget,
        _args: &[String],
    ) -> Result<ActionOutcome, String> {
        Err(format!(
            "adapter `{}` does not support pinned execution targets",
            self.name()
        ))
    }

    /// Finish a successful deploy.
    ///
    /// `command_output` is present when a manifest-defined deploy command ran
    /// instead of the adapter's built-in deploy. Adapters can reconcile
    /// provider state or emit deployment metadata from either path. A
    /// resolved deployment is reported as an [`ActionOutcome::Deploy`], which
    /// takes precedence over the outcome `deploy` returned.
    ///
    /// # Errors
    /// Returns an error string when provider state cannot be finalized.
    #[inline]
    fn finalize_deploy(
        &self,
        _context: &AdapterDeployContext,
        _command_output: Option<&str>,
        _exec: &AdapterExecContext<'_>,
    ) -> Result<ActionOutcome, String> {
        Ok(ActionOutcome::Empty)
    }

    /// Reclaim chunk entries that no LIVE config pointer references.
    ///
    /// Deliberately NOT part of `config push`. On an eventually-consistent
    /// store, a chunk may only be deleted once the pointer that referenced it
    /// has stopped being served everywhere — and the platform may record no
    /// pointer-supersession time (Fastly does not: `updated_at` is not bumped
    /// by an upsert) and offer no compare-and-swap with which to record one
    /// safely. Only the OPERATOR knows their deploy history, so `older_than`
    /// carries that assertion.
    ///
    /// **`older_than` is a STORE-WIDE assertion, and it is stronger than "old
    /// creations are no longer served".** `config gc` sweeps every root in the
    /// selected store, so the caller asserts: **no root in this store changed
    /// within the window, AND no writer is targeting the store** while `gc` runs.
    /// A recently-changed sibling root — especially one that shrank to a direct
    /// value, leaving no live chunk to age by — makes a wide window unsafe. Direct
    /// trait callers MUST honour this stronger contract, not the weaker
    /// paraphrase. A `dry_run` lists exactly what would be deleted, for review.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the adapter has no `config gc` impl, if the platform
    /// state cannot be read, or if it cannot be classified with confidence —
    /// reclamation FAILS CLOSED: when in doubt, nothing is deleted.
    #[inline]
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors `push_config_entries`: manifest root, adapter manifest path, component selector, resolved store, push-time overlay, the operator's age assertion, and dry-run — each distinct; an aggregate struct is a worse ergonomic trade for implementers."
    )]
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

    /// Describe local CLI files without filesystem I/O or provider-name
    /// dispatch in the caller. The default describes the declared manifest;
    /// adapters supply their own sidecars, defaults, and serve env inputs.
    ///
    /// # Errors
    /// Returns an error when the declared layout cannot be supported.
    #[cfg(feature = "cli")]
    #[inline]
    fn local_layout(
        &self,
        context: &AdapterLocalContext<'_>,
    ) -> Result<AdapterLocalLayout, String> {
        Ok(context
            .manifest()
            .map_or_else(AdapterLocalLayout::default, AdapterLocalLayout::new))
    }

    /// Optional application-manifest fields implemented by this adapter's CLI.
    /// Generic orchestration rejects explicitly configured fields not listed
    /// here, without choosing policy from the adapter's identity.
    #[cfg(feature = "cli")]
    #[inline]
    fn manifest_option_fields(&self) -> &'static [&'static str] {
        &[]
    }

    /// Store kinds whose logical-id namespaces the adapter merges into
    /// a single backend at runtime — declaring the SAME logical id
    /// under two merged kinds causes silent write collisions because
    /// `provision` resolves both to the same platform label, and
    /// runtime writes from `kv_store("x")` and `config_store("x")`
    /// hit the same underlying store. `config validate` rejects such
    /// overlap. Default: `&[]` (kinds are independent for all
    /// backends).
    ///
    /// A single kind requires distinct resolved names within that kind (Cloudflare config).
    ///
    /// Spin overrides this to `&["kv", "config"]` because both kinds
    /// back to `spin_sdk::key_value::Store` via the same `provision`
    /// path that writes labels into `[component.<id>].key_value_stores`.
    #[inline]
    fn merged_id_kinds(&self) -> &'static [&'static str] {
        &[]
    }

    /// Name used to reference the adapter (case-insensitive).
    fn name(&self) -> &'static str;

    /// Report the target's resource metadata.
    ///
    /// The default leaves every fact unknown.
    #[must_use]
    #[inline]
    fn platform_metadata(&self) -> PlatformMetadata {
        PlatformMetadata::default()
    }

    /// Reject a config `(key, body)` that this adapter cannot store, BEFORE any
    /// provider I/O. Called by `config push` ahead of the remote read, so an
    /// infeasible push fails offline instead of after a `list`/`describe`
    /// round-trip.
    ///
    /// `body` is the serialised blob-envelope JSON that would be written, so
    /// body-dependent feasibility (e.g. Fastly's derived chunk-key length and
    /// pointer-size limits, which depend on whether the value chunks) can be
    /// checked here rather than during the later write expansion.
    ///
    /// Default: accept. The Fastly adapter overrides this to reject a reserved
    /// or over-limit key and to run the full chunk expansion offline.
    ///
    /// # Errors
    /// Returns a human-readable error string if the push is infeasible.
    #[inline]
    fn preflight_config_write(&self, _key: &str, _body: &str) -> Result<(), String> {
        Ok(())
    }

    /// Select the owner of this deployment before dispatch.
    /// Select whether the manifest command or adapter owns deployment.
    ///
    /// # Errors
    /// Returns an error when a safe deployment path cannot be selected.
    #[inline]
    fn preflight_deploy(
        &self,
        _context: &AdapterDeployContext,
        _args: &[String],
        _exec: &AdapterExecContext<'_>,
    ) -> Result<DeployOwnership, String> {
        Ok(DeployOwnership::ManifestCommand)
    }

    /// Provision the platform resources backing each store id the
    /// user declared. Returns a [`ProvisionOutcome`] with one entry per
    /// resource created, skipped, or that would be created under
    /// `dry_run`; each entry's `message` is the line the CLI's text
    /// output prints verbatim.
    ///
    /// `manifest_root` is the directory containing the user's
    /// `edgezero.toml`. `adapter_manifest_path` and
    /// `component_selector` come from `[adapters.<name>.adapter]`
    /// — the adapter resolves its own per-platform manifest
    /// (`wrangler.toml`, `fastly.toml`, `spin.toml`) relative to
    /// the root. `stores` carries the declared ids per kind.
    ///
    /// `deployed` carries the adapter's previously-persisted
    /// deployed identifiers (e.g. Cloudflare KV namespace ids,
    /// Fastly service id). Local-arm impls consult it for
    /// precedence rules (spec §"CLI / trait surface"); cloud-arm
    /// impls pass `None` — they produce, not consume, the deployed
    /// state. `mode` selects cloud vs. local emulator paths
    /// (spec §"CLI / trait surface", §"Writeback ownership").
    ///
    /// No default impl is provided — every adapter must update
    /// explicitly so the compiler flags any missed call sites.
    ///
    /// # Errors
    /// Returns a human-readable error string if any platform
    /// invocation or manifest edit fails. `dry_run` impls should
    /// describe what they *would* do without performing it.
    #[expect(
        clippy::too_many_arguments,
        reason = "provision needs the manifest root, adapter manifest path, component selector, resolved stores, previously-deployed state (for local-arm precedence), dispatch mode (cloud vs local), and dry-run flag — 8 args. Each is distinct; an aggregate struct would be a larger ergonomic regression for adapter implementers."
    )]
    fn provision(
        &self,
        manifest_root: &Path,
        adapter_manifest_path: Option<&str>,
        component_selector: Option<&str>,
        stores: &ProvisionStores<'_>,
        deployed: Option<&AdapterDeployedState>,
        mode: ProvisionMode,
        dry_run: bool,
    ) -> Result<ProvisionOutcome, String>;

    /// Typed-secret companion to `provision`. Runs ONLY in local mode
    /// (`mode == Local`); cloud mode is a no-op by spec §"CLI / trait
    /// surface". The CLI dispatches this AFTER `provision` on the same
    /// `manifest_root`, so per-store bindings are already in place; this
    /// method only adds adapter-specific per-secret placeholders sourced
    /// from `C::SECRET_FIELDS` (the generic CLI walks them; bundled
    /// `edgezero` cannot).
    ///
    /// The default is a no-op for adapters that own no typed-secret placeholders.
    ///
    /// # Errors
    /// The default impl never errors. Adapter overrides may return
    /// human-readable error strings if local placeholder setup fails.
    #[inline]
    fn provision_typed(
        &self,
        _manifest_root: &Path,
        _adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        _typed_secrets: &[TypedSecretEntry<'_>],
        _mode: ProvisionMode,
        _dry_run: bool,
    ) -> Result<ProvisionOutcome, String> {
        Ok(ProvisionOutcome::default())
    }

    /// Push config entries into the platform's config store backing
    /// `store_id`. Returns a list of human-readable status lines the
    /// CLI logs verbatim.
    ///
    /// Since the blob app-config cutover, `entries` typically carries
    /// **one entry per push**: `(logical_key, blob_envelope_json)`.
    /// The value is an opaque JSON string (the serialised
    /// `BlobEnvelope`) — the adapter writes it as-is without
    /// per-leaf flattening. No secret stripping or dotted-key
    /// expansion happens here; the envelope is a single atomic blob.
    ///
    /// `manifest_root`, `adapter_manifest_path`, and
    /// `component_selector` mirror `provision` — each adapter
    /// resolves its own per-platform manifest as needed.
    ///
    /// Default: returns an error. Adapters opt in by overriding.
    ///
    /// # Errors
    /// Returns a human-readable error string if the platform
    /// invocation or manifest edit fails, or the adapter has no
    /// `push` impl. `dry_run` impls describe what they *would* do
    /// without performing it.
    #[inline]
    #[expect(
        clippy::too_many_arguments,
        reason = "config push needs the manifest root, adapter manifest path, component selector, resolved store, entries, push-time overlay (AdapterPushContext), and dry-run flag — 8 args. Each is distinct and the alternative aggregate struct is a bigger ergonomic regression for adapter implementers than the lint cost."
    )]
    fn push_config_entries(
        &self,
        _manifest_root: &Path,
        _adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        _store: &ResolvedStoreId,
        _entries: &[(String, String)],
        _push_ctx: &AdapterPushContext<'_>,
        _dry_run: bool,
    ) -> Result<Vec<String>, String> {
        Err(format!(
            "adapter `{}` does not implement `config push`",
            self.name()
        ))
    }

    /// Push config entries into the adapter's **local emulator** state
    /// instead of the live platform — `config push --local`. Used when
    /// developing against a local runtime (Viceroy for Fastly,
    /// `wrangler dev --local` for Cloudflare) where the production
    /// platform CLI doesn't help.
    ///
    /// Entry shape mirrors [`Self::push_config_entries`]: typically one
    /// `(logical_key, blob_envelope_json)` tuple written as-is.
    ///
    /// Arguments + return shape mirror [`Self::push_config_entries`].
    ///
    /// Default: returns an error. Adapters opt in by overriding.
    /// Adapters whose production push is already local-only (axum
    /// writes a JSON file under `.edgezero/`; spin edits `spin.toml`)
    /// should override to delegate to [`Self::push_config_entries`].
    ///
    /// # Errors
    /// Returns a human-readable error string if the local-state edit
    /// fails or the adapter has no `--local` impl. `dry_run` impls
    /// describe what they *would* do without performing it.
    #[inline]
    #[expect(
        clippy::too_many_arguments,
        reason = "Mirrors `push_config_entries` — same 8-argument shape."
    )]
    fn push_config_entries_local(
        &self,
        _manifest_root: &Path,
        _adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        _store: &ResolvedStoreId,
        _entries: &[(String, String)],
        _push_ctx: &AdapterPushContext<'_>,
        _dry_run: bool,
    ) -> Result<Vec<String>, String> {
        Err(format!(
            "adapter `{}` does not implement `config push --local`",
            self.name()
        ))
    }

    /// Single-key read against the LIVE platform. Mirrors
    /// [`Self::push_config_entries`]'s argument list so
    /// adapters can share helpers (`find_namespace_id` for Cloudflare,
    /// `resolve_label_for_store` for Spin, etc.).
    ///
    /// Default: returns [`ReadConfigEntry::Unsupported`]. Adapters opt
    /// in by overriding.
    ///
    /// # Errors
    /// Returns a human-readable error string if the platform invocation
    /// itself fails (network error, malformed response, etc.). A missing
    /// key or store is NOT an error — use the appropriate enum variant.
    #[inline]
    fn read_config_entry(
        &self,
        _manifest_root: &Path,
        _adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        _store: &ResolvedStoreId,
        _key: &str,
        _push_ctx: &AdapterPushContext<'_>,
    ) -> Result<ReadConfigEntry, String> {
        Ok(ReadConfigEntry::Unsupported(
            "adapter does not implement remote read-back",
        ))
    }

    /// Single-key read against the LOCAL emulator state. Mirrors
    /// [`Self::push_config_entries_local`].
    ///
    /// Default: returns [`ReadConfigEntry::Unsupported`]. Adapters opt
    /// in by overriding.
    ///
    /// # Errors
    /// Returns a human-readable error string if the local-state read
    /// itself fails. A missing key or store is NOT an error — use the
    /// appropriate enum variant.
    #[inline]
    fn read_config_entry_local(
        &self,
        _manifest_root: &Path,
        _adapter_manifest_path: Option<&str>,
        _component_selector: Option<&str>,
        _store: &ResolvedStoreId,
        _key: &str,
        _push_ctx: &AdapterPushContext<'_>,
    ) -> Result<ReadConfigEntry, String> {
        Ok(ReadConfigEntry::Unsupported(
            "adapter does not implement local read-back",
        ))
    }

    /// Store kinds for which this adapter is Single-capable.
    /// `--strict` rejects `[stores.<kind>].ids.len() > 1`
    /// when any listed kind matches. Default: `&[]` (Multi for
    /// every store kind).
    #[inline]
    fn single_store_kinds(&self) -> &'static [&'static str] {
        &[]
    }

    /// First-run bootstrap synthesiser, called by the CLI ONLY when
    /// `mode == Local` AND the adapter manifest (or related local
    /// files like `runtime-config.toml`) is absent. All four
    /// bundled adapters (axum, cloudflare, fastly, spin) override
    /// this — the `Ok(Vec::new())` default is retained only for
    /// downstream / experimental adapters that own no synthesised
    /// local state. Axum's manifest follows the same generated, gitignored
    /// model as the other adapter manifests.
    ///
    /// Each `(relative_path, contents)` tuple is written by the CLI
    /// under `manifest_root` BEFORE `validate_adapter_manifest`
    /// runs, so a clean clone can pass validation.
    ///
    /// **Boundary contract (MUST):** signature uses only `std` +
    /// types defined IN this crate. Adapters that need values from
    /// the parent manifest receive them through neutral arguments
    /// (`Option<&AdapterDeployedState>`, `&[String]`) — the CLI
    /// translates from `&Manifest` at the call site.
    ///
    /// `allowed_outbound_hosts` carries
    /// `[adapters.<name>.adapter].allowed_outbound_hosts`; absence becomes
    /// an empty slice. Adapters advertise ownership through
    /// [`Self::manifest_option_fields`], and the CLI rejects explicitly
    /// configured options that the selected adapter does not own.
    /// Spin emits `[component.<id>].allowed_outbound_hosts`; its empty
    /// default keeps the synthesised manifest at the deny-all baseline.
    ///
    /// # Errors
    /// The default impl never errors. Adapter overrides may return
    /// human-readable error strings if baseline synthesis fails.
    /// `adapter_crate_path` is the authoritative
    /// `[adapters.<name>.adapter].crate` (root-relative), when declared.
    /// Adapters that derive a crate name / artifact path MUST prefer it
    /// over an ancestor `Cargo.toml` search: a nested package sitting
    /// between the platform manifest and the intended crate root would
    /// otherwise be mis-selected.
    #[expect(
        clippy::too_many_arguments,
        reason = "baseline synthesis needs the manifest root, adapter manifest path, authoritative crate path, component selector, app name, previously-deployed state, and allowed-outbound-hosts. Each is distinct; an aggregate struct would be a larger ergonomic regression for adapter implementers, matching the sibling `provision` methods."
    )]
    #[inline]
    fn synthesise_baseline_manifest(
        &self,
        _manifest_root: &Path,
        _adapter_manifest_path: Option<&str>,
        _adapter_crate_path: Option<&str>,
        _component_selector: Option<&str>,
        _app_name: &str,
        _deployed: Option<&AdapterDeployedState>,
        _allowed_outbound_hosts: &[String],
    ) -> Result<Vec<(PathBuf, String)>, String> {
        Ok(Vec::new())
    }

    /// Adapter-specific manifest check — e.g. Spin's
    /// `[component.*]` discovery in `spin.toml`. The adapter
    /// resolves its own per-adapter manifest path relative to
    /// `manifest_root` (the directory containing the user's
    /// `edgezero.toml`). `adapter_manifest_path` and
    /// `component_selector` come from
    /// `[adapters.<name>.adapter].manifest` and `.component`
    /// respectively. Default: no-op.
    ///
    /// `allow_component_refresh` is `true` only on the `provision`
    /// pre-flight, where a recoverable transient mismatch (Spin's
    /// single-component selector-refresh) must NOT block provision
    /// from performing the refresh. `config validate` passes `false`,
    /// keeping the standard static check strict: an out-of-phase
    /// selector is reported as the inconsistency it is.
    ///
    /// # Errors
    /// Returns a human-readable error string on any manifest
    /// inconsistency the adapter can detect.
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

    /// Reject the user's `<name>.toml` if it violates an
    /// adapter-specific naming constraint on raw config keys.
    /// `keys` are the flattened dotted paths into the typed
    /// app-config (e.g. `["greeting", "service.timeout_ms"]`).
    /// No registered adapter currently overrides this — Spin's
    /// previous `^[a-z][a-z0-9_]*$` rule lapsed when config moved
    /// to KV — but the hook stays for future adapters whose
    /// stores impose a naming convention. Default: no-op.
    ///
    /// # Errors
    /// Returns a human-readable error string if any key violates
    /// the adapter's contract.
    #[inline]
    fn validate_app_config_keys(&self, _keys: &[&str]) -> Result<(), String> {
        Ok(())
    }

    /// Reject manifest client identities this adapter cannot bind.
    ///
    /// Runs in the same CLI step that enforces required capabilities, with the
    /// verified manifest. Adapters that read an identity's binding from stores
    /// check here that those stores resolve. Default: no checks.
    ///
    /// # Errors
    /// Returns a human-readable error naming each identity the adapter cannot bind.
    #[inline]
    fn validate_client_identities(&self, _manifest: &Manifest) -> Result<(), String> {
        Ok(())
    }

    /// Validate the final config key selected by CLI and environment precedence
    /// before config push or diff performs provider I/O.
    ///
    /// `logical_store_id` is the portable manifest ID. `key` is the final key
    /// the operation would read or write. `staging` identifies the requested
    /// deployment target, and `local` identifies an emulator operation.
    /// Adapters whose runtimes use fixed keys can reject a divergent selection;
    /// the default preserves configurable keys.
    ///
    /// # Errors
    /// Returns a human-readable error when the selected key cannot be read by
    /// this adapter's runtime for the requested target.
    #[inline]
    fn validate_config_key_for_target(
        &self,
        _logical_store_id: &str,
        _key: &str,
        _staging: bool,
        _local: bool,
    ) -> Result<(), String> {
        Ok(())
    }

    /// Typed-only check that needs `#[secret]` field values — the
    /// CLI calls this only from the typed validation flow.
    /// `entries` carries both `KeyInDefault` and `KeyInNamedStore`
    /// entries as [`TypedSecretEntry`] values; `StoreRef` values are
    /// runtime store ids and never enter the adapter's flat variable
    /// namespace, so they are excluded by the CLI before calling.
    /// Default: no-op.
    ///
    /// Note: the previous signature took a `_config_keys` parameter
    /// so Spin could detect cross-namespace collision with KV-stored
    /// values; KV-backed config dropped that need, and no
    /// remaining adapter consults it. If a future adapter needs the
    /// flattened config-key set here, add it back via a builder
    /// context rather than re-introducing a positional parameter
    /// every adapter has to ignore.
    ///
    /// # Errors
    /// Returns a human-readable error string on any adapter-
    /// specific conflict — e.g. two `#[secret]` values that
    /// collapse to the same Spin variable name under the
    /// runtime's canonicalisation.
    #[inline]
    fn validate_typed_secrets(&self, _entries: &[TypedSecretEntry<'_>]) -> Result<(), String> {
        Ok(())
    }
}

/// Registers an adapter so it can be discovered by the CLI.
#[inline]
pub fn register_adapter(adapter: &'static dyn Adapter) {
    let mut registry = REGISTRY.write().unwrap_or_else(PoisonError::into_inner);
    registry.insert(adapter.name().to_ascii_lowercase(), adapter);
}

/// Looks up an adapter by name.
#[inline]
pub fn get_adapter(name: &str) -> Option<&'static dyn Adapter> {
    let registry = REGISTRY.read().unwrap_or_else(PoisonError::into_inner);
    registry.get(&name.to_ascii_lowercase()).copied()
}

/// Returns the names of all registered adapters.
#[inline]
pub fn registered_adapters() -> Vec<String> {
    let registry = REGISTRY.read().unwrap_or_else(PoisonError::into_inner);
    let mut names: Vec<String> = registry.keys().cloned().collect();
    names.sort();
    names
}

#[cfg(test)]
#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "keep the fake registry adapters and their state together with the registration cases"
)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{LazyLock, Mutex};

    fn ids(logicals: &[&str]) -> Vec<ResolvedStoreId> {
        logicals
            .iter()
            .map(|logical| ResolvedStoreId::from_logical(*logical))
            .collect()
    }

    #[test]
    fn exec_context_apply_sets_cwd_and_env_on_command() {
        let env = vec![("EDGEZERO_TEST_CTX".to_owned(), "value".to_owned())];
        let cwd = Path::new("/tmp/edgezero-ctx-test");
        let ctx = AdapterExecContext::new().with_cwd(cwd).with_env(&env);

        let mut command = Command::new("true");
        ctx.apply(&mut command);

        assert_eq!(command.get_current_dir(), Some(cwd));
        let applied: Vec<(String, String)> = command
            .get_envs()
            .filter_map(|(key, value)| {
                Some((key.to_str()?.to_owned(), value?.to_str()?.to_owned()))
            })
            .collect();
        assert_eq!(
            applied,
            vec![("EDGEZERO_TEST_CTX".to_owned(), "value".to_owned())]
        );
    }

    #[test]
    fn exec_context_default_is_inert() {
        // An empty context must not touch a command -- this is what
        // keeps the manifest-`commands` shell path (which builds its
        // own command) behaving exactly as before.
        let ctx = AdapterExecContext::new();
        assert!(ctx.cwd().is_none());
        assert!(ctx.env().is_empty(), "{:?}", ctx.env());

        let mut command = Command::new("true");
        ctx.apply(&mut command);
        assert_eq!(command.get_current_dir(), None);
        assert_eq!(command.get_envs().count(), 0);
    }

    #[test]
    fn case_collision_check_passes_for_distinct_ids() {
        let kv = ids(&["sessions", "cache"]);
        ProvisionStores {
            config: &[],
            kv: &kv,
            secrets: &[],
        }
        .reject_case_colliding_logical_ids()
        .expect("distinct ids must pass");
    }

    /// Regression: both ids
    /// upper-case to `EDGEZERO__STORES__KV__MYSTORE__NAME`, so the
    /// env-file dedup would keep one line and silently point the
    /// other store at the wrong platform name.
    #[test]
    fn case_collision_check_rejects_ids_differing_only_by_case() {
        let kv = ids(&["myStore", "MYSTORE"]);
        let err = ProvisionStores {
            config: &[],
            kv: &kv,
            secrets: &[],
        }
        .reject_case_colliding_logical_ids()
        .expect_err("ids differing only by case must be rejected");
        assert!(
            err.contains("myStore") && err.contains("MYSTORE") && err.contains("stores.kv"),
            "error names both ids and the kind: {err}"
        );
    }

    /// The kind is part of the derived variable name, so the SAME
    /// logical id under two different kinds does not collide.
    #[test]
    fn case_collision_check_allows_same_id_across_kinds() {
        let kv = ids(&["shared"]);
        let config = ids(&["shared"]);
        ProvisionStores {
            config: &config,
            kv: &kv,
            secrets: &[],
        }
        .reject_case_colliding_logical_ids()
        .expect("kind is part of the env name, so cross-kind reuse is fine");
    }

    /// An id repeated verbatim within a kind is not a case collision
    /// -- same id, same variable, same platform name.
    #[test]
    fn case_collision_check_allows_exact_duplicate_id() {
        let kv = ids(&["sessions", "sessions"]);
        ProvisionStores {
            config: &[],
            kv: &kv,
            secrets: &[],
        }
        .reject_case_colliding_logical_ids()
        .expect("an exact duplicate is not a case collision");
    }

    static FIRST: TestAdapter = TestAdapter {
        hit_value: 1,
        name: "dummy",
    };
    static HIT: AtomicUsize = AtomicUsize::new(0);
    static OTHER: TestAdapter = TestAdapter {
        hit_value: 3,
        name: "other",
    };
    static SECOND: TestAdapter = TestAdapter {
        hit_value: 2,
        name: "dummy",
    };
    static TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    struct TestAdapter {
        hit_value: usize,
        name: &'static str,
    }

    struct CapabilityAdapter;

    #[expect(
        clippy::missing_trait_methods,
        reason = "fixture overrides only the behavior under test"
    )]
    impl Adapter for CapabilityAdapter {
        fn provision(
            &self,
            _root: &Path,
            _manifest: Option<&str>,
            _component: Option<&str>,
            _stores: &ProvisionStores<'_>,
            _deployed: Option<&AdapterDeployedState>,
            _mode: ProvisionMode,
            _dry_run: bool,
        ) -> Result<ProvisionOutcome, String> {
            Ok(ProvisionOutcome::default())
        }

        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "Capability is non-exhaustive and this fixture defaults all untested capabilities to unsupported"
        )]
        fn capability(&self, capability: Capability) -> CapabilitySupport {
            match capability {
                Capability::LazyStreamedResponsePassthrough => CapabilitySupport::BestEffort,
                Capability::OutboundDeadlines => CapabilitySupport::BoundedCooperative,
                Capability::OutboundHttp => CapabilitySupport::Native,
                _ => CapabilitySupport::Unsupported,
            }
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
            "capability-fixture"
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "TestAdapter only exercises register / get / execute; the validation methods inherit the trait defaults (no-ops)"
    )]
    impl Adapter for TestAdapter {
        fn execute(
            &self,
            _action: AdapterAction,
            _args: &[String],
            _ctx: &AdapterExecContext<'_>,
        ) -> Result<ActionOutcome, String> {
            HIT.store(self.hit_value, Ordering::SeqCst);
            Ok(ActionOutcome::Empty)
        }

        fn name(&self) -> &'static str {
            self.name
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

    fn reset() {
        let mut registry = super::REGISTRY.write().expect("registry lock");
        registry.clear();
        HIT.store(0, Ordering::SeqCst);
    }

    #[test]
    fn adapter_capability_default_is_unsupported() {
        assert_eq!(
            FIRST.capability(Capability::OutboundHttp),
            CapabilitySupport::Unsupported
        );
    }

    #[test]
    fn adapter_platform_metadata_default_is_unknown() {
        let metadata = FIRST.platform_metadata();

        assert_eq!(metadata, edgezero_core::PlatformMetadata::default());
        assert_eq!(
            metadata.memory_ceiling(),
            edgezero_core::PlatformFact::unknown(edgezero_core::PlatformUnknownReason::Unspecified)
        );
        assert_eq!(
            metadata.inbound_request_population_bound(),
            edgezero_core::PlatformFact::unknown(edgezero_core::PlatformUnknownReason::Unspecified)
        );
        assert_eq!(
            metadata.host_ingress_memory_accounting(),
            edgezero_core::PlatformFact::unknown(edgezero_core::PlatformUnknownReason::Unspecified)
        );
    }

    #[test]
    fn adapter_capability_reports_each_support_level() {
        let adapter = CapabilityAdapter;
        assert_eq!(
            adapter.capability(Capability::OutboundHttp),
            CapabilitySupport::Native
        );
        assert_eq!(
            adapter.capability(Capability::OutboundDeadlines),
            CapabilitySupport::BoundedCooperative
        );
        assert_eq!(
            adapter.capability(Capability::LazyStreamedResponsePassthrough),
            CapabilitySupport::BestEffort
        );
        assert_eq!(
            adapter.capability(Capability::OutboundCompleteResourceAccounting),
            CapabilitySupport::Unsupported
        );
    }

    #[test]
    fn adapter_execute_target_default_refuses_rediscovery() {
        let _guard = TEST_LOCK.lock().expect("lock");
        reset();
        let target = AdapterExecutionTarget::new(PathBuf::from("/tmp"), None, None);
        let error = FIRST
            .execute_target(AdapterAction::Build, &target, &[])
            .expect_err("default target execution must fail closed");
        assert!(error.contains("pinned execution targets"));
        assert_eq!(HIT.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn default_deploy_preflight_keeps_manifest_command() {
        let context = AdapterDeployContext::default();
        assert_eq!(
            FIRST
                .preflight_deploy(&context, &[], &AdapterExecContext::new())
                .unwrap(),
            DeployOwnership::ManifestCommand
        );
        assert!(context.application_manifest_path.is_none());
        assert!(context.application_release_root.is_none());
        assert!(context.variable_defaults.is_empty());
    }

    #[test]
    fn default_deploy_never_rediscovers_an_unpinned_target() {
        let _guard = TEST_LOCK.lock().expect("lock");
        reset();
        let missing = FIRST
            .deploy(
                &AdapterDeployContext::default(),
                &[],
                &AdapterExecContext::new(),
            )
            .expect_err("unpinned deploy must fail before execute");
        assert!(missing.contains("pinned execution target"));
        let context = AdapterDeployContext {
            execution_target: Some(AdapterExecutionTarget::new(
                PathBuf::from("/selected"),
                None,
                None,
            )),
            ..AdapterDeployContext::default()
        };
        let unsupported = FIRST
            .deploy(&context, &[], &AdapterExecContext::new())
            .expect_err("default pinned dispatch must not fall back to execute");
        assert!(unsupported.contains("pinned execution targets"));
        assert_eq!(HIT.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn registers_and_fetches_adapter() {
        let _guard = TEST_LOCK.lock().expect("lock");
        reset();
        register_adapter(&FIRST);
        let adapter = get_adapter("dummy").expect("adapter present");
        adapter
            .execute(AdapterAction::Build, &[], &AdapterExecContext::new())
            .expect("execute succeeds");
        assert_eq!(HIT.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn latest_registration_overrides_previous() {
        let _guard = TEST_LOCK.lock().expect("lock");
        reset();
        register_adapter(&FIRST);
        register_adapter(&SECOND);
        let adapter = get_adapter("dummy").expect("adapter present");
        adapter
            .execute(AdapterAction::Deploy, &[], &AdapterExecContext::new())
            .expect("execute succeeds");
        assert_eq!(HIT.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn registered_adapters_are_sorted() {
        let _guard = TEST_LOCK.lock().expect("lock");
        reset();
        register_adapter(&OTHER);
        register_adapter(&FIRST);
        let adapters = registered_adapters();
        assert_eq!(adapters, vec!["dummy".to_owned(), "other".to_owned()]);
    }

    #[test]
    fn default_read_config_entry_returns_unsupported() {
        let root = Path::new("/tmp");
        let store = ResolvedStoreId::from_logical("app_config");
        let ctx = AdapterPushContext::new();
        let result = FIRST
            .read_config_entry(root, None, None, &store, "greeting", &ctx)
            .expect("default impl is infallible");
        assert!(
            matches!(result, ReadConfigEntry::Unsupported(_)),
            "expected Unsupported variant from default impl"
        );
        let local_result = FIRST
            .read_config_entry_local(root, None, None, &store, "greeting", &ctx)
            .expect("default local impl is infallible");
        assert!(
            matches!(local_result, ReadConfigEntry::Unsupported(_)),
            "expected Unsupported variant from default local impl"
        );
    }

    #[test]
    fn provision_outcome_default_is_empty() {
        let outcome = ProvisionOutcome::default();
        assert!(
            outcome.status_lines().is_empty(),
            "{:?}",
            outcome.status_lines()
        );
        assert!(outcome.deployed.is_none());
    }

    #[test]
    fn adapter_deployed_state_round_trips_via_btreemap() {
        use std::collections::BTreeMap;
        let mut state = AdapterDeployedState::default();
        state.fields.insert("service_id".into(), "SVC1".into());
        let mut kv = BTreeMap::new();
        kv.insert("sessions".into(), "abc123".into());
        state.sub_tables.insert("kv_namespaces".into(), kv);
        assert_eq!(state.fields["service_id"], "SVC1");
        assert_eq!(state.sub_tables["kv_namespaces"]["sessions"], "abc123");
    }

    #[test]
    fn provision_typed_default_impl_returns_empty_outcome() {
        let outcome = FIRST
            .provision_typed(
                Path::new("/tmp"),
                None,
                None,
                &[],
                ProvisionMode::Local,
                true,
            )
            .unwrap();
        assert!(
            outcome.status_lines().is_empty(),
            "{:?}",
            outcome.status_lines()
        );
        assert!(outcome.deployed.is_none());
    }

    #[test]
    fn push_context_new_is_prod_with_no_paths() {
        let ctx = AdapterPushContext::new();
        assert!(!ctx.local);
        assert!(!ctx.cloud_target);
        assert_eq!(ctx.runtime_config_path, None);
    }

    #[test]
    fn push_context_builders_set_each_field() {
        let path = Path::new("runtime-config.toml");
        let ctx = AdapterPushContext::new()
            .with_local(true)
            .with_cloud_target(true)
            .with_runtime_config_path(path);
        assert!(ctx.local);
        assert!(ctx.cloud_target);
        assert_eq!(ctx.runtime_config_path, Some(path));
    }

    #[test]
    fn default_validation_and_kind_methods_are_noops() {
        // `FIRST` overrides only `execute` + `name`, so every other
        // method here exercises the trait's default impl.
        assert!(
            FIRST.merged_id_kinds().is_empty(),
            "{:?}",
            FIRST.merged_id_kinds()
        );
        assert!(
            FIRST.single_store_kinds().is_empty(),
            "{:?}",
            FIRST.single_store_kinds()
        );
        assert_eq!(
            FIRST.validate_adapter_manifest(Path::new("/tmp"), None, None, false),
            Ok(())
        );
        assert_eq!(
            FIRST.validate_app_config_keys(&["greeting", "service.timeout_ms"]),
            Ok(())
        );
        let entry = TypedSecretEntry::new("vault", "api_token", "demo_api_token");
        assert_eq!(FIRST.validate_typed_secrets(&[entry]), Ok(()));
        assert_eq!(
            FIRST.validate_config_key_for_target("app_config", "publisher-selected", true, false),
            Ok(())
        );
    }

    #[test]
    fn default_push_config_entries_error_names_the_adapter() {
        // Unlike the no-op defaults above, the push defaults RETURN AN
        // ERROR that interpolates the adapter name — load-bearing for CLI
        // UX, so assert the message content, not just `is_err`.
        let root = Path::new("/tmp");
        let store = ResolvedStoreId::from_logical("app_config");
        let ctx = AdapterPushContext::new();

        let err = FIRST
            .push_config_entries(root, None, None, &store, &[], &ctx, false)
            .expect_err("default push must be unsupported");
        assert!(err.contains("dummy"), "should name the adapter: {err}");
        assert!(err.contains("does not implement"), "msg: {err}");

        let local_err = FIRST
            .push_config_entries_local(root, None, None, &store, &[], &ctx, false)
            .expect_err("default local push must be unsupported");
        assert!(
            local_err.contains("dummy"),
            "should name the adapter: {local_err}"
        );
        assert!(local_err.contains("--local"), "msg: {local_err}");
    }

    #[test]
    fn execution_target_retains_ordered_defaults_without_changing_paths() {
        let empty = AdapterExecutionTarget::new(PathBuf::from("/tmp"), None, None);
        assert!(
            empty.environment_defaults().is_empty(),
            "{:?}",
            empty.environment_defaults()
        );
        let defaults = vec![
            ("key".to_owned(), "first".to_owned()),
            ("KEY".to_owned(), "last".to_owned()),
        ];
        let selected = empty.with_environment_defaults(defaults.clone());
        let cloned = selected.clone();
        assert_eq!(cloned.environment_defaults(), defaults);
        assert_eq!(cloned.app_root(), Path::new("/tmp"));
        assert_eq!(cloned, selected);
    }
}
