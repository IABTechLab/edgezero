use crate::manifest_source::{ResolvedAdapterTarget, ResolvedRuntime};
use edgezero_adapter::cli_support::validate_spin_outbound_host_contract;
use edgezero_adapter::process;
use edgezero_adapter::registry::{
    self as adapter_registry, ActionOutcome, AdapterAction, AdapterDeployContext,
    AdapterExecContext, AdapterExecutionTarget, AuthState, AuthStatusOutcome, DeployOwnership,
};
#[cfg(feature = "edgezero-adapter-axum")]
use edgezero_adapter_axum::native_build::{NativeCargoSelection, generated_axum_cargo_action};
use edgezero_core::manifest::{
    CapabilitySupport, Manifest, ManifestContract, ManifestLoader, ResolvedEnvironment,
};

use std::env;
use std::fmt;
use std::io::{self, BufRead as _, BufReader, Read, Write};
use std::path::{Path, PathBuf, absolute};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;

include!(concat!(env!("OUT_DIR"), "/linked_adapters.rs"));

#[derive(Debug, Clone, Copy)]
pub enum Action {
    AuthLogin,
    AuthLogout,
    AuthStatus,
    Build,
    Deploy,
    /// Fastly staging lifecycle: stage a draft version.
    DeployStaging,
    /// Fastly staging lifecycle: emit the active version.
    EmitVersion,
    /// Fastly staging lifecycle: probe health.
    Healthcheck,
    /// Fastly staging lifecycle: activate previous /
    /// deactivate staged.
    Rollback,
    Serve,
}

impl Action {
    fn requires_runtime_configuration(self) -> bool {
        !matches!(self, Self::AuthLogin | Self::AuthLogout | Self::AuthStatus)
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Action::AuthLogin => "auth login",
            Action::AuthLogout => "auth logout",
            Action::AuthStatus => "auth status",
            Action::Build => "build",
            Action::Deploy => "deploy",
            Action::Serve => "serve",
            Action::DeployStaging => "deploy --staging",
            Action::EmitVersion => "deploy (version)",
            Action::Healthcheck => "healthcheck",
            Action::Rollback => "rollback",
        };
        f.write_str(label)
    }
}

impl From<Action> for AdapterAction {
    #[inline]
    fn from(value: Action) -> Self {
        match value {
            Action::AuthLogin => AdapterAction::AuthLogin,
            Action::AuthLogout => AdapterAction::AuthLogout,
            Action::AuthStatus => AdapterAction::AuthStatus,
            Action::Build => AdapterAction::Build,
            Action::Deploy => AdapterAction::Deploy,
            Action::Serve => AdapterAction::Serve,
            Action::DeployStaging => AdapterAction::DeployStaging,
            Action::EmitVersion => AdapterAction::EmitVersion,
            Action::Healthcheck => AdapterAction::Healthcheck,
            Action::Rollback => AdapterAction::Rollback,
        }
    }
}

/// Why [`deploy`] failed.
#[derive(Debug)]
pub enum DeployFailure {
    /// The deploy failed with no version to report. It may still have changed
    /// the service: a deploy command can fail after activating, and a clone
    /// response can be lost after the clone committed. A deploy that fails
    /// after reporting a version is instead an `Ok` [`ActionOutcome::Deploy`]
    /// carrying that version and a `failure`.
    Deploy(String),
    /// The deploy went live, but finalizing it (e.g. resolving the activated
    /// version) failed.
    Finalize(String),
}

impl From<String> for DeployFailure {
    fn from(message: String) -> Self {
        Self::Deploy(message)
    }
}

/// Resolve every env override for a spawned child into an owned
/// `(key, value)` list, then assert the adapter's required secrets
/// are actually reachable.
///
/// Single source of truth for BOTH dispatch paths -- `run_legacy_shell`
/// (manifest `[adapters.<name>.commands].<action>`) and the registry
/// fallback that hands the result to `Adapter::execute` via
/// `AdapterExecContext`. Before this was extracted, only `run_legacy_shell`
/// applied any of it and the fallback silently ran with none of it.
///
/// Precedence, high to low:
///   1. Parent env -- an operator's `KEY=v edgezero serve` wins over
///      everything. `Command` has no inherit-then-override per key, so
///      a parent-set key is simply never pushed here and the child
///      inherits it untouched.
///   2. The `.env` overlay (Spin's `<spin_dir>/.env`, Axum's
///      `.edgezero/.env`).
///   3. Manifest `[environment.variables]` -- a DEFAULT, not an
///      override.
///   4. Manifest `[adapters.<name>.adapter]` host/port bind hint.
///
/// Pushed low-to-high with last-wins so the ordering above reads
/// directly off the call order below.
fn build_child_env(
    action: Action,
    adapter_name: &str,
    environment: Option<&ResolvedEnvironment>,
    adapter_bind: (Option<String>, Option<u16>),
    env_overlay: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut push = |key: &str, value: String| {
        // The child inherits operator-exported values unchanged.
        if env::var_os(key).is_some() {
            return;
        }
        out.retain(|(existing, _)| existing != key);
        out.push((key.to_owned(), value));
    };

    let (manifest_host, manifest_port) = adapter_bind;
    if let Some(host) = manifest_host {
        push("EDGEZERO__ADAPTER__HOST", host);
    }
    if let Some(port) = manifest_port {
        push("EDGEZERO__ADAPTER__PORT", port.to_string());
    }

    if let Some(env) = environment {
        for binding in &env.variables {
            if let Some(value) = &binding.value {
                push(&binding.env, value.clone());
            }
        }
    }

    for (key, value) in env_overlay {
        push(key, value.clone());
    }

    if action.requires_runtime_configuration()
        && let Some(env) = environment
    {
        assert_required_secrets_present(adapter_name, env, &out)?;
    }
    // Preserve the selected file when an adapter or shell changes cwd. This
    // control value must replace an inherited relative spelling in the child.
    let effective_selector = env::var("EDGEZERO_MANIFEST").ok().or_else(|| {
        out.iter()
            .find(|(key, _)| key == "EDGEZERO_MANIFEST")
            .map(|(_, value)| value.clone())
    });
    if let Some(selector) = effective_selector {
        let absolute_selector = absolute(selector)
            .map_err(|error| format!("resolve application manifest path: {error}"))?;
        let value = absolute_selector
            .to_str()
            .ok_or("application manifest path is not UTF-8")?;
        out.retain(|(key, _)| key != "EDGEZERO_MANIFEST");
        out.push(("EDGEZERO_MANIFEST".to_owned(), value.to_owned()));
    }
    Ok(out)
}

/// Every `[environment.secrets]` binding must resolve to a value the
/// child will actually see.
///
/// The check used to consult ONLY the parent process env, and ran
/// before the `.env` overlay was applied to the command -- so a secret
/// the provision-written `.env` file supplied was still reported
/// missing, and `edgezero serve` refused to start on a correctly
/// provisioned project. Resolution order
/// is now the same one the child sees: parent env, or anything
/// `build_child_env` resolved for it.
fn assert_required_secrets_present(
    adapter_name: &str,
    environment: &ResolvedEnvironment,
    resolved: &[(String, String)],
) -> Result<(), String> {
    let missing: Vec<String> = environment
        .secrets
        .iter()
        .filter(|binding| {
            env::var_os(&binding.env).is_none()
                && !resolved.iter().any(|(key, _)| key == &binding.env)
        })
        .map(|binding| format!("{} (env `{}`)", binding.name, binding.env))
        .collect();

    if !missing.is_empty() {
        return Err(format!(
            "adapter `{}` requires the following secrets to be set: {}",
            adapter_name,
            missing.join(", ")
        ));
    }

    Ok(())
}

pub fn execute(
    adapter_name: &str,
    action: Action,
    manifest_loader: Option<&ManifestLoader>,
    adapter_args: &[String],
) -> Result<ActionOutcome, String> {
    execute_with_env_overlay(
        adapter_name,
        action,
        manifest_loader,
        adapter_args,
        &[],
        None,
    )
}

/// Same as [`execute`] but additionally applies an owned
/// `(key, value)` overlay to the spawned child's environment via
/// `Command::env`. Used by `run_serve` to expose the
/// provision-written `.env` file WITHOUT mutating the parent
/// process's shared `environ` (see `env_file.rs` for the
/// thread-safety rationale).
///
/// Existing-env-wins: entries whose key is already set in the
/// parent process are dropped here so a caller-supplied
/// `KEY=value` on the command line still overrides the `.env`.
pub(crate) fn execute_with_env_overlay(
    adapter_name: &str,
    action: Action,
    manifest_loader: Option<&ManifestLoader>,
    adapter_args: &[String],
    env_overlay: &[(String, String)],
    events: Option<edgezero_adapter::EventConfigProjection>,
) -> Result<ActionOutcome, String> {
    if let Some(loader) = manifest_loader
        && let Some(command) = manifest_command(loader.manifest(), adapter_name, action)
    {
        let root = loader.manifest().root().unwrap_or_else(|| Path::new("."));
        let env = loader.manifest().environment_for(adapter_name);
        let adapter_bind = adapter_bind_from_manifest(loader.manifest(), adapter_name);
        return run_legacy_shell(
            command,
            root,
            adapter_name,
            action,
            Some(&env),
            adapter_bind,
            adapter_args,
            env_overlay,
        );
    }

    let adapter = adapter_registry::get_adapter(adapter_name).ok_or_else(|| {
        let available = adapter_registry::registered_adapters();
        if available.is_empty() {
            if manifest_loader.is_none() {
                format!(
                    "adapter `{adapter_name}` is not registered in this build. Provide an `edgezero.toml` (or set `EDGEZERO_MANIFEST`) so the CLI can load adapters, or rebuild `edgezero-cli` with the `{adapter_name}` adapter feature enabled."
                )
            } else {
                format!(
                    "adapter `{adapter_name}` is not registered (no adapters available)"
                )
            }
        } else {
            format!(
                "adapter `{}` is not registered (available: {})",
                adapter_name,
                available.join(", ")
            )
        }
    })?;

    // Registry fallback: no manifest `commands.<action>`, so the
    // adapter spawns its own vendor CLI. Hand it the SAME cwd + child
    // env the shell path above would have applied, otherwise a `serve`
    // here starts with none of the `.env` secrets and resolves its
    // manifest from the process cwd.
    with_exec_context(action, adapter_name, manifest_loader, env_overlay, |ctx| {
        let context = events.map(|projection| ctx.clone().with_event_config(projection));
        adapter.execute(
            AdapterAction::from(action),
            adapter_args,
            context.as_ref().unwrap_or(ctx),
        )
    })
}

fn with_exec_context<T, F>(
    action: Action,
    adapter_name: &str,
    manifest_loader: Option<&ManifestLoader>,
    env_overlay: &[(String, String)],
    execute: F,
) -> Result<T, String>
where
    F: FnOnce(&AdapterExecContext<'_>) -> Result<T, String>,
{
    let (cwd, child_env): (Option<&Path>, Vec<(String, String)>) = match manifest_loader {
        Some(loader) => {
            let root = loader.manifest().root();
            let env = loader.manifest().environment_for(adapter_name);
            let adapter_bind = adapter_bind_from_manifest(loader.manifest(), adapter_name);
            let resolved =
                build_child_env(action, adapter_name, Some(&env), adapter_bind, env_overlay)?;
            (root, resolved)
        }
        // No manifest at all: still forward any overlay the caller
        // passed (today `run_serve` only builds one from a manifest, so
        // this is empty in practice, but the plumbing stays honest).
        None => (
            None,
            build_child_env(action, adapter_name, None, (None, None), env_overlay)?,
        ),
    };
    // The manifest-declared, root-resolved
    // `[adapters.<name>.adapter].manifest` / `.crate`. The registry
    // fallback discovers its per-platform manifest, so BOTH are required
    // here (not merely consistent) -- passing them stops the adapter from
    // rediscovering (and possibly mis-selecting, or symlink-escaping) its
    // manifest by scanning the workspace, and tells it where `Cargo.toml`
    // actually lives.
    let (adapter_manifest_abs, adapter_crate_abs) = if action.requires_runtime_configuration() {
        resolve_declared_adapter_paths(manifest_loader, adapter_name)?
    } else {
        (None, None)
    };
    let mut ctx = AdapterExecContext::new().with_env(&child_env);
    if let Some(root) = cwd {
        ctx = ctx.with_cwd(root);
    }
    if let Some(manifest_abs) = adapter_manifest_abs.as_deref() {
        ctx = ctx.with_adapter_manifest(manifest_abs);
    }
    if let Some(crate_abs) = adapter_crate_abs.as_deref() {
        ctx = ctx.with_adapter_crate(crate_abs);
    }
    // The declared `[adapters.<name>.adapter].component` selector, so a
    // multi-component Spin build refreshes the SELECTED component's module
    // rather than one guessed by source basename.
    let adapter_component = manifest_loader
        .and_then(|loader| loader.manifest().adapter_entry(adapter_name))
        .and_then(|(_canonical, cfg)| cfg.adapter.component.as_deref());
    if let Some(component) = adapter_component {
        ctx = ctx.with_adapter_component(component);
    }
    execute(&ctx)
}

/// Resolve the declared, project-root-resolved
/// `[adapters.<name>.adapter]` `manifest` / `crate` paths for the
/// registry-fallback dispatch.
///
/// Both `.manifest` AND `.crate` are REQUIRED whenever a manifest is
/// loaded and declares this adapter.
/// Without `.manifest` the adapter falls back to a recursive,
/// symlink-following workspace scan that can select an unrelated or
/// out-of-tree project. Without `.crate` the adapter can only guess the
/// crate root as the platform manifest's parent, which mis-resolves
/// `Cargo.toml` for a nested manifest such as
/// `crates/server/config/spin.toml`. Refusing here keeps the two fields
/// consistent rather than silently retaining the pre-cutoff
/// parent-fallback compatibility behaviour.
///
/// Returns `(None, None)` when no manifest is loaded or the adapter
/// isn't declared in it: the adapter then runs standalone and its own
/// discovery is the only thing available.
#[cfg(feature = "cli")]
fn resolve_declared_adapter_paths(
    manifest_loader: Option<&ManifestLoader>,
    adapter_name: &str,
) -> Result<(Option<PathBuf>, Option<PathBuf>), String> {
    let Some((declared_root, cfg)) = manifest_loader.and_then(|loader| {
        let manifest = loader.manifest();
        manifest
            .adapter_entry(adapter_name)
            .map(|(_canonical, cfg)| (manifest.root(), cfg))
    }) else {
        return Ok((None, None));
    };
    let root = declared_root.unwrap_or_else(|| Path::new("."));
    // A COMMANDS-ONLY adapter (`[adapters.<name>.commands]` with no
    // `[adapters.<name>.adapter]` fields at all) is valid: it manages its own
    // build/deploy and never relies on declared-path discovery. That is the
    // same contract provision's local write checks apply. Such an adapter still reaches here
    // on dispatch paths that bypass `commands.<action>` (a staged deploy drives
    // the vendor CLI directly), so returning `(None, None)` -- exactly as for an
    // undeclared adapter -- lets the adapter fall back to its own discovery
    // instead of failing a legitimate configuration.
    if cfg.adapter.manifest.is_none() && cfg.adapter.crate_path.is_none() {
        return Ok((None, None));
    }
    let rel = cfg.adapter.manifest.as_deref().ok_or_else(|| {
        format!(
            "`[adapters.{adapter_name}.adapter].manifest` is not declared. It is required: \
             without it the adapter falls back to scanning the workspace for its platform \
             manifest, which can select an unrelated or out-of-tree project. Add \
             `manifest = \"<path/to/manifest>\"` (run `provision --adapter {adapter_name} \
             --local` to generate the file)."
        )
    })?;
    let crate_rel = cfg.adapter.crate_path.as_deref().ok_or_else(|| {
        format!(
            "`[adapters.{adapter_name}.adapter].crate` is not declared. It is required alongside \
             `.manifest`: without it the adapter guesses the crate root as the platform manifest's \
             parent, which mis-resolves `Cargo.toml` for a nested manifest. Add \
             `crate = \"<path/to/crate>\"` to `[adapters.{adapter_name}.adapter]`."
        )
    })?;
    Ok((Some(root.join(rel)), Some(root.join(crate_rel))))
}

fn require_adapter(
    adapter_name: &str,
    has_manifest: bool,
) -> Result<&'static dyn adapter_registry::Adapter, String> {
    adapter_registry::get_adapter(adapter_name).ok_or_else(|| {
        let available = adapter_registry::registered_adapters();
        if available.is_empty() {
            if has_manifest {
                format!("adapter `{adapter_name}` is not registered (no adapters available)")
            } else {
                format!(
                    "adapter `{adapter_name}` is not registered in this build. Provide an `edgezero.toml` (or set `EDGEZERO_MANIFEST`) so the CLI can load adapters, or rebuild `edgezero-cli` with the `{adapter_name}` adapter feature enabled."
                )
            }
        } else {
            format!(
                "adapter `{}` is not registered (available: {})",
                adapter_name,
                available.join(", ")
            )
        }
    })
}

/// Select deployment ownership through the registered adapter's preflight.
/// Manifest-owned and fallback deployments retain the legacy finalizer, while
/// adapter-managed deployments own the complete lifecycle in `deploy`.
///
/// Returns what the deploy produced: the finalizer's outcome when it reports
/// one, else the adapter deploy's (always [`ActionOutcome::Empty`] for a
/// manifest command).
pub fn deploy(
    adapter_name: &str,
    context: &AdapterDeployContext,
    adapter_manifest_path_error: Option<&str>,
    manifest_loader: Option<&ManifestLoader>,
    adapter_args: &[String],
    env_overlay: &[(String, String)],
    events: Option<edgezero_adapter::EventConfigProjection>,
) -> Result<ActionOutcome, DeployFailure> {
    if let Some(target) = context.execution_target.as_ref() {
        let mut exec = AdapterExecContext::from_target(target);
        if let Some(projection) = events {
            exec = exec.with_event_config(projection);
        }
        return deploy_with_exec(
            adapter_name,
            context,
            adapter_manifest_path_error,
            manifest_loader,
            adapter_args,
            env_overlay,
            &exec,
        );
    }
    if events.is_some() {
        return Err(DeployFailure::Deploy(
            "event validation requires a pinned execution target".to_owned(),
        ));
    }
    // Resolving the child environment fails before any deploy work starts.
    with_exec_context(
        Action::Deploy,
        adapter_name,
        manifest_loader,
        env_overlay,
        |exec| {
            Ok(deploy_with_exec(
                adapter_name,
                context,
                adapter_manifest_path_error,
                manifest_loader,
                adapter_args,
                env_overlay,
                exec,
            ))
        },
    )
    .map_err(DeployFailure::Deploy)?
}

fn deploy_with_exec(
    adapter_name: &str,
    context: &AdapterDeployContext,
    adapter_manifest_path_error: Option<&str>,
    manifest_loader: Option<&ManifestLoader>,
    adapter_args: &[String],
    env_overlay: &[(String, String)],
    lifecycle_exec: &AdapterExecContext<'_>,
) -> Result<ActionOutcome, DeployFailure> {
    let registered_adapter = adapter_registry::get_adapter(adapter_name);
    let ownership = registered_adapter
        .map_or(Ok(DeployOwnership::ManifestCommand), |registered| {
            registered.preflight_deploy(context, adapter_args, lifecycle_exec)
        })?;

    // Only the adapter-managed path reads the projection; never publish unchecked.
    if ownership != DeployOwnership::AdapterManaged && lifecycle_exec.event_config().is_some() {
        return Err("event validation requires an adapter-managed deployment"
            .to_owned()
            .into());
    }

    if ownership != DeployOwnership::AdapterManaged && context.application_release_root.is_some() {
        return Err(format!(
            "adapter `{adapter_name}` does not support immutable application releases; omit --application-release"
        )
        .into());
    }

    if ownership == DeployOwnership::AdapterManaged {
        if let Some(err) = adapter_manifest_path_error {
            return Err(err.to_owned().into());
        }
        let Some(managed_adapter) = registered_adapter else {
            return Err(format!(
                "adapter `{adapter_name}` selected managed deployment without being registered"
            )
            .into());
        };
        // The adapter, not a shell command, owns this deploy and resolves the
        // crate itself, so a half-declared adapter must not fall back to guessing.
        resolve_declared_adapter_paths(manifest_loader, adapter_name)?;
        return Ok(managed_adapter.deploy(context, adapter_args, lifecycle_exec)?);
    }

    if !context.staging
        && let Some(loader) = manifest_loader
        && let Some(command) = manifest_command(loader.manifest(), adapter_name, Action::Deploy)
    {
        if registered_adapter.is_some()
            && !context.stores.is_empty()
            && let Some(err) = adapter_manifest_path_error
        {
            return Err(err.to_owned().into());
        }
        let root = loader.manifest().root().unwrap_or_else(|| Path::new("."));
        let env = loader.manifest().environment_for(adapter_name);
        let adapter_bind = adapter_bind_from_manifest(loader.manifest(), adapter_name);
        let mut command_args = Vec::new();
        if let Some(service_id) = context.service_id.as_deref() {
            command_args.extend(["--service-id".to_owned(), service_id.to_owned()]);
        }
        command_args.extend_from_slice(adapter_args);
        let output = run_legacy_shell_tee(
            command,
            root,
            adapter_name,
            Action::Deploy,
            Some(&env),
            adapter_bind,
            &command_args,
            env_overlay,
        )?;
        return registered_adapter.map_or(Ok(ActionOutcome::Empty), |finalizer| {
            finalizer
                .finalize_deploy(context, Some(&output), lifecycle_exec)
                .map_err(DeployFailure::Finalize)
        });
    }

    if let Some(err) = adapter_manifest_path_error {
        return Err(err.to_owned().into());
    }
    let fallback_adapter = require_adapter(adapter_name, manifest_loader.is_some())?;
    let deployed = fallback_adapter.deploy(context, adapter_args, lifecycle_exec)?;
    if matches!(&deployed, ActionOutcome::Deploy(outcome) if outcome.failure.is_some()) {
        return Ok(deployed);
    }
    let finalized = fallback_adapter
        .finalize_deploy(context, None, lifecycle_exec)
        .map_err(DeployFailure::Finalize)?;
    Ok(if finalized == ActionOutcome::Empty {
        deployed
    } else {
        finalized
    })
}

fn manifest_command<'manifest>(
    manifest: &'manifest Manifest,
    adapter_name: &str,
    action: Action,
) -> Option<&'manifest str> {
    let (_canonical, cfg) = manifest.adapter_entry(adapter_name)?;
    match action {
        Action::AuthLogin => cfg.commands.auth_login.as_deref(),
        Action::AuthLogout => cfg.commands.auth_logout.as_deref(),
        Action::AuthStatus => cfg.commands.auth_status.as_deref(),
        Action::Build => cfg.commands.build.as_deref(),
        Action::Deploy => cfg.commands.deploy.as_deref(),
        Action::Serve => cfg.commands.serve.as_deref(),
        // The Fastly staging lifecycle actions are not
        // manifest-configurable shell commands — they run the
        // adapter's built-in Fastly logic directly. Returning None
        // routes `adapter::execute` past the manifest-command path to
        // the registered adapter's `execute`.
        Action::DeployStaging | Action::EmitVersion | Action::Healthcheck | Action::Rollback => {
            None
        }
    }
}

/// `(host, port)` from `[adapters.<name>.adapter]`. Translated into
/// `EDGEZERO__ADAPTER__HOST` / `EDGEZERO__ADAPTER__PORT` on the
/// subprocess env so the runtime (which reads only the canonical
/// `EDGEZERO__*` names) actually sees the values declared in the manifest.
fn adapter_bind_from_manifest(
    manifest: &Manifest,
    adapter_name: &str,
) -> (Option<String>, Option<u16>) {
    let Some((_canonical, cfg)) = manifest.adapter_entry(adapter_name) else {
        return (None, None);
    };
    (cfg.adapter.host.clone(), cfg.adapter.port)
}

/// Build the `sh -c <command>` child for a manifest-declared adapter
/// command, with the manifest environment / bind hints applied. Shared
/// by [`run_legacy_shell`] (inherited stdio) and [`run_legacy_shell_tee`] (piped +
/// echoed stdio). Callers resolve the action-aware environment through
/// [`build_child_env`] before constructing the command.
fn build_legacy_shell_command(
    command: &str,
    cwd: &Path,
    adapter_name: &str,
    adapter_args: &[String],
    child_env: &[(String, String)],
) -> Command {
    let full_command = if adapter_args.is_empty() {
        command.to_owned()
    } else {
        format!("{} {}", command, shell_join(adapter_args))
    };
    // Log only the manifest-defined `command`, never the trailing
    // `adapter_args` — passthrough args from `edgezero build/deploy <adapter>
    // -- --token …` can carry deploy tokens, API keys, or other secrets that
    // must not land in logs or in the `Err` strings below.
    log::info!(
        "[edgezero] executing `{}` for adapter `{}` in {}",
        command,
        adapter_name,
        cwd.display()
    );

    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(&full_command).current_dir(cwd);

    cmd.envs(child_env.iter().map(|(key, value)| (key, value)));

    cmd
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper; each argument is a distinct axis of the \
              shell dispatch (command, cwd, adapter identity, action, \
              manifest env, bind hint, passthrough args, env-file overlay) \
              and bundling them for the lint's sake would add ceremony \
              without clarity"
)]
fn run_legacy_shell(
    command: &str,
    cwd: &Path,
    adapter_name: &str,
    action: Action,
    environment: Option<&ResolvedEnvironment>,
    adapter_bind: (Option<String>, Option<u16>),
    adapter_args: &[String],
    env_overlay: &[(String, String)],
) -> Result<ActionOutcome, String> {
    let child_env = build_child_env(action, adapter_name, environment, adapter_bind, env_overlay)?;
    let mut cmd = build_legacy_shell_command(command, cwd, adapter_name, adapter_args, &child_env);

    let status = process::status(&mut cmd)
        .map_err(|err| format!("failed to run {action} command `{command}`: {err}"))?;
    shell_outcome(action, command, status)
}

/// The outcome of a manifest-declared command that ran with inherited stdio
/// (stdout routed to stderr under `--format json`, see [`process::status`]).
///
/// A manifest `auth_status` command is a session probe: its non-zero exit
/// is an `Unauthenticated` outcome (carrying the usual message), not an
/// error. Every other command reports no structured outcome.
fn shell_outcome(
    action: Action,
    command: &str,
    status: ExitStatus,
) -> Result<ActionOutcome, String> {
    let exit_failure = (!status.success())
        .then(|| format!("{action} command `{command}` exited with status {status}"));
    match (action, exit_failure) {
        (Action::AuthStatus, failure) => Ok(ActionOutcome::AuthStatus(AuthStatusOutcome {
            state: failure.map_or(AuthState::Authenticated, |reason| {
                AuthState::Unauthenticated { reason }
            }),
        })),
        (_, Some(message)) => Err(message),
        (_, None) => Ok(ActionOutcome::Empty),
    }
}

/// Stream `reader` to `writer` line-by-line while accumulating a copy.
/// This is the "tee" half of [`run_legacy_shell_tee`]: the operator still sees
/// the child's output as it happens, and the caller still gets the text
/// to parse.
fn tee_stream<R, W>(reader: R, mut writer: W) -> String
where
    R: Read,
    W: Write,
{
    let mut buffered = BufReader::new(reader);
    let mut captured = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        match buffered.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let _echoed = writer.write_all(line.as_bytes());
                let _flushed = writer.flush();
                captured.push_str(&line);
            }
            // A read error (e.g. a non-UTF-8 byte in the child's output) truncates
            // both the capture and the operator-visible echo. Log it before
            // breaking so the truncation is diagnosable rather than silent.
            Err(err) => {
                log::warn!("stopped reading child output early: {err}");
                break;
            }
        }
    }
    captured
}

/// Same dispatch as [`run_legacy_shell`], but the child's stdout/stderr are
/// piped, echoed through to our own stdout/stderr as they arrive (stdout is
/// echoed to OUR stderr under `--format json`), AND captured. Returns the captured `stdout + stderr` text so the caller
/// can parse machine-readable lines (e.g. Fastly's activated
/// `version=<N>`) out of a command it does not otherwise control.
#[expect(
    clippy::too_many_arguments,
    reason = "internal helper; each argument is a distinct axis of the \
              shell dispatch (command, cwd, adapter identity, action, \
              manifest env, bind hint, passthrough args, env-file overlay) \
              and bundling them for the lint's sake would add ceremony \
              without clarity"
)]
fn run_legacy_shell_tee(
    command: &str,
    cwd: &Path,
    adapter_name: &str,
    action: Action,
    environment: Option<&ResolvedEnvironment>,
    adapter_bind: (Option<String>, Option<u16>),
    adapter_args: &[String],
    env_overlay: &[(String, String)],
) -> Result<String, String> {
    let child_env = build_child_env(action, adapter_name, environment, adapter_bind, env_overlay)?;
    let mut cmd = build_legacy_shell_command(command, cwd, adapter_name, adapter_args, &child_env);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    #[expect(
        clippy::disallowed_methods,
        reason = "stdout/stderr are piped above; the echo target below honours the stdout policy"
    )]
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to run {action} command `{command}`: {err}"))?;
    let child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("failed to capture stdout of {action} command `{command}`"))?;
    let child_stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("failed to capture stderr of {action} command `{command}`"))?;

    // stderr is drained on a worker thread so a chatty child cannot
    // deadlock by filling the stderr pipe while we block on stdout.
    let stderr_worker = thread::spawn(move || tee_stream(child_stderr, io::stderr()));
    let captured_stdout = if process::child_stdout_to_stderr() {
        tee_stream(child_stdout, io::stderr())
    } else {
        #[expect(
            clippy::disallowed_methods,
            reason = "text mode echoes the child's stdout to stdout, exactly as before `--format`"
        )]
        let stdout = io::stdout();
        tee_stream(child_stdout, stdout)
    };
    let captured_stderr = stderr_worker.join().unwrap_or_default();

    let status = child
        .wait()
        .map_err(|err| format!("failed to run {action} command `{command}`: {err}"))?;

    if status.success() {
        Ok(format!("{captured_stdout}{captured_stderr}"))
    } else {
        Err(format!(
            "{action} command `{command}` exited with status {status}"
        ))
    }
}

fn shell_escape(arg: &str) -> String {
    if arg.is_empty() {
        "''".to_owned()
    } else if arg
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || "._-/:=@".contains(ch))
    {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', "'\"'\"'"))
    }
}

fn shell_join(args: &[String]) -> String {
    args.iter()
        .map(|arg| shell_escape(arg.as_str()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn apply_environment(
    adapter_name: &str,
    environment: &ResolvedEnvironment,
    command: &mut Command,
) -> Result<(), String> {
    // Precedence: a `[environment.variables].value` in the manifest
    // is a DEFAULT, not an override. If the parent process already
    // exported the same env var (e.g. an operator ran
    // `EDGEZERO__ADAPTER__HOST=parent-env edgezero build`), the
    // parent value must reach the child command unchanged. Calling
    // `cmd.env(...)` unconditionally would shadow the parent value;
    // `Command` doesn't inherit-then-override per key, so we check
    // `env::var_os` first and skip the explicit set when the parent
    // already has one. This mirrors the precedence the plan + the
    // typed-config env-overlay docs both promise.
    command.envs(resolve_environment_defaults(environment));

    let mut missing = Vec::new();
    for binding in &environment.secrets {
        if env::var_os(&binding.env).is_none() {
            missing.push(format!("{} (env `{}`)", binding.name, binding.env));
        }
    }

    if !missing.is_empty() {
        return Err(format!(
            "adapter `{}` requires the following secrets to be set: {}",
            adapter_name,
            missing.join(", ")
        ));
    }

    Ok(())
}

fn ensure_action_capabilities(runtime: &ResolvedRuntime) -> Result<(), String> {
    crate::ensure_adapter_defined(runtime.adapter_name(), runtime.manifest_loader())?;
    if !produces_current_runtime(runtime.action()) {
        return Err("operational action entered outbound runtime dispatcher".to_owned());
    }
    ensure_spin_outbound_hosts(runtime)?;
    ensure_capabilities(
        runtime.adapter_name(),
        ManifestContract::from_opt(runtime.manifest()),
    )
}

fn ensure_spin_outbound_hosts(runtime: &ResolvedRuntime) -> Result<(), String> {
    if !runtime.adapter_name().eq_ignore_ascii_case("spin") {
        return Ok(());
    }
    let Some(manifest) = runtime.manifest() else {
        return Ok(());
    };
    let manifest_path = runtime
        .manifest_path()
        .ok_or_else(|| "resolved Spin runtime lost its application manifest path".to_owned())?;
    let (platform_manifest, component, root) = match runtime.target() {
        ResolvedAdapterTarget::Registered(target) => (
            target.platform_manifest(),
            target.component(),
            target.app_root(),
        ),
        ResolvedAdapterTarget::Shell(shell) => {
            (shell.platform_manifest(), shell.component(), shell.root())
        }
    };
    // Without `[adapters.spin.adapter].manifest`, the Spin adapter and the Spin CLI both use
    // `spin.toml` in the application root.
    let default_platform_manifest = root.join("spin.toml");
    let platform_manifest_path = match platform_manifest {
        Some(path) => path,
        None if default_platform_manifest.is_file() => default_platform_manifest.as_path(),
        None => {
            return Err(format!(
                "Spin runtime in {} has no selected spin.toml and none at {}; set [adapters.spin.adapter].manifest",
                manifest_path.display(),
                default_platform_manifest.display()
            ));
        }
    };
    validate_spin_outbound_host_contract(manifest, manifest_path, platform_manifest_path, component)
}

fn execute_after_gate(
    runtime: &ResolvedRuntime,
    adapter_args: &[String],
    env_overlay: &[(String, String)],
) -> Result<ActionOutcome, String> {
    match runtime.target() {
        ResolvedAdapterTarget::Registered(_target) => {
            execute_registered_after_gate(runtime, adapter_args, env_overlay)
        }
        ResolvedAdapterTarget::Shell(shell) => {
            let build_features = adapter_build_features(
                runtime.manifest(),
                runtime.adapter_name(),
                runtime.action(),
            );
            run_shell(
                shell.command(),
                shell.root(),
                runtime.adapter_name(),
                runtime.action(),
                Some(shell.environment()),
                (shell.bind_host().map(str::to_owned), shell.bind_port()),
                adapter_args,
                build_features,
                env_overlay,
            )
        }
    }
}

fn execute_registered_after_gate(
    runtime: &ResolvedRuntime,
    adapter_args: &[String],
    env_overlay: &[(String, String)],
) -> Result<ActionOutcome, String> {
    let ResolvedAdapterTarget::Registered(target) = runtime.target() else {
        return Err("registered runtime dispatcher received a shell target".to_owned());
    };
    let adapter = adapter_registry::get_adapter(runtime.adapter_name()).ok_or_else(|| {
        let available = adapter_registry::registered_adapters();
        if available.is_empty() {
            format!(
                "adapter `{}` is not registered (no adapters available)",
                runtime.adapter_name()
            )
        } else {
            format!(
                "adapter `{}` is not registered (available: {})",
                runtime.adapter_name(),
                available.join(", ")
            )
        }
    })?;
    let selected = prepare_execution_target(runtime, target, env_overlay)?;
    let normalized_args = normalize_registered_axum_args(runtime, adapter_args)?;
    adapter.execute_target(
        AdapterAction::from(runtime.action()),
        &selected,
        &normalized_args,
    )
}

#[cfg(feature = "edgezero-adapter-axum")]
fn normalize_registered_axum_args(
    runtime: &ResolvedRuntime,
    adapter_args: &[String],
) -> Result<Vec<String>, String> {
    if !is_axum_build_or_serve(runtime.adapter_name(), runtime.action()) {
        return Ok(adapter_args.to_vec());
    }
    let features =
        adapter_build_features(runtime.manifest(), runtime.adapter_name(), runtime.action());
    let selection = NativeCargoSelection::normalize_args(features, adapter_args)?;
    if matches!(runtime.action(), Action::Build) && !selection.run_args.is_empty() {
        return Err("Axum build does not accept runtime arguments after `--`".to_owned());
    }
    let mut normalized = selection.cargo_args();
    if matches!(runtime.action(), Action::Serve) && !selection.run_args.is_empty() {
        normalized.push("--".to_owned());
        normalized.extend(selection.run_args);
    }
    Ok(normalized)
}

#[cfg(not(feature = "edgezero-adapter-axum"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "retain the common fallible dispatch boundary without the optional native adapter"
)]
fn normalize_registered_axum_args(
    _runtime: &ResolvedRuntime,
    adapter_args: &[String],
) -> Result<Vec<String>, String> {
    Ok(adapter_args.to_vec())
}

pub(crate) fn resolve_environment_defaults(
    environment: &ResolvedEnvironment,
) -> Vec<(String, String)> {
    let mut defaults = Vec::new();
    for binding in &environment.variables {
        if let Some(value) = &binding.value
            && env::var_os(&binding.env).is_none()
        {
            // Keep declaration order; Command owns platform-specific key identity.
            defaults.push((binding.env.clone(), value.clone()));
        }
    }
    defaults
}

pub(crate) fn ensure_capabilities(
    adapter_name: &str,
    contract: ManifestContract<'_>,
) -> Result<(), String> {
    let verified_manifest = match contract {
        ManifestContract::Malformed(reason) => {
            return Err(format!(
                "capability check aborted: {reason}. This is an EdgeZero/app! contract bug; the baked manifest is unreadable, so required capabilities cannot be verified. Refusing to proceed rather than silently skipping enforcement."
            ));
        }
        ManifestContract::None => return Ok(()),
        ManifestContract::Present(present_manifest) => present_manifest,
        _ => {
            return Err(
                "capability check aborted: unrecognized manifest-contract state. Refusing to proceed rather than skipping enforcement."
                    .to_owned(),
            );
        }
    };
    let capabilities = &verified_manifest.capabilities;
    let Some(adapter) = adapter_registry::get_adapter(adapter_name) else {
        if capabilities.required.is_empty() {
            if capabilities.optional.is_empty() {
                log::warn!(
                    target: edgezero_core::BOOT_LOG_TARGET,
                    "adapter '{adapter_name}' not in registry; capability check skipped (no capabilities declared)"
                );
            } else {
                log::warn!(
                    target: edgezero_core::BOOT_LOG_TARGET,
                    "adapter '{adapter_name}' not in registry; cannot verify its OPTIONAL capabilities; proceeding, since optional capabilities never hard-fail"
                );
            }
            return Ok(());
        }
        return Err(format!(
            "adapter '{adapter_name}' is not in the registry; cannot verify REQUIRED capabilities. Register an adapter stub that returns capability metadata, or move those entries to `optional`."
        ));
    };

    let mut best_effort = Vec::new();
    let mut unsupported = Vec::new();
    for capability in capabilities.required.iter().copied() {
        match adapter.capability(capability) {
            CapabilitySupport::BestEffort => best_effort.push(capability.as_str()),
            CapabilitySupport::BoundedCooperative => log::info!(
                "adapter '{adapter_name}': required capability '{}' is bounded-cooperative; see capability docs for the bound",
                capability.as_str()
            ),
            CapabilitySupport::Native => {}
            CapabilitySupport::Unsupported | _ => unsupported.push(capability.as_str()),
        }
    }
    if !unsupported.is_empty() {
        return Err(format!(
            "adapter '{adapter_name}' does not support required capabilities: {}",
            unsupported.join(", ")
        ));
    }
    if !best_effort.is_empty() {
        return Err(format!(
            "adapter '{adapter_name}': required capabilities are only best-effort: {}. See https://iabtechlab.github.io/edgezero/guide/capabilities and declare them `optional` only when the documented limitation is acceptable.",
            best_effort.join(", ")
        ));
    }

    for capability in capabilities.optional.iter().copied() {
        match adapter.capability(capability) {
            CapabilitySupport::BestEffort => log::warn!(
                target: edgezero_core::BOOT_LOG_TARGET,
                "adapter '{adapter_name}': optional capability '{}' is best-effort; see https://iabtechlab.github.io/edgezero/guide/capabilities",
                capability.as_str()
            ),
            CapabilitySupport::BoundedCooperative | CapabilitySupport::Native => {}
            CapabilitySupport::Unsupported => log::warn!(
                target: edgezero_core::BOOT_LOG_TARGET,
                "adapter '{adapter_name}': optional capability '{}' unavailable",
                capability.as_str()
            ),
            _ => log::warn!(
                target: edgezero_core::BOOT_LOG_TARGET,
                "adapter '{adapter_name}': optional capability '{}' reports an unrecognized support level; treating as degraded",
                capability.as_str()
            ),
        }
    }
    adapter.validate_client_identities(verified_manifest)
}

fn produces_current_runtime(action: Action) -> bool {
    match action {
        Action::Build | Action::Deploy | Action::DeployStaging | Action::Serve => true,
        Action::AuthLogin
        | Action::AuthLogout
        | Action::AuthStatus
        | Action::EmitVersion
        | Action::Healthcheck
        | Action::Rollback => false,
    }
}

fn is_axum_build_or_serve(adapter_name: &str, action: Action) -> bool {
    adapter_name.eq_ignore_ascii_case("axum") && matches!(action, Action::Build | Action::Serve)
}

#[expect(
    clippy::too_many_arguments,
    reason = "keeps command, action, environment, bind, passthrough, and selected features explicit at the shared shell boundary"
)]
fn build_shell_command(
    command: &str,
    cwd: &Path,
    adapter_name: &str,
    action: Action,
    environment: Option<ResolvedEnvironment>,
    adapter_bind: (Option<String>, Option<u16>),
    adapter_args: &[String],
    manifest_features: &[String],
) -> Result<Command, String> {
    // Log only the manifest-defined `command`, never the trailing
    // `adapter_args` — passthrough args from `edgezero build/deploy <adapter>
    // -- --token …` can carry deploy tokens, API keys, or other secrets that
    // must not land in logs or in the `Err` strings below.
    log::info!(
        "[edgezero] executing `{}` for adapter `{}` in {}",
        command,
        adapter_name,
        cwd.display()
    );

    let mut cmd = if let Some(native_command) = native_axum_cargo_command(
        adapter_name,
        action,
        command,
        cwd,
        adapter_args,
        manifest_features,
    )? {
        native_command
    } else {
        if !manifest_features.is_empty() && is_axum_build_or_serve(adapter_name, action) {
            log::warn!(
                "[edgezero] Axum shell `{action}` command ignores `[adapters.axum.build].features`; pass the features in the command itself"
            );
        }
        shell_command(command, adapter_args, cwd)
    };

    // Precedence (high to low) for `EDGEZERO__ADAPTER__HOST/PORT` on the
    // subprocess:
    //   1. Parent env — propagated through std::process::Command's default
    //      inheritance unless we explicitly `cmd.env()` over it.
    //   2. Manifest `[environment.variables].<EDGEZERO__ADAPTER__...>` —
    //      `apply_environment` writes the explicit per-adapter value.
    //   3. Manifest `[adapters.<name>.adapter] host`/`port` — adapter-
    //      specific bind hint.
    // We inject the bind hint FIRST so `apply_environment` (manifest
    // variable) can overwrite it, then skip the bind injection entirely
    // when the parent env already has the canonical variable so the
    // user's CLI-invocation override wins over everything.
    let (manifest_host, manifest_port) = adapter_bind;
    if let Some(host) = manifest_host
        && env::var_os("EDGEZERO__ADAPTER__HOST").is_none()
    {
        cmd.env("EDGEZERO__ADAPTER__HOST", host);
    }
    if let Some(port) = manifest_port
        && env::var_os("EDGEZERO__ADAPTER__PORT").is_none()
    {
        cmd.env("EDGEZERO__ADAPTER__PORT", port.to_string());
    }

    if let Some(env) = environment {
        apply_environment(adapter_name, &env, &mut cmd)?;
    }

    Ok(cmd)
}

#[cfg(feature = "edgezero-adapter-axum")]
fn native_axum_cargo_command(
    adapter_name: &str,
    action: Action,
    command: &str,
    cwd: &Path,
    adapter_args: &[String],
    manifest_features: &[String],
) -> Result<Option<Command>, String> {
    if !is_axum_build_or_serve(adapter_name, action) {
        return Ok(None);
    }
    let Some((subcommand, package)) = generated_axum_cargo_action(command) else {
        return Ok(None);
    };
    let selection = NativeCargoSelection::normalize_args(manifest_features, adapter_args)?;
    if subcommand == "build" && !selection.run_args.is_empty() {
        return Err(
            "generated `cargo build` does not accept runtime arguments after `--`".to_owned(),
        );
    }
    let mut cargo = Command::new("cargo");
    cargo
        .arg(subcommand)
        .arg("-p")
        .arg(package)
        .args(selection.cargo_args())
        .current_dir(cwd);
    if subcommand == "run" && !selection.run_args.is_empty() {
        cargo.arg("--").args(&selection.run_args);
    }
    Ok(Some(cargo))
}

#[cfg(not(feature = "edgezero-adapter-axum"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "retain the common fallible command boundary without the optional native adapter"
)]
fn native_axum_cargo_command(
    _adapter_name: &str,
    _action: Action,
    _command: &str,
    _cwd: &Path,
    _adapter_args: &[String],
    _manifest_features: &[String],
) -> Result<Option<Command>, String> {
    Ok(None)
}

fn shell_command(command: &str, adapter_args: &[String], cwd: &Path) -> Command {
    let full_command = if adapter_args.is_empty() {
        command.to_owned()
    } else {
        format!("{} {}", command, shell_join(adapter_args))
    };
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(full_command).current_dir(cwd);
    cmd
}

#[expect(
    clippy::too_many_arguments,
    reason = "keeps command, action, environment, bind, passthrough, and selected features explicit for inherited stdio"
)]
fn run_shell(
    command: &str,
    cwd: &Path,
    adapter_name: &str,
    action: Action,
    environment: Option<&ResolvedEnvironment>,
    adapter_bind: (Option<String>, Option<u16>),
    adapter_args: &[String],
    manifest_features: &[String],
    env_overlay: &[(String, String)],
) -> Result<ActionOutcome, String> {
    let child_env = build_child_env(action, adapter_name, environment, adapter_bind, env_overlay)?;
    let mut cmd = build_shell_command(
        command,
        cwd,
        adapter_name,
        action,
        None,
        (None, None),
        adapter_args,
        manifest_features,
    )?;

    cmd.envs(child_env);
    let status = process::status(&mut cmd)
        .map_err(|err| format!("failed to run {action} command `{command}`: {err}"))?;
    shell_outcome(action, command, status)
}

pub(crate) fn execute_runtime(
    runtime: &ResolvedRuntime,
    args: &[String],
) -> Result<ActionOutcome, String> {
    execute_runtime_with_env_overlay(runtime, args, &[])
}

pub(crate) fn execute_runtime_with_env_overlay(
    runtime: &ResolvedRuntime,
    args: &[String],
    overlay: &[(String, String)],
) -> Result<ActionOutcome, String> {
    ensure_action_capabilities(runtime)?;
    execute_after_gate(runtime, args, overlay)
}

fn prepare_execution_target(
    runtime: &ResolvedRuntime,
    target: &AdapterExecutionTarget,
    overlay: &[(String, String)],
) -> Result<AdapterExecutionTarget, String> {
    let environment = runtime
        .manifest()
        .map(|manifest| manifest.environment_for(runtime.adapter_name()));
    let bind = runtime.manifest().map_or((None, None), |manifest| {
        adapter_bind_from_manifest(manifest, runtime.adapter_name())
    });
    let mut child_env = build_child_env(
        runtime.action(),
        runtime.adapter_name(),
        environment.as_ref(),
        bind,
        overlay,
    )?;
    if let Some(path) = runtime.manifest_path() {
        let value = path
            .to_str()
            .ok_or("application manifest path is not UTF-8")?;
        child_env.retain(|(key, _)| key != "EDGEZERO_MANIFEST");
        child_env.push(("EDGEZERO_MANIFEST".to_owned(), value.to_owned()));
    }
    let mut selected = target.clone().with_environment_defaults(child_env);
    if let Some(manifest) = runtime.manifest() {
        let crate_path = if matches!(runtime.target(), ResolvedAdapterTarget::Shell(_)) {
            // A shell command owns its build; attach a declared crate without requiring the pair.
            manifest
                .adapter_entry(runtime.adapter_name())
                .and_then(|(_name, config)| config.adapter.crate_path.as_deref())
                .map(|rel| manifest.root().unwrap_or_else(|| Path::new(".")).join(rel))
        } else {
            resolve_declared_adapter_paths(runtime.manifest_loader(), runtime.adapter_name())?.1
        };
        if let Some(path) = crate_path {
            selected = selected.with_adapter_crate(path);
        }
    }
    Ok(selected)
}

pub(crate) fn deploy_runtime(
    runtime: &ResolvedRuntime,
    context: &AdapterDeployContext,
    manifest_path_error: Option<&str>,
    args: &[String],
    events: Option<edgezero_adapter::EventConfigProjection>,
) -> Result<ActionOutcome, DeployFailure> {
    ensure_action_capabilities(runtime).map_err(DeployFailure::Deploy)?;
    let target = context
        .execution_target
        .as_ref()
        .ok_or_else(|| "adapter deployment requires a pinned execution target".to_owned())?;
    let mut selected = context.clone();
    selected.execution_target = Some(prepare_execution_target(runtime, target, &[])?);
    deploy(
        runtime.adapter_name(),
        &selected,
        manifest_path_error,
        runtime.manifest_loader(),
        args,
        &[],
        events,
    )
}

fn adapter_build_features<'manifest>(
    manifest: Option<&'manifest Manifest>,
    adapter_name: &str,
    action: Action,
) -> &'manifest [String] {
    if !is_axum_build_or_serve(adapter_name, action) {
        return &[];
    }
    manifest
        .and_then(|selected| selected.adapter_entry(adapter_name))
        .map_or(&[], |(_name, config)| config.build.features.as_slice())
}

#[cfg(test)]
mod tests {
    use super::{
        Action, AdapterDeployContext, DeployFailure, ResolvedEnvironment, build_child_env, deploy,
        resolve_declared_adapter_paths,
    };
    use crate::test_support::manifest_guard;
    use edgezero_core::manifest::{ManifestLoader, ResolvedEnvironmentBinding};
    use edgezero_core::test_env::EnvOverride;
    use std::path::{Path, PathBuf, absolute};
    use std::process::Command;
    use std::{env, fs};

    #[test]
    fn deploy_rejects_application_release_for_non_managed_adapter() {
        let context = AdapterDeployContext {
            application_release_root: Some(PathBuf::from("/verified/release")),
            ..AdapterDeployContext::default()
        };

        let error = deploy("unregistered", &context, None, None, &[], &[], None)
            .expect_err("a manifest-owned adapter must not ignore the release contract");
        assert!(
            matches!(
                &error,
                DeployFailure::Deploy(message)
                    if message == "adapter `unregistered` does not support immutable application releases; omit --application-release"
            ),
            "unexpected failure: {error:?}"
        );
    }

    #[test]
    fn declared_adapter_paths_require_manifest_field() {
        // Without `.manifest` the adapter would fall back to a recursive,
        // symlink-following workspace scan. Refuse the dispatch instead.
        let loader = ManifestLoader::load_from_str(
            "[app]\nname = \"demo\"\n\n[adapters.spin.adapter]\ncrate = \"crates/spin\"\n",
        );
        let err = resolve_declared_adapter_paths(Some(&loader), "spin")
            .expect_err("a declared adapter without `.manifest` must be refused");
        assert!(
            err.contains("[adapters.spin.adapter].manifest") && err.contains("required"),
            "error names the missing required field: {err}"
        );
        assert!(
            err.contains("out-of-tree"),
            "error explains why ambient discovery is unsafe: {err}"
        );
    }

    #[test]
    fn declared_adapter_paths_resolve_nested_manifest_and_crate_root() {
        // A nested manifest must NOT imply its parent is the crate root:
        // `crates/server/config/spin.toml` has its Cargo.toml at
        // `crates/server`, which only `.crate` can tell us.
        let loader = ManifestLoader::load_from_str(
            "[app]\nname = \"demo\"\n\n[adapters.spin.adapter]\ncrate = \"crates/server\"\nmanifest = \"crates/server/config/spin.toml\"\n",
        );
        let (manifest_abs, crate_abs) =
            resolve_declared_adapter_paths(Some(&loader), "spin").expect("both declared");
        let root = loader
            .manifest()
            .root()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        assert_eq!(
            manifest_abs,
            Some(root.join("crates/server/config/spin.toml"))
        );
        assert_eq!(
            crate_abs,
            Some(root.join("crates/server")),
            "crate root is the DECLARED `.crate`, not the manifest's parent"
        );
    }

    #[test]
    fn declared_adapter_paths_require_crate_field() {
        // `.crate` is required alongside `.manifest`: without it the crate
        // root can only be guessed as the manifest's parent, which
        // mis-resolves a nested manifest's Cargo.toml.
        let loader = ManifestLoader::load_from_str(
            "[app]\nname = \"demo\"\n\n[adapters.spin.adapter]\nmanifest = \"crates/spin/spin.toml\"\n",
        );
        let err = resolve_declared_adapter_paths(Some(&loader), "spin")
            .expect_err("a declared adapter without `.crate` must be refused");
        assert!(
            err.contains("[adapters.spin.adapter].crate") && err.contains("required"),
            "error names the missing required field: {err}"
        );
    }

    #[test]
    fn declared_adapter_paths_are_none_without_a_manifest() {
        // Standalone invocation (no edgezero.toml): the adapter's own
        // discovery is the only thing available, so this is not an error.
        let (manifest_abs, crate_abs) =
            resolve_declared_adapter_paths(None, "spin").expect("no manifest is not an error");
        assert!(manifest_abs.is_none() && crate_abs.is_none());
    }

    #[test]
    fn declared_adapter_paths_are_none_for_a_commands_only_adapter() {
        // A commands-only adapter declares `[adapters.<name>.commands]` and no
        // `[adapters.<name>.adapter]` fields. It owns its build/deploy, so it
        // must NOT be forced to declare discovery paths -- dispatch paths that
        // bypass `commands.<action>` (a staged deploy) still reach here.
        let loader = ManifestLoader::load_from_str(
            "[app]\nname = \"demo\"\n\n[adapters.fastly.commands]\ndeploy = \"bash deploy.sh\"\n",
        );
        let (manifest_abs, crate_abs) = resolve_declared_adapter_paths(Some(&loader), "fastly")
            .expect("a commands-only adapter is not an error");
        assert!(
            manifest_abs.is_none() && crate_abs.is_none(),
            "commands-only must fall back to the adapter's own discovery"
        );
    }

    #[test]
    fn declared_adapter_paths_are_none_for_an_undeclared_adapter() {
        let loader = ManifestLoader::load_from_str("[app]\nname = \"demo\"\n");
        let (manifest_abs, crate_abs) = resolve_declared_adapter_paths(Some(&loader), "spin")
            .expect("an undeclared adapter is not an error here");
        assert!(manifest_abs.is_none() && crate_abs.is_none());
    }

    fn value_for<'env>(env: &'env [(String, String)], key: &str) -> Option<&'env str> {
        env.iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, value)| value.as_str())
    }

    #[cfg(unix)]
    #[test]
    fn authentication_works_before_runtime_secrets_and_paths_are_ready() {
        use crate::test_support::LAYOUT_TEST_ADAPTER;
        let _lock = manifest_guard().lock().unwrap();
        let _missing = EnvOverride::remove("EDGEZERO_AUTH_TEST_SECRET");
        let _default = EnvOverride::remove("EDGEZERO_AUTH_TEST_DEFAULT");
        super::adapter_registry::register_adapter(&LAYOUT_TEST_ADAPTER);
        for declaration in [
            "manifest='missing.toml'",
            "manifest='missing.toml'\ncrate='missing'",
            "",
        ] {
            for shell in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let command = if shell {
                    "[adapters.__layout_test__.commands]\nauth-status='test \"$EDGEZERO_AUTH_TEST_DEFAULT\" = forwarded'\n"
                } else {
                    ""
                };
                let source = format!(
                    "[app]\nname='demo'\n[adapters.__layout_test__.adapter]\n{declaration}\n{command}\n[[environment.variables]]\nname='default'\nenv='EDGEZERO_AUTH_TEST_DEFAULT'\nvalue='forwarded'\n[[environment.secrets]]\nname='required'\nenv='EDGEZERO_AUTH_TEST_SECRET'\n"
                );
                let path = dir.path().join("edgezero.toml");
                fs::write(&path, source).unwrap();
                let loader = ManifestLoader::from_path(&path).unwrap();
                super::execute(
                    "__layout_test__",
                    super::Action::AuthStatus,
                    Some(&loader),
                    &[],
                )
                .expect("auth must not require runtime files or secrets");
                super::execute("__layout_test__", super::Action::Serve, Some(&loader), &[])
                    .expect_err("runtime prerequisites must remain enforced");
                assert!(env::var_os("EDGEZERO_AUTH_TEST_DEFAULT").is_none());
            }
        }
    }

    #[test]
    fn child_manifest_selector_is_absolute_before_changing_directory() {
        let _lock = manifest_guard().lock().expect("env lock");
        let _manifest = EnvOverride::set("EDGEZERO_MANIFEST", "config/project.local.toml");
        let overlay = [("EDGEZERO_MANIFEST".to_owned(), "ignored.toml".to_owned())];
        let resolved = build_child_env(Action::Serve, "test-adapter", None, (None, None), &overlay)
            .expect("child environment");
        let expected = absolute("config/project.local.toml").unwrap();
        assert_eq!(
            value_for(&resolved, "EDGEZERO_MANIFEST"),
            expected.to_str(),
            "the inherited selector must be replaced before an adapter changes cwd"
        );
        assert_eq!(
            env::var("EDGEZERO_MANIFEST").unwrap(),
            "config/project.local.toml"
        );
    }

    #[test]
    fn child_manifest_selector_from_overlay_is_absolute() {
        let _lock = manifest_guard().lock().expect("env lock");
        let _manifest = EnvOverride::remove("EDGEZERO_MANIFEST");
        let overlay = [(
            "EDGEZERO_MANIFEST".to_owned(),
            "config/from-overlay.toml".to_owned(),
        )];
        let resolved =
            build_child_env(Action::Serve, "test-adapter", None, (None, None), &overlay).unwrap();
        assert_eq!(
            value_for(&resolved, "EDGEZERO_MANIFEST"),
            absolute("config/from-overlay.toml").unwrap().to_str()
        );
        assert!(env::var_os("EDGEZERO_MANIFEST").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn relative_manifest_selector_survives_shell_and_registry_child_cwd() {
        let _lock = manifest_guard().lock().unwrap();
        let cwd = env::current_dir().unwrap();
        let dir = tempfile::tempdir_in(&cwd).unwrap();
        let root = dir.path().join("config");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("project.local.toml");
        let body = "[app]\nname='selected'\n";
        fs::write(&path, body).unwrap();
        let selector = path.strip_prefix(&cwd).unwrap().to_str().unwrap();
        let _manifest = EnvOverride::set("EDGEZERO_MANIFEST", selector);
        let loader = ManifestLoader::from_path(&path).unwrap();
        let command = "cat \"$EDGEZERO_MANIFEST\"";
        let child_env =
            build_child_env(Action::Serve, "test-adapter", None, (None, None), &[]).unwrap();
        let shell_output =
            super::build_legacy_shell_command(command, &root, "test-adapter", &[], &child_env)
                .output()
                .unwrap();
        assert!(shell_output.status.success());
        assert_eq!(shell_output.stdout, body.as_bytes());
        super::with_exec_context(Action::Serve, "test-adapter", Some(&loader), &[], |exec| {
            let output = Command::new("sh")
                .args(["-c", command])
                .current_dir(exec.cwd().unwrap())
                .envs(exec.env().iter().map(|(key, value)| (key, value)))
                .output()
                .unwrap();
            assert!(output.status.success());
            assert_eq!(output.stdout, body.as_bytes());
            Ok(())
        })
        .unwrap();
        assert_eq!(env::var("EDGEZERO_MANIFEST").unwrap(), selector);
    }

    #[test]
    fn build_child_env_sets_defaults_and_checks_secrets() {
        let _lock = manifest_guard().lock().expect("env lock");
        // Unset for the missing-secret path; restores the parent value on drop.
        let _unset = EnvOverride::remove("EDGEZERO_TEST_SECRET");

        let env = ResolvedEnvironment {
            secrets: vec![ResolvedEnvironmentBinding {
                description: None,
                env: "EDGEZERO_TEST_SECRET".into(),
                name: "Secret".into(),
                value: None,
            }],
            variables: vec![ResolvedEnvironmentBinding {
                description: None,
                env: "EDGEZERO_TEST_BASE".into(),
                name: "Base".into(),
                value: Some("https://demo".into()),
            }],
        };

        let adapter_name = "test-adapter";

        // Neither parent env nor overlay supplies the secret -> error.
        build_child_env(Action::Serve, adapter_name, Some(&env), (None, None), &[])
            .expect_err("a required secret with no source must error");

        let _secret = EnvOverride::set("EDGEZERO_TEST_SECRET", "set");
        let resolved = build_child_env(Action::Serve, adapter_name, Some(&env), (None, None), &[])
            .expect("env resolved");
        assert_eq!(
            value_for(&resolved, "EDGEZERO_TEST_BASE"),
            Some("https://demo")
        );
    }

    #[test]
    fn build_child_env_treats_env_overlay_as_a_secret_source() {
        // Regression: required secrets
        // were checked against the parent env only, BEFORE the `.env`
        // overlay was applied -- so a secret supplied purely by the
        // provision-written `.env` file was falsely reported missing
        // and `edgezero serve` refused to start.
        const SECRET: &str = "EDGEZERO_TEST_OVERLAY_SECRET";
        let _lock = manifest_guard().lock().expect("env lock");
        let _unset = EnvOverride::remove(SECRET);

        let env = ResolvedEnvironment {
            secrets: vec![ResolvedEnvironmentBinding {
                description: None,
                env: SECRET.into(),
                name: "Overlay-Secret".into(),
                value: None,
            }],
            variables: vec![],
        };
        let overlay = vec![(SECRET.to_owned(), "from_dotenv".to_owned())];

        let resolved = build_child_env(
            Action::Serve,
            "test-adapter",
            Some(&env),
            (None, None),
            &overlay,
        )
        .expect("overlay must satisfy the required secret");
        assert_eq!(value_for(&resolved, SECRET), Some("from_dotenv"));
    }

    #[test]
    fn build_child_env_defers_to_parent_env_when_already_set() {
        // Manifest `[environment.variables].value` is a DEFAULT.
        // When the operator exports the same env var in the parent
        // shell (e.g. `EDGEZERO__ADAPTER__HOST=parent edgezero build`),
        // the parent value must win -- the manifest default must not
        // stomp it. The resolved list must therefore NOT carry the key
        // (the child inherits the parent value via the OS env).
        const KEY: &str = "EDGEZERO_TEST_PARENT_WINS";
        let _lock = manifest_guard().lock().expect("env lock");
        let _parent = EnvOverride::set(KEY, "from_parent_shell");

        let env = ResolvedEnvironment {
            secrets: vec![],
            variables: vec![ResolvedEnvironmentBinding {
                description: None,
                env: KEY.into(),
                name: "Parent-Wins".into(),
                value: Some("from_manifest_default".into()),
            }],
        };

        let resolved =
            build_child_env(Action::Serve, "test-adapter", Some(&env), (None, None), &[])
                .expect("env resolved");
        assert!(
            value_for(&resolved, KEY).is_none(),
            "manifest default must NOT be injected when parent env is already set; \
             parent value would otherwise be shadowed"
        );
    }

    #[test]
    fn build_child_env_uses_manifest_default_when_parent_env_unset() {
        // Mirror of the above: when the parent shell has NOT set the
        // env var, the manifest default fills it in.
        const KEY: &str = "EDGEZERO_TEST_MANIFEST_FILLS";
        let _lock = manifest_guard().lock().expect("env lock");
        let _unset = EnvOverride::remove(KEY);

        let env = ResolvedEnvironment {
            secrets: vec![],
            variables: vec![ResolvedEnvironmentBinding {
                description: None,
                env: KEY.into(),
                name: "Manifest-Fills".into(),
                value: Some("from_manifest_default".into()),
            }],
        };

        let resolved =
            build_child_env(Action::Serve, "test-adapter", Some(&env), (None, None), &[])
                .expect("env resolved");
        assert_eq!(
            value_for(&resolved, KEY),
            Some("from_manifest_default"),
            "manifest default must fill the slot when parent env is unset"
        );
    }

    #[test]
    fn shell_escape_quotes_and_spaces() {
        assert_eq!(super::shell_escape("plain"), "plain");
        assert_eq!(super::shell_escape("with space"), "'with space'");
        assert_eq!(super::shell_escape("needs'quote"), "'needs'\"'\"'quote'");
        assert_eq!(super::shell_escape(""), "''");
    }

    #[test]
    fn shell_join_combines_arguments_with_escaping() {
        let args = vec![
            "plain".to_owned(),
            "with space".to_owned(),
            "needs'quote".to_owned(),
        ];
        let joined = super::shell_join(&args);
        assert_eq!(joined, "plain 'with space' 'needs'\"'\"'quote'");
    }
}

#[cfg(test)]
mod integrated_runtime_tests {
    #[cfg(feature = "edgezero-adapter-axum")]
    use super::native_axum_cargo_command;
    use super::{
        AdapterDeployContext, DeployFailure, ResolvedEnvironment, apply_environment,
        build_shell_command, deploy, deploy_runtime, ensure_capabilities, execute_runtime,
    };
    use crate::adapter::Action;
    use crate::manifest_source::resolve_runtime_from;
    use crate::test_support::manifest_guard;
    use edgezero_adapter::registry::{
        ActionOutcome, Adapter, AdapterAction, AdapterDeployedState, AdapterExecContext,
        AdapterExecutionTarget, ProvisionMode, ProvisionOutcome, ProvisionStores, register_adapter,
    };
    use edgezero_core::manifest::{
        Capability, CapabilitySupport, Manifest, ManifestContract, ManifestLoader,
        ResolvedEnvironmentBinding,
    };
    use edgezero_core::test_env::EnvOverride;
    use std::env;
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Mutex;
    use tempfile::tempdir;

    static BEST_EFFORT_ADAPTER: GateAdapter = GateAdapter {
        name: "gate-best-effort",
        support: CapabilitySupport::BestEffort,
    };
    static ENVIRONMENT_ADAPTER: EnvironmentAdapter = EnvironmentAdapter;
    static ENVIRONMENT_TARGETS: Mutex<Vec<AdapterExecutionTarget>> = Mutex::new(Vec::new());
    static BOUNDED_ADAPTER: GateAdapter = GateAdapter {
        name: "gate-bounded",
        support: CapabilitySupport::BoundedCooperative,
    };
    static NATIVE_ADAPTER: GateAdapter = GateAdapter {
        name: "gate-native",
        support: CapabilitySupport::Native,
    };
    static IDENTITY_GATE_ADAPTER: IdentityGateAdapter = IdentityGateAdapter;
    static UNSUPPORTED_ADAPTER: GateAdapter = GateAdapter {
        name: "gate-unsupported",
        support: CapabilitySupport::Unsupported,
    };

    struct GateAdapter {
        name: &'static str,
        support: CapabilitySupport,
    }

    /// Rejects any manifest that declares a client identity.
    struct IdentityGateAdapter;

    #[expect(
        clippy::missing_trait_methods,
        reason = "identity-gate fixture overrides only the relevant trait methods"
    )]
    impl Adapter for IdentityGateAdapter {
        fn capability(&self, _capability: Capability) -> CapabilitySupport {
            CapabilitySupport::Native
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
            "gate-identity"
        }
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

        fn validate_client_identities(&self, manifest: &Manifest) -> Result<(), String> {
            if manifest.capabilities.outbound.client_identities.is_empty() {
                Ok(())
            } else {
                Err("fixture rejects client identities".to_owned())
            }
        }
    }

    struct EnvironmentAdapter;

    #[expect(
        clippy::missing_trait_methods,
        reason = "records pinned target dispatch without launching a child"
    )]
    impl Adapter for EnvironmentAdapter {
        fn execute(
            &self,
            _action: AdapterAction,
            _args: &[String],
            _ctx: &AdapterExecContext<'_>,
        ) -> Result<ActionOutcome, String> {
            Err("pinned dispatch must not rediscover the invocation project".to_owned())
        }

        fn execute_target(
            &self,
            _action: AdapterAction,
            target: &AdapterExecutionTarget,
            _args: &[String],
        ) -> Result<ActionOutcome, String> {
            ENVIRONMENT_TARGETS
                .lock()
                .map_err(|_poison| "fixture target lock poisoned")?
                .push(target.clone());
            Ok(ActionOutcome::Empty)
        }

        fn name(&self) -> &'static str {
            "gate-environment"
        }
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
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "capability-gate fixture overrides only the relevant trait methods"
    )]
    impl Adapter for GateAdapter {
        fn capability(&self, _capability: Capability) -> CapabilitySupport {
            self.support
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
            self.name
        }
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
    }

    fn capability_manifest(section: &str) -> ManifestLoader {
        ManifestLoader::load_from_str(&format!("[capabilities]\n{section}\n[adapters.gate]\n"))
    }

    #[cfg(feature = "edgezero-adapter-axum")]
    #[test]
    fn generated_axum_cargo_intercept_is_build_and_serve_only() {
        use Path;

        for action in [Action::Deploy, Action::AuthLogin] {
            assert!(
                native_axum_cargo_command(
                    "axum",
                    action,
                    "cargo build -p app",
                    Path::new("."),
                    &[],
                    &[],
                )
                .unwrap()
                .is_none()
            );
        }
        assert!(
            native_axum_cargo_command(
                "axum",
                Action::Build,
                "cargo build -p app",
                Path::new("."),
                &[],
                &[],
            )
            .unwrap()
            .is_some()
        );
    }

    #[test]
    fn custom_axum_build_and_serve_keep_the_shell_command_and_passthrough() {
        use Path;

        let features = ["aws-dynamodb".to_owned()];
        let extra = ["--test-mode".to_owned()];
        for action in [Action::Build, Action::Serve] {
            let command = build_shell_command(
                "./custom-axum",
                Path::new("."),
                "axum",
                action,
                None,
                (None, None),
                &extra,
                &features,
            )
            .expect("custom shell command");
            assert_eq!(command.get_program(), "sh");
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                ["-c", "./custom-axum --test-mode"],
            );
        }
    }

    #[test]
    fn registered_dispatch_carries_selected_defaults_with_last_value_and_manifest() {
        const KEY: &str = "EDGEZERO_TEST_REGISTERED_INGRESS";
        let _lock = manifest_guard().lock().unwrap();
        let _unset = EnvOverride::remove(KEY);
        register_adapter(&ENVIRONMENT_ADAPTER);
        let invocation = tempdir().unwrap();
        let selected = tempdir().unwrap();
        fs::write(invocation.path().join("edgezero.toml"),
            format!("[adapters.gate-environment]\n[[environment.variables]]\nname = '{KEY}'\nvalue = 'wrong-project'\n")).unwrap();
        let manifest_path = selected.path().join("edgezero.toml");
        fs::write(&manifest_path, format!(
            "[adapters.gate-environment]\n\
             [[environment.variables]]\nname = 'first'\nenv = '{KEY}'\nvalue = 'global'\n\
             [[environment.variables]]\nname = 'second'\nenv = '{KEY}'\nvalue = 'selected'\nadapters = ['gate-environment']\n\
             [[environment.variables]]\nname = 'excluded'\nenv = '{KEY}'\nvalue = 'wrong-adapter'\nadapters = ['spin']\n\
             [[environment.variables]]\nname = 'last'\nenv = '{KEY}'\nvalue = ''\n"
        )).unwrap();
        for action in [Action::Build, Action::Serve] {
            let runtime = resolve_runtime_from(
                "gate-environment",
                action,
                invocation.path(),
                Some(OsString::from(&manifest_path)),
            )
            .unwrap();
            execute_runtime(&runtime, &[]).unwrap();
        }
        let mut targets = ENVIRONMENT_TARGETS.lock().unwrap();
        assert_eq!(targets.len(), 2);
        for target in targets.drain(..) {
            assert_eq!(target.app_root(), selected.path().canonicalize().unwrap());
            assert_eq!(
                target.environment_defaults(),
                &[
                    (KEY.to_owned(), String::new()),
                    (
                        "EDGEZERO_MANIFEST".to_owned(),
                        manifest_path
                            .canonicalize()
                            .unwrap()
                            .to_string_lossy()
                            .into_owned()
                    ),
                ]
            );
            let mut child = Command::new("echo");
            child.envs(target.environment_defaults().iter().cloned());
            assert!(
                child
                    .get_envs()
                    .any(|(key, value)| key == KEY && value.is_some_and(OsStr::is_empty))
            );
        }
        assert!(env::var_os(KEY).is_none());
    }

    #[test]
    fn environment_defaults_filter_before_collapsing_and_preserve_parent_values() {
        const KEY: &str = "EDGEZERO_TEST_INGRESS_PROPAGATION";
        let _lock = manifest_guard().lock().unwrap();
        let _unset = EnvOverride::remove(KEY);
        let loader = ManifestLoader::load_from_str(&format!(
            "[[environment.variables]]\nname = 'first'\nenv = '{KEY}'\nvalue = 'global'\n\
             [[environment.variables]]\nname = 'selected'\nenv = '{KEY}'\nvalue = 'selected'\nadapters = ['AxUm']\n\
             [[environment.variables]]\nname = 'excluded'\nenv = '{KEY}'\nvalue = 'wrong'\nadapters = ['spin']\n\
             [[environment.variables]]\nname = 'valueless'\nenv = '{KEY}'\n"
        ));
        let resolved = loader.manifest().environment_for("axum");
        let defaults = super::resolve_environment_defaults(&resolved);
        let mut child = Command::new("echo");
        child.envs(defaults);
        assert!(
            child.get_envs().any(|(key, value)| key == KEY
                && value.is_some_and(|configured| configured == "selected"))
        );
        for value in ["operator", ""] {
            let _parent = EnvOverride::set(KEY, value);
            assert!(
                super::resolve_environment_defaults(&resolved).is_empty(),
                "{:?}",
                super::resolve_environment_defaults(&resolved)
            );
        }
    }

    #[test]
    fn deploy_rejects_application_release_for_non_managed_adapter() {
        let context = AdapterDeployContext {
            application_release_root: Some(PathBuf::from("/verified/release")),
            ..AdapterDeployContext::default()
        };

        let error = deploy("unregistered", &context, None, None, &[], &[], None)
            .expect_err("a manifest-owned adapter must not ignore the release contract");
        assert!(
            matches!(
                &error,
                DeployFailure::Deploy(message)
                    if message == "adapter `unregistered` does not support immutable application releases; omit --application-release"
            ),
            "unexpected failure: {error:?}"
        );
    }

    #[test]
    fn apply_environment_sets_defaults_and_checks_secrets() {
        let _lock = manifest_guard().lock().expect("env lock");
        // Unset for the missing-secret path; restores the parent value on drop.
        let _unset = EnvOverride::remove("EDGEZERO_TEST_SECRET");

        let env = ResolvedEnvironment {
            secrets: vec![ResolvedEnvironmentBinding {
                description: None,
                env: "EDGEZERO_TEST_SECRET".into(),
                name: "Secret".into(),
                value: None,
            }],
            variables: vec![ResolvedEnvironmentBinding {
                description: None,
                env: "EDGEZERO_TEST_BASE".into(),
                name: "Base".into(),
                value: Some("https://demo".into()),
            }],
        };

        let adapter_name = "test-adapter";

        let result = apply_environment(adapter_name, &env, &mut Command::new("echo"));
        assert!(result.is_err());

        let _secret = EnvOverride::set("EDGEZERO_TEST_SECRET", "set");
        let mut cmd = Command::new("echo");
        apply_environment(adapter_name, &env, &mut cmd).expect("environment applied");
        let has_var = cmd.get_envs().any(|(key, value)| {
            key.to_str() == Some("EDGEZERO_TEST_BASE")
                && value.and_then(|val| val.to_str()) == Some("https://demo")
        });
        assert!(has_var);
    }

    #[test]
    fn apply_environment_defers_to_parent_env_when_already_set() {
        // Manifest `[environment.variables].value` is a DEFAULT.
        // When the operator exports the same env var in the parent
        // shell (e.g. `EDGEZERO__ADAPTER__HOST=parent edgezero build`),
        // the parent value must win -- the manifest default must
        // not stomp it. Without the precedence guard, `cmd.env(...)`
        // would inject the manifest value and the parent override
        // would be lost.
        const KEY: &str = "EDGEZERO_TEST_PARENT_WINS";
        let _lock = manifest_guard().lock().expect("env lock");
        let _parent = EnvOverride::set(KEY, "from_parent_shell");

        let env = ResolvedEnvironment {
            secrets: vec![],
            variables: vec![ResolvedEnvironmentBinding {
                description: None,
                env: KEY.into(),
                name: "Parent-Wins".into(),
                value: Some("from_manifest_default".into()),
            }],
        };

        let mut cmd = Command::new("echo");
        apply_environment("test-adapter", &env, &mut cmd).expect("apply env");

        // The child's explicitly-set envs are what `Command::env`
        // recorded. We DID NOT call it for this key, so it should
        // not appear in `get_envs`. Instead the child inherits the
        // parent's value via the OS env (verified separately by
        // env::var_os in the production path).
        let injected = cmd.get_envs().any(|(key, _)| key.to_str() == Some(KEY));
        assert!(
            !injected,
            "manifest default must NOT be injected when parent env is already set; \
             parent value would otherwise be shadowed"
        );
    }

    #[test]
    fn apply_environment_uses_manifest_default_when_parent_env_unset() {
        // Mirror of the above: when the parent shell has NOT set the
        // env var, the manifest default fills it in.
        const KEY: &str = "EDGEZERO_TEST_MANIFEST_FILLS";
        let _lock = manifest_guard().lock().expect("env lock");
        let _unset = EnvOverride::remove(KEY);

        let env = ResolvedEnvironment {
            secrets: vec![],
            variables: vec![ResolvedEnvironmentBinding {
                description: None,
                env: KEY.into(),
                name: "Manifest-Fills".into(),
                value: Some("from_manifest_default".into()),
            }],
        };

        let mut cmd = Command::new("echo");
        apply_environment("test-adapter", &env, &mut cmd).expect("apply env");

        let injected = cmd.get_envs().any(|(key, value)| {
            key.to_str() == Some(KEY)
                && value.and_then(|val| val.to_str()) == Some("from_manifest_default")
        });
        assert!(
            injected,
            "manifest default must fill the slot when parent env is unset"
        );
    }

    #[test]
    fn provider_failure_diagnostics_capability_gate() {
        for adapter in [
            &NATIVE_ADAPTER,
            &BOUNDED_ADAPTER,
            &BEST_EFFORT_ADAPTER,
            &UNSUPPORTED_ADAPTER,
        ] {
            register_adapter(adapter);
            for disposition in ["required", "optional"] {
                let loader = capability_manifest(&format!(
                    "{disposition} = [\"outbound-failure-diagnostics\"]"
                ));
                let result = ensure_capabilities(
                    adapter.name,
                    ManifestContract::from_opt(Some(loader.manifest())),
                );
                let accepted = disposition == "optional"
                    || matches!(
                        adapter.support,
                        CapabilitySupport::Native | CapabilitySupport::BoundedCooperative
                    );
                assert_eq!(result.is_ok(), accepted, "{}: {result:?}", adapter.name);
                if let Err(error) = result {
                    assert!(error.contains("outbound-failure-diagnostics"), "{error}");
                }
            }
        }
    }

    #[test]
    fn capability_gate_accepts_native_and_bounded_required_support() {
        register_adapter(&NATIVE_ADAPTER);
        register_adapter(&BOUNDED_ADAPTER);
        let loader = capability_manifest("required = [\"outbound-http\"]");
        for name in [NATIVE_ADAPTER.name, BOUNDED_ADAPTER.name] {
            assert_eq!(
                ensure_capabilities(name, ManifestContract::from_opt(Some(loader.manifest()))),
                Ok(())
            );
        }
    }

    #[test]
    fn capability_gate_runs_adapter_client_identity_validation() {
        register_adapter(&IDENTITY_GATE_ADAPTER);
        let without = capability_manifest("required = [\"outbound-http\"]");
        assert_eq!(
            ensure_capabilities(
                "gate-identity",
                ManifestContract::from_opt(Some(without.manifest()))
            ),
            Ok(())
        );

        let with = ManifestLoader::load_from_str(
            "[capabilities]\noptional = [\"outbound-client-identity\"]\n\
             [capabilities.outbound.client-identities.mtls]\n[adapters.gate]\n",
        );
        assert_eq!(
            ensure_capabilities(
                "gate-identity",
                ManifestContract::from_opt(Some(with.manifest()))
            ),
            Err("fixture rejects client identities".to_owned())
        );
    }

    #[test]
    fn capability_gate_fails_closed_for_malformed_contract() {
        let result = ensure_capabilities(
            "gate-missing-malformed",
            ManifestContract::Malformed("fixture corruption"),
        );
        assert!(result.is_err_and(|error| error.contains("fixture corruption")));
    }

    #[test]
    fn capability_gate_rejects_best_effort_and_unsupported_required_support() {
        register_adapter(&BEST_EFFORT_ADAPTER);
        register_adapter(&UNSUPPORTED_ADAPTER);
        let loader = capability_manifest("required = [\"outbound-http\"]");
        for name in [BEST_EFFORT_ADAPTER.name, UNSUPPORTED_ADAPTER.name] {
            assert!(
                ensure_capabilities(name, ManifestContract::from_opt(Some(loader.manifest())))
                    .is_err()
            );
        }
    }

    #[test]
    fn capability_gate_links_canonical_documentation() {
        register_adapter(&BEST_EFFORT_ADAPTER);
        let loader = capability_manifest("required = [\"outbound-http\"]");
        let error = ensure_capabilities(
            BEST_EFFORT_ADAPTER.name,
            ManifestContract::from_opt(Some(loader.manifest())),
        )
        .expect_err("required best-effort capability must fail");
        assert!(
            error.contains("https://iabtechlab.github.io/edgezero/guide/capabilities"),
            "capability diagnostics must link to the canonical guide"
        );
    }

    #[test]
    fn capability_gate_treats_missing_registry_by_requirement_level() {
        let required = capability_manifest("required = [\"outbound-http\"]");
        let optional = capability_manifest("optional = [\"outbound-http\"]");
        assert!(
            ensure_capabilities(
                "gate-missing-required",
                ManifestContract::from_opt(Some(required.manifest()))
            )
            .is_err()
        );
        assert_eq!(
            ensure_capabilities(
                "gate-missing-optional",
                ManifestContract::from_opt(Some(optional.manifest()))
            ),
            Ok(())
        );
        assert_eq!(
            ensure_capabilities("gate-missing-none", ManifestContract::None),
            Ok(())
        );
    }

    #[test]
    fn optional_capability_degradation_never_hard_fails() {
        register_adapter(&BEST_EFFORT_ADAPTER);
        register_adapter(&UNSUPPORTED_ADAPTER);
        let loader = capability_manifest("optional = [\"outbound-http\"]");
        for name in [BEST_EFFORT_ADAPTER.name, UNSUPPORTED_ADAPTER.name] {
            assert_eq!(
                ensure_capabilities(name, ManifestContract::from_opt(Some(loader.manifest()))),
                Ok(())
            );
        }
    }

    #[test]
    fn spin_host_drift_blocks_runtime_actions_before_dispatch() {
        let dir = tempdir().expect("temp dir");
        let marker = dir.path().join("runtime-started");
        let manifest_path = dir.path().join("edgezero.toml");
        fs::write(
            dir.path().join("spin.toml"),
            "[component.app]\nallowed_outbound_hosts = [\"https://actual.example\"]\n",
        )
        .expect("write Spin manifest");
        fs::write(
            &manifest_path,
            format!(
                "[capabilities.outbound]\nhosts = [\"https://expected.example\"]\n\
                 [adapters.spin.adapter]\nmanifest = \"spin.toml\"\ncomponent = \"app\"\n\
                 [adapters.spin.commands]\nbuild = \"touch {}\"\nserve = \"touch {}\"\ndeploy = \"touch {}\"\n",
                marker.display(),
                marker.display(),
                marker.display()
            ),
        )
        .expect("write application manifest");

        for action in [Action::Build, Action::Serve, Action::Deploy] {
            let runtime = resolve_runtime_from(
                "spin",
                action,
                dir.path(),
                Some(OsString::from(&manifest_path)),
            )
            .expect("resolve runtime");
            // Production sends deploy through `deploy_runtime`, never `execute_runtime`.
            let result = if matches!(action, Action::Deploy) {
                deploy_runtime(&runtime, &AdapterDeployContext::default(), None, &[], None).map_err(
                    |failure| match failure {
                        DeployFailure::Deploy(message) | DeployFailure::Finalize(message) => {
                            message
                        }
                    },
                )
            } else {
                execute_runtime(&runtime, &[])
            };
            let error = result.expect_err("host drift must fail closed");
            assert!(error.contains("Spin outbound host drift"), "{error}");
            assert!(!marker.exists(), "runtime side effect for {action}");
        }

        fs::write(
            &manifest_path,
            "[capabilities.outbound]\nhosts = [\"https://expected.example\"]\n\
             [adapters.spin.adapter]\nmanifest = \"spin.toml\"\ncomponent = \"app\"\n",
        )
        .expect("replace application manifest with registered target");
        let registered = resolve_runtime_from(
            "spin",
            Action::Build,
            dir.path(),
            Some(OsString::from(&manifest_path)),
        )
        .expect("resolve registered runtime");
        let error = execute_runtime(&registered, &[])
            .expect_err("registered target host drift must fail before adapter dispatch");
        assert!(error.contains("Spin outbound host drift"), "{error}");
        assert!(!marker.exists(), "registered adapter must not run on drift");
    }

    #[test]
    fn shell_commands_run_with_a_declared_manifest_and_no_crate() {
        let dir = tempdir().expect("temp dir");
        let manifest_path = dir.path().join("edgezero.toml");
        let wrangler = dir.path().join("wrangler.toml");
        fs::write(&wrangler, "name = \"demo\"\n").expect("write wrangler.toml");
        for action in [Action::Build, Action::Serve, Action::Deploy] {
            let marker = dir.path().join(format!("{action}-ran"));
            fs::write(
                &manifest_path,
                format!(
                    "[adapters.cloudflare.adapter]\nmanifest = \"wrangler.toml\"\n\
                     [adapters.cloudflare.commands]\nbuild = \"touch {m}\"\nserve = \"touch {m}\"\ndeploy = \"touch {m}\"\n",
                    m = marker.display()
                ),
            )
            .expect("write application manifest");
            let runtime = resolve_runtime_from(
                "cloudflare",
                action,
                dir.path(),
                Some(OsString::from(&manifest_path)),
            )
            .expect("resolve runtime");
            let result = if matches!(action, Action::Deploy) {
                let context = AdapterDeployContext {
                    execution_target: Some(AdapterExecutionTarget::new(
                        dir.path().to_path_buf(),
                        None,
                        Some(wrangler.clone()),
                    )),
                    ..AdapterDeployContext::default()
                };
                deploy_runtime(&runtime, &context, None, &[], None).map_err(|failure| match failure
                {
                    DeployFailure::Deploy(message) | DeployFailure::Finalize(message) => message,
                })
            } else {
                execute_runtime(&runtime, &[])
            };
            result.expect("a shell command owns its build and needs no `.crate`");
            assert!(marker.exists(), "{action} command did not run");
        }
    }

    #[test]
    fn spin_host_check_defaults_to_the_app_root_spin_toml() {
        let dir = tempdir().expect("temp dir");
        let marker = dir.path().join("runtime-started");
        let manifest_path = dir.path().join("edgezero.toml");
        let spin_path = dir.path().join("spin.toml");
        fs::write(
            &manifest_path,
            format!(
                "[adapters.spin.commands]\nbuild = \"touch {}\"\n",
                marker.display()
            ),
        )
        .expect("write application manifest");
        let resolve = || {
            resolve_runtime_from(
                "spin",
                Action::Build,
                dir.path(),
                Some(OsString::from(&manifest_path)),
            )
            .expect("resolve runtime")
        };

        let missing = execute_runtime(&resolve(), &[]).expect_err("no spin.toml to check");
        assert!(
            missing.contains("[adapters.spin.adapter].manifest"),
            "{missing}"
        );
        assert!(!marker.exists(), "runtime ran without a checked spin.toml");

        fs::write(
            &spin_path,
            "[component.app]\nallowed_outbound_hosts = [\"https://actual.example\"]\n",
        )
        .expect("write drifted Spin manifest");
        let drift = execute_runtime(&resolve(), &[]).expect_err("default spin.toml is checked");
        assert!(drift.contains("Spin outbound host drift"), "{drift}");
        assert!(!marker.exists(), "runtime ran on drift");

        fs::write(
            &spin_path,
            "[component.app]\nallowed_outbound_hosts = [\"https://*:*\"]\n",
        )
        .expect("write matching Spin manifest");
        execute_runtime(&resolve(), &[]).expect("matching default spin.toml");
        assert!(marker.exists(), "runtime must run once the check passes");

        fs::write(
            &manifest_path,
            "[adapters.spin.adapter]\ncomponent = \"app\"\n",
        )
        .expect("replace application manifest with registered target");
        fs::write(
            &spin_path,
            "[component.app]\nallowed_outbound_hosts = [\"https://actual.example\"]\n",
        )
        .expect("write drifted Spin manifest");
        let registered_drift = execute_runtime(&resolve(), &[])
            .expect_err("registered target checks the default spin.toml");
        assert!(
            registered_drift.contains("Spin outbound host drift"),
            "{registered_drift}"
        );
    }

    #[test]
    fn shell_escape_quotes_and_spaces() {
        assert_eq!(super::shell_escape("plain"), "plain");
        assert_eq!(super::shell_escape("with space"), "'with space'");
        assert_eq!(super::shell_escape("needs'quote"), "'needs'\"'\"'quote'");
        assert_eq!(super::shell_escape(""), "''");
    }

    #[test]
    fn shell_join_combines_arguments_with_escaping() {
        let args = vec![
            "plain".to_owned(),
            "with space".to_owned(),
            "needs'quote".to_owned(),
        ];
        let joined = super::shell_join(&args);
        assert_eq!(joined, "plain 'with space' 'needs'\"'\"'quote'");
    }
}
