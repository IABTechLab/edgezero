use clap::{Parser, Subcommand};
use std::path::PathBuf;

/// Shown in `--help` and printed to stderr when the bundled binary
/// receives a `config push` or `config diff` invocation that requires
/// a typed app-config struct (`C`).  Downstream CLIs own that struct
/// and re-expose the real subcommands.
pub const STUB_POINTER_AFTER_HELP: &str = "\
This command requires a typed app-config struct (`C`) and runs from your generated downstream \
CLI, not the bundled `edgezero` binary. Run `<your-app>-cli config push` (or `... diff`) \
instead. See `<your-app>-cli config push --help`.";

/// Printed after a successful bundled `edgezero provision --local`. The
/// bundled binary has no typed `C`, so it writes the manifest + store
/// bindings but NOT the per-`#[secret]` placeholders. This names the
/// follow-up step the operator runs from their generated CLI.
pub const PROVISION_TYPED_FOLLOWUP: &str = "\
The bundled `edgezero` binary wrote the adapter manifest and store bindings, but it has no typed \
app-config struct, so it did NOT write `#[secret]` placeholders. If your app declares typed \
secrets, finish provisioning from your generated CLI: `<your-app>-cli provision --adapter <name> \
--local`.";

#[derive(Parser, Debug)]
#[command(name = "edgezero", about = "EdgeZero CLI")]
pub struct Args {
    #[command(subcommand)]
    pub cmd: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Resolve and print the currently-active service version
    /// (`version=<N>`). Used to capture a production rollback target
    /// BEFORE a deploy supersedes it, since Fastly exposes no metadata to
    /// infer it afterward.
    ActiveVersion(ActiveVersionArgs),
    /// Sign in / out / status against the adapter's native CLI
    /// (`wrangler` / `fastly` / `spin`). `EdgeZero` stores no
    /// credentials itself — `auth` just delegates.
    Auth(AuthArgs),
    /// Build the project for a target edge.
    Build(BuildArgs),
    /// Inspect or mutate the typed `<name>.toml` app config, or reclaim
    /// orphaned config-store entries (`gc`).
    ///
    /// NOTE: no group-level typed-CLI after-help here. `push`/`diff`/`validate`
    /// each carry their own, because they need a typed `C`; `gc` does NOT --
    /// it inspects the store's physical entries and runs from this bundled
    /// binary. A group-level notice would tell operators `gc` is unavailable.
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Run the bundled `app-demo` example locally (contributor-only).
    #[cfg(feature = "demo-example")]
    Demo,
    /// Deploy to a target edge.
    Deploy(DeployArgs),
    /// Probe a deployed version's health (Fastly staging lifecycle).
    /// Exits non-zero when unhealthy after retries.
    Healthcheck(HealthcheckArgs),
    /// Create a new `EdgeZero` app skeleton (multi-crate workspace).
    New(NewArgs),
    /// Create the platform resources backing the declared
    /// `[stores.<kind>].ids`. Each adapter owns its
    /// own dispatch: cloudflare shells out to `wrangler`, fastly to
    /// `fastly`, spin edits `spin.toml` in-place, axum is a no-op.
    Provision(ProvisionArgs),
    /// Roll a service back to a previous version, or deactivate a
    /// staged version (Fastly staging lifecycle).
    Rollback(RollbackArgs),
    /// Run a local simulation (adapter-specific).
    Serve(ServeArgs),
}

/// Subcommands under `edgezero config …`.
///
/// In the bundled `edgezero` binary, `push` and `diff` are stubs that
/// print a pointer to the downstream typed CLI and exit 2.  `validate`
/// is the only subcommand that runs in-band here because it does not
/// require a typed app-config struct.
#[derive(Subcommand, Debug)]
pub enum ConfigCmd {
    /// Diff the typed `<name>.toml` against the live config store.
    /// (Bundled `edgezero` stub — see after-help for the typed CLI.)
    #[command(after_help = STUB_POINTER_AFTER_HELP)]
    Diff(ConfigCmdStubArgs),
    /// Reclaim chunk entries in the adapter's config store that no live
    /// config pointer references.
    ///
    /// Deliberately NOT part of `config push`. On an eventually-consistent
    /// store a chunk may only be deleted once the pointer that referenced it
    /// has stopped being served everywhere — and the platform may record no
    /// such timestamp (Fastly does not). Only YOU know your deploy history,
    /// so `--older-than` is your assertion — see its help: it covers EVERY
    /// root in the selected store, not only the config you have in mind.
    ///
    /// UNTYPED: unlike `push`/`diff`/`validate`, `gc` inspects the store's
    /// physical entries rather than your `AppConfig<C>`, so the bundled
    /// `edgezero` binary can run it.
    ///
    /// SAFE BY DEFAULT: without `--yes` this only reports what it would
    /// delete. Nothing is removed until you pass `--yes`.
    Gc(ConfigGcArgs),
    /// Push the typed `<name>.toml` as a single blob envelope to the
    /// adapter's config store. The blob carries every field verbatim
    /// (Model A — `#[secret]` fields store the key NAME,
    /// resolved at runtime); a SHA over the canonical-form data gates
    /// drift detection.
    /// (Bundled `edgezero` stub — see after-help for the typed CLI.)
    #[command(after_help = STUB_POINTER_AFTER_HELP)]
    Push(ConfigCmdStubArgs),
    /// Validate `edgezero.toml` and the typed `<name>.toml` against the
    /// manifest / app-config / Spin-key contract.
    Validate(ConfigValidateArgs),
}

/// Hidden catch-all argument sink for the bundled stub variants of
/// `config push` and `config diff`.  Absorbs any flags the user types
/// so clap does not error before we can print the pointer text.
#[derive(clap::Args, Debug)]
pub struct ConfigCmdStubArgs {
    /// Hidden catch-all sink.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
    pub trailing: Vec<String>,
}

/// Arguments for `config gc`.
///
/// Unlike `push` / `diff`, `gc` needs no typed app-config: it reclaims
/// unreferenced chunk entries by inspecting the store, so it runs in-band in
/// the bundled `edgezero` binary.
#[derive(clap::Args, Debug)]
#[non_exhaustive]
pub struct ConfigGcArgs {
    /// Adapter whose config store to reclaim (e.g. `fastly`).
    #[arg(long)]
    pub adapter: String,
    /// Preview only: report what `gc` WOULD delete and delete nothing. This is
    /// already the default (a run without `--yes` never deletes); the flag just
    /// lets you state that intent explicitly to double-check a sweep. It CONFLICTS
    /// with `--yes` -- a single run cannot both preview and delete.
    #[arg(long, conflicts_with = "yes")]
    pub dry_run: bool,
    /// Output format: `text` (default, the human-readable output) or
    /// `json` (a single versioned JSON envelope on stdout; everything else
    /// goes to stderr).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Path to `edgezero.toml`.
    #[arg(long, default_value = "edgezero.toml")]
    pub manifest: PathBuf,
    /// Ignore `EDGEZERO__STORES__CONFIG__<ID>__NAME` when resolving which
    /// PHYSICAL store to sweep, so the logical id `<ID>` is used as the physical
    /// store name instead.
    ///
    /// This is NOT the app-config overlay the other `config` subcommands mean by
    /// `--no-env` — `gc` never loads your typed app config. On a DESTRUCTIVE
    /// command it selects a DIFFERENT TARGET: if that variable is what maps your
    /// logical id onto the real store, `--no-env` points `gc` at a different
    /// store (or one that does not exist). Check the store id `gc` reports before
    /// passing `--yes`.
    #[arg(long)]
    pub no_env: bool,
    /// Only reclaim entries older than this. This is YOUR SAFETY ASSERTION,
    /// and it is about the WHOLE PHYSICAL STORE, not just one config: `gc`
    /// sweeps every root in the selected store, so you are asserting "NO root
    /// in this store changed within this window, and no writer is targeting
    /// it" — so nothing superseded more recently (which POPs may still serve)
    /// is deleted. A sibling root you re-pushed minutes ago is enough to make
    /// a wide window unsafe, especially if it changed to a value small enough
    /// to store directly (that leaves no chunk for `gc` to date it by).
    /// Accepts `s`/`m`/`h`/`d` suffixes (e.g. `7d`, `24h`, `90m`); a bare
    /// number means seconds, and 0 is rejected for `--yes`. REQUIRED for
    /// `--yes` (a destructive run must not guess it); a dry-run without it
    /// previews every orphan and its age.
    #[arg(long)]
    pub older_than: Option<String>,
    /// Override the config-store id (defaults to the manifest's).
    #[arg(long)]
    pub store: Option<String>,
    /// Actually delete. Without this, `gc` only reports what it WOULD delete.
    #[arg(long)]
    pub yes: bool,
}

impl Default for ConfigGcArgs {
    #[inline]
    fn default() -> Self {
        Self {
            adapter: String::new(),
            dry_run: false,
            format: OutputFormat::Text,
            manifest: PathBuf::from("edgezero.toml"),
            no_env: false,
            older_than: None,
            store: None,
            yes: false,
        }
    }
}

/// Arguments for the `auth` command.
///
/// Intentionally has no `Default` impl: unlike the other `*Args`
/// types in this module (whose fields default to empty strings /
/// vectors / `None`), `AuthSub` is a required subcommand with no
/// "neutral" variant. A default-constructed `AuthArgs` would have
/// no sensible interpretation, so clap derives the required-arg
/// machinery instead.
///
/// The `#[non_exhaustive]` attribute is purely forward-compatibility
/// scaffolding -- there's no struct-literal construction it blocks
/// today (the single `sub` field has no default), but it reserves
/// the option to add a non-`Default` field later without it counting
/// as a `SemVer` break for external callers.
#[derive(clap::Args, Debug)]
#[non_exhaustive]
pub struct AuthArgs {
    #[command(subcommand)]
    pub sub: AuthSub,
}

/// Subcommands under `edgezero auth …`. Each carries the adapter the
/// session belongs to; the runtime dispatches to the matching native
/// CLI (`wrangler` / `fastly` / `spin`). `axum` is a no-op (no
/// remote auth).
#[derive(Subcommand, Debug)]
pub enum AuthSub {
    /// Sign in (`wrangler login` / `fastly profile create` / `spin
    /// cloud login`).
    Login {
        #[arg(long)]
        adapter: String,
    },
    /// Sign out (`wrangler logout` / `fastly profile delete` / `spin
    /// cloud logout`).
    Logout {
        #[arg(long)]
        adapter: String,
    },
    /// Show the current session (`wrangler whoami --json` / `fastly profile
    /// list` / `spin cloud info`).
    #[non_exhaustive]
    Status {
        #[arg(long)]
        adapter: String,
        /// Output format: `text` (default, the human-readable output) or
        /// `json` (a single versioned JSON envelope on stdout; everything else
        /// goes to stderr).
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
}

/// Arguments for the `build` command.
#[derive(clap::Args, Debug, Default)]
#[non_exhaustive]
pub struct BuildArgs {
    /// Target adapter name.
    #[arg(long = "adapter", required = true)]
    pub adapter: String,
    /// Arguments passed through to the adapter build command. `--format`
    /// must come before the first passthrough token.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub adapter_args: Vec<String>,
    /// Output format: `text` (default, the human-readable output) or
    /// `json` (a single versioned JSON envelope on stdout; everything else
    /// goes to stderr).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

/// Arguments for the `deploy` command.
#[derive(clap::Args, Debug, Default)]
#[non_exhaustive]
pub struct DeployArgs {
    /// Target adapter name.
    #[arg(long = "adapter", required = true)]
    pub adapter: String,
    /// Passthrough args for the adapter deploy command. These MUST follow a `--`
    /// separator: an unknown hyphenated token before `--` is rejected, not captured
    /// here. This is a safety boundary — otherwise a stray `--stage` (or any typo'd
    /// flag) would slip through as passthrough, leave `--staging` false, and route a
    /// staging-intended deploy to PRODUCTION.
    #[arg(last = true)]
    pub adapter_args: Vec<String>,
    /// Canonical root of an already-extracted immutable application release.
    /// The generic CLI confines the loaded application manifest to this root;
    /// the selected adapter validates its own release metadata.
    #[arg(long)]
    pub application_release: Option<PathBuf>,
    /// Output format: `text` (default, the human-readable output) or
    /// `json` (a single versioned JSON envelope on stdout; everything else
    /// goes to stderr).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Platform service id the deploy targets. Consumed by the Fastly
    /// staging lifecycle: production deploy passes it
    /// through to `fastly compute deploy` and resolves the activated
    /// version; `--staging` uses it to clone + stage a draft version.
    /// Adapters that don't need a service id ignore it.
    #[arg(long)]
    pub service_id: Option<String>,
    /// Stage a draft version instead of activating (Fastly only):
    /// builds and uploads to a new draft service version cloned
    /// from the active one, marks it staged, and emits the staged
    /// version. Non-Fastly adapters reject `--staging`. The same
    /// `--staging` verb healthcheck/rollback/config-push/config-diff use.
    #[arg(long)]
    pub staging: bool,
}

/// Arguments for the `new` command.
#[derive(clap::Args, Debug, Default)]
#[non_exhaustive]
pub struct NewArgs {
    /// Directory to create the app in (default: current dir).
    #[arg(long)]
    pub dir: Option<String>,
    /// Also write a `mise.toml` that includes `EdgeZero`'s tool pins and the
    /// shared `edgezero:*` tasks at the app's `EdgeZero` ref.
    #[arg(long)]
    pub mise: bool,
    /// App name (e.g., my-edge-app).
    pub name: String,
}

/// Arguments for the `provision` command.
#[derive(clap::Args, Debug)]
#[non_exhaustive]
pub struct ProvisionArgs {
    /// Target adapter name.
    #[arg(long, required = true)]
    pub adapter: String,
    /// Print the would-be commands and would-be manifest edits
    /// without performing them.
    #[arg(long)]
    pub dry_run: bool,
    /// Output format: `text` (default, the human-readable output) or
    /// `json` (a single versioned JSON envelope on stdout; everything else
    /// goes to stderr).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Switch the flow from cloud-SDK shell-outs to local-file writes.
    /// Adapter-local manifests, env files, and runtime-config TOML are
    /// synthesised or merged in place; no cloud CLIs are invoked. See
    /// spec §"CLI" for the full mode contract.
    #[arg(long)]
    pub local: bool,
    /// Path to the manifest (default: `edgezero.toml`).
    #[arg(long, default_value = "edgezero.toml")]
    pub manifest: PathBuf,
}

impl Default for ProvisionArgs {
    /// Match clap's `#[arg(default_value = "edgezero.toml")]` so
    /// library callers using `ProvisionArgs { adapter: ..,
    /// ..Default::default() }` get the same `manifest` clap's CLI
    /// parser would write. Without this manual impl, the derived
    /// `Default` would set `manifest` to `PathBuf::new()` (empty
    /// string), and downstream `ManifestLoader::from_path("")` would
    /// fail with a confusing "is a directory" / "no such file"
    /// error.
    #[inline]
    fn default() -> Self {
        Self {
            adapter: String::new(),
            dry_run: false,
            format: OutputFormat::Text,
            local: false,
            manifest: default_manifest_path(),
        }
    }
}

/// Arguments for the `serve` command.
#[derive(clap::Args, Debug, Default)]
#[non_exhaustive]
pub struct ServeArgs {
    /// Target adapter name.
    #[arg(long = "adapter", required = true)]
    pub adapter: String,
}

/// Arguments for the `healthcheck` command (Fastly staging lifecycle).
///
/// No `Default` impl (like `AuthArgs`): `--adapter` is required and
/// the numeric flags carry clap defaults that a derived `Default`
/// would zero out. Tests exercise it through clap parsing instead.
#[derive(clap::Args, Debug)]
#[non_exhaustive]
pub struct HealthcheckArgs {
    /// Target adapter name.
    #[arg(long = "adapter", required = true)]
    pub adapter: String,
    /// Public domain to probe. Required: the deploy→healthcheck→rollback
    /// contract always threads it.
    #[arg(long, required = true)]
    pub domain: String,
    /// Output format: `text` (default, the human-readable output) or
    /// `json` (a single versioned JSON envelope on stdout; everything else
    /// goes to stderr).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// URL path to probe on the domain (must begin with '/'). Applies to
    /// production and staging alike — staging reroutes the same URL to the
    /// resolved staging IP. Defaults to '/'.
    #[arg(long, default_value = "/")]
    pub path: String,
    /// Total number of attempts before declaring the probe unhealthy.
    #[arg(long, default_value_t = 3)]
    pub retry: u32,
    /// Seconds to wait between attempts.
    #[arg(long = "retry-delay", default_value_t = 5)]
    pub retry_delay: u64,
    /// Platform service id to probe. Required (staging resolves the
    /// staging IP from it; production threads it for parity).
    #[arg(long, required = true)]
    pub service_id: String,
    /// Probe the staged version via its resolved staging IP rather
    /// than the live production endpoint.
    #[arg(long)]
    pub staging: bool,
    /// Per-attempt connect/read timeout in seconds.
    #[arg(long, default_value_t = 10)]
    pub timeout: u64,
    /// Service version to probe (threaded from a prior deploy/stage).
    /// Required so the version is never silently dropped.
    #[arg(long, required = true)]
    pub version: String,
}

/// Arguments for the `rollback` command (Fastly staging lifecycle).
///
/// No `Default` impl (like `AuthArgs`): `--adapter` is required.
#[derive(clap::Args, Debug)]
#[non_exhaustive]
pub struct RollbackArgs {
    /// Target adapter name.
    #[arg(long = "adapter", required = true)]
    pub adapter: String,
    /// Output format: `text` (default, the human-readable output) or
    /// `json` (a single versioned JSON envelope on stdout; everything else
    /// goes to stderr).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Production only: the version to re-activate. Fastly exposes no
    /// metadata to tell a previously-live version from a staged one, so
    /// the rollback target CANNOT be inferred; it is captured before the
    /// deploy that superseded it (run `active-version` before that deploy,
    /// or wire the deploy-fastly action's `previous-version` output) and
    /// passed here. Required for a production rollback; ignored for staging.
    #[arg(long)]
    pub rollback_to: Option<String>,
    /// Platform service id to roll back. Required.
    #[arg(long, required = true)]
    pub service_id: String,
    /// Roll back the staged version (deactivate) instead of the
    /// production version (activate `--rollback-to`).
    #[arg(long)]
    pub staging: bool,
    /// The current (bad) version. Staging deactivates it. Required.
    #[arg(long, required = true)]
    pub version: String,
}

/// Arguments for the `active-version` command.
#[derive(clap::Args, Debug, Default)]
#[non_exhaustive]
pub struct ActiveVersionArgs {
    /// Target adapter name.
    #[arg(long = "adapter", required = true)]
    pub adapter: String,
    /// Output format: `text` (default, the human-readable output) or
    /// `json` (a single versioned JSON envelope on stdout; everything else
    /// goes to stderr).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Platform service id whose active version to resolve. Required.
    #[arg(long, required = true)]
    pub service_id: String,
}

/// Output format for the commands with a machine-readable mode
/// (`active-version`, `auth status`, `build`, `config gc`, `config validate`,
/// `deploy`, `healthcheck`, `provision`, `rollback`).
///
/// Distinct from [`DiffFormat`]: `config diff`'s `structured` / `unified`
/// renderings are diff-specific and meaningless here.
#[derive(clap::ValueEnum, Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum OutputFormat {
    /// A single versioned JSON envelope on stdout; all other output goes to
    /// stderr.
    Json,
    /// Human-readable output (the default).
    #[default]
    Text,
}

/// Output format for `config diff`.
#[derive(clap::ValueEnum, Clone, Debug, Default, PartialEq)]
pub enum DiffFormat {
    /// Machine-readable JSON object with `local_sha256`, `remote_sha256`,
    /// `added`, `removed`, `changed` fields.
    Json,
    /// Machine-readable structured representation (key/old/new triples).
    Structured,
    /// POSIX unified-diff text (default).
    #[default]
    Unified,
}

/// Arguments for the `config diff` command.
///
/// Used by downstream typed CLIs that wire
/// `run_config_diff_typed::<C>`.  The bundled `edgezero` binary exposes
/// a `ConfigCmdStubArgs` catch-all instead and redirects to the typed
/// CLI at runtime.
#[derive(clap::Args, Debug)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "clap args struct: each bool is a distinct CLI flag \
              (exit_code, local, no_env, staging); a state machine \
              would be inappropriate here"
)]
pub struct ConfigDiffArgs {
    /// Target adapter name.
    #[arg(long, required = true)]
    pub adapter: String,
    /// Path to the typed app-config file (default: `<app_name>.toml`
    /// resolved from the manifest's `[app].name`, next to the manifest).
    #[arg(long)]
    pub app_config: Option<PathBuf>,
    /// Exit with a non-zero code when changes exist (for CI gating).
    #[arg(long)]
    pub exit_code: bool,
    /// Output format for the diff.
    #[arg(long, default_value = "unified")]
    pub format: DiffFormat,
    /// Override the default key.
    #[arg(long)]
    pub key: Option<String>,
    /// Diff against the adapter's local-emulator state instead of the
    /// live platform.
    #[arg(long)]
    pub local: bool,
    /// Path to the manifest (default: `edgezero.toml`).
    #[arg(long, default_value = "edgezero.toml")]
    pub manifest: PathBuf,
    /// Skip the `<APP_NAME>__…__<KEY>` env-var overlay when loading the
    /// typed app-config.
    #[arg(long)]
    pub no_env: bool,
    /// Path to Spin's host runtime configuration file (Spin only).
    /// Rejected for other adapters; not the app-config payload.
    #[arg(long)]
    pub runtime_config: Option<PathBuf>,
    /// Diff against the environment-selected staging Config Store. The entry
    /// key remains the logical store ID. Mutually exclusive with `--key`, for
    /// the same reason as on push.
    #[arg(long, conflicts_with = "key")]
    pub staging: bool,
    /// Logical config store id to diff against. Defaults to the
    /// `[stores.config].default` (or the only declared id when
    /// `[stores.config].ids` has length 1).
    #[arg(long)]
    pub store: Option<String>,
}

impl Default for ConfigDiffArgs {
    /// See `ProvisionArgs::default` — same rationale.
    #[inline]
    fn default() -> Self {
        Self {
            adapter: String::new(),
            app_config: None,
            exit_code: false,
            format: DiffFormat::Unified,
            key: None,
            local: false,
            manifest: default_manifest_path(),
            no_env: false,
            runtime_config: None,
            staging: false,
            store: None,
        }
    }
}

/// Arguments for the `config push` command.
///
/// Used by downstream typed CLIs that wire
/// `run_config_push_typed::<C>`.  The bundled `edgezero` binary exposes
/// a `ConfigCmdStubArgs` catch-all instead and redirects to the typed
/// CLI at runtime.
/// `no_diff` and `no_env` live
/// on this struct as top-level public fields to preserve source
/// compatibility with downstream CLIs that assign those fields directly.
/// Total bool count is 6 (`dry_run`, `local`, `no_diff`,
/// `no_env`, `staging`, `yes`), which trips
/// `clippy::struct_excessive_bools` (threshold 3). The lint
/// prefers grouping into a sub-struct, but that would break
/// `args.no_diff = true;` style construction downstream — a
/// public API break `#[non_exhaustive]` explicitly does NOT
/// insulate against.
#[expect(
    clippy::struct_excessive_bools,
    reason = "6 bools by design: source-compat for downstream CLIs that assign \
              `args.no_diff` / `args.no_env` directly. Each is a distinct CLI flag \
              (dry_run, local, no_diff, no_env, staging, yes); grouping into a \
              sub-struct trips E0609 at every existing call site."
)]
#[derive(clap::Args, Debug)]
#[non_exhaustive]
#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "keep related selection, runtime, and consent flags together in CLI help"
)]
pub struct ConfigPushArgs {
    /// Target adapter name.
    #[arg(long, required = true)]
    pub adapter: String,
    /// Path to the typed app-config file (default: `<app_name>.toml`
    /// resolved from the manifest's `[app].name`, next to the manifest).
    #[arg(long)]
    pub app_config: Option<PathBuf>,
    /// Print the would-be operations without performing them.
    #[arg(long)]
    pub dry_run: bool,
    /// Override the default key.
    #[arg(long)]
    pub key: Option<String>,
    /// Push to the adapter's local-emulator state instead of the live
    /// platform. For Fastly this edits `[local_server.config_stores]`
    /// in the adapter's `fastly.toml` (Viceroy reads it on startup);
    /// for Cloudflare it runs `wrangler kv bulk put --local` so
    /// writes land in `.wrangler/state`. Axum's push is already
    /// local-only, so `--local` is a no-op there. For Spin, `--local`
    /// suppresses Fermyon Cloud auto-detection so the push writes
    /// directly to Spin's local `SQLite` KV file
    /// (`<spin.toml dir>/.spin/sqlite_key_value.db`) even when the
    /// manifest's deploy command shells to `spin deploy`.
    #[arg(long)]
    pub local: bool,
    /// Path to the manifest (default: `edgezero.toml`).
    #[arg(long, default_value = "edgezero.toml")]
    pub manifest: PathBuf,
    /// Path to Spin's host runtime configuration file (Spin only).
    /// Rejected for other adapters; not the app-config payload. Spin reads
    /// `[key_value_store.<label>]` stanzas to dispatch
    /// `config push --adapter spin` to the right backend writer
    /// (`type = "spin"` → direct `SQLite` write; redis/azure-*/etc. →
    /// errors pointing at the native backend CLI). Default:
    /// `runtime-config.toml` next to the adapter manifest.
    #[arg(long)]
    pub runtime_config: Option<PathBuf>,
    /// Push to the physical Config Store selected by the staging environment.
    /// The entry key remains the logical store ID. Production and staging may
    /// select the same or different physical stores. The same `--staging` verb
    /// `deploy`/`healthcheck`/`rollback` use. Mutually exclusive with `--key` so
    /// the deployed runtime and pushed entry cannot diverge.
    #[arg(long, conflicts_with = "key")]
    pub staging: bool,
    /// Logical config store id to push to. Defaults to the
    /// `[stores.config].default` (or the only declared id when
    /// `[stores.config].ids` has length 1).
    #[arg(long)]
    pub store: Option<String>,
    /// Skip the inline diff render.
    #[arg(long)]
    pub no_diff: bool,
    /// Skip the `<APP_NAME>__…__<KEY>` env-var overlay when loading the
    /// typed app-config. The default loads the overlay so the runtime
    /// and the push see the same resolved values.
    #[arg(long)]
    pub no_env: bool,
    /// Explicit native bindings file. Used only to reject unsupported AWS-bound publication.
    #[arg(long)]
    pub store_bindings: Option<PathBuf>,
    /// Skip the inline diff prompt and write unconditionally.
    #[arg(long, short)]
    pub yes: bool,
}

impl Default for ConfigPushArgs {
    /// See `ProvisionArgs::default` — same rationale.
    #[inline]
    fn default() -> Self {
        Self {
            adapter: String::new(),
            app_config: None,
            dry_run: false,
            key: None,
            local: false,
            manifest: default_manifest_path(),
            no_diff: false,
            no_env: false,
            runtime_config: None,
            staging: false,
            store: None,
            store_bindings: None,
            yes: false,
        }
    }
}

/// Arguments for the `config validate` command.
#[derive(clap::Args, Debug)]
#[non_exhaustive]
pub struct ConfigValidateArgs {
    /// Select bindings-only native validation; must be `axum`.
    #[arg(long)]
    pub adapter: Option<String>,
    /// Path to the typed app-config file (default: `<app_name>.toml`
    /// resolved from the manifest's `[app].name`, next to the manifest).
    #[arg(long)]
    pub app_config: Option<PathBuf>,
    /// Output format: `text` (default, the human-readable output) or
    /// `json` (a single versioned JSON envelope on stdout; everything else
    /// goes to stderr).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Path to the manifest (default: `edgezero.toml`).
    #[arg(long, default_value = "edgezero.toml")]
    pub manifest: PathBuf,
    /// Skip the `<APP_NAME>__…__<KEY>` env-var overlay when loading the
    /// typed app-config. The default loads the overlay so validation
    /// sees the values the runtime would.
    #[arg(long)]
    pub no_env: bool,
    /// Explicit absolute native bindings file for bindings-only validation.
    #[arg(long)]
    pub store_bindings: Option<PathBuf>,
    /// Strict mode: additionally check capability-aware completeness
    /// for the declared adapter set and well-formed handler paths.
    #[arg(long)]
    pub strict: bool,
}

impl Default for ConfigValidateArgs {
    /// See `ProvisionArgs::default` — same rationale.
    #[inline]
    fn default() -> Self {
        Self {
            adapter: None,
            app_config: None,
            format: OutputFormat::Text,
            manifest: default_manifest_path(),
            no_env: false,
            store_bindings: None,
            strict: false,
        }
    }
}

/// Default `manifest` value shared by all args structs that have
/// the `#[arg(default_value = "edgezero.toml")]` clap attribute.
/// Centralised here so the value stays in sync across the clap
/// attribute (which can only be a literal) and the manual `Default`
/// impls above.
fn default_manifest_path() -> PathBuf {
    PathBuf::from("edgezero.toml")
}

/// Parse a human duration (`7d`, `24h`, `90m`, `30s`, or bare seconds) into
/// seconds.
///
/// # Errors
///
/// Returns `Err` when the value is empty, non-numeric, or carries an unknown
/// suffix — a destructive command must never guess at its safety threshold.
#[must_use = "the parsed threshold gates a destructive command"]
#[inline]
pub fn parse_duration_secs(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    let unknown = || {
        format!(
            "could not parse `--older-than {raw}`; expected e.g. `7d`, `24h`, `90m`, `30s`, or a number of seconds"
        )
    };
    let (digits, multiplier) = match trimmed.strip_suffix('s') {
        Some(rest) => (rest, 1_u64),
        None => match trimmed.strip_suffix('m') {
            Some(rest) => (rest, 60_u64),
            None => match trimmed.strip_suffix('h') {
                Some(rest) => (rest, 3_600_u64),
                None => match trimmed.strip_suffix('d') {
                    Some(rest) => (rest, 86_400_u64),
                    None => (trimmed, 1_u64),
                },
            },
        },
    };
    if digits.is_empty() {
        return Err(unknown());
    }
    let value: u64 = digits.parse().map_err(|_err| unknown())?;
    value
        .checked_mul(multiplier)
        .ok_or_else(|| format!("`--older-than {raw}` overflows"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every command with a machine-readable mode, without `--format`.
    const FORMAT_COMMANDS: [&[&str]; 9] = [
        &[
            "edgezero",
            "active-version",
            "--adapter",
            "fastly",
            "--service-id",
            "SVC1",
        ],
        &["edgezero", "auth", "status", "--adapter", "fastly"],
        &["edgezero", "build", "--adapter", "fastly"],
        &["edgezero", "config", "gc", "--adapter", "fastly"],
        &["edgezero", "config", "validate"],
        &["edgezero", "deploy", "--adapter", "fastly"],
        &[
            "edgezero",
            "healthcheck",
            "--adapter",
            "fastly",
            "--domain",
            "app.example.com",
            "--service-id",
            "SVC1",
            "--version",
            "7",
        ],
        &["edgezero", "provision", "--adapter", "fastly"],
        &[
            "edgezero",
            "rollback",
            "--adapter",
            "fastly",
            "--service-id",
            "SVC1",
            "--version",
            "7",
        ],
    ];

    /// Thin wrapper so `ConfigDiffArgs` (a `clap::Args`) can be
    /// tested via real clap parsing. `ConfigDiffArgs` is `#[non_exhaustive]`
    /// so it cannot be constructed with struct-literal syntax outside this
    /// crate; the wrapper lets tests parse flags through clap directly.
    #[derive(clap::Parser)]
    struct DiffTestWrapper {
        #[command(flatten)]
        args: ConfigDiffArgs,
    }

    #[derive(clap::Parser)]
    struct PushTestWrapper {
        #[command(flatten)]
        args: ConfigPushArgs,
    }

    #[test]
    fn runtime_config_help_identifies_spin_only_for_both_commands() {
        use clap::CommandFactory as _;
        for mut command in [PushTestWrapper::command(), DiffTestWrapper::command()] {
            for rendered in [command.render_help(), command.render_long_help()] {
                let help = rendered.to_string();
                assert!(
                    help.contains("Spin only"),
                    "must explain runtime-config restriction: {help}"
                );
            }
        }
    }

    /// Parse `ConfigDiffArgs` from a CLI token slice via clap.
    fn parse_diff(tokens: &[&str]) -> ConfigDiffArgs {
        let mut full = vec!["bin"];
        full.extend_from_slice(tokens);
        DiffTestWrapper::try_parse_from(full)
            .expect("parse ConfigDiffArgs")
            .args
    }

    #[test]
    fn build_args_derives_default() {
        let args = BuildArgs::default();
        assert_eq!(args.adapter, "");
        assert!(args.adapter_args.is_empty(), "{:?}", args.adapter_args);
    }

    #[test]
    fn new_args_derives_default() {
        let args = NewArgs::default();
        assert_eq!(args.name, "");
        assert!(args.dir.is_none());
    }

    #[test]
    fn provision_args_default_manifest_matches_clap_default() {
        // Library callers using
        // `ProvisionArgs { adapter: "...", ..Default::default() }`
        // must end up with `manifest = "edgezero.toml"`, matching
        // what clap writes when no `--manifest` is passed on the
        // CLI. Pre-fix the derived `Default` produced
        // `PathBuf::new()` (empty) and `ManifestLoader::from_path("")`
        // erred with a confusing "no such file" message.
        let args = ProvisionArgs::default();
        assert_eq!(args.manifest, PathBuf::from("edgezero.toml"));
        assert_eq!(args.adapter, "");
        assert!(!args.dry_run);
    }

    #[test]
    fn config_push_args_default_manifest_matches_clap_default() {
        // Manual Default must stay in sync with every field.
        // If the impl were to miss any of them the struct would fail to compile
        // due to #[non_exhaustive] preventing struct-literal construction outside
        // this crate, and this test confirms Default values are sensible.
        let args = ConfigPushArgs::default();
        assert_eq!(args.manifest, PathBuf::from("edgezero.toml"));
        assert_eq!(args.adapter, "");
        assert!(args.app_config.is_none());
        assert!(args.store_bindings.is_none());
        assert!(!args.dry_run);
        assert!(args.key.is_none());
        assert!(!args.local);
        assert!(!args.no_diff);
        assert!(!args.no_env);
        assert!(args.runtime_config.is_none());
        assert!(args.store.is_none());
        assert!(!args.yes);
    }

    #[test]
    fn config_validate_args_default_manifest_matches_clap_default() {
        let args = ConfigValidateArgs::default();
        assert_eq!(args.manifest, PathBuf::from("edgezero.toml"));
        assert!(args.app_config.is_none());
        assert!(args.adapter.is_none());
        assert!(args.store_bindings.is_none());
        assert!(!args.no_env);
        assert!(!args.strict);
    }

    #[test]
    fn default_manifest_path_matches_clap_literal() {
        // Lock the shared helper to the same string the clap
        // attributes use, so a future bump only needs one site
        // updated (and this test catches drift if not).
        assert_eq!(default_manifest_path(), PathBuf::from("edgezero.toml"));
    }

    #[test]
    fn missing_required_adapter_returns_error() {
        Args::try_parse_from(["edgezero", "build"]).expect_err("missing --adapter");
    }

    #[test]
    fn parses_build_command_with_passthrough_args() {
        let args = Args::try_parse_from([
            "edgezero",
            "build",
            "--adapter",
            "fastly",
            "--",
            "--flag",
            "value",
        ])
        .expect("parse build");
        let Command::Build(BuildArgs {
            adapter,
            adapter_args,
            ..
        }) = args.cmd
        else {
            panic!("expected Command::Build");
        };
        assert_eq!(adapter, "fastly");
        assert_eq!(adapter_args, vec!["--flag", "value"]);
    }

    #[test]
    fn deploy_parses_application_release_before_passthrough_boundary() {
        let args = Args::try_parse_from([
            "edgezero",
            "deploy",
            "--adapter",
            "fastly",
            "--application-release",
            "/tmp/application-release",
            "--",
            "--comment",
            "publisher deploy",
        ])
        .expect("parse deploy");
        let Command::Deploy(deploy) = args.cmd else {
            panic!("expected Command::Deploy");
        };
        assert_eq!(
            deploy.application_release,
            Some(PathBuf::from("/tmp/application-release"))
        );
        assert_eq!(deploy.adapter_args, ["--comment", "publisher deploy"]);
    }

    #[test]
    fn parses_new_command_with_defaults() {
        let args = Args::try_parse_from(["edgezero", "new", "demo-app"]).expect("parse new");
        let Command::New(new_args) = args.cmd else {
            panic!("expected Command::New");
        };
        assert_eq!(new_args.name, "demo-app");
        assert!(new_args.dir.is_none());
    }

    #[test]
    fn config_validate_parses_with_strict() {
        let args = Args::try_parse_from(["edgezero", "config", "validate", "--strict"])
            .expect("parse config validate --strict");
        let Command::Config(ConfigCmd::Validate(validate)) = args.cmd else {
            panic!("expected Command::Config(ConfigCmd::Validate)");
        };
        assert!(validate.strict);
        assert!(!validate.no_env);
        assert_eq!(validate.manifest, PathBuf::from("edgezero.toml"));
        assert!(validate.app_config.is_none());
    }

    #[test]
    fn config_validate_parses_explicit_paths_and_no_env() {
        let args = Args::try_parse_from([
            "edgezero",
            "config",
            "validate",
            "--manifest",
            "custom/edgezero.toml",
            "--app-config",
            "custom/my-app.toml",
            "--no-env",
        ])
        .expect("parse config validate with overrides");
        let Command::Config(ConfigCmd::Validate(validate)) = args.cmd else {
            panic!("expected Command::Config(ConfigCmd::Validate)");
        };
        assert_eq!(validate.manifest, PathBuf::from("custom/edgezero.toml"));
        assert_eq!(
            validate.app_config,
            Some(PathBuf::from("custom/my-app.toml"))
        );
        assert!(validate.no_env);
        assert!(!validate.strict);
    }

    #[test]
    fn config_validate_parses_native_bindings_selection() {
        let args = Args::try_parse_from([
            "edgezero",
            "config",
            "validate",
            "--adapter",
            "axum",
            "--store-bindings",
            "/tmp/native.toml",
        ])
        .expect("parse native bindings validation");
        let Command::Config(ConfigCmd::Validate(validate)) = args.cmd else {
            panic!("expected config validate");
        };
        assert_eq!(validate.adapter.as_deref(), Some("axum"));
        assert_eq!(
            validate.store_bindings,
            Some(PathBuf::from("/tmp/native.toml"))
        );
    }

    #[test]
    fn config_validate_rejects_unsupported_native_target_controls() {
        use clap::error::ErrorKind;

        for flag in [
            "--target",
            "--target-all-features",
            "--target-features",
            "--target-no-default-features",
        ] {
            let error = Args::try_parse_from([
                "edgezero",
                "config",
                "validate",
                "--adapter",
                "axum",
                "--store-bindings",
                "/tmp/native.toml",
                flag,
            ])
            .expect_err("bindings-only mode cannot check the target");
            assert_eq!(error.kind(), ErrorKind::UnknownArgument);
        }
    }

    #[test]
    fn config_gc_parses_explicit_dry_run() {
        let args = Args::try_parse_from([
            "edgezero",
            "config",
            "gc",
            "--adapter",
            "fastly",
            "--dry-run",
        ])
        .expect("parse config gc --dry-run");
        let Command::Config(ConfigCmd::Gc(gc)) = args.cmd else {
            panic!("expected Command::Config(ConfigCmd::Gc)");
        };
        assert!(gc.dry_run);
        assert!(!gc.yes);
    }

    #[test]
    fn config_gc_dry_run_conflicts_with_yes() {
        // A single run can never both preview and delete.
        Args::try_parse_from([
            "edgezero",
            "config",
            "gc",
            "--adapter",
            "fastly",
            "--dry-run",
            "--yes",
        ])
        .expect_err("`--dry-run` and `--yes` must be mutually exclusive");
    }

    #[test]
    fn config_validate_args_defaults() {
        // Library callers using
        // `..Default::default()` now get the same `manifest`
        // value clap writes when no `--manifest` is passed
        // (`edgezero.toml`), instead of the empty-PathBuf the
        // derived `Default` produced pre-fix.
        let args = ConfigValidateArgs::default();
        assert_eq!(args.manifest, PathBuf::from("edgezero.toml"));
        assert!(args.app_config.is_none());
        assert!(!args.strict);
        assert!(!args.no_env);
    }

    #[test]
    fn auth_login_parses_with_adapter() {
        let args = Args::try_parse_from(["edgezero", "auth", "login", "--adapter", "cloudflare"])
            .expect("parse auth login --adapter cloudflare");
        let Command::Auth(AuthArgs {
            sub: AuthSub::Login { adapter },
        }) = args.cmd
        else {
            panic!("expected Command::Auth(AuthSub::Login)");
        };
        assert_eq!(adapter, "cloudflare");
    }

    #[test]
    fn auth_logout_parses_with_adapter() {
        let args = Args::try_parse_from(["edgezero", "auth", "logout", "--adapter", "fastly"])
            .expect("parse `auth logout --adapter fastly`");
        let Command::Auth(AuthArgs {
            sub: AuthSub::Logout { adapter },
        }) = args.cmd
        else {
            panic!("expected Command::Auth(AuthSub::Logout)");
        };
        assert_eq!(adapter, "fastly");
    }

    #[test]
    fn auth_status_parses_with_adapter() {
        let args = Args::try_parse_from(["edgezero", "auth", "status", "--adapter", "spin"])
            .expect("parse `auth status --adapter spin`");
        let Command::Auth(AuthArgs {
            sub: AuthSub::Status { adapter, .. },
        }) = args.cmd
        else {
            panic!("expected Command::Auth(AuthSub::Status)");
        };
        assert_eq!(adapter, "spin");
    }

    #[test]
    fn auth_requires_adapter() {
        Args::try_parse_from(["edgezero", "auth", "login"])
            .expect_err("`auth login` without --adapter must error");
    }

    #[test]
    fn provision_parses_with_adapter_and_dry_run() {
        let args = Args::try_parse_from([
            "edgezero",
            "provision",
            "--adapter",
            "cloudflare",
            "--dry-run",
        ])
        .expect("parse provision --adapter cloudflare --dry-run");
        let Command::Provision(provision) = args.cmd else {
            panic!("expected Command::Provision");
        };
        assert_eq!(provision.adapter, "cloudflare");
        assert!(provision.dry_run);
        assert_eq!(provision.manifest, PathBuf::from("edgezero.toml"));
    }

    #[test]
    fn provision_requires_adapter() {
        Args::try_parse_from(["edgezero", "provision"])
            .expect_err("`provision` without --adapter must error");
    }

    #[test]
    fn provision_args_local_flag_defaults_false() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            args: ProvisionArgs,
        }
        let cli = Cli::try_parse_from(["bin", "--adapter", "spin"]).unwrap();
        assert!(!cli.args.local);
    }

    #[test]
    fn provision_args_local_flag_parses() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            args: ProvisionArgs,
        }
        let cli = Cli::try_parse_from(["bin", "--adapter", "spin", "--local"]).unwrap();
        assert!(cli.args.local);
    }

    // ── Fastly staging lifecycle arg tests ─────────────────────────────

    #[test]
    fn deploy_staging_flag_defaults_false() {
        let args = Args::try_parse_from(["edgezero", "deploy", "--adapter", "fastly"])
            .expect("parse deploy");
        let Command::Deploy(deploy) = args.cmd else {
            panic!("expected Command::Deploy");
        };
        assert!(!deploy.staging);
        assert!(deploy.service_id.is_none());
    }

    #[test]
    fn deploy_parses_service_id_and_staging() {
        // Mirrors the Fastly staging lifecycle invocation:
        // `<cli> deploy --adapter fastly --service-id <id> --staging`.
        let args = Args::try_parse_from([
            "edgezero",
            "deploy",
            "--adapter",
            "fastly",
            "--service-id",
            "SVC123",
            "--staging",
        ])
        .expect("parse deploy --service-id --staging");
        let Command::Deploy(deploy) = args.cmd else {
            panic!("expected Command::Deploy");
        };
        assert!(deploy.staging);
        assert_eq!(deploy.service_id.as_deref(), Some("SVC123"));
        assert!(deploy.adapter_args.is_empty(), "{:?}", deploy.adapter_args);
    }

    #[test]
    fn deploy_service_id_and_staging_coexist_with_passthrough() {
        let args = Args::try_parse_from([
            "edgezero",
            "deploy",
            "--adapter",
            "fastly",
            "--service-id",
            "SVC123",
            "--",
            "--comment",
            "ci build",
        ])
        .expect("parse deploy with passthrough");
        let Command::Deploy(deploy) = args.cmd else {
            panic!("expected Command::Deploy");
        };
        assert_eq!(deploy.service_id.as_deref(), Some("SVC123"));
        assert!(!deploy.staging);
        assert_eq!(deploy.adapter_args, vec!["--comment", "ci build"]);
    }

    #[test]
    fn deploy_rejects_unknown_flag_before_separator() {
        use clap::error::ErrorKind;
        // FAIL CLOSED at parse time, before any deploy action runs: an unknown
        // hyphenated token (here the renamed-away `--stage`) must NOT be captured as
        // passthrough. If it were, `--staging` would stay false and a staging-
        // intended deploy would route to PRODUCTION. Passthrough is only accepted
        // after `--`, so a bare `--stage` is an UnknownArgument.
        let err = Args::try_parse_from([
            "edgezero",
            "deploy",
            "--adapter",
            "fastly",
            "--service-id",
            "x",
            "--stage",
        ])
        .expect_err("`deploy ... --stage` must be rejected, not routed to production");
        assert_eq!(err.kind(), ErrorKind::UnknownArgument);

        // The same is true for any typo'd flag before `--`.
        assert!(
            Args::try_parse_from(["edgezero", "deploy", "--adapter", "fastly", "--staeg"]).is_err(),
            "a typo'd flag must be rejected, not silently forwarded"
        );

        // And a genuine adapter passthrough AFTER `--` still parses verbatim. (The
        // reserved `--stage`/`--staging` spellings parse the same way but are rejected
        // later by run_deploy — see run_deploy_rejects_staging_spellings_in_passthrough.)
        let args = Args::try_parse_from([
            "edgezero",
            "deploy",
            "--adapter",
            "fastly",
            "--",
            "--comment",
            "ci",
        ])
        .expect("passthrough after -- is accepted verbatim");
        let Command::Deploy(deploy) = args.cmd else {
            panic!("expected Command::Deploy");
        };
        assert!(!deploy.staging);
        assert_eq!(deploy.adapter_args, vec!["--comment", "ci"]);
    }

    #[test]
    fn healthcheck_parses_full_flags() {
        let args = Args::try_parse_from([
            "edgezero",
            "healthcheck",
            "--adapter",
            "fastly",
            "--service-id",
            "SVC123",
            "--version",
            "42",
            "--domain",
            "staging.example.com",
            "--staging",
            "--retry",
            "7",
            "--retry-delay",
            "2",
            "--timeout",
            "15",
        ])
        .expect("parse healthcheck");
        let Command::Healthcheck(hc) = args.cmd else {
            panic!("expected Command::Healthcheck");
        };
        assert_eq!(hc.adapter, "fastly");
        assert_eq!(hc.service_id, "SVC123");
        assert_eq!(hc.version, "42");
        assert_eq!(hc.domain, "staging.example.com");
        assert!(hc.staging);
        assert_eq!(hc.retry, 7);
        assert_eq!(hc.retry_delay, 2);
        assert_eq!(hc.timeout, 15);
    }

    #[test]
    fn healthcheck_defaults_retry_delay_timeout() {
        let args = Args::try_parse_from([
            "edgezero",
            "healthcheck",
            "--adapter",
            "fastly",
            "--service-id",
            "SVC123",
            "--version",
            "42",
            "--domain",
            "example.com",
        ])
        .expect("parse healthcheck with defaults");
        let Command::Healthcheck(hc) = args.cmd else {
            panic!("expected Command::Healthcheck");
        };
        assert!(!hc.staging);
        assert_eq!(hc.retry, 3);
        assert_eq!(hc.retry_delay, 5);
        assert_eq!(hc.timeout, 10);
    }

    #[test]
    fn healthcheck_requires_adapter() {
        Args::try_parse_from([
            "edgezero",
            "healthcheck",
            "--service-id",
            "SVC123",
            "--version",
            "42",
            "--domain",
            "example.com",
        ])
        .expect_err("`healthcheck` without --adapter must error");
    }

    #[test]
    fn healthcheck_requires_service_id_version_and_domain() {
        // Each required lifecycle input must be present; omitting any
        // one is a parse error (deploy→healthcheck→rollback
        // threading depends on them).
        Args::try_parse_from([
            "edgezero",
            "healthcheck",
            "--adapter",
            "fastly",
            "--version",
            "42",
            "--domain",
            "example.com",
        ])
        .expect_err("missing --service-id must error");
        Args::try_parse_from([
            "edgezero",
            "healthcheck",
            "--adapter",
            "fastly",
            "--service-id",
            "SVC123",
            "--domain",
            "example.com",
        ])
        .expect_err("missing --version must error");
        Args::try_parse_from([
            "edgezero",
            "healthcheck",
            "--adapter",
            "fastly",
            "--service-id",
            "SVC123",
            "--version",
            "42",
        ])
        .expect_err("missing --domain must error");
    }

    #[test]
    fn rollback_parses_flags() {
        let args = Args::try_parse_from([
            "edgezero",
            "rollback",
            "--adapter",
            "fastly",
            "--service-id",
            "SVC123",
            "--version",
            "42",
            "--staging",
        ])
        .expect("parse rollback");
        let Command::Rollback(rb) = args.cmd else {
            panic!("expected Command::Rollback");
        };
        assert_eq!(rb.adapter, "fastly");
        assert_eq!(rb.service_id, "SVC123");
        assert_eq!(rb.version, "42");
        assert!(rb.staging);
    }

    #[test]
    fn rollback_staging_defaults_false() {
        let args = Args::try_parse_from([
            "edgezero",
            "rollback",
            "--adapter",
            "fastly",
            "--service-id",
            "SVC123",
            "--version",
            "9",
        ])
        .expect("parse rollback without --staging");
        let Command::Rollback(rb) = args.cmd else {
            panic!("expected Command::Rollback");
        };
        assert!(!rb.staging);
    }

    #[test]
    fn rollback_requires_adapter() {
        Args::try_parse_from([
            "edgezero",
            "rollback",
            "--service-id",
            "SVC123",
            "--version",
            "9",
        ])
        .expect_err("`rollback` without --adapter must error");
    }

    #[test]
    fn rollback_requires_service_id_and_version() {
        Args::try_parse_from([
            "edgezero",
            "rollback",
            "--adapter",
            "fastly",
            "--version",
            "9",
        ])
        .expect_err("missing --service-id must error");
        Args::try_parse_from([
            "edgezero",
            "rollback",
            "--adapter",
            "fastly",
            "--service-id",
            "SVC123",
        ])
        .expect_err("missing --version must error");
    }

    // ── config push / diff stub tests ─────────────────────────────────

    /// Bundled binary: bare `config push` parses to the stub variant.
    /// The catch-all absorbs nothing; trailing is empty.
    #[test]
    fn config_push_stub_parses_bare() {
        let args = Args::try_parse_from(["edgezero", "config", "push"])
            .expect("config push stub \u{2014} no args required");
        let Command::Config(ConfigCmd::Push(stub)) = args.cmd else {
            panic!("expected Command::Config(ConfigCmd::Push)");
        };
        assert!(stub.trailing.is_empty(), "{:?}", stub.trailing);
    }

    /// Bundled binary: `config push` with flags is absorbed by the
    /// trailing catch-all and still parses without error.
    #[test]
    fn config_push_stub_absorbs_flags() {
        let args = Args::try_parse_from([
            "edgezero",
            "config",
            "push",
            "--adapter",
            "axum",
            "--dry-run",
        ])
        .expect("config push stub absorbs typed flags");
        let Command::Config(ConfigCmd::Push(stub)) = args.cmd else {
            panic!("expected Command::Config(ConfigCmd::Push)");
        };
        // The catch-all absorbs unrecognised flags as trailing tokens.
        assert!(!stub.trailing.is_empty(), "{:?}", stub.trailing);
    }

    /// Bundled binary: `config diff` parses to the `Diff` stub variant.
    #[test]
    fn config_diff_stub_parses_bare() {
        let args = Args::try_parse_from(["edgezero", "config", "diff"])
            .expect("config diff stub \u{2014} no args required");
        assert!(matches!(args.cmd, Command::Config(ConfigCmd::Diff(_))));
    }

    /// `ConfigPushArgs` new flags: `--yes` / `-y` / `--no-diff`
    /// / `--dry-run` parse correctly on the *downstream* typed struct.
    /// (The bundled binary uses `ConfigCmdStubArgs`; these tests cover the
    /// struct fields directly via `Default` + mutation, since clap can only
    /// parse `ConfigPushArgs` when wired as `Push(ConfigPushArgs)` in a
    /// downstream `ConfigCmd`.)
    #[test]
    fn config_push_args_yes_default_is_false() {
        assert!(!ConfigPushArgs::default().yes);
    }

    #[test]
    fn config_push_args_no_diff_default_is_false() {
        assert!(!ConfigPushArgs::default().no_diff);
    }

    #[test]
    fn config_push_args_key_default_is_none() {
        assert!(ConfigPushArgs::default().key.is_none());
    }

    // ── ConfigDiffArgs parser-roundtrip tests ─────────────────────────

    /// Default `ConfigDiffArgs` has correct zero-values.
    /// KEEP as struct-literal sanity check — this is a Default-impl pin,
    /// NOT a clap parse test.
    #[test]
    fn config_diff_args_default_values() {
        let args = ConfigDiffArgs::default();
        assert_eq!(args.manifest, PathBuf::from("edgezero.toml"));
        assert_eq!(args.adapter, "");
        assert!(args.app_config.is_none());
        assert!(!args.exit_code);
        assert_eq!(args.format, DiffFormat::Unified);
        assert!(args.key.is_none());
        assert!(!args.local);
        assert!(!args.no_env);
        assert!(args.runtime_config.is_none());
        assert!(args.store.is_none());
    }

    /// `--format unified` parses → `DiffFormat::Unified`.
    #[test]
    fn config_diff_args_format_unified() {
        let args = parse_diff(&["--adapter", "spin", "--format", "unified"]);
        assert_eq!(args.format, DiffFormat::Unified);
    }

    /// `--format structured` parses → `DiffFormat::Structured`.
    #[test]
    fn config_diff_args_format_structured() {
        let args = parse_diff(&["--adapter", "spin", "--format", "structured"]);
        assert_eq!(args.format, DiffFormat::Structured);
    }

    /// `--format json` parses → `DiffFormat::Json`.
    #[test]
    fn config_diff_args_format_json() {
        let args = parse_diff(&["--adapter", "spin", "--format", "json"]);
        assert_eq!(args.format, DiffFormat::Json);
    }

    /// Default (no `--format`) → `DiffFormat::Unified`.
    #[test]
    fn config_diff_args_format_default_is_unified() {
        let args = parse_diff(&["--adapter", "spin"]);
        assert_eq!(args.format, DiffFormat::Unified);
    }

    /// `--exit-code` parses → `exit_code: true`. Default → `false`.
    #[test]
    fn config_diff_args_exit_code_flag() {
        let with_flag = parse_diff(&["--adapter", "spin", "--exit-code"]);
        assert!(with_flag.exit_code);
        let without_flag = parse_diff(&["--adapter", "spin"]);
        assert!(!without_flag.exit_code);
    }

    /// `--local` parses → `local: true`.
    #[test]
    fn config_diff_args_local_flag() {
        let args = parse_diff(&["--adapter", "spin", "--local"]);
        assert!(args.local);
    }

    /// `--key staging` parses → `key: Some("staging")`.
    #[test]
    fn config_diff_args_key_field() {
        let args = parse_diff(&["--adapter", "spin", "--key", "staging"]);
        assert_eq!(args.key.as_deref(), Some("staging"));
    }

    /// `--no-env` parses → `no_env: true`.
    #[test]
    fn config_diff_args_no_env_flag() {
        let args = parse_diff(&["--adapter", "spin", "--no-env"]);
        assert!(args.no_env);
    }

    /// `--runtime-config path/to/rc.toml` parses → `runtime_config: Some(PathBuf("path/to/rc.toml"))`.
    #[test]
    fn config_diff_args_runtime_config_field() {
        let args = parse_diff(&["--adapter", "spin", "--runtime-config", "path/to/rc.toml"]);
        assert_eq!(args.runtime_config, Some(PathBuf::from("path/to/rc.toml")));
    }

    /// `--adapter spin --store config_v2` parses → `adapter: "spin"`, `store: Some("config_v2")`.
    #[test]
    fn config_diff_args_store_field() {
        let args = parse_diff(&["--adapter", "spin", "--store", "config_v2"]);
        assert_eq!(args.adapter, "spin");
        assert_eq!(args.store.as_deref(), Some("config_v2"));
    }

    /// Verify `--help` output for the stub `push` subcommand contains
    /// the pointer text and does NOT expose `[TRAILING]`.
    #[test]
    fn config_push_stub_help_contains_pointer_and_hides_trailing() {
        use clap::CommandFactory as _;
        let mut cmd = Args::command();
        // Walk the subcommand tree to reach `config push`.
        let mut config_sub = cmd
            .find_subcommand_mut("config")
            .expect("config subcommand")
            .find_subcommand_mut("push")
            .expect("push subcommand")
            .clone();
        let help = config_sub.render_help().to_string();
        assert!(
            help.contains("typed app-config struct"),
            "pointer text missing from push help: {help}"
        );
        assert!(
            !help.contains("[TRAILING]"),
            "`[TRAILING]` placeholder leaked into push help: {help}"
        );
    }
    #[test]
    fn parse_duration_secs_accepts_suffixes_and_bare_seconds() {
        assert_eq!(parse_duration_secs("30s").unwrap(), 30);
        assert_eq!(parse_duration_secs("90m").unwrap(), 5_400);
        assert_eq!(parse_duration_secs("24h").unwrap(), 86_400);
        assert_eq!(parse_duration_secs("7d").unwrap(), 604_800);
        assert_eq!(parse_duration_secs("3600").unwrap(), 3_600);
        assert_eq!(parse_duration_secs("  7d  ").unwrap(), 604_800);
    }

    /// A destructive command must never guess at its safety threshold.
    #[test]
    fn parse_duration_secs_rejects_garbage() {
        parse_duration_secs("").unwrap_err();
        parse_duration_secs("soon").unwrap_err();
        parse_duration_secs("7w").unwrap_err();
        parse_duration_secs("-1d").unwrap_err();
        parse_duration_secs("d").unwrap_err();
    }

    /// The `--format` a `FORMAT_COMMANDS` invocation parsed to.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "test helper: any other command is a bug in the test table"
    )]
    fn format_of(invocation: &[&str]) -> OutputFormat {
        match Args::try_parse_from(invocation).expect("parses").cmd {
            Command::ActiveVersion(parsed) => parsed.format,
            Command::Auth(AuthArgs {
                sub: AuthSub::Status { format, .. },
            }) => format,
            Command::Build(parsed) => parsed.format,
            Command::Config(ConfigCmd::Gc(args)) => args.format,
            Command::Config(ConfigCmd::Validate(args)) => args.format,
            Command::Deploy(parsed) => parsed.format,
            Command::Healthcheck(parsed) => parsed.format,
            Command::Provision(parsed) => parsed.format,
            Command::Rollback(parsed) => parsed.format,
            other => panic!("no `--format` on {other:?}"),
        }
    }

    #[test]
    fn format_defaults_to_text_and_accepts_json_on_every_command() {
        for argv in FORMAT_COMMANDS {
            assert_eq!(format_of(argv), OutputFormat::Text, "{argv:?}");
            let mut with_json = argv.to_vec();
            with_json.extend(["--format", "json"]);
            assert_eq!(format_of(&with_json), OutputFormat::Json, "{with_json:?}");
            let mut with_text = argv.to_vec();
            with_text.extend(["--format=text"]);
            assert_eq!(format_of(&with_text), OutputFormat::Text, "{with_text:?}");
        }
    }

    #[test]
    fn format_rejects_diff_only_values() {
        for value in ["unified", "structured"] {
            let mut argv = FORMAT_COMMANDS[2].to_vec();
            argv.extend(["--format", value]);
            Args::try_parse_from(&argv).expect_err("diff-only formats are rejected");
        }
    }

    #[test]
    fn build_format_precedes_passthrough_args() {
        let args = Args::try_parse_from([
            "edgezero",
            "build",
            "--adapter",
            "fastly",
            "--format",
            "json",
            "--release",
        ])
        .expect("parses");
        let Command::Build(build) = args.cmd else {
            panic!("expected Command::Build");
        };
        assert_eq!(build.format, OutputFormat::Json);
        assert_eq!(build.adapter_args, vec!["--release".to_owned()]);
    }
}
