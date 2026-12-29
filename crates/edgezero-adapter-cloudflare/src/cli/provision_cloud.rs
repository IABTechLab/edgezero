use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

use edgezero_adapter::cli_support::ManifestLock;
use edgezero_adapter::registry::{
    AdapterDeployedState, ProvisionAction, ProvisionEntry, ProvisionOutcome, ProvisionStores,
    ResolvedStoreId, StoreKind,
};
use edgezero_core::manifest::CLOUDFLARE_KV_SHARDS as SHARD_BINDING;

use super::WRANGLER_INSTALL_HINT;
use super::provision_local::{
    RECORD_SHARD_CLASS_NAME, check_kv_namespaces_writeback_shape, existing_real_namespace_id,
    prepare_application_kv, read_namespace_id, read_wrangler, upsert_kv_namespace,
    upsert_record_durable_object_file,
};

/// `wrangler.toml` as the operator named it (`path`, for messages and `wrangler
/// --config`) and the locked real file behind it (`target`, for reads and writes).
#[derive(Clone, Copy)]
struct WranglerManifest<'path> {
    path: &'path Path,
    target: &'path Path,
}

/// Cloud-mode `provision` arm: shells out to `wrangler kv namespace
/// create <binding>` for each config store that isn't
/// already provisioned, then writes the returned id back into
/// `wrangler.toml` via [`upsert_kv_namespace`]. Secret stores are
/// runtime-managed via `wrangler secret put` — the Cloud arm reports
/// each declared secret but performs no side effect.
pub(super) fn provision(
    manifest_root: &Path,
    adapter_manifest_path: Option<&str>,
    stores: &ProvisionStores<'_>,
    deployed: Option<&AdapterDeployedState>,
    dry_run: bool,
) -> Result<ProvisionOutcome, String> {
    let Some(rel) = adapter_manifest_path else {
        return Err(
            "[adapters.cloudflare.adapter].manifest must point at wrangler.toml for provision"
                .to_owned(),
        );
    };
    let wrangler_path = manifest_root.join(rel);

    // Cloud provision MUTATES REMOTE ACCOUNT STATE (`wrangler kv namespace
    // create`) and then records the namespace ids back into wrangler.toml.
    // wrangler.toml is gitignored, so on a clean clone it is absent -- and
    // creating remote namespaces first, then starting the writeback from
    // an empty document, would orphan those namespaces behind a manifest
    // that never declared them. Refuse BEFORE any account mutation (in
    // dry-run too, so the preview models the real outcome), matching the
    // Fastly adapter's preflight.
    if !wrangler_path.exists() {
        return Err(format!(
            "{}: not found. Cloud provision records the KV namespaces it creates in wrangler.toml, \
             and must not create remote resources against a manifest that does not exist yet. Run \
             `provision --adapter cloudflare --local` first to synthesise the baseline manifest, \
             then re-run cloud provision.",
            wrangler_path.display()
        ));
    }

    // Held from the idempotency checks through `wrangler kv namespace create`
    // to the last writeback, so a concurrent provision cannot also miss the
    // check and orphan a duplicate namespace.
    let lock = (!dry_run)
        .then(|| ManifestLock::acquire(&wrangler_path))
        .transpose()?;
    let manifest = WranglerManifest {
        path: &wrangler_path,
        target: lock
            .as_ref()
            .map_or(wrangler_path.as_path(), ManifestLock::target),
    };

    // Track logical -> namespace_id for freshly-created namespaces
    // so the CLI's writeback can persist them under
    // `[adapters.cloudflare.deployed].kv_namespaces.<logical>`.
    // Keyed by LOGICAL id so teammates' env overlays (which
    // change the platform binding name) still resolve the same
    // mapping on their side. Only populated in the non-dry-run
    // create branch below -- dry-runs and idempotency skips
    // contribute nothing (no real wrangler invocation, no id to
    // record).
    let mut created_kv_ns: BTreeMap<String, String> = BTreeMap::new();

    // Preflight EVERY store's deterministic preconditions (local/tracked id
    // conflicts, writeback-shape validity) BEFORE the first `wrangler`
    // call. Without this an earlier store could create a namespace remotely
    // and only then a later store's knowable-up-front conflict aborts the
    // run, orphaning the freshly-created namespace. All checks are pure
    // local reads, so a bad manifest fails before any account mutation.
    let (_, mut doc) = read_wrangler(manifest.target)?;
    let original = doc.to_string();
    let mut entries: Vec<_> = prepare_application_kv(&mut doc, &wrangler_path, stores, deployed)?
        .into_iter()
        .map(ProvisionEntry::note)
        .collect();
    let kv_pending = doc.to_string() != original;
    for store in stores.config {
        preflight_one_kv_store(store, manifest, deployed)?;
    }
    let mut pending_error: Option<String> = None;
    for store in stores.config {
        if let Err(err) = provision_one_kv_store(
            store,
            StoreKind::Config,
            manifest,
            deployed,
            dry_run,
            &mut created_kv_ns,
            &mut entries,
        ) {
            // A store failed. Durable ids created by EARLIER stores are
            // already in `created_kv_ns`; carry them out so the CLI
            // checkpoints them into tracked `edgezero.toml` before
            // surfacing the error, rather than losing an
            // already-created namespace to a later store's failure.
            pending_error = Some(err);
            break;
        }
    }
    if pending_error.is_none()
        && let Err(err) =
            provision_application_kv(stores, manifest, kv_pending, dry_run, &mut entries)
    {
        pending_error = Some(err);
    }
    if pending_error.is_none() {
        for store in stores.secrets {
            let logical = &store.logical;
            let platform = &store.platform;
            entries.push(ProvisionEntry::for_store(ProvisionAction::NotApplicable, StoreKind::Secrets, store, format!(
                "cloudflare secret `{platform}` (logical id `{logical}`) is runtime-managed via `wrangler secret put`; nothing to provision"
            )));
        }
    }
    if entries.is_empty() {
        entries.push(ProvisionEntry::note(
            "cloudflare has no declared stores to provision".to_owned(),
        ));
    }
    let created_deployed = if created_kv_ns.is_empty() {
        None
    } else {
        let mut state = AdapterDeployedState::default();
        state
            .sub_tables
            .insert("kv_namespaces".to_owned(), created_kv_ns);
        Some(state)
    };
    let provisioned = ProvisionOutcome::from_entries(entries);
    let outcome = match created_deployed {
        Some(state) => provisioned.with_deployed(state),
        None => provisioned,
    };
    Ok(match pending_error {
        Some(err) => outcome.with_error(err),
        None => outcome,
    })
}

/// Report each application KV store. They share one Durable Object binding and
/// migration, so `pending` (either is missing from the manifest) applies to all.
fn provision_application_kv(
    stores: &ProvisionStores<'_>,
    manifest: WranglerManifest<'_>,
    pending: bool,
    dry_run: bool,
    out: &mut Vec<ProvisionEntry>,
) -> Result<(), String> {
    let (action, status) = match (pending, dry_run) {
        (false, _) => (ProvisionAction::AlreadyPresent, "already present in"),
        (true, true) => (ProvisionAction::WouldCreate, "would be added to"),
        (true, false) => {
            upsert_record_durable_object_file(manifest.target, stores)?;
            (ProvisionAction::Created, "added to")
        }
    };
    for store in stores.kv {
        out.push(ProvisionEntry::for_store(action, StoreKind::Kv, store, format!(
            "cloudflare KV `{}` (logical id `{}`): durable object binding `{SHARD_BINDING}` and SQLite migration for `{RECORD_SHARD_CLASS_NAME}` {status} {}",
            store.platform, store.logical, manifest.path.display()
        )));
    }
    Ok(())
}

/// Provision a single config store's Cloudflare namespace. Split out
/// of the store loop so the caller can catch a mid-loop failure and still
/// surface the durable ids earlier stores created (see
/// [`ProvisionOutcome::error`]). A successful skip/restore/create returns
/// `Ok(())`; any writeback failure returns `Err`.
fn provision_one_kv_store(
    store: &ResolvedStoreId,
    kind: StoreKind,
    manifest: WranglerManifest<'_>,
    deployed: Option<&AdapterDeployedState>,
    dry_run: bool,
    created_kv_ns: &mut BTreeMap<String, String>,
    out: &mut Vec<ProvisionEntry>,
) -> Result<(), String> {
    let logical = &store.logical;
    // The Cloudflare KV binding name is what the runtime
    // calls `env.kv(...)` with -- it's resolved at request
    // time from `EDGEZERO__STORES__<KIND>__<LOGICAL>__NAME`
    // (default = logical id). Provision must write the
    // resolved PLATFORM name into wrangler.toml, otherwise
    // the runtime will look up a binding the CLI never
    // created.
    let binding = &store.platform;
    // Idempotency check BEFORE shelling out: if a
    // [[kv_namespaces]] entry with `binding = <platform>`
    // is already present and has a real namespace id, skip.
    // Without this guard a re-run of provision would invoke
    // `wrangler kv namespace create` again and orphan the
    // previously-created namespace -- wasting account quota.
    // A placeholder id (anything that isn't a 32-char
    // lowercase hex string, like the
    // `local-dev-placeholder` the scaffold wrangler.toml
    // writes) is treated as "not yet provisioned" so the
    // entry gets rewritten with the real id.
    //
    // We deliberately do NOT cross-check the stored id
    // against Cloudflare's API (e.g. by calling `wrangler
    // kv namespace list` to confirm the id still exists).
    // Verifying every entry on every provision run would
    // add a network round-trip per id and require parsing
    // yet another wrangler subcommand output. The skip
    // line names the existing id explicitly so the operator
    // can verify it themselves and, if the Cloudflare-side
    // namespace was deleted out-of-band, remove the stale
    // entry by hand before re-running provision.
    // The team-tracked namespace id for this logical store (from
    // committed `[adapters.cloudflare.deployed].kv_namespaces`), if
    // any. `wrangler.toml` is gitignored and per-machine; this is
    // the shared source of truth to reconcile against.
    let tracked_id = deployed
        .and_then(|state| state.sub_tables.get("kv_namespaces"))
        .and_then(|namespaces| namespaces.get(logical.as_str()));
    // Deterministic, network-free reconciliation: detect a stale local vs
    // committed id conflict and surface the local real id (if any). The
    // caller preflights this for EVERY store before the first `wrangler`
    // call, so a knowable conflict aborts before any remote mutation.
    let existing = reconcile_kv_namespace_id(store, manifest, deployed)?;
    if let Some(existing_id) = existing {
        match tracked_id {
            // Local matches the committed id: already the team's
            // source of truth, nothing to write back.
            Some(_) => {
                out.push(ProvisionEntry::for_store(ProvisionAction::AlreadyPresent, kind, store, format!(
                    "binding `{binding}` (logical id `{logical}`) already provisioned (id={existing_id}, matches tracked); skipping."
                )));
            }
            // No tracked id. The local id is unverified, gitignored,
            // per-machine state -- a stale, deleted, or wrong-account
            // namespace. Do NOT promote it into tracked deployed
            // state; the spec derives durable ids from
            // `wrangler kv namespace create` output only, and an
            // unconditional local promotion would silently make bad
            // state the team's source of truth without any
            // Cloudflare call.
            None => {
                out.push(ProvisionEntry::for_store(ProvisionAction::AlreadyPresent, kind, store, format!(
                    "binding `{binding}` (logical id `{logical}`) has a local namespace id (id={existing_id} in {}) but no tracked id; NOT promoting an unverified gitignored id. If it is correct, set `[adapters.cloudflare.deployed].kv_namespaces.{logical}` in edgezero.toml by hand; to recreate, delete the [[kv_namespaces]] entry for binding `{binding}` and re-run provision.",
                    manifest.path.display()
                )));
            }
        }
        return Ok(());
    }
    // No real id locally. If the team already tracks one, this is a
    // fresh clone (or a wiped local file): restore the committed id
    // into wrangler.toml rather than calling `wrangler kv namespace
    // create` and orphaning a DUPLICATE namespace on Cloudflare.
    if let Some(tracked) = tracked_id {
        // But a tracked id must be a REAL namespace id. A malformed value
        // (hand-edited, a placeholder, or corruption -- e.g. `abc`) would
        // otherwise be restored verbatim and make provision report success,
        // while every later read/push against that fake id fails. Refuse
        // loudly instead of silently trusting it.
        if !is_real_namespace_id(tracked) {
            return Err(format!(
                "tracked KV namespace id `{tracked}` for binding `{binding}` (logical id `{logical}`) is not a valid Cloudflare namespace id (32-char lowercase hex). Fix or remove `[adapters.cloudflare.deployed].kv_namespaces.{logical}` in edgezero.toml; delete it to recreate the namespace on the next provision."
            ));
        }
        check_kv_namespaces_writeback_shape(manifest.target)?;
        // The namespace already exists (the team tracks its id), so a
        // restore reports `AlreadyPresent`: nothing is or would be created.
        if dry_run {
            out.push(ProvisionEntry::for_store(ProvisionAction::AlreadyPresent, kind, store, format!(
                "would restore tracked namespace id {tracked} for binding `{binding}` (logical id `{logical}`) into {}; no new namespace created",
                manifest.path.display()
            )));
            return Ok(());
        }
        upsert_kv_namespace(manifest.target, binding, tracked)?;
        out.push(ProvisionEntry::for_store(ProvisionAction::AlreadyPresent, kind, store, format!(
            "restored tracked KV namespace id {tracked} for binding `{binding}` (logical id `{logical}`) into {}; no new namespace created",
            manifest.path.display()
        )));
        created_kv_ns.insert(logical.clone(), tracked.clone());
        return Ok(());
    }
    // Pre-flight the writeback shape BEFORE shelling
    // `wrangler kv namespace create`. `read_namespace_id`
    // tolerates both `[[kv_namespaces]]` (array-of-tables)
    // and `kv_namespaces = [{ binding = "...", id = "..." }]`
    // (inline-array) forms, but `upsert_kv_namespace` only
    // writes back through the array-of-tables shape. Without
    // this guard, an inline-array manifest passes the
    // "already provisioned?" probe (because no id is
    // present), the remote `create` succeeds, and then the
    // upsert errors out — leaving the freshly-created
    // namespace orphaned on Cloudflare with no local
    // writeback to track it.
    //
    // Refuse early so the operator fixes the manifest shape
    // BEFORE any account-side mutation.
    check_kv_namespaces_writeback_shape(manifest.target)?;
    if dry_run {
        out.push(ProvisionEntry::for_store(ProvisionAction::WouldCreate, kind, store, format!(
            "would run `wrangler kv namespace create {binding}` and append [[kv_namespaces]] binding = \"{binding}\" to {} (logical id `{logical}`)",
            manifest.path.display()
        )));
        return Ok(());
    }
    let namespace_id = create_kv_namespace(binding, manifest.path)?;
    // Record under the LOGICAL id (not the platform binding) BEFORE the
    // writeback. Teammates' `provision --local` re-resolves logical ->
    // platform via THEIR env overlay and reads the namespace id back via
    // the same logical key -- keying by `binding` (platform) would break
    // that lookup when the overlays diverge. Recording before the upsert
    // means a create-success / upsert-failure still checkpoints the
    // durable id, so the caller can persist it into tracked deployed
    // state instead of orphaning the namespace on Cloudflare.
    created_kv_ns.insert(logical.clone(), namespace_id.clone());
    upsert_kv_namespace(manifest.target, binding, &namespace_id).map_err(|err| {
        format!(
            "created KV namespace `{binding}` (logical id `{logical}`, namespace id={namespace_id}) but could not record it in {}: {err}",
            manifest.path.display()
        )
    })?;
    out.push(ProvisionEntry::for_store(ProvisionAction::Created, kind, store, format!(
        "created KV namespace `{binding}` (logical id `{logical}`, namespace id={namespace_id}); written to {}",
        manifest.path.display()
    )));
    Ok(())
}

/// Deterministic, network-free reconciliation for one KV/config store:
/// detect a stale local (gitignored `wrangler.toml`) vs committed
/// (`[adapters.cloudflare.deployed]`) namespace-id conflict and return the
/// local real id if one is present. Shared between the preflight pass and
/// the mutating [`provision_one_kv_store`] so the conflict is a single
/// source of truth and can be surfaced for every store BEFORE any remote
/// mutation runs.
fn reconcile_kv_namespace_id(
    store: &ResolvedStoreId,
    manifest: WranglerManifest<'_>,
    deployed: Option<&AdapterDeployedState>,
) -> Result<Option<String>, String> {
    let logical = &store.logical;
    let binding = &store.platform;
    let tracked_id = deployed
        .and_then(|state| state.sub_tables.get("kv_namespaces"))
        .and_then(|namespaces| namespaces.get(logical.as_str()));
    let existing = existing_real_namespace_id(manifest.target, binding)?;
    if let (Some(existing_id), Some(tracked)) = (&existing, tracked_id) {
        // Local disagrees with the committed id: the gitignored file is
        // stale or hand-edited. Refuse rather than let the writeback
        // silently replace the team's id.
        if tracked != existing_id {
            return Err(format!(
                "namespace id conflict for logical store `{logical}`: gitignored `{}` declares \
                 `{existing_id}`, but tracked `[adapters.cloudflare.deployed].kv_namespaces.{logical}` \
                 is `{tracked}`. wrangler.toml is per-machine, so provision will not overwrite the \
                 committed id with it. Resolve by hand: delete the stale [[kv_namespaces]] entry for \
                 binding `{binding}` (the committed id is restored on the next run), or update the \
                 tracked value in edgezero.toml.",
                manifest.path.display()
            ));
        }
    }
    Ok(existing)
}

/// Preflight one KV/config store's deterministic preconditions (id
/// conflict and, when a writeback would occur, the manifest shape) using
/// only local reads. Run for EVERY store before the first `wrangler`
/// invocation so a knowable conflict or malformed manifest aborts before
/// any earlier store has mutated remote account state.
fn preflight_one_kv_store(
    store: &ResolvedStoreId,
    manifest: WranglerManifest<'_>,
    deployed: Option<&AdapterDeployedState>,
) -> Result<(), String> {
    // A present local real id means a skip (no writeback); reconcile still
    // catches the local/tracked conflict. An absent id means either the
    // restore or the create path runs, and both write back -- so the shape
    // must be valid up front.
    if reconcile_kv_namespace_id(store, manifest, deployed)?.is_none() {
        check_kv_namespaces_writeback_shape(manifest.target)?;
    }
    Ok(())
}

/// Shell out to `wrangler kv namespace create <binding>`, capture
/// stdout, and parse the resulting namespace id. The CLI's
/// `provision` command resolves this against the user's
/// `wrangler.toml` and writes the `[[kv_namespaces]]` entry.
///
/// # Errors
/// Returns an error if `wrangler` isn't on `PATH`, the child fails
/// to spawn, the exit status is non-zero, or stdout doesn't
/// include a parseable `id = "..."` line.
fn create_kv_namespace(binding: &str, wrangler_path: &Path) -> Result<String, String> {
    // Anchor the create to THIS project's `wrangler.toml` via
    // `--config`. Without it, `wrangler` picks up whatever config it
    // discovers from the process cwd, which -- especially under
    // `edgezero provision --manifest <other-dir>` -- can create the
    // namespace against the wrong Wrangler configuration / account and
    // then record that foreign id in this project.
    let config_arg = wrangler_path
        .to_str()
        .ok_or_else(|| format!("invalid wrangler.toml path {}", wrangler_path.display()))?;
    let output = Command::new("wrangler")
        .args(["kv", "namespace", "create", binding, "--config", config_arg])
        .output()
        .map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                format!("`wrangler` not found on PATH; {WRANGLER_INSTALL_HINT}")
            } else {
                format!("failed to spawn `wrangler`: {err}")
            }
        })?;
    if !output.status.success() {
        return Err(format!(
            "`wrangler kv namespace create {binding}` exited with status {}\nstderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    extract_namespace_id(&stdout).ok_or_else(|| {
        format!(
            "wrangler created `{binding}` but stdout did not include a parseable `id = \"...\"` line -- wrangler may have changed its output format; pin a known-compatible wrangler version or file an issue. Raw stdout:\n{stdout}"
        )
    })
}

/// Pull the namespace id out of `wrangler kv namespace create`
/// stdout. Wrangler 3+ prints (something like):
///
/// ```text
/// 🌀 Creating namespace with title "..."
/// ✨ Success!
/// Add the following to your configuration file in your kv_namespaces array:
/// [[kv_namespaces]]
/// binding = "my-kv"
/// id = "abc123..."
/// ```
///
/// We tolerate leading whitespace + surrounding decoration. To
/// avoid grabbing a stray informational line like
/// `id = "<workspace_id>"` printed somewhere else in wrangler
/// output (or a hypothetical future `id = ...` line that names a
/// non-KV resource), we anchor to the `[[kv_namespaces]]` table
/// header AND require the value to be 32-char lowercase hex
/// (Cloudflare's actual namespace-id shape). The scan walks
/// lines top-down: when we see `[[kv_namespaces]]` we set a
/// scope flag; the next `id = "<32-char-hex>"` line within that
/// scope is the result. A new top-level header resets the scope.
fn extract_namespace_id(stdout: &str) -> Option<String> {
    let mut in_kv_namespaces = false;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed == "[[kv_namespaces]]" {
            in_kv_namespaces = true;
            continue;
        }
        // Any other table header ends the scope so we don't reach
        // forward into a sibling block.
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_kv_namespaces = false;
            continue;
        }
        if !in_kv_namespaces {
            continue;
        }
        let Some(after_id_kw) = trimmed.strip_prefix("id") else {
            continue;
        };
        let Some(after_eq) = after_id_kw.trim_start().strip_prefix('=') else {
            continue;
        };
        let Some(quoted) = after_eq.trim_start().strip_prefix('"') else {
            continue;
        };
        let Some((id, _)) = quoted.split_once('"') else {
            continue;
        };
        if is_real_namespace_id(id) {
            return Some(id.to_owned());
        }
    }
    None
}

/// Heuristic: is `id` a real Cloudflare KV namespace id (32-char
/// lowercase hex), as opposed to a scaffold placeholder like
/// `local-dev-placeholder`? Cloudflare's API consistently returns
/// 32-char lowercase hex, so we use that as a tight cheap signal.
///
/// Additionally rejects hex-shape sentinels that LOOK like real
/// ids but are obviously hand-typed placeholders: anything with
/// fewer than 6 distinct hex characters (catches all-zeros,
/// all-`a`, `deadbeefdeadbeefdeadbeefdeadbeef`, etc.). A real id
/// generated by Cloudflare's API has effectively uniform random
/// hex distribution: expected distinct chars over 32 draws from
/// 16 symbols is ~14, and the dominant term P(=5 distinct) is on
/// the order of 10^-13 -- so false rejections of real ids are
/// astronomically unlikely.
pub(super) fn is_real_namespace_id(id: &str) -> bool {
    if id.len() != 32 {
        return false;
    }
    if !id
        .bytes()
        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return false;
    }
    // Distinct-byte count via a BTreeSet: 32 inserts is trivial,
    // and the set form avoids the arithmetic-side-effect /
    // silent-as / indexing-panic shapes the project's clippy
    // profile rejects.
    let distinct: BTreeSet<u8> = id.bytes().collect();
    distinct.len() >= 6
}

/// Look up the namespace id wrangler.toml has bound to `binding`,
/// rejecting placeholder ids (anything that isn't a 32-char
/// lowercase hex Cloudflare API id).
///
/// Accepts both `[[kv_namespaces]]` (array-of-tables, what
/// `provision` writes and wrangler's own post-create hint prints)
/// and the inline-array form. Returns Err with a "did you run
/// provision?" hint if the binding is absent OR holds a placeholder
/// like `local-dev-placeholder` — without this check `push` would
/// shell out to `wrangler kv bulk put --namespace-id=<placeholder>`,
/// which fails at wrangler with a less actionable error.
pub(super) fn find_namespace_id(wrangler_path: &Path, binding: &str) -> Result<String, String> {
    // read_namespace_id returns Ok(None) for both
    // missing-file AND binding-not-present; for `find_namespace_id`
    // the user wants a "did you run provision?" hint in both cases,
    // so collapse them into the same error message.
    let raw = read_namespace_id(wrangler_path, binding)?.ok_or_else(|| {
        format!(
            "{}: no [[kv_namespaces]] entry with binding = {binding:?} (did you run `edgezero provision --adapter cloudflare`?)",
            wrangler_path.display()
        )
    })?;
    if is_real_namespace_id(&raw) {
        Ok(raw)
    } else {
        Err(format!(
            "{}: binding {binding:?} has id {raw:?}, which doesn't look like a real Cloudflare KV namespace id (expected 32-char lowercase hex). This is usually a scaffold placeholder -- run `edgezero provision --adapter cloudflare` to create a real namespace and overwrite the entry.",
            wrangler_path.display()
        ))
    }
}

// `create_kv_namespace` is exercised indirectly via the
// `cloudflare_cloud_provision_returns_created_namespace_ids` test
// (which installs a fake `wrangler` shim on PATH and asserts
// against the parsed namespace id).
#[cfg(test)]
mod tests {
    use super::super::CloudflareCliAdapter;
    #[cfg(unix)]
    use super::super::path_mutation_guard;
    use super::*;
    use edgezero_adapter::registry::{Adapter as _, ProvisionMode};
    use edgezero_core::test_env::PathPrepend;
    use std::fs;
    use std::path::PathBuf;
    #[cfg(unix)]
    use std::sync::mpsc;
    #[cfg(unix)]
    use std::thread;
    #[cfg(unix)]
    use std::time::Duration;
    use tempfile::tempdir;

    const TEST_KV_ID: &str = "sessions";
    const TEST_KV_ID_ALT: &str = "cache";
    const TEST_CONFIG_ID: &str = "app_config";
    const TEST_SECRET_ID: &str = "default";

    #[cfg(unix)]
    fn fake_wrangler_returning(
        stdout_body: &str,
        stderr_body: &str,
        exit_code: i32,
    ) -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempdir().expect("tempdir");
        let script_path = dir.path().join("wrangler");
        let stdout_file = dir.path().join("stdout_payload.txt");
        let stderr_file = dir.path().join("stderr_payload.txt");
        fs::write(&stdout_file, stdout_body).expect("write stdout payload");
        fs::write(&stderr_file, stderr_body).expect("write stderr payload");
        let script = format!(
            "#!/bin/sh\ncat '{stdout}'\ncat '{stderr}' >&2\nexit {code}\n",
            stdout = stdout_file.display(),
            stderr = stderr_file.display(),
            code = exit_code,
        );
        fs::write(&script_path, script).expect("write wrangler script");
        let mut perms = fs::metadata(&script_path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script_path, perms).expect("chmod +x");
        dir
    }

    fn write_wrangler(dir: &Path, contents: &str) -> PathBuf {
        let path = dir.join("wrangler.toml");
        fs::write(&path, contents).expect("write wrangler.toml");
        path
    }

    // ---------- extract_namespace_id ----------

    #[test]
    fn extract_namespace_id_parses_wrangler_3_output() {
        // wrangler decorates these lines with unicode glyphs in real
        // output; we drop them from the fixture to keep the source
        // file ASCII-only (clippy::non_ascii_literal). The parser
        // requires both the `[[kv_namespaces]]` anchor and a
        // 32-char-lowercase-hex id.
        let stdout = r#"Creating namespace with title "my-kv"
Success!
Add the following to your configuration file in your kv_namespaces array:
[[kv_namespaces]]
binding = "my-kv"
id = "00112233445566778899aabbccddeeff"
"#;
        assert_eq!(
            extract_namespace_id(stdout).as_deref(),
            Some("00112233445566778899aabbccddeeff")
        );
    }

    #[test]
    fn extract_namespace_id_tolerates_extra_whitespace() {
        let stdout = "[[kv_namespaces]]\n   id   =   \"00112233445566778899aabbccddeeff\"   \n";
        assert_eq!(
            extract_namespace_id(stdout).as_deref(),
            Some("00112233445566778899aabbccddeeff")
        );
    }

    #[test]
    fn extract_namespace_id_returns_none_on_missing_id_line() {
        assert!(extract_namespace_id("nothing to see here").is_none());
        assert!(extract_namespace_id("").is_none());
        assert!(
            extract_namespace_id("[[kv_namespaces]]\nid = \"\"").is_none(),
            "empty value not a real id"
        );
    }

    #[test]
    fn extract_namespace_id_ignores_unrelated_lines_starting_with_id() {
        // `identifier = "..."` doesn't match -- we strip exactly the
        // prefix `id` then require `=`. Also doesn't match because
        // there's no `[[kv_namespaces]]` anchor.
        assert!(extract_namespace_id("[[kv_namespaces]]\nidentifier = \"x\"").is_none());
    }

    #[test]
    fn extract_namespace_id_requires_kv_namespaces_anchor() {
        // A bare `id = "<32-char-hex>"` line that isn't preceded by
        // `[[kv_namespaces]]` must not match -- otherwise a future
        // wrangler info line like `id = "<workspace_id>"` printed
        // somewhere else in stdout would be picked up as the
        // namespace id and silently corrupt wrangler.toml on writeback.
        let unanchored = "id = \"00112233445566778899aabbccddeeff\"\n";
        assert!(extract_namespace_id(unanchored).is_none());

        // A different table header BEFORE the `id` line scopes us
        // out of the kv-namespaces context.
        let other_block = "[[d1_databases]]\nid = \"00112233445566778899aabbccddeeff\"\n";
        assert!(extract_namespace_id(other_block).is_none());
    }

    #[test]
    fn extract_namespace_id_rejects_non_real_id_inside_kv_namespaces_anchor() {
        // Even with the anchor, the value must look like a real
        // Cloudflare id (32-char lowercase hex with the diversity
        // floor). Shorter or non-hex values are skipped, not
        // returned -- forces the operator to investigate stdout
        // drift rather than silently writing a bogus id.
        let stdout = "[[kv_namespaces]]\nbinding = \"my-kv\"\nid = \"abc123\"\n";
        assert!(extract_namespace_id(stdout).is_none());
    }

    #[test]
    fn extract_namespace_id_returns_first_real_match_inside_kv_namespaces_anchor() {
        // Pin: top-down scan, first qualifying line inside the
        // `[[kv_namespaces]]` anchor wins. Real wrangler output has
        // exactly one. A hypothetical future format with multiple
        // qualifying lines would surface the earliest, but only
        // values that look like real Cloudflare ids count.
        let stdout = "[[kv_namespaces]]\n\
                      id = \"00112233445566778899aabbccddeeff\"\n\
                      id = \"ffeeddccbbaa99887766554433221100\"\n";
        assert_eq!(
            extract_namespace_id(stdout).as_deref(),
            Some("00112233445566778899aabbccddeeff")
        );
    }

    // ---------- is_real_namespace_id ----------

    #[test]
    fn is_real_namespace_id_accepts_32_char_lowercase_hex_with_sufficient_diversity() {
        // 16-distinct-char fixture: maximum diversity.
        assert!(is_real_namespace_id("00112233445566778899aabbccddeeff"));
        // Realistic randomish fixture: 14 distinct chars.
        assert!(is_real_namespace_id("4a8f3c2b9e1d5670adef2839c4b6e1f0"));
    }

    #[test]
    fn is_real_namespace_id_rejects_placeholder_or_short_id() {
        assert!(!is_real_namespace_id("local-dev-placeholder"));
        assert!(!is_real_namespace_id("abc123"));
        assert!(!is_real_namespace_id(""));
    }

    #[test]
    fn is_real_namespace_id_rejects_uppercase_or_non_hex() {
        // Uppercase rejected: Cloudflare's API returns lowercase.
        assert!(!is_real_namespace_id("00112233445566778899AABBCCDDEEFF"));
        // Non-hex digits rejected.
        assert!(!is_real_namespace_id("z0112233445566778899aabbccddeeff"));
    }

    #[test]
    fn is_real_namespace_id_rejects_hex_shape_sentinels() {
        // 32-char lowercase hex but obvious hand-typed placeholder:
        // distinct-hex-digit count is below the diversity floor.
        // Real Cloudflare ids have effectively uniform random hex,
        // so collisions with this guard are astronomical.
        assert!(
            !is_real_namespace_id("00000000000000000000000000000000"),
            "all-zeros rejected"
        );
        assert!(
            !is_real_namespace_id("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            "all-a rejected"
        );
        assert!(
            !is_real_namespace_id("deadbeefdeadbeefdeadbeefdeadbeef"),
            "deadbeef rejected (only 5 distinct chars: d,e,a,b,f)"
        );
        // Boundary: a real-looking id with the diversity floor or
        // more must still pass.
        assert!(
            is_real_namespace_id("00112233445566778899aabbccddeeff"),
            "16-distinct-char fixture must still pass"
        );
        // Exactly 6 distinct chars (a,b,c,d,e,f): on the boundary,
        // must pass.
        assert!(
            is_real_namespace_id("aabbccddeeffaabbccddeeffaabbccdd"),
            "6-distinct-char fixture (boundary) passes"
        );
    }

    // ---------- provision (dry-run + error path) ----------

    #[test]
    fn provision_dry_run_does_not_invoke_wrangler() {
        let dir = tempdir().expect("tempdir");
        write_wrangler(dir.path(), "name = \"demo\"\n");
        let kv_ids: Vec<ResolvedStoreId> =
            ResolvedStoreId::from_logicals(&[TEST_KV_ID, TEST_KV_ID_ALT]);
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
        let secret_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_SECRET_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &kv_ids,
            secrets: &secret_ids,
        };
        let out = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                true,
            )
            .expect("dry-run succeeds");
        assert_eq!(out.status_lines().len(), 4);
        assert!(
            out.status_lines()[0].contains("would run `wrangler kv namespace create app_config`")
        );
        assert!(out.status_lines()[1].contains("EDGEZERO_RECORD_SHARDS"));
        assert!(out.status_lines()[2].contains(TEST_KV_ID_ALT));
        assert!(out.status_lines()[3].contains("runtime-managed via `wrangler secret put`"));
        // Manifest untouched.
        let after = fs::read_to_string(dir.path().join("wrangler.toml")).expect("read");
        assert_eq!(after, "name = \"demo\"\n", "dry-run mutated wrangler.toml");
        assert_eq!(
            fs::read_dir(dir.path()).expect("read_dir").count(),
            1,
            "dry-run created a file"
        );
    }

    #[test]
    fn provision_dry_run_writes_resolved_platform_name_into_binding() {
        // Regression: provision used to receive only logical ids
        // and write them verbatim into wrangler.toml. With the
        // platform-name flow, an operator who sets
        // `EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=prod_config`
        // sees `prod_config` land as the binding name (matching what
        // the runtime resolves via `env.kv(...)`), with the logical
        // id still mentioned for human-facing wording.
        let dir = tempdir().expect("tempdir");
        write_wrangler(dir.path(), "name = \"demo\"\n");
        let config_ids = vec![ResolvedStoreId::new(TEST_CONFIG_ID, "prod_config")];
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let out = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                true,
            )
            .expect("dry-run succeeds");
        assert_eq!(out.status_lines().len(), 1);
        assert!(
            out.status_lines()[0].contains("wrangler kv namespace create prod_config"),
            "dry-run uses platform name in the `wrangler` invocation: {out:?}"
        );
        assert!(
            out.status_lines()[0].contains("binding = \"prod_config\""),
            "dry-run writes platform name as the binding: {out:?}"
        );
        assert!(
            out.status_lines()[0].contains("logical id `app_config`"),
            "logical id is preserved for operator wording: {out:?}"
        );
    }

    #[test]
    fn provision_errors_when_adapter_manifest_path_missing() {
        let dir = tempdir().expect("tempdir");
        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };
        let err = CloudflareCliAdapter
            .provision(
                dir.path(),
                None,
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                true,
            )
            .expect_err("missing adapter manifest path must error");
        assert!(
            err.contains("wrangler.toml"),
            "error names what's missing: {err}"
        );
    }

    #[test]
    fn cloud_provision_refuses_when_wrangler_toml_is_missing() {
        // wrangler.toml is gitignored, so a clean clone has none. Creating
        // remote namespaces first and then writing them back from an empty
        // document would orphan them behind a manifest that never declared
        // them. Refuse BEFORE any account mutation -- in dry-run too.
        let dir = tempdir().expect("tempdir");
        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };
        for dry_run in [true, false] {
            let err = CloudflareCliAdapter
                .provision(
                    dir.path(),
                    Some("wrangler.toml"),
                    None,
                    &stores,
                    None,
                    ProvisionMode::Cloud,
                    dry_run,
                )
                .expect_err("cloud provision must refuse without a baseline manifest");
            assert!(
                err.contains("provision --adapter cloudflare --local"),
                "dry_run={dry_run}: error points at local provision: {err}"
            );
        }
        assert!(
            !dir.path().join("wrangler.toml").exists(),
            "refusal must not materialise a manifest"
        );
    }

    #[test]
    fn provision_dry_run_skips_bindings_already_provisioned_with_real_id() {
        let dir = tempdir().expect("tempdir");
        // 32-char lowercase hex id == real Cloudflare namespace id.
        let path = write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"00112233445566778899aabbccddeeff\"\n",
        );
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        // The committed id matches the local one, so this is genuinely
        // "already provisioned" from the team's perspective.
        let tracked = tracked_kv(TEST_KV_ID, "00112233445566778899aabbccddeeff");
        let out = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                Some(&tracked),
                ProvisionMode::Cloud,
                true,
            )
            .expect("dry-run succeeds");
        assert_eq!(out.status_lines().len(), 1);
        assert!(
            out.status_lines()[0].contains("already provisioned")
                && out.status_lines()[0].contains("00112233445566778899aabbccddeeff"),
            "skip line names the existing id: {out:?}"
        );
        let after = fs::read_to_string(&path).expect("read");
        assert!(
            after.contains("00112233445566778899aabbccddeeff"),
            "did not touch existing id: {after}"
        );
    }

    #[test]
    fn provision_does_not_promote_unverified_local_namespace_id() {
        // A real-looking id present ONLY in gitignored wrangler.toml,
        // with no tracked id, must NOT be promoted into deployed
        // writeback: it could be stale, deleted, or from another
        // account, and the spec derives durable ids from
        // `wrangler kv namespace create` output, not from reading the
        // per-machine file.
        let dir = tempdir().expect("tempdir");
        write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"00112233445566778899aabbccddeeff\"\n",
        );
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let out = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                true,
            )
            .expect("dry-run succeeds");
        assert!(
            out.deployed.is_none(),
            "an unverified local id with no tracked entry must NOT be promoted: {:?}",
            out.deployed
        );
        assert!(
            out.status_lines()
                .iter()
                .any(|line| line.contains("NOT promoting")),
            "operator is told the local id was not promoted: {:?}",
            out.status_lines()
        );
    }

    fn tracked_kv(logical: &str, namespace_id: &str) -> AdapterDeployedState {
        let mut state = AdapterDeployedState::default();
        let mut namespaces = BTreeMap::new();
        namespaces.insert(logical.to_owned(), namespace_id.to_owned());
        state
            .sub_tables
            .insert("kv_namespaces".to_owned(), namespaces);
        state
    }

    /// A gitignored, per-machine `wrangler.toml` carrying a namespace
    /// id that DISAGREES with the committed
    /// `[adapters.cloudflare.deployed]` id must abort provision, not
    /// let the writeback silently replace the team's id.
    #[test]
    fn provision_errors_when_local_namespace_id_conflicts_with_tracked() {
        let dir = tempdir().expect("tempdir");
        write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"00112233445566778899aabbccddeeff\"\n",
        );
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let tracked = tracked_kv(TEST_KV_ID, "ffffffffffffffffffffffffffffffff");
        // A stale local vs tracked id is a deterministic precondition, so
        // it is preflighted and aborts the whole provision before any
        // remote mutation -- surfacing as a top-level Err, not an outcome
        // that carries checkpointed ids.
        let err = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                Some(&tracked),
                ProvisionMode::Cloud,
                true,
            )
            .expect_err("a stale local namespace id must abort provision");
        assert!(
            err.contains("00112233445566778899aabbccddeeff")
                && err.contains("ffffffffffffffffffffffffffffffff")
                && err.contains("conflict"),
            "error must name both ids: {err}"
        );
    }

    /// The lock covers the idempotency check too: a provision that waited out
    /// another one must see its namespace instead of creating a duplicate.
    #[cfg(unix)]
    #[test]
    fn cloud_provision_waits_for_manifest_lock_before_idempotency_check() {
        let _guard = path_mutation_guard().lock().expect("path guard");
        let shim = fake_wrangler_returning("", "wrangler must not be called", 42);
        let _path = PathPrepend::new(shim.path());
        let dir = tempdir().unwrap();
        let path = write_wrangler(dir.path(), "name = \"demo\"\n");
        let lock = ManifestLock::acquire(&path).unwrap();
        let root = dir.path().to_owned();
        let (send, receive) = mpsc::channel();
        let worker = thread::spawn(move || {
            let config = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
            let stores = ProvisionStores {
                config: &config,
                kv: &[],
                secrets: &[],
            };
            let result = provision(&root, Some("wrangler.toml"), &stores, None, false);
            let _sent = send.send(());
            result
        });
        let early = receive.recv_timeout(Duration::from_millis(200));
        upsert_kv_namespace(
            lock.target(),
            TEST_CONFIG_ID,
            "00112233445566778899aabbccddeeff",
        )
        .unwrap();
        drop(lock);
        let outcome = worker.join().unwrap().unwrap();
        assert!(early.is_err(), "provision bypassed the manifest lock");
        assert!(outcome.error.is_none(), "{outcome:?}");
        assert!(
            outcome.status_lines()[0].contains("00112233445566778899aabbccddeeff"),
            "{outcome:?}"
        );
    }

    /// Once the namespace exists remotely, a failed manifest write must name it.
    #[cfg(unix)]
    #[test]
    fn cloud_provision_write_error_names_the_created_namespace() {
        use std::os::unix::fs::PermissionsExt as _;
        let _guard = path_mutation_guard().lock().expect("path guard");
        let shim = tempdir().unwrap();
        let script = shim.path().join("wrangler");
        // `$6` is the `--config` value; the extra hard link makes the replace refuse.
        fs::write(
            &script,
            "#!/bin/sh\nln \"$6\" \"$6.link\"\nprintf '[[kv_namespaces]]\\nid = \"00112233445566778899aabbccddeeff\"\\n'\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let _path = PathPrepend::new(shim.path());
        let dir = tempdir().unwrap();
        let path = write_wrangler(dir.path(), "name = \"demo\"\n");
        let config = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
        let stores = ProvisionStores {
            config: &config,
            kv: &[],
            secrets: &[],
        };
        let outcome = provision(dir.path(), Some("wrangler.toml"), &stores, None, false).unwrap();
        let error = outcome.error.expect("the write must fail");
        assert!(error.contains("hard link"), "{error}");
        assert!(
            error.contains("00112233445566778899aabbccddeeff"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "name = \"demo\"\n");
    }

    /// A conflict on a LATER store must abort the whole run in the
    /// preflight, before an EARLIER store's create path can mutate remote
    /// account state and orphan a freshly-created namespace.
    #[test]
    fn provision_aborts_before_creating_when_a_later_store_conflicts() {
        let dir = tempdir().expect("tempdir");
        // `cache` carries a real local id; `sessions` has none.
        write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"cache\"\nid = \"00112233445566778899aabbccddeeff\"\n",
        );
        // Provisioned in order: `sessions` (clean, would create) then
        // `cache` (tracked id disagrees with the local id -> conflict).
        let config_ids: Vec<ResolvedStoreId> =
            ResolvedStoreId::from_logicals(&[TEST_KV_ID, TEST_KV_ID_ALT]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let tracked = tracked_kv(TEST_KV_ID_ALT, "ffffffffffffffffffffffffffffffff");
        let err = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                Some(&tracked),
                ProvisionMode::Cloud,
                true,
            )
            .expect_err("a later store's conflict must abort the whole run");
        assert!(
            err.contains("conflict") && err.contains(TEST_KV_ID_ALT),
            "error must name the conflicting store: {err}"
        );
    }

    /// A fresh clone has no real id in `wrangler.toml` but the team
    /// already tracks one. Provision must RESTORE the tracked id into
    /// `wrangler.toml` rather than create a duplicate namespace.
    #[test]
    fn provision_restores_tracked_id_into_fresh_wrangler_instead_of_creating() {
        let dir = tempdir().expect("tempdir");
        // Placeholder id (fresh scaffold) -> not a "real" id.
        write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"local-dev-placeholder\"\n",
        );
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let tracked = tracked_kv(TEST_KV_ID, "abcdefabcdefabcdefabcdefabcdef00");
        // Real write (not dry-run): the restore path only touches the
        // file via `upsert_kv_namespace` -- it never shells `wrangler`
        // (that is the whole point), so it is safe without a fake CLI.
        let outcome = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                Some(&tracked),
                ProvisionMode::Cloud,
                false,
            )
            .expect("restore path must not shell out to wrangler");
        let after = fs::read_to_string(dir.path().join("wrangler.toml")).expect("read");
        assert!(
            after.contains("abcdefabcdefabcdefabcdefabcdef00"),
            "tracked id must be restored into wrangler.toml: {after}"
        );
        let kv_ns = outcome
            .deployed
            .as_ref()
            .and_then(|state| state.sub_tables.get("kv_namespaces"))
            .expect("restored id surfaces in deployed");
        assert_eq!(
            kv_ns.get(TEST_KV_ID).map(String::as_str),
            Some("abcdefabcdefabcdefabcdefabcdef00")
        );
    }

    #[test]
    fn provision_rejects_malformed_tracked_namespace_id() {
        // A malformed tracked id (hand-edited / corrupt -- e.g. `abc`) must
        // NOT be restored verbatim: that would make provision report success
        // while every later read/push against the fake id fails. Refuse it.
        let dir = tempdir().expect("tempdir");
        write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"local-dev-placeholder\"\n",
        );
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let tracked = tracked_kv(TEST_KV_ID, "abc");
        // Per-store failures surface via `outcome.error` (not `Err`), matching
        // the partial-failure contract.
        let outcome = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                Some(&tracked),
                ProvisionMode::Cloud,
                false,
            )
            .expect("malformed-tracked-id surfaces via outcome.error, not Err");
        let err = outcome
            .error
            .as_deref()
            .expect("a malformed tracked namespace id must be refused");
        assert!(
            err.contains("abc") && err.contains("not a valid"),
            "error explains the malformed tracked id: {err}"
        );
        // The garbage id must NOT have been written back.
        let after = fs::read_to_string(dir.path().join("wrangler.toml")).expect("read");
        assert!(
            !after.contains("id = \"abc\""),
            "malformed id must not be restored into wrangler.toml: {after}"
        );
    }

    #[test]
    fn provision_dry_run_treats_placeholder_id_as_unprovisioned() {
        // A scaffolded wrangler.toml ships with placeholder ids the
        // user is expected to overwrite by running provision.
        // Dry-run should report the would-be create call, NOT the
        // already-provisioned skip.
        let dir = tempdir().expect("tempdir");
        write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"local-dev-placeholder\"\n",
        );
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let out = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                true,
            )
            .expect("dry-run succeeds");
        assert_eq!(out.status_lines().len(), 1);
        assert!(
            out.status_lines()[0].contains("would run `wrangler kv namespace create sessions`"),
            "placeholder id is treated as unprovisioned: {out:?}"
        );
    }

    #[test]
    fn provision_with_no_declared_stores_says_so() {
        let dir = tempdir().expect("tempdir");
        write_wrangler(dir.path(), "name = \"demo\"\n");
        let stores = ProvisionStores {
            config: &[],
            kv: &[],
            secrets: &[],
        };
        let out = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                false,
            )
            .expect("no-store provision is fine");
        assert_eq!(
            out.status_lines(),
            vec!["cloudflare has no declared stores to provision"]
        );
        // No wrangler was invoked (no stores) => no id to record.
        assert!(
            out.deployed.is_none(),
            "no-store provision has nothing to write back: {:?}",
            out.deployed
        );
    }

    /// A store failing mid-loop must not discard the durable ids EARLIER
    /// stores already created. Provision surfaces the failure through
    /// `ProvisionOutcome::error` while still carrying the created ids in
    /// `deployed`, so the CLI checkpoints them before propagating the
    /// error -- otherwise a later store's failure would orphan an
    /// already-created namespace on Cloudflare.
    #[cfg(unix)]
    #[test]
    fn provision_keeps_earlier_created_ids_when_a_later_store_fails() {
        use std::os::unix::fs::PermissionsExt as _;
        let _guard = path_mutation_guard().lock().expect("path guard");
        let dir = tempdir().expect("tempdir");
        // Neither store has a local or tracked id, so both pass the
        // deterministic preflight and reach the create path. The failure
        // here is a NON-deterministic one the preflight cannot catch: the
        // `wrangler kv namespace create` call for `cache` exits non-zero.
        write_wrangler(dir.path(), "name = \"demo\"\n");
        // A fake wrangler that succeeds for `sessions` (returning a real
        // id) but fails the create for `cache`.
        let shim_dir = tempdir().expect("shim dir");
        let script_path = shim_dir.path().join("wrangler");
        let script = "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"cache\" ]; then\n    echo 'create failed for cache' >&2\n    exit 1\n  fi\ndone\nprintf '[[kv_namespaces]]\\nbinding = \"ignored-by-parser\"\\nid = \"00112233445566778899aabbccddeeff\"\\n'\nexit 0\n";
        fs::write(&script_path, script).expect("write wrangler script");
        let mut perms = fs::metadata(&script_path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script_path, perms).expect("chmod +x");
        let _path = PathPrepend::new(shim_dir.path());

        // `sessions` first (creates), then `cache` (create fails -> the
        // durable id from `sessions` must survive).
        let config_ids: Vec<ResolvedStoreId> =
            ResolvedStoreId::from_logicals(&[TEST_KV_ID, TEST_KV_ID_ALT]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let out = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                false,
            )
            .expect("partial failure surfaces via outcome.error, not Err");
        let err = out
            .error
            .as_deref()
            .expect("the failing store records an error");
        assert!(
            err.contains("cache") || err.contains(TEST_KV_ID_ALT),
            "error names the failing store: {err}"
        );
        // The earlier create must still be checkpointed.
        let kv = out
            .deployed
            .as_ref()
            .and_then(|state| state.sub_tables.get("kv_namespaces"))
            .expect("earlier create is preserved despite the later failure");
        assert_eq!(
            kv.get(TEST_KV_ID).map(String::as_str),
            Some("00112233445566778899aabbccddeeff"),
            "created id for `{TEST_KV_ID}` survives a later store's failure: {kv:?}"
        );
        assert!(
            !kv.contains_key(TEST_KV_ID_ALT),
            "the failing store contributes no id: {kv:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn cloudflare_cloud_provision_returns_created_namespace_ids() {
        // Non-dry-run Cloud provision must populate
        // `deployed.sub_tables["kv_namespaces"]` keyed by LOGICAL id
        // (not the platform binding name). the CLI writeback
        // then lands them under `[adapters.cloudflare.deployed]`.
        //
        // Uses the same wrangler-fake shim pattern as the
        // read_config_entry tests: a shell script on PATH prints the
        // Wrangler-3 `[[kv_namespaces]] / id = "..."` block that
        // `extract_namespace_id` parses.
        let _lock = path_mutation_guard().lock().expect("guard");
        let project_dir = tempdir().expect("tempdir");
        write_wrangler(project_dir.path(), "name = \"demo\"\n");
        let stdout = "[[kv_namespaces]]\nbinding = \"ignored-by-parser\"\nid = \"00112233445566778899aabbccddeeff\"\n";
        let fake = fake_wrangler_returning(stdout, "", 0);
        let _path = PathPrepend::new(fake.path());

        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let out = CloudflareCliAdapter
            .provision(
                project_dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                false,
            )
            .expect("cloud provision succeeds against fake wrangler");
        let deployed = out
            .deployed
            .expect("cloud provision with creates populates deployed");
        let kv = deployed
            .sub_tables
            .get("kv_namespaces")
            .expect("deployed carries kv_namespaces sub-table");
        // Key MUST be the LOGICAL id -- teammates' env overlays
        // change the platform binding, but the logical id is
        // env-overlay-independent.
        assert_eq!(
            kv.get(TEST_KV_ID).map(String::as_str),
            Some("00112233445566778899aabbccddeeff"),
            "kv_namespaces keyed by logical id `{TEST_KV_ID}`: {kv:?}"
        );
    }

    #[test]
    fn cloudflare_cloud_provision_dry_run_returns_none_deployed() {
        // Cloud dry-run means no real `wrangler kv namespace create`
        // invocation happened -- no real id to record. `deployed`
        // must be `None` so the CLI writeback is a no-op.
        let dir = tempdir().expect("tempdir");
        write_wrangler(dir.path(), "name = \"demo\"\n");
        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &kv_ids,
            secrets: &[],
        };
        let out = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                true,
            )
            .expect("dry-run succeeds");
        assert!(
            out.deployed.is_none(),
            "dry-run must not populate deployed (no wrangler ran): {:?}",
            out.deployed
        );
    }

    // ---------- find_namespace_id ----------

    #[test]
    fn find_namespace_id_reads_array_of_tables() {
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"app_config\"\nid = \"00112233445566778899aabbccddeeff\"\n",
        );
        let id = find_namespace_id(&path, TEST_CONFIG_ID).expect("found");
        assert_eq!(id, "00112233445566778899aabbccddeeff");
    }

    #[test]
    fn find_namespace_id_reads_inline_array() {
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            "name = \"demo\"\nkv_namespaces = [{ binding = \"app_config\", id = \"ffeeddccbbaa99887766554433221100\" }]\n",
        );
        let id = find_namespace_id(&path, TEST_CONFIG_ID).expect("found");
        assert_eq!(id, "ffeeddccbbaa99887766554433221100");
    }

    #[test]
    fn find_namespace_id_errors_with_provision_hint_when_binding_absent() {
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"other\"\nid = \"00112233445566778899aabbccddeeff\"\n",
        );
        let err = find_namespace_id(&path, TEST_CONFIG_ID).expect_err("missing must error");
        assert!(
            err.contains(TEST_CONFIG_ID) && err.contains("provision"),
            "error names the binding and points at provision: {err}"
        );
    }

    #[test]
    fn find_namespace_id_rejects_placeholder_id_with_provision_hint() {
        // A binding with `id = "local-dev-placeholder"` (or any
        // other non-32-char-hex value) is treated the same as
        // a missing binding: the operator needs to run provision
        // before the id is usable for `wrangler kv bulk put`.
        // Without this guard, push would shell out with the
        // placeholder as `--namespace-id=...` and fail at wrangler
        // with a less actionable error.
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"app_config\"\nid = \"local-dev-placeholder\"\n",
        );
        let err =
            find_namespace_id(&path, TEST_CONFIG_ID).expect_err("placeholder id must be rejected");
        assert!(
            err.contains("local-dev-placeholder") && err.contains("provision"),
            "error names the placeholder and points at provision: {err}"
        );
    }

    #[test]
    fn find_namespace_id_errors_with_provision_hint_when_file_missing() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("does-not-exist.toml");
        let err =
            find_namespace_id(&path, TEST_CONFIG_ID).expect_err("missing wrangler.toml must error");
        assert!(
            err.contains("provision"),
            "error points at provision: {err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn application_kv_warns_before_reusing_existing_namespaces() {
        let _lock = path_mutation_guard().lock().expect("guard");
        let fake = fake_wrangler_returning("", "unexpected namespace creation", 1);
        let _path = PathPrepend::new(fake.path());
        let id = "00112233445566778899aabbccddeeff";
        let kv = [ResolvedStoreId::new("sessions", "legacy_binding")];
        for (local, tracked, config_names) in [
            (true, false, Some(("settings", "legacy_binding"))),
            (false, true, Some(("sessions", "new_binding"))),
            (true, true, Some(("sessions", "legacy_binding"))),
            (true, false, None),
            (false, true, None),
        ] {
            let config =
                config_names.map(|(logical, platform)| ResolvedStoreId::new(logical, platform));
            let stores = ProvisionStores {
                kv: &kv,
                config: config.as_slice(),
                secrets: &[],
            };
            let deployed = tracked.then(|| tracked_kv("sessions", id));
            let input = if local {
                format!("[[kv_namespaces]]\nbinding = 'legacy_binding'\nid = '{id}' # keep\n")
            } else {
                String::new()
            };
            for mode in [ProvisionMode::Local, ProvisionMode::Cloud] {
                let dir = tempdir().unwrap();
                let path = write_wrangler(dir.path(), &input);
                for dry_run in [true, false, false] {
                    let out = CloudflareCliAdapter
                        .provision(
                            dir.path(),
                            Some("wrangler.toml"),
                            None,
                            &stores,
                            deployed.as_ref(),
                            mode,
                            dry_run,
                        )
                        .unwrap();
                    assert!(out.error.is_none());
                    let messages = out.status_lines().join("\n");
                    assert_eq!(messages.matches("not migrated").count(), 1, "{messages}");
                    assert!(messages.contains("sessions"));
                    assert_eq!(messages.contains("before `config push`"), config.is_some());
                    let rendered = fs::read_to_string(&path).unwrap();
                    if dry_run {
                        assert_eq!(rendered, input);
                    } else {
                        assert_eq!(rendered.matches("[[migrations]]").count(), 1);
                        if local {
                            assert!(rendered.contains("# keep"));
                        }
                        if local || config.is_some() {
                            assert!(rendered.contains(id));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cutover_checks_preview_ids_and_inline_bindings_but_not_new_config_entries() {
        let kv = ResolvedStoreId::from_logicals(&["preview", "inline", "new"]);
        let stores = ProvisionStores {
            kv: &kv,
            config: &ResolvedStoreId::from_logicals(&["new"]),
            secrets: &[],
        };
        let mut deployed = AdapterDeployedState::default();
        deployed.sub_tables.insert(
            "preview_kv_namespaces".to_owned(),
            BTreeMap::from([("preview".to_owned(), "old".to_owned())]),
        );
        let mut doc = "kv_namespaces = [{ binding = 'inline', id = 'local' }]\n"
            .parse()
            .unwrap();
        let warnings = prepare_application_kv(
            &mut doc,
            Path::new("wrangler.toml"),
            &stores,
            Some(&deployed),
        )
        .unwrap();
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].contains("`preview`"));
        assert!(warnings[1].contains("`inline`"));
    }

    #[cfg(unix)]
    #[test]
    fn retained_shard_binding_still_rejects_collisions_after_kv_removal() {
        let _lock = path_mutation_guard().lock().expect("guard");
        let fake = fake_wrangler_returning("", "must not provision", 1);
        let _path = PathPrepend::new(fake.path());
        let dir = tempdir().unwrap();
        let path = write_wrangler(dir.path(), "");
        let kv = ResolvedStoreId::from_logicals(&["sessions"]);
        let initial = ProvisionStores {
            kv: &kv,
            config: &[],
            secrets: &[],
        };
        provision(dir.path(), Some("wrangler.toml"), &initial, None, false).unwrap();
        let retained = fs::read_to_string(&path).unwrap();
        for (extra, config) in [
            ("[vars]\nEDGEZERO_RECORD_SHARDS = 'conflict'\n", vec![]),
            ("", vec![ResolvedStoreId::new("settings", SHARD_BINDING)]),
        ] {
            let input = format!("{retained}\n{extra}");
            fs::write(&path, &input).unwrap();
            let stores = ProvisionStores {
                kv: &[],
                config: &config,
                secrets: &[],
            };
            for mode in [ProvisionMode::Local, ProvisionMode::Cloud] {
                for dry_run in [true, false] {
                    let err = CloudflareCliAdapter
                        .provision(
                            dir.path(),
                            Some("wrangler.toml"),
                            None,
                            &stores,
                            None,
                            mode,
                            dry_run,
                        )
                        .expect_err("retained binding must not be shadowed");
                    assert!(err.contains(SHARD_BINDING));
                    assert_eq!(fs::read_to_string(&path).unwrap(), input);
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn record_preflight_rejects_collisions_without_writing_in_either_mode() {
        let _lock = path_mutation_guard().lock().expect("guard");
        let fake = fake_wrangler_returning("", "must not provision", 1);
        let _path = PathPrepend::new(fake.path());
        let dir = tempdir().expect("tempdir");
        let kv = ResolvedStoreId::from_logicals(&["identity"]);
        for (input, config) in [
            (
                "[[migrations]]\ntag = 'edgezero-records-v1'\nnew_sqlite_classes = ['Other']\n",
                vec![],
            ),
            (
                "[[migrations]]\ntag = 'operator'\nnew_classes = ['EdgeZeroRecordShard']\n",
                vec![],
            ),
            (
                "[[migrations]]\ntag = 'v1'\nnew_sqlite_classes = ['Old']\n[[migrations]]\ntag = 'v2'\n[[migrations.renamed_classes]]\nfrom = 'Old'\nto = 'EdgeZeroRecordShard'\n",
                vec![],
            ),
            (
                "[[migrations]]\ntag = 'v1'\nnew_sqlite_classes = ['EdgeZeroRecordShard']\n[[migrations]]\ntag = 'v2'\nrenamed_classes = [{from = 'EdgeZeroRecordShard', to = 'Moved'}]\n",
                vec![],
            ),
            (
                "[[migrations]]\ntag = 'v1'\ntransferred_classes = [{from = 'Old', from_script = 'other', to = 'EdgeZeroRecordShard'}]\n",
                vec![],
            ),
            (
                "[[durable_objects.bindings]]\nname = 'EDGEZERO_RECORD_SHARDS'\nclass_name = 'Other'\n",
                vec![],
            ),
            (
                "[[durable_objects.bindings]]\nname = 'EDGEZERO_RECORD_SHARDS'\nclass_name = 'EdgeZeroRecordShard'\nscript_name = 'other-worker'\n",
                vec![],
            ),
            (
                "[[kv_namespaces]]\nbinding = 'EDGEZERO_RECORD_SHARDS'\nid = 'existing'\n",
                vec![],
            ),
            ("[vars]\nEDGEZERO_RECORD_SHARDS = 'other'\n", vec![]),
            (
                "",
                vec![ResolvedStoreId::new(
                    "settings".to_owned(),
                    "EDGEZERO_RECORD_SHARDS".to_owned(),
                )],
            ),
        ] {
            let path = write_wrangler(dir.path(), input);
            let stores = ProvisionStores {
                kv: &kv,
                config: &config,
                secrets: &[],
            };
            for mode in [ProvisionMode::Local, ProvisionMode::Cloud] {
                for dry_run in [true, false] {
                    CloudflareCliAdapter
                        .provision(
                            dir.path(),
                            Some("wrangler.toml"),
                            None,
                            &stores,
                            None,
                            mode,
                            dry_run,
                        )
                        .expect_err("conflict must fail preflight");
                    assert_eq!(fs::read_to_string(&path).expect("read").as_str(), input);
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn mixed_record_cloud_provision_previews_then_tracks_only_workers_kv() {
        let _lock = path_mutation_guard().lock().expect("guard");
        let dir = tempdir().expect("tempdir");
        let original =
            "[[migrations]]\ntag = 'operator' # preserved\nnew_sqlite_classes = ['Other']\n";
        let path = write_wrangler(dir.path(), original);
        let kv = ResolvedStoreId::from_logicals(&["identity", "sessions"]);
        let stores = ProvisionStores {
            kv: &kv,
            config: &ResolvedStoreId::from_logicals(&["cache"]),
            secrets: &[],
        };
        let run = |dry_run| {
            provision(dir.path(), Some("wrangler.toml"), &stores, None, dry_run).expect("valid")
        };
        let assert_kv = |outcome: &ProvisionOutcome, action| {
            let reported: Vec<_> = outcome
                .entries
                .iter()
                .filter_map(|entry| Some((entry.action, entry.store.as_ref()?)))
                .filter(|(_, store)| store.kind == StoreKind::Kv)
                .map(|(reported_action, store)| (reported_action, store.logical.as_str()))
                .collect();
            assert_eq!(reported, [(action, "identity"), (action, "sessions")]);
        };
        let preview = run(true);
        assert_kv(&preview, ProvisionAction::WouldCreate);
        assert!(preview.deployed.is_none());
        assert_eq!(fs::read_to_string(&path).expect("read"), original);
        let fake = fake_wrangler_returning(
            "[[kv_namespaces]]\nbinding = \"cache\"\nid = \"00112233445566778899aabbccddeeff\"\n",
            "",
            0,
        );
        let _path = PathPrepend::new(fake.path());
        let outcome = run(false);
        assert!(outcome.error.is_none());
        assert_kv(&outcome, ProvisionAction::Created);
        let state = outcome.deployed.expect("created");
        let namespaces = state.sub_tables.get("kv_namespaces").expect("kv");
        assert_eq!(namespaces.len(), 1);
        assert!(namespaces.contains_key("cache"));
        let rendered = fs::read_to_string(&path).expect("read");
        assert!(rendered.contains(original));
        assert_eq!(rendered.matches("[[migrations]]").count(), 2);
        assert!(!rendered.contains("identity"));
        for dry_run in [true, false] {
            let repeated = run(dry_run);
            assert!(repeated.error.is_none());
            assert_kv(&repeated, ProvisionAction::AlreadyPresent);
            assert_eq!(fs::read_to_string(&path).expect("read"), rendered);
        }
    }

    #[test]
    fn cloud_provision_record_only_kv_skips_wrangler_and_upserts_durable_object() {
        let dir = tempdir().expect("tempdir");
        let history = "[[migrations]]\ntag = 'v1'\nrenamed_classes = [{from = 'Old', to = 'New'}]\ntransferred_classes = [{from = 'EdgeZeroRecordShard', from_script = 'other', to = 'Imported'}]\n";
        let path = write_wrangler(dir.path(), history);
        let kv_ids = ResolvedStoreId::from_logicals(&["identity"]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };

        let outcome = provision(dir.path(), Some("wrangler.toml"), &stores, None, false)
            .expect("record-only cloud provision should succeed without wrangler");
        assert!(outcome.error.is_none());
        assert!(outcome.deployed.is_none());
        let rendered = fs::read_to_string(&path).expect("read wrangler.toml");
        assert!(rendered.contains(history));
        assert!(!rendered.contains("[[kv_namespaces]]"), "{rendered}");
        assert!(
            rendered.contains("[[durable_objects.bindings]]"),
            "{rendered}"
        );
        assert!(
            rendered.contains("name = \"EDGEZERO_RECORD_SHARDS\""),
            "{rendered}"
        );
        assert!(
            rendered.contains("new_sqlite_classes = [\"EdgeZeroRecordShard\"]"),
            "{rendered}"
        );
    }

    #[test]
    fn provision_report_classifies_each_store() {
        let dir = tempdir().expect("tempdir");
        write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"00112233445566778899aabbccddeeff\"\n",
        );
        let config_ids = vec![
            ResolvedStoreId::new(TEST_KV_ID, TEST_KV_ID),
            ResolvedStoreId::new(TEST_CONFIG_ID, "prod_config"),
        ];
        let secret_ids = ResolvedStoreId::from_logicals(&[TEST_SECRET_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &secret_ids,
        };
        let outcome = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                true,
            )
            .expect("dry-run succeeds");
        let summary: Vec<_> = outcome
            .entries
            .iter()
            .map(|entry| {
                let store = entry.store.as_ref().expect("every entry names a store");
                (
                    entry.action,
                    store.kind,
                    store.logical.as_str(),
                    store.platform.as_str(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    ProvisionAction::AlreadyPresent,
                    StoreKind::Config,
                    TEST_KV_ID,
                    TEST_KV_ID
                ),
                (
                    ProvisionAction::WouldCreate,
                    StoreKind::Config,
                    TEST_CONFIG_ID,
                    "prod_config"
                ),
                (
                    ProvisionAction::NotApplicable,
                    StoreKind::Secrets,
                    TEST_SECRET_ID,
                    TEST_SECRET_ID
                ),
            ]
        );
    }

    #[test]
    fn restoring_a_tracked_namespace_is_already_present() {
        let dir = tempdir().expect("tempdir");
        write_wrangler(dir.path(), "name = \"demo\"\n");
        let config_ids = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let mut deployed = AdapterDeployedState::default();
        deployed.sub_tables.insert(
            "kv_namespaces".to_owned(),
            BTreeMap::from([(
                TEST_KV_ID.to_owned(),
                "00112233445566778899aabbccddeeff".to_owned(),
            )]),
        );
        for dry_run in [true, false] {
            let outcome = CloudflareCliAdapter
                .provision(
                    dir.path(),
                    Some("wrangler.toml"),
                    None,
                    &stores,
                    Some(&deployed),
                    ProvisionMode::Cloud,
                    dry_run,
                )
                .expect("restore succeeds");
            assert_eq!(
                outcome
                    .entries
                    .iter()
                    .map(|entry| entry.action)
                    .collect::<Vec<_>>(),
                vec![ProvisionAction::AlreadyPresent],
                "dry_run={dry_run}: {outcome:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn auth_status_reads_logged_in_from_whoami_json() {
        use super::super::auth_status;
        use edgezero_adapter::registry::AuthState;

        let _lock = path_mutation_guard().lock().expect("guard");
        let state = |stdout: &str, code| {
            let fake = fake_wrangler_returning(stdout, "probe stderr", code);
            let _path = PathPrepend::new(fake.path());
            auth_status().map(|outcome| outcome.state)
        };

        assert_eq!(
            state(r#"{"loggedIn": true, "email": "a@example.com"}"#, 0_i32),
            Ok(AuthState::Authenticated)
        );
        // Logged out: `whoami --json` exits non-zero with `loggedIn: false`.
        assert!(matches!(
            state(r#"{"loggedIn": false}"#, 1_i32),
            Ok(AuthState::Unauthenticated { .. })
        ));
        // Plain-text output (e.g. a wrangler without `--json`) is a probe
        // failure, never "authenticated", even on exit 0.
        let error = state("You are not authenticated.", 0_i32).expect_err("no state");
        assert_eq!(
            error,
            "`wrangler whoami --json` exited with status 0 without a usable `loggedIn`\n\
             stdout: You are not authenticated.\nstderr: probe stderr"
        );
        // A notice before the JSON does not hide it.
        assert_eq!(
            state("Update available!\n{\n  \"loggedIn\": true\n}\n", 0_i32),
            Ok(AuthState::Authenticated)
        );
        // Output after the JSON (an update notice, a debug line, a second
        // JSON line) does not hide it either.
        assert_eq!(
            state(
                "{\n    \"loggedIn\": true\n}\nUpdate available!\n{\"debug\": 1}\n",
                0_i32
            ),
            Ok(AuthState::Authenticated)
        );
        // `loggedIn: true` with a failed exit is not trusted, and the error
        // does not quote the account details.
        let untrusted = state(r#"{"loggedIn": true, "email": "a@example.com"}"#, 1_i32)
            .expect_err("not trusted");
        assert!(!untrusted.contains("a@example.com"), "{untrusted}");
        assert!(
            untrusted.contains("stdout: <whoami JSON omitted>"),
            "{untrusted}"
        );
    }
}
