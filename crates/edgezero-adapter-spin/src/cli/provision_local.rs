//! Local-mode arms of `provision` and `provision_typed` for the Spin
//! adapter: rewriting `spin.toml`, appending `[key_value_store.*]`
//! stanzas to `runtime-config.toml`, and emitting `.env` placeholders
//! next to the spin manifest.

use edgezero_adapter::env_records::encode_value;
use std::fs;
use std::path::Path;
use toml_edit::DocumentMut;

use edgezero_adapter::cli_support::{ManifestLock, atomically_replace_file};
use edgezero_adapter::env_file::{
    EDGEZERO_PROVISION_HEADER, append_lines_dedup_with_header, preserved_name_conflicts,
    reject_symlinked_target,
};
use edgezero_adapter::registry::{ProvisionOutcome, ProvisionStores, TypedSecretEntry};

/// Local-mode provision arm: extend `[component.<id>].key_value_stores`
/// in `spin.toml`, append `[key_value_store.<platform>]` blocks (Spin
/// `SQLite` backend) to `runtime-config.toml`, and write
/// `EDGEZERO__STORES__<KIND>__<LOGICAL_UPPER>__NAME=<platform>` lines
/// (all kinds) plus a commented `__KEY=<logical>_staging` placeholder
/// (CONFIG only) to `.env` next to `spin.toml`.
///
/// Both `spin.toml` and `runtime-config.toml` MUST exist at the
/// resolved paths -- the CLI bootstrap writes both via
/// `synthesise_baseline_manifest` before provision runs. If either
/// is missing, we error clearly rather than silently re-synthesising:
/// a missing runtime-config next to a present spin.toml is a
/// programmer error worth surfacing (rather than silently mutating
/// the tree into an inconsistent state).
///
/// **Lookups use `store.logical`** (env-overlay-independent) for the
/// env-var KEY portion (`APP_CONFIG__NAME`); **TOML cells and env-var
/// VALUES use `store.platform`** (env-overlay resolved binding name
/// teammates can vary via `EDGEZERO__STORES__<KIND>__<ID>__NAME`).
pub(super) fn provision(
    manifest_root: &Path,
    adapter_manifest_path: Option<&str>,
    component_selector: Option<&str>,
    stores: &ProvisionStores<'_>,
    dry_run: bool,
) -> Result<ProvisionOutcome, String> {
    let spin_rel = adapter_manifest_path.unwrap_or("spin.toml");
    let spin_path = manifest_root.join(spin_rel);
    let spin_dir = spin_path.parent().unwrap_or(manifest_root);
    let rc_path = spin_dir.join("runtime-config.toml");
    let env_path = spin_dir.join(".env");

    if !spin_path.exists() {
        return Err(format!(
            "expected spin.toml at {} (the CLI bootstrap should have written it before provision ran)",
            spin_path.display()
        ));
    }
    if !rc_path.exists() {
        return Err(format!(
            "expected runtime-config.toml at {} next to spin.toml (the CLI bootstrap should have written it before provision ran)",
            rc_path.display()
        ));
    }
    // These are EdgeZero-owned, in-tree files. Refuse to read or rewrite
    // them through a symlink -- a symlinked spin.toml / runtime-config.toml
    // could redirect provision's read (leaking an off-tree file's shape)
    // and its writeback (landing edits outside the project). The `.env`
    // write below goes through `append_lines_dedup_with_header`, which
    // already applies the same guard.
    reject_symlinked_target(&spin_path)?;
    reject_symlinked_target(&rc_path)?;

    // Held until both manifests are replaced.
    let lock = (!dry_run)
        .then(|| ManifestLock::acquire(&spin_path))
        .transpose()?;
    let target = lock.as_ref().map_or(&*spin_path, ManifestLock::target);

    // 1. spin.toml: append platform labels to [component.<id>].key_value_stores.
    let spin_raw = fs::read_to_string(target)
        .map_err(|err| format!("failed to read {}: {err}", spin_path.display()))?;
    let mut spin_doc = parse_local_toml(&spin_raw, &spin_path)?;
    let mut spin_changed = false;
    let needs_component = !stores.kv.is_empty() || !stores.config.is_empty();
    // Resolve/refresh the component whenever there are stores to append
    // OR an explicit selector to reconcile. Doing the latter even for
    // empty / secrets-only store sets is load-bearing: otherwise an
    // out-of-phase `[adapters.spin.adapter].component` would pass
    // provision (provision validates leniently) yet leave a manifest
    // that immediately fails strict `config validate`.
    if needs_component || component_selector.is_some() {
        let (component_id, renamed) =
            resolve_component_id(&mut spin_doc, component_selector, &spin_path)?;
        if renamed {
            spin_changed = true;
        }
        for store in stores.kv.iter().chain(stores.config.iter()) {
            if append_kv_store_to_component(
                &mut spin_doc,
                &component_id,
                &store.platform,
                &spin_path,
            )? {
                spin_changed = true;
            }
        }
    }

    // 2. runtime-config.toml: append [key_value_store.<platform>] blocks.
    let rc_raw = fs::read_to_string(&rc_path)
        .map_err(|err| format!("failed to read {}: {err}", rc_path.display()))?;
    let mut rc_doc = parse_local_toml(&rc_raw, &rc_path)?;
    let mut rc_changed = false;
    for store in stores.kv.iter().chain(stores.config.iter()) {
        if append_key_value_store_block(&mut rc_doc, &store.platform)? {
            rc_changed = true;
        }
    }

    // 3. .env: __NAME lines (all kinds) + commented __KEY placeholders
    // (CONFIG only). Dedup honours operator overrides -- an operator
    // who already uncommented + edited a __KEY line does NOT get the
    // commented placeholder re-added on a subsequent provision.
    let (name_lines, comment_lines) = match build_env_lines(stores) {
        Ok(lines) => lines,
        Err(error) => return Err(error.to_owned()),
    };

    if spin_changed && !dry_run {
        atomically_replace_file(target, &spin_raw, &spin_doc.to_string())?;
    }
    if rc_changed && !dry_run {
        atomically_replace_file(
            &rc_path,
            &rc_raw,
            &normalise_runtime_config_header(rc_doc.to_string()),
        )?;
    }
    // `env_changed` reflects whether the write actually landed lines --
    // NOT merely whether we had candidates -- so a dedup no-op isn't
    // reported as a write. In dry-run the writer returns `false` (nothing
    // written); the status still describes intent via the change flags,
    // but we treat a would-write as changed so the preview lists the file.
    // Existing records are operator-owned; preserve their bytes and report
    // active names that disagree with the newly resolved bindings.
    let name_conflicts = preserved_name_conflicts(&env_path, &name_lines)
        .map_err(|error| format!("read {}: {error}", env_path.display()))?;
    let name_written = append_lines_dedup_with_header(
        &env_path,
        Some(EDGEZERO_PROVISION_HEADER),
        &name_lines,
        dry_run,
    )
    .map_err(|err| format!("write {}: {err}", env_path.display()))?;
    let comment_written = append_lines_dedup_with_header(
        &env_path,
        Some(EDGEZERO_PROVISION_HEADER),
        &comment_lines,
        dry_run,
    )
    .map_err(|err| format!("write {}: {err}", env_path.display()))?;
    // On a real run, trust the writers' verdicts. On dry-run the writers
    // report `false` unconditionally, so fall back to "have candidates"
    // for the preview.
    let env_changed = if dry_run {
        !name_lines.is_empty() || !comment_lines.is_empty()
    } else {
        name_written || comment_written
    };

    let mut status_lines = build_provision_status_lines(
        stores,
        &spin_path,
        &rc_path,
        &env_path,
        spin_changed,
        rc_changed,
        env_changed,
    );
    status_lines.extend(name_conflicts);
    Ok(ProvisionOutcome::from_status_lines(status_lines))
}

pub(super) fn parse_local_toml(raw: &str, path: &Path) -> Result<DocumentMut, String> {
    raw.parse().map_err(|_error| {
        format!(
            "failed to parse {} (parse details redacted)",
            path.display()
        )
    })
}

/// Build one status line per touched file so the dry-run preview is
/// complete. The previous single line named only spin.toml while the
/// provision also edited runtime-config.toml and .env. The "wrote "
/// verb lets the dry-run renderer rewrite each to "would write ".
fn build_provision_status_lines(
    stores: &ProvisionStores<'_>,
    spin_path: &Path,
    rc_path: &Path,
    env_path: &Path,
    spin_changed: bool,
    rc_changed: bool,
    env_changed: bool,
) -> Vec<String> {
    let mut status_lines = Vec::new();
    if spin_changed {
        status_lines.push(format!(
            "spin: wrote component key-value bindings to {}",
            spin_path.display()
        ));
    }
    if rc_changed {
        status_lines.push(format!(
            "spin: wrote runtime-config key_value_store blocks to {}",
            rc_path.display()
        ));
    }
    if env_changed {
        status_lines.push(format!(
            "spin: wrote store env lines to {}",
            env_path.display()
        ));
    }
    if status_lines.is_empty() {
        let total = stores
            .kv
            .len()
            .saturating_add(stores.config.len())
            .saturating_add(stores.secrets.len());
        status_lines.push(format!(
            "spin: {total} store(s) already provisioned; no changes to {}",
            spin_path.display()
        ));
    }
    status_lines
}

/// Resolve which `[component.<id>]` table `provision` /
/// `provision_typed` write into, given a parsed `spin.toml`. Same
/// rule as `resolve_spin_component` and
/// `Adapter::validate_adapter_manifest`:
/// - explicit `component_selector` matching a declared id: use it;
/// - explicit selector that does NOT match, on a SINGLE-component
///   manifest: RENAME the sole component to the selector -- the
///   spec's "re-run `provision --local` to refresh" workflow after an
///   operator changes `[adapters.spin.adapter].component` out of phase
///   with the already-synthesised `spin.toml`;
/// - explicit selector that does NOT match, with MULTIPLE components:
///   error (provision cannot infer which to rename);
/// - single component, no selector: implicit;
/// - multi-component without selector: error.
///
/// Returns the resolved id and whether the doc was mutated (a rename),
/// so the caller can flag `spin_changed` and persist it. Takes `&mut`
/// so the refresh rename happens on the same doc the writer flushes.
/// Reject an INLINE (or scalar) `[component]` / `[component.<id>]` in
/// `spin.toml`. Provision writes key-value bindings INTO these tables via
/// `as_table_mut`, which only accepts standard tables; the `config
/// validate` preflight (which parses with the `toml` crate, where inline
/// and standard tables are indistinguishable) would otherwise pass a
/// manifest that provision then fails on with a misleading "no
/// [component.*] declarations" error. Rejecting here -- and from
/// validation via the same helper -- keeps the two in agreement with a
/// clear message.
///
/// A MISSING `component` key is not this helper's concern (callers handle
/// the "no components" case).
///
/// # Errors
/// Returns an error naming the inline/scalar component that must be
/// converted to a standard `[component.<id>]` block.
pub(super) fn reject_inline_component_tables(
    doc: &toml_edit::DocumentMut,
    spin_path: &Path,
) -> Result<(), String> {
    let Some(component) = doc.get("component") else {
        return Ok(());
    };
    let Some(tbl) = component.as_table() else {
        return Err(format!(
            "{}: `[component]` must be declared as standard `[component.<id>]` tables, not an \
             inline table or scalar; provision writes key-value bindings into these tables and \
             cannot edit an inline form. Convert to `[component.<id>]` blocks.",
            spin_path.display()
        ));
    };
    for (id, item) in tbl {
        if item.as_table().is_none() {
            return Err(format!(
                "{}: `[component.{id}]` must be a standard table, not an inline table or scalar; \
                 provision writes key-value bindings into it. Convert it to a `[component.{id}]` \
                 block.",
                spin_path.display()
            ));
        }
    }
    Ok(())
}

fn resolve_component_id(
    doc: &mut toml_edit::DocumentMut,
    selector: Option<&str>,
    spin_path: &Path,
) -> Result<(String, bool), String> {
    // Fail fast (with a clear message) on inline/scalar component tables
    // that `as_table` below would otherwise silently read as "none".
    reject_inline_component_tables(doc, spin_path)?;
    let component_ids: Vec<String> = doc
        .get("component")
        .and_then(toml_edit::Item::as_table)
        .map_or_default(|tbl| tbl.iter().map(|(key, _)| key.to_owned()).collect());
    super::validate_component_selection(&component_ids, selector, true)?;

    if component_ids.is_empty() {
        return Err(format!(
            "{}: no [component.*] declarations found",
            spin_path.display()
        ));
    }
    if let Some(sel) = selector {
        if component_ids.iter().any(|id| id == sel) {
            return Ok((sel.to_owned(), false));
        }
        if let [only] = component_ids.as_slice() {
            rename_component(doc, only, sel, spin_path)?;
            return Ok((sel.to_owned(), true));
        }
        return Err(format!(
            "[adapters.spin.adapter].component = {:?} is not declared in {} (available: {}); with multiple components provision cannot infer which to rename -- add a `[component.{sel}]` block or point the selector at an existing id",
            sel,
            spin_path.display(),
            component_ids.join(", ")
        ));
    }
    if component_ids.len() == 1 {
        return Ok((component_ids.into_iter().next().unwrap_or_default(), false));
    }
    Err(format!(
        "{} declares {} components ({}) but [adapters.spin.adapter].component is unset; set one explicitly",
        spin_path.display(),
        component_ids.len(),
        component_ids.join(", ")
    ))
}

/// Rename the sole `[component.<old>]` table to `[component.<new>]`
/// and repoint every trigger's `component = "<old>"` value at `<new>`,
/// so a single-component `spin.toml` refreshes to a changed
/// `[adapters.spin.adapter].component` selector. Spin's loader rejects
/// a manifest whose trigger names a component id that has no matching
/// `[component.<id>]` block, so both edits happen together. ALL trigger
/// types are repointed (`[[trigger.http]]`, `[[trigger.redis]]`, …), in
/// array-of-tables or inline-array form -- a stale reference under any
/// type would leave the manifest invalid.
fn rename_component(
    doc: &mut toml_edit::DocumentMut,
    old: &str,
    new: &str,
    spin_path: &Path,
) -> Result<(), String> {
    let component_root = doc
        .get_mut("component")
        .and_then(toml_edit::Item::as_table_mut)
        .ok_or_else(|| {
            format!(
                "{}: [component.*] table expected but `component` key missing",
                spin_path.display()
            )
        })?;
    if let Some(item) = component_root.remove(old) {
        component_root.insert(new, item);
    }
    // Update values IN PLACE, cloning the old decor onto the replacement.
    // Swapping the whole `Item` would drop a trailing inline comment.
    let repoint = |existing: &mut toml_edit::Value| {
        if existing.as_str() == Some(old) {
            let mut replacement = toml_edit::Value::from(new);
            *replacement.decor_mut() = existing.decor().clone();
            *existing = replacement;
        }
    };
    if let Some(triggers) = doc
        .get_mut("trigger")
        .and_then(toml_edit::Item::as_table_like_mut)
    {
        // Iterate EVERY trigger type, not just `http`, in both TOML forms:
        // `[[trigger.<type>]]` tables and inline `[{ ... }]` arrays.
        for (_trigger_type, item) in triggers.iter_mut() {
            if let Some(rows) = item.as_array_of_tables_mut() {
                for trigger in rows.iter_mut() {
                    if let Some(existing) = trigger
                        .get_mut("component")
                        .and_then(toml_edit::Item::as_value_mut)
                    {
                        repoint(existing);
                    }
                }
            }
            if let Some(rows) = item.as_array_mut() {
                for trigger in rows
                    .iter_mut()
                    .filter_map(toml_edit::Value::as_inline_table_mut)
                {
                    if let Some(existing) = trigger.get_mut("component") {
                        repoint(existing);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Local-mode `provision_typed` arm: for each typed secret declared
/// on the app, edit `spin.toml` to add a lowercased `[variables]`
/// entry (`{ required = true, secret = true }`) plus a
/// `[component.<id>.variables]` binding that references it via the
/// `{{ spin_var }}` template placeholder, then write a
/// commented `# SPIN_VARIABLE_<UPPER>=` hint in `<spin_dir>/.env`.
/// Supply the variable before `spin up` resolves the required secret.
///
/// Casing: Spin's schema requires lowercase variable names
/// (`^[a-z][a-z0-9]*(_[a-z][a-z0-9]*)*$`); the Spin runtime reads variables from
/// upper-cased `SPIN_VARIABLE_*` env vars. `spin_var` is the
/// canonicalised (`to_ascii_lowercase`) secret key.
///
/// Idempotency: an existing `[variables].<spin_var>` entry is left
/// alone (operator override survives); the same rule applies to
/// `[component.<id>.variables].<spin_var>`. `.env` dedup is
/// delegated to [`append_lines_dedup_with_header`].
pub(super) fn provision_typed(
    manifest_root: &Path,
    adapter_manifest_path: Option<&str>,
    component_selector: Option<&str>,
    typed_secrets: &[TypedSecretEntry<'_>],
    dry_run: bool,
) -> Result<ProvisionOutcome, String> {
    let spin_rel = adapter_manifest_path.unwrap_or("spin.toml");
    let spin_path = manifest_root.join(spin_rel);
    let env_path = spin_path.parent().unwrap_or(manifest_root).join(".env");

    if !spin_path.exists() {
        return Err(format!(
            "expected spin.toml at {} (the CLI bootstrap should have written it before provision ran)",
            spin_path.display()
        ));
    }

    let lock = (!dry_run)
        .then(|| ManifestLock::acquire(&spin_path))
        .transpose()?;
    let target = lock.as_ref().map_or(&*spin_path, ManifestLock::target);
    let spin_raw = fs::read_to_string(target)
        .map_err(|err| format!("failed to read {}: {err}", spin_path.display()))?;
    let mut spin_doc = parse_local_toml(&spin_raw, &spin_path)?;

    // Resolve the component id ONCE — if unresolvable (multi-component
    // with no selector, or a bad explicit selector), abort BEFORE
    // touching either the .env or spin.toml on disk. A single-component
    // manifest whose id no longer matches the selector is refreshed
    // (renamed) here, same as the base `provision` arm.
    let (component_id, renamed) =
        resolve_component_id(&mut spin_doc, component_selector, &spin_path)?;

    let mut status_lines: Vec<String> = Vec::with_capacity(typed_secrets.len());
    let mut env_lines: Vec<String> = Vec::with_capacity(typed_secrets.len());
    let mut spin_changed = renamed;

    for entry in typed_secrets {
        let spin_var = entry.key_value.to_ascii_lowercase();
        let env_var = format!("SPIN_VARIABLE_{}", spin_var.to_ascii_uppercase());

        if upsert_variables_entry(&mut spin_doc, &spin_var, &spin_path)? {
            spin_changed = true;
        }
        if upsert_component_variable(&mut spin_doc, &component_id, &spin_var, &spin_path)? {
            spin_changed = true;
        }

        env_lines.push(format!("# {env_var}="));
        status_lines.push(format!(
            "spin: variable `{spin_var}` on component `{component_id}` (env `{env_var}`) in {}",
            spin_path.display()
        ));
    }

    if spin_changed && !dry_run {
        atomically_replace_file(target, &spin_raw, &spin_doc.to_string())?;
    }
    append_lines_dedup_with_header(
        &env_path,
        Some(EDGEZERO_PROVISION_HEADER),
        &env_lines,
        dry_run,
    )
    .map_err(|err| format!("write {}: {err}", env_path.display()))?;

    Ok(ProvisionOutcome::from_status_lines(status_lines))
}

/// Insert `[variables].<spin_var> = { required = true, secret = true }`
/// into `doc` if the key is absent. If a `[variables].<spin_var>`
/// entry already exists — commonly because the operator has
/// customised the `default` fallback or added extra metadata —
/// LEAVE it untouched so the operator override survives repeat
/// provisions. Returns `Ok(true)` if the entry was newly added,
/// `Ok(false)` if it was already present.
fn upsert_variables_entry(
    doc: &mut toml_edit::DocumentMut,
    spin_var: &str,
    spin_path: &Path,
) -> Result<bool, String> {
    use toml_edit::{InlineTable, Item, Table, Value};

    let variables = doc
        .entry("variables")
        .or_insert_with(|| Item::Table(Table::new()));
    let variables_tbl = variables
        .as_table_mut()
        .ok_or_else(|| format!("{}: `variables` is not a table", spin_path.display()))?;
    if variables_tbl.contains_key(spin_var) {
        return Ok(false);
    }
    let mut inline = InlineTable::new();
    inline.insert("required", Value::from(true));
    inline.insert("secret", Value::from(true));
    variables_tbl.insert(spin_var, Item::Value(Value::InlineTable(inline)));
    Ok(true)
}

/// Insert `[component.<component_id>.variables].<spin_var> = "{{ spin_var }}"`
/// (a literal placeholder string containing the template braces)
/// if the key is absent. LEAVES an existing binding alone so an
/// operator who has already wired the variable to a literal (or a
/// different template) survives a repeat provision. Returns
/// `Ok(true)` if newly added, `Ok(false)` if already present.
fn upsert_component_variable(
    doc: &mut toml_edit::DocumentMut,
    component_id: &str,
    spin_var: &str,
    spin_path: &Path,
) -> Result<bool, String> {
    use toml_edit::{Item, Table, value};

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
    let variables = target_tbl
        .entry("variables")
        .or_insert_with(|| Item::Table(Table::new()));
    let variables_tbl = variables.as_table_mut().ok_or_else(|| {
        format!(
            "{}: [component.{component_id}.variables] is not a table",
            spin_path.display()
        )
    })?;
    if variables_tbl.contains_key(spin_var) {
        return Ok(false);
    }
    variables_tbl.insert(spin_var, value(format!("{{{{ {spin_var} }}}}")));
    Ok(true)
}

/// In-memory variant of `ensure_kv_label_in_component`: append
/// `platform` to `[component.<component_id>].key_value_stores` in
/// `doc`. Creates the array if absent. Returns `Ok(true)` if the
/// label was newly added, `Ok(false)` if already present. The caller
/// writes the doc back to disk once at the end of `provision`
/// so multiple platform labels land in a single atomic write.
fn append_kv_store_to_component(
    doc: &mut toml_edit::DocumentMut,
    component_id: &str,
    platform: &str,
    spin_path: &Path,
) -> Result<bool, String> {
    use toml_edit::{Array, Value, value};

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
    if arr.iter().any(|item| item.as_str() == Some(platform)) {
        return Ok(false);
    }
    arr.push(platform);
    Ok(true)
}

/// Append `[key_value_store.<platform>]` with `type = "spin"` +
/// `path = ".spin/sqlite_key_value.db"` to `doc` if the platform's
/// stanza is absent. Idempotent — an already-present stanza is left
/// untouched (returns `false`). All local-mode stores back to the
/// same local `SQLite` file (Spin's default local KV backend).
///
/// The parent `[key_value_store]` table is set implicit so
/// `toml_edit` emits only `[key_value_store.<platform>]` section
/// headers, matching the shape `spin up` reads.
fn append_key_value_store_block(
    doc: &mut toml_edit::DocumentMut,
    platform: &str,
) -> Result<bool, String> {
    use toml_edit::{Item, Table, value};

    // Fast-path idempotency check: if a stanza for this platform
    // already exists, no work to do.
    if doc
        .get("key_value_store")
        .and_then(toml_edit::Item::as_table)
        .is_some_and(|tbl| tbl.contains_key(platform))
    {
        return Ok(false);
    }

    let parent = doc.entry("key_value_store").or_insert_with(|| {
        let mut parent_tbl = Table::new();
        parent_tbl.set_implicit(true);
        Item::Table(parent_tbl)
    });
    // `key_value_store` exists but is not a table (e.g. the file has
    // `key_value_store = "oops"`). Refuse to edit — mirrors the
    // "refusing to edit malformed local state" pattern the Fastly and
    // Cloudflare local arms use. Silently returning `Ok(false)` here
    // would let the caller write `spin.toml` with a
    // `key_value_stores = ["<platform>"]` binding that
    // `runtime-config.toml` never declares, leaving the runtime
    // unable to resolve the store at boot.
    let Some(parent_tbl) = parent.as_table_mut() else {
        return Err(format!(
            "runtime-config.toml: `key_value_store` exists but is not a table; refusing to edit in place (offending platform: `{platform}`)"
        ));
    };
    let mut inner = Table::new();
    inner.insert("type", value("spin"));
    inner.insert("path", value(".spin/sqlite_key_value.db"));
    parent_tbl.insert(platform, Item::Table(inner));
    Ok(true)
}

/// Ensure the schema-version header is the first content of a
/// serialised `runtime-config.toml`. `toml_edit` stores the bare
/// comment-only baseline from `synthesise_runtime_config_toml`
/// as the document's trailing decor; inserting the first
/// `[key_value_store.<label>]` table then shuffles that header
/// to the BOTTOM of the emitted string. Force it back to the
/// top so `runtime-config.toml` reliably starts with the schema-
/// version line, matching the invariant every other provision-
/// written file honours.
fn normalise_runtime_config_header(serialised: String) -> String {
    if serialised.starts_with(EDGEZERO_PROVISION_HEADER) {
        return serialised;
    }
    let mut out = String::with_capacity(
        serialised
            .len()
            .saturating_add(EDGEZERO_PROVISION_HEADER.len())
            .saturating_add(1),
    );
    out.push_str(EDGEZERO_PROVISION_HEADER);
    out.push('\n');
    for line in serialised.lines() {
        if line.trim() == EDGEZERO_PROVISION_HEADER {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Build the `.env` line set emitted by [`provision`].
///
/// One `EDGEZERO__STORES__<KIND>__<LOGICAL_UPPER>__NAME=<platform>`
/// entry per declared store (KV / CONFIG / SECRETS). CONFIG stores
/// additionally get a **commented** `__KEY` placeholder — Spin has
/// no way to preview the KEY overlay at provision time, so we hint
/// the shape and let the operator uncomment + edit it.
///
/// Env-var KEY uses the LOGICAL id in uppercase so the runtime's
/// env-overlay lookup finds it regardless of teammates' platform
/// name overrides. Env-var VALUE uses the PLATFORM name so the
/// runtime opens the same Spin KV store name that `spin.toml`'s
/// `key_value_stores` array + `runtime-config.toml`'s stanza declare.
///
/// Dedup responsibility is delegated to [`append_lines_dedup_with_header`]: the
/// commented and uncommented forms normalise to the same key, so an
/// operator who already uncommented + edited a `__KEY` line survives
/// a re-run of provision (the commented placeholder is NOT re-added).
///
/// Returns `(name_lines, comment_lines)`: the `__NAME` overlay lines
/// (insert-only, with retained-value mismatch reporting) and the commented `__KEY` placeholders
/// (operator-owned, insert-only append path) split apart.
fn build_env_lines(
    stores: &ProvisionStores<'_>,
) -> Result<(Vec<String>, Vec<String>), &'static str> {
    let mut name_lines: Vec<String> = Vec::new();
    for (kind, kind_stores) in [
        ("KV", stores.kv),
        ("CONFIG", stores.config),
        ("SECRETS", stores.secrets),
    ] {
        for store in kind_stores {
            let logical_upper = store.logical.to_ascii_uppercase();
            #[expect(
                clippy::question_mark,
                reason = "explicit variants keep encoded values out of diagnostic paths in CodeQL"
            )]
            match encode_value(&store.platform, false) {
                Ok(platform) => name_lines.push(format!(
                    "EDGEZERO__STORES__{kind}__{logical_upper}__NAME={platform}"
                )),
                Err(error) => return Err(error),
            }
        }
    }
    let mut comment_lines: Vec<String> = Vec::new();
    for store in stores.config {
        let logical_upper = store.logical.to_ascii_uppercase();
        let logical = &store.logical;
        comment_lines.push(format!(
            "# EDGEZERO__STORES__CONFIG__{logical_upper}__KEY={logical}_staging"
        ));
    }
    Ok((name_lines, comment_lines))
}

#[cfg(test)]
mod tests {
    use super::super::SpinCliAdapter;
    use super::super::run::{synthesise_runtime_config_toml, synthesise_spin_toml};
    use edgezero_adapter::cli_support::{ManifestLock, atomically_replace_file};
    use edgezero_adapter::registry::{
        Adapter as _, ProvisionAction, ProvisionMode, ProvisionStores, ResolvedStoreId,
        TypedSecretEntry,
    };
    use edgezero_core::test_env::{EnvOverride, PathPrepend};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;
    use tempfile::tempdir;

    // Shared fixture names. Pinning these as consts (instead of
    // inline `"sessions"` / `"app_config"` / `"demo"` per call site)
    // keeps the setup-vs-assertion pair in sync -- a typo in one
    // place no longer silently divorces from the other, because both
    // reference the same const. Also names the intent: these are the
    // LOGICAL store ids + spin component id the adapter operates on,
    // not arbitrary strings.
    const TEST_KV_ID: &str = "sessions";
    const TEST_KV_ID_ALT: &str = "cache";

    #[test]
    fn malformed_env_error_names_file_without_disclosing_value() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("spin.toml"),
            "spin_manifest_version=2\n[component.app]\nsource='app.wasm'\nkey_value_stores=[]\n",
        )
        .unwrap();
        fs::write(dir.path().join("runtime-config.toml"), "").unwrap();
        let env_path = dir.path().join(".env");
        let original = "UNTERM='PRIVATE_ENV_SENTINEL\n";
        fs::write(&env_path, original).unwrap();
        let stores = ProvisionStores {
            config: &[],
            kv: &[],
            secrets: &[],
        };
        let error = super::provision(dir.path(), Some("spin.toml"), Some("app"), &stores, false)
            .unwrap_err();
        assert!(error.contains(&env_path.display().to_string()), "{error}");
        assert!(!error.contains("PRIVATE_ENV_SENTINEL"), "{error}");
        assert_eq!(fs::read_to_string(env_path).unwrap(), original);
    }

    #[test]
    fn local_provision_parse_errors_redact_values() {
        let dir = tempdir().unwrap();
        let spin = dir.path().join("spin.toml");
        let runtime = dir.path().join("runtime-config.toml");
        let stores = ProvisionStores {
            config: &[],
            kv: &[],
            secrets: &[],
        };
        for invalid_spin in [true, false] {
            fs::write(&spin, "[component.demo]\nsource = 'demo.wasm'\n").unwrap();
            fs::write(&runtime, "").unwrap();
            let invalid_path = if invalid_spin { &spin } else { &runtime };
            let original = "value = 'PRIVATE_PARSE_SENTINEL' broken\n";
            fs::write(invalid_path, original).unwrap();
            let error =
                super::provision(dir.path(), Some("spin.toml"), Some("demo"), &stores, false)
                    .unwrap_err();
            assert!(error.contains("parse"), "{error}");
            assert!(!error.contains("PRIVATE_PARSE_SENTINEL"), "{error}");
            if invalid_spin {
                let typed_error =
                    super::provision_typed(dir.path(), Some("spin.toml"), Some("demo"), &[], false)
                        .unwrap_err();
                assert!(
                    !typed_error.contains("PRIVATE_PARSE_SENTINEL"),
                    "{typed_error}"
                );
            }
            assert_eq!(fs::read_to_string(invalid_path).unwrap(), original);
        }
    }

    /// Every provision path must take the manifest lock before it reads, so an
    /// edit another writer lands while holding the lock survives.
    #[test]
    fn provision_waits_for_manifest_lock_before_reading() {
        let before = "[component.demo]\nsource = \"demo.wasm\"\n";
        for path_kind in ["cloud", "local", "typed"] {
            let dir = tempdir().unwrap();
            let path = write_spin(dir.path(), before);
            fs::write(dir.path().join("runtime-config.toml"), "").unwrap();
            let guard = ManifestLock::acquire(&path).unwrap();
            let root = dir.path().to_owned();
            let (send, receive) = mpsc::channel();
            let worker = thread::spawn(move || {
                let kv = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
                let stores = ProvisionStores {
                    config: &[],
                    kv: &kv,
                    secrets: &[],
                };
                let manifest = Some("spin.toml");
                let result = match path_kind {
                    "typed" => super::provision_typed(
                        &root,
                        manifest,
                        None,
                        &[TypedSecretEntry::new("vault", "token", TEST_KV_ID)],
                        false,
                    ),
                    "local" => super::provision(&root, manifest, None, &stores, false),
                    _ => SpinCliAdapter.provision(
                        &root,
                        manifest,
                        None,
                        &stores,
                        None,
                        ProvisionMode::Cloud,
                        false,
                    ),
                };
                let _sent = send.send(());
                result
            });
            let early = receive.recv_timeout(Duration::from_millis(200));
            atomically_replace_file(guard.target(), before, &format!("{before}# sibling edit\n"))
                .unwrap();
            drop(guard);
            worker.join().unwrap().unwrap();
            assert!(
                early.is_err(),
                "{path_kind} provision bypassed the manifest lock"
            );
            let after = fs::read_to_string(&path).unwrap();
            assert!(after.contains("# sibling edit"), "{path_kind}: {after}");
            assert!(after.contains(TEST_KV_ID), "{path_kind}: {after}");
        }
    }

    #[test]
    fn provision_dry_run_creates_no_files() {
        let dir = tempdir().unwrap();
        write_spin(dir.path(), "[component.demo]\nsource = \"demo.wasm\"\n");
        fs::write(dir.path().join("runtime-config.toml"), "").unwrap();
        let kv = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv,
            secrets: &[],
        };
        for mode in [ProvisionMode::Cloud, ProvisionMode::Local] {
            SpinCliAdapter
                .provision(
                    dir.path(),
                    Some("spin.toml"),
                    None,
                    &stores,
                    None,
                    mode,
                    true,
                )
                .unwrap();
        }
        let secrets = [TypedSecretEntry::new("vault", "token", "api_token")];
        super::provision_typed(dir.path(), Some("spin.toml"), None, &secrets, true).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn reject_inline_component_tables_rejects_inline_parent() {
        let doc: toml_edit::DocumentMut = "component = { my_app = { source = \"a.wasm\" } }\n"
            .parse()
            .unwrap();
        let err = super::reject_inline_component_tables(&doc, Path::new("spin.toml"))
            .expect_err("inline `component` must be rejected");
        assert!(
            err.contains("standard"),
            "error explains the requirement: {err}"
        );
    }

    #[test]
    fn reject_inline_component_tables_rejects_inline_child() {
        let doc: toml_edit::DocumentMut = "[component]\nmy_app = { source = \"a.wasm\" }\n"
            .parse()
            .unwrap();
        let err = super::reject_inline_component_tables(&doc, Path::new("spin.toml"))
            .expect_err("inline `component.<id>` must be rejected");
        assert!(err.contains("my_app"), "error names the component: {err}");
    }

    #[test]
    fn reject_inline_component_tables_accepts_standard_tables() {
        let doc: toml_edit::DocumentMut =
            "[component.my_app]\nsource = \"a.wasm\"\n".parse().unwrap();
        super::reject_inline_component_tables(&doc, Path::new("spin.toml"))
            .expect("standard component tables are accepted");
    }
    const TEST_CONFIG_ID: &str = "app_config";
    const TEST_SECRET_ID: &str = "default";
    const TEST_COMPONENT_ID: &str = "demo";

    fn write_spin(dir: &Path, contents: &str) -> PathBuf {
        let path = dir.join("spin.toml");
        fs::write(&path, contents).expect("write spin.toml");
        path
    }

    // ---------- provision (dry-run + error path + idempotent skip) ----------

    #[cfg(unix)]
    #[test]
    fn provision_rejects_symlinked_runtime_config() {
        // A symlinked runtime-config.toml could redirect provision's read
        // and writeback off-tree. Refuse it.
        use std::os::unix::fs::symlink;
        let dir = tempdir().expect("tempdir");
        write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        );
        let outside = dir.path().join("outside-runtime-config.toml");
        fs::write(&outside, "# edgezero-provision: v1\n").expect("write outside rc");
        symlink(&outside, dir.path().join("runtime-config.toml")).expect("symlink rc");

        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };
        let err = SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect_err("a symlinked runtime-config.toml must be refused");
        assert!(err.contains("symlink"), "error names the symlink: {err}");
    }

    #[test]
    fn provision_dry_run_does_not_edit_spin_toml() {
        let dir = tempdir().expect("tempdir");
        let original = "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n";
        let path = write_spin(dir.path(), original);
        let kv_ids: Vec<ResolvedStoreId> =
            ResolvedStoreId::from_logicals(&[TEST_KV_ID, TEST_KV_ID_ALT]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };
        let out = SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                true,
            )
            .expect("dry-run succeeds");
        assert_eq!(out.status_lines().len(), 2);
        assert!(out.status_lines()[0].contains("would ensure KV label `sessions`"));
        assert!(out.status_lines()[1].contains("would ensure KV label `cache`"));
        let after = fs::read_to_string(&path).expect("read back");
        assert_eq!(after, original, "dry-run mutated spin.toml");
    }

    #[test]
    fn provision_writes_resolved_platform_label_into_kv_array() {
        // Regression: spin provision used to receive only logical
        // ids and add them verbatim to
        // `[component.X].key_value_stores`. With the platform-name
        // flow, an operator who sets
        // `EDGEZERO__STORES__KV__SESSIONS__NAME=prod_sessions` now
        // sees `prod_sessions` land as the KV label (matching what
        // the runtime opens), with the logical id preserved for
        // human-facing wording.
        let dir = tempdir().expect("tempdir");
        let path = write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        );
        let kv_ids = vec![ResolvedStoreId::new(TEST_KV_ID, "prod_sessions")];
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };
        let out = SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                false,
            )
            .expect("real-run succeeds");
        assert!(
            out.status_lines()[0].contains("`prod_sessions`")
                && out.status_lines()[0].contains("`sessions`"),
            "status line names BOTH the platform label and the logical id: {out:?}"
        );

        let after = fs::read_to_string(&path).expect("read spin.toml");
        assert!(
            after.contains("\"prod_sessions\""),
            "platform label written into spin.toml KV array: {after}"
        );
        assert!(
            !after.contains("\"sessions\""),
            "logical id is NOT written (would shadow the platform binding): {after}"
        );
    }

    #[test]
    fn provision_local_refreshes_sole_component_to_new_selector() {
        // Base `provision --local` with a KV store and a selector that
        // no longer matches the sole component renames it (refresh),
        // rather than erroring, per the spec's rerun-to-refresh flow.
        let dir = tempdir().expect("tempdir");
        write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[[trigger.http]]\nroute = \"/...\"\ncomponent = \"demo\"\n[component.demo]\nsource = \"demo.wasm\"\nkey_value_stores = []\n",
        );
        fs::write(
            dir.path().join("runtime-config.toml"),
            "# edgezero-provision: v1\n",
        )
        .expect("seed runtime-config");
        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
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
            .expect("local provision refresh succeeds");

        let after = fs::read_to_string(dir.path().join("spin.toml")).expect("read");
        let doc: toml_edit::DocumentMut = after.parse().unwrap();
        let components = doc["component"].as_table().expect("component table");
        assert!(
            components.contains_key("worker") && !components.contains_key("demo"),
            "sole component renamed to the new selector: {after}"
        );
        assert_eq!(
            doc["trigger"]["http"]
                .as_array_of_tables()
                .unwrap()
                .get(0)
                .unwrap()["component"]
                .as_str(),
            Some("worker"),
            "trigger repointed to renamed component: {after}"
        );
        // The KV label still landed on the (renamed) component.
        assert!(
            after.contains("sessions"),
            "kv label written to the refreshed component: {after}"
        );
    }

    #[test]
    fn rename_component_preserves_trigger_value_decor() {
        // Renaming the sole component repoints the trigger's `component`
        // value; that edit must keep a trailing inline comment on the
        // line rather than swap the whole item and drop it.
        let input = "spin_manifest_version = 2\n\n\
             [[trigger.http]]\nroute = \"/...\"\n\
             component = \"demo\"  # points at the sole component\n\n\
             [component.demo]\nsource = \"demo.wasm\"\n";
        let mut doc: toml_edit::DocumentMut = input.parse().expect("parse");
        super::rename_component(&mut doc, "demo", "worker", Path::new("spin.toml"))
            .expect("rename");
        let out = doc.to_string();
        assert!(out.contains("component = \"worker\""), "repointed: {out}");
        assert!(out.contains("[component.worker]"), "table renamed: {out}");
        assert!(
            out.contains("# points at the sole component"),
            "inline comment on the trigger component line preserved: {out}"
        );
    }

    #[test]
    fn rename_component_repoints_non_http_trigger_types() {
        // A redis (or any non-http) trigger referencing the old component
        // must be repointed too, or the renamed manifest is invalid.
        let input = "spin_manifest_version = 2\n\n\
             [[trigger.http]]\nroute = \"/...\"\ncomponent = \"demo\"\n\n\
             [[trigger.redis]]\nchannel = \"events\"\ncomponent = \"demo\"\n\n\
             [component.demo]\nsource = \"demo.wasm\"\n";
        let mut doc: toml_edit::DocumentMut = input.parse().expect("parse");
        super::rename_component(&mut doc, "demo", "worker", Path::new("spin.toml"))
            .expect("rename");
        let out = doc.to_string();
        assert!(out.contains("[component.worker]"), "table renamed: {out}");
        assert!(
            !out.contains("component = \"demo\""),
            "no trigger may keep the stale component reference: {out}"
        );
        // Both trigger types now point at the new id.
        assert_eq!(
            out.matches("component = \"worker\"").count(),
            2,
            "both the http AND redis triggers must be repointed: {out}"
        );
    }

    #[test]
    fn rename_component_repoints_inline_trigger_arrays() {
        let trigger = "route = \"/...\", component = \"demo\"";
        for triggers in [
            format!("[[trigger.http]]\n{}\n", trigger.replace(", ", "\n")),
            format!("[trigger]\nhttp = [{{ {trigger} }}]\n"),
            format!("trigger.http = [{{ {trigger} }}]\n"),
            format!("trigger = {{ http = [{{ {trigger} }}] }}\n"),
        ] {
            let input = format!(
                "spin_manifest_version = 2\n{triggers}\n[component.demo]\nsource = \"demo.wasm\"\n"
            );
            let mut doc: toml_edit::DocumentMut = input.parse().expect("parse");
            super::rename_component(&mut doc, "demo", "worker", Path::new("spin.toml"))
                .expect("rename");
            let out: toml::Value = toml::from_str(&doc.to_string()).expect("reparse");
            assert_eq!(
                out["trigger"]["http"][0]["component"].as_str(),
                Some("worker"),
                "{input}"
            );
            assert!(out["component"].get("demo").is_none(), "{input}");
        }
    }

    #[test]
    fn provision_local_refreshes_selector_with_no_kv_config_stores() {
        // Secrets-only / empty config: even with no KV or config stores
        // to append, a changed selector must still refresh the sole
        // component, or provision would succeed and leave a manifest
        // that fails strict validate.
        let dir = tempdir().expect("tempdir");
        write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[[trigger.http]]\nroute = \"/...\"\ncomponent = \"demo\"\n[component.demo]\nsource = \"demo.wasm\"\nkey_value_stores = []\n",
        );
        fs::write(
            dir.path().join("runtime-config.toml"),
            "# edgezero-provision: v1\n",
        )
        .expect("seed runtime-config");
        let stores = ProvisionStores {
            config: &[],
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
            .expect("provision succeeds");
        let after = fs::read_to_string(dir.path().join("spin.toml")).expect("read");
        assert!(
            after.contains("[component.worker]") && !after.contains("[component.demo]"),
            "sole component refreshed to the new selector even with no stores: {after}"
        );
    }

    #[test]
    fn provision_writes_kv_labels_into_resolved_component() {
        let dir = tempdir().expect("tempdir");
        write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        );
        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };
        let out = SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                false,
            )
            .expect("real run succeeds");
        assert_eq!(out.status_lines().len(), 1);
        assert!(
            out.status_lines()[0].contains("added KV label `sessions`"),
            "got: {out:?}"
        );
        assert_eq!(out.entries[0].action, ProvisionAction::Created);
        let after = fs::read_to_string(dir.path().join("spin.toml")).expect("read back");
        assert!(
            after.contains("\"sessions\""),
            "label landed in spin.toml: {after}"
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
        let err = SpinCliAdapter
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
            err.contains("spin.toml"),
            "error names what's missing: {err}"
        );
    }

    #[test]
    fn provision_writes_config_labels_into_kv_array_and_leaves_secrets_manual() {
        // config now lives in Spin KV. Provision writes each
        // `[stores.config].id` into `[component.X].key_value_stores`
        // (same machinery as `[stores.kv]`). Secrets stay manual until
        // we ship native secret support.
        let dir = tempdir().expect("tempdir");
        let path = write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        );
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
        let secret_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_SECRET_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &secret_ids,
        };
        let out = SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                false,
            )
            .expect("config + secrets provision succeeds");
        assert_eq!(out.status_lines().len(), 2);
        assert!(
            out.status_lines()[0].contains("config label")
                && out.status_lines()[0].contains("key_value_stores"),
            "config row reports KV-array write: {out:?}"
        );
        assert!(
            out.status_lines()[1].contains("manual"),
            "secret row still flags manual declaration: {out:?}"
        );

        let after = fs::read_to_string(&path).expect("read spin.toml");
        assert!(
            after.contains(&format!("\"{TEST_CONFIG_ID}\"")),
            "config label landed in spin.toml: {after}"
        );
    }

    #[test]
    fn provision_with_no_declared_stores_says_so() {
        let dir = tempdir().expect("tempdir");
        write_spin(
            dir.path(),
            "spin_manifest_version = 2\n[application]\nname = \"x\"\nversion = \"0\"\n[component.demo]\nsource = \"demo.wasm\"\n",
        );
        let stores = ProvisionStores {
            config: &[],
            kv: &[],
            secrets: &[],
        };
        let out = SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Cloud,
                false,
            )
            .expect("no-store provision is fine");
        assert_eq!(
            out.status_lines(),
            vec!["spin has no declared stores to provision"]
        );
    }

    // ---------- provision_local (Local arm) ----------

    /// Seed BOTH baseline files (spin.toml + runtime-config.toml) at
    /// `dir`, matching the `synthesise_baseline_manifest` output.
    ///
    /// The Spin manifest synthesiser derives its component id from
    /// `<app_name>-adapter-spin` when no explicit component override
    /// is supplied. Tests want the resulting `[component.<id>]`
    /// header to be spelt `<component_id>` verbatim (so lookups by
    /// `TEST_COMPONENT_ID` succeed), so we pass `Some(component_id)`
    /// as the override rather than passing it as `app_name`.
    fn seed_baseline(dir: &Path, component_id: &str) {
        fs::write(
            dir.join("spin.toml"),
            synthesise_spin_toml(
                component_id,
                Some(component_id),
                Path::new("spin.toml"),
                &[],
            ),
        )
        .expect("seed spin.toml");
        fs::write(
            dir.join("runtime-config.toml"),
            synthesise_runtime_config_toml(),
        )
        .expect("seed runtime-config.toml");
    }

    #[test]
    fn spin_local_provision_writes_kv_bindings_and_runtime_config_blocks() {
        let dir = tempdir().expect("tempdir");
        seed_baseline(dir.path(), TEST_COMPONENT_ID);
        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &kv_ids,
            secrets: &[],
        };
        SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");

        let spin_after = fs::read_to_string(dir.path().join("spin.toml")).expect("read spin.toml");
        // Both platform labels (KV + config) land in
        // [component.<id>].key_value_stores.
        assert!(
            spin_after.contains("\"sessions\""),
            "KV label in spin.toml: {spin_after}"
        );
        assert!(
            spin_after.contains("\"app_config\""),
            "config label in spin.toml: {spin_after}"
        );

        let rc_after = fs::read_to_string(dir.path().join("runtime-config.toml"))
            .expect("read runtime-config.toml");
        for label in ["sessions", "app_config"] {
            assert!(
                rc_after.contains(&format!("[key_value_store.{label}]")),
                "runtime-config has [key_value_store.{label}]: {rc_after}"
            );
        }
        assert!(
            rc_after.contains(r#"type = "spin""#),
            "type = \"spin\": {rc_after}"
        );
        assert!(
            rc_after.contains(r#"path = ".spin/sqlite_key_value.db""#),
            "sqlite path: {rc_after}"
        );
    }

    #[test]
    fn spin_local_provision_writes_env_name_lines_for_kv_config_secrets() {
        let dir = tempdir().expect("tempdir");
        seed_baseline(dir.path(), TEST_COMPONENT_ID);
        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
        let secret_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_SECRET_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &kv_ids,
            secrets: &secret_ids,
        };
        SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");

        let env_after = fs::read_to_string(dir.path().join(".env")).expect("read .env");
        assert!(
            env_after.contains("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=app_config"),
            "config __NAME line: {env_after}"
        );
        assert!(
            env_after.contains("EDGEZERO__STORES__KV__SESSIONS__NAME=sessions"),
            "kv __NAME line: {env_after}"
        );
        assert!(
            env_after.contains("EDGEZERO__STORES__SECRETS__DEFAULT__NAME=default"),
            "secret __NAME line: {env_after}"
        );
        assert!(
            env_after.contains("# EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=app_config_staging"),
            "commented config __KEY placeholder: {env_after}"
        );
    }

    #[test]
    fn spin_local_provision_errors_if_spin_toml_absent() {
        let dir = tempdir().expect("tempdir");
        // Do NOT seed spin.toml. runtime-config.toml alone must not
        // paper over the missing spin.toml.
        fs::write(
            dir.path().join("runtime-config.toml"),
            synthesise_runtime_config_toml(),
        )
        .expect("seed runtime-config");

        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };
        let err = SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect_err("missing spin.toml must error");
        assert!(
            err.contains("spin.toml") && err.contains(dir.path().to_str().unwrap()),
            "error names the missing spin.toml path: {err}"
        );
    }

    #[test]
    fn spin_local_provision_errors_if_runtime_config_toml_absent() {
        let dir = tempdir().expect("tempdir");
        // Seed spin.toml but NOT runtime-config.toml. Missing
        // runtime-config next to a present spin.toml is a
        // programmer error worth surfacing (rather than silently
        // re-synthesising an inconsistent tree).
        fs::write(
            dir.path().join("spin.toml"),
            synthesise_spin_toml(
                TEST_COMPONENT_ID,
                Some(TEST_COMPONENT_ID),
                Path::new("spin.toml"),
                &[],
            ),
        )
        .expect("seed spin.toml");

        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };
        let err = SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect_err("missing runtime-config.toml must error");
        assert!(
            err.contains("runtime-config.toml"),
            "error names runtime-config.toml specifically: {err}"
        );
    }

    #[test]
    fn spin_local_provision_errors_when_runtime_config_key_value_store_is_not_a_table() {
        // Regression: if runtime-config.toml declares
        // `key_value_store = "oops"` (a scalar instead of a table),
        // `append_key_value_store_block` used to return `false`
        // silently — the caller then wrote spin.toml with a
        // `key_value_stores = ["sessions"]` binding that pointed at a
        // store label runtime-config.toml never declared. Spin would
        // fail to boot with a confusing lookup error. Now it errors
        // at provision time, matching the "refusing to edit malformed
        // local state" pattern the other adapters use.
        let dir = tempdir().expect("tempdir");
        fs::write(
            dir.path().join("spin.toml"),
            synthesise_spin_toml(
                TEST_COMPONENT_ID,
                Some(TEST_COMPONENT_ID),
                Path::new("spin.toml"),
                &[],
            ),
        )
        .expect("seed spin.toml");
        // Malformed runtime-config.toml: scalar where a table
        // (or absence) is expected.
        fs::write(
            dir.path().join("runtime-config.toml"),
            "# edgezero-provision: v1\nkey_value_store = \"oops\"\n",
        )
        .expect("seed malformed runtime-config.toml");

        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };
        let err = SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect_err("malformed key_value_store must error");
        assert!(
            err.contains("key_value_store") && err.contains("not a table"),
            "error must name the malformed field and its shape: {err}"
        );
        // Sibling `spin.toml` and `.env` must NOT be written on the
        // error path — otherwise we'd corrupt the tree even if we
        // errored.
        let spin_after = fs::read_to_string(dir.path().join("spin.toml")).expect("read spin.toml");
        assert!(
            !spin_after.contains(&format!("\"{TEST_KV_ID}\"")),
            "spin.toml must NOT list the KV binding when provision errored: {spin_after}"
        );
    }

    #[test]
    fn spin_local_provision_resolves_nested_adapter_manifest_path() {
        let dir = tempdir().expect("tempdir");
        let nested = dir.path().join("crates/spin");
        fs::create_dir_all(&nested).expect("mkdir nested");
        seed_baseline(&nested, TEST_COMPONENT_ID);

        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };
        SpinCliAdapter
            .provision(
                dir.path(),
                Some("crates/spin/spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("nested-path local provision succeeds");

        let spin_after = fs::read_to_string(nested.join("spin.toml")).expect("read spin.toml");
        assert!(
            spin_after.contains("\"sessions\""),
            "KV label lands in nested spin.toml: {spin_after}"
        );
        let rc_after =
            fs::read_to_string(nested.join("runtime-config.toml")).expect("read runtime-config");
        assert!(
            rc_after.contains("[key_value_store.sessions]"),
            "stanza lands in nested runtime-config.toml: {rc_after}"
        );
        assert!(
            nested.join(".env").exists(),
            ".env lands next to nested spin.toml"
        );
        assert!(
            !dir.path().join(".env").exists(),
            "root-level .env must NOT be written"
        );
    }

    #[test]
    fn spin_local_provision_dedup_preserves_operator_edited_env_lines() {
        let dir = tempdir().expect("tempdir");
        seed_baseline(dir.path(), TEST_COMPONENT_ID);
        // Operator pre-seeds an uncommented __KEY override.
        fs::write(
            dir.path().join(".env"),
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=operator_override\n",
        )
        .expect("seed .env");

        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");

        let env_after = fs::read_to_string(dir.path().join(".env")).expect("read .env");
        assert!(
            env_after.contains("EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=operator_override"),
            "operator's uncommented __KEY line survives: {env_after}"
        );
        assert!(
            !env_after.contains("# EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY="),
            "commented __KEY placeholder must NOT be re-added: {env_after}"
        );
        // Exactly one line whose normalised key is the __KEY env-var
        // name -- the uncommented operator override wins.
        let key_lines = env_after
            .lines()
            .filter(|line| {
                let after_hash = line.trim_start().strip_prefix('#').unwrap_or(line);
                after_hash
                    .trim_start()
                    .starts_with("EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=")
            })
            .count();
        assert_eq!(
            key_lines, 1,
            "exactly one __KEY line after dedup: {env_after}"
        );
    }

    #[test]
    fn spin_local_provision_env_preserves_operator_name_records() {
        // Re-provision must preserve active, commented, duplicate and quoted records.
        let dir = tempdir().expect("tempdir");
        seed_baseline(dir.path(), TEST_COMPONENT_ID);
        let env_path = dir.path().join(".env");

        // First provision with platform `app_config`.
        let first_ids = vec![ResolvedStoreId::new(TEST_CONFIG_ID, "app_config")];
        SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &ProvisionStores {
                    config: &first_ids,
                    kv: &[],
                    secrets: &[],
                },
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("first local provision succeeds");
        // Operator hand-adds a sibling secret line.
        let first = fs::read_to_string(&env_path).expect("read .env");
        let operator = first.replace("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=app_config", "# EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=disabled\r\nEDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=operator\r\nEDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=duplicate\r\nTOKEN=\"first\r\nEDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=inside secret\r\nlast\"");
        fs::write(&env_path, &operator).unwrap();

        // Reprovision with the platform renamed to `prod_config`.
        let second_ids = vec![ResolvedStoreId::new(TEST_CONFIG_ID, "prod_config")];
        let outcome = SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &ProvisionStores {
                    config: &second_ids,
                    kv: &[],
                    secrets: &[],
                },
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("reprovision succeeds");

        let after = fs::read_to_string(&env_path).expect("read .env");
        assert_eq!(after, operator, "operator bytes must survive unchanged");
        let diagnostics = outcome.status_lines().join("\n");
        for expected in [
            "preserv",
            "APP_CONFIG__NAME",
            "operator",
            "duplicate",
            "prod_config",
        ] {
            assert!(diagnostics.contains(expected), "{diagnostics}");
        }
        assert!(diagnostics.contains(env_path.to_string_lossy().as_ref()));
        assert!(!diagnostics.contains("inside secret"));
        assert!(!diagnostics.contains("disabled"));
    }

    #[test]
    fn spin_local_provision_uses_platform_binding_when_env_overlay_active() {
        // Env-overlay round-trip. Simulates
        //   EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=prod_config
        // via ResolvedStoreId::new(logical, platform). The env-var KEY
        // must still use the LOGICAL id in upper-case (`APP_CONFIG`);
        // the TOML cells + env-var VALUE use the PLATFORM name
        // (`prod_config`) so the runtime opens the store name that
        // spin.toml + runtime-config.toml declare.
        let dir = tempdir().expect("tempdir");
        seed_baseline(dir.path(), TEST_COMPONENT_ID);
        let config_ids = vec![ResolvedStoreId::new(TEST_CONFIG_ID, "prod_config")];
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");

        let spin_after = fs::read_to_string(dir.path().join("spin.toml")).expect("read spin.toml");
        assert!(
            spin_after.contains("\"prod_config\""),
            "spin.toml has platform label prod_config: {spin_after}"
        );
        assert!(
            !spin_after.contains("\"app_config\""),
            "spin.toml must NOT have the logical id app_config: {spin_after}"
        );

        let rc_after = fs::read_to_string(dir.path().join("runtime-config.toml"))
            .expect("read runtime-config");
        assert!(
            rc_after.contains("[key_value_store.prod_config]"),
            "runtime-config has [key_value_store.prod_config]: {rc_after}"
        );
        assert!(
            !rc_after.contains("[key_value_store.app_config]"),
            "runtime-config must NOT have logical-named stanza: {rc_after}"
        );

        let env_after = fs::read_to_string(dir.path().join(".env")).expect("read .env");
        assert!(
            env_after.contains("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=prod_config"),
            "env-var key uses LOGICAL uppercase, value uses PLATFORM: {env_after}"
        );
        assert!(
            !env_after.contains("EDGEZERO__STORES__CONFIG__PROD_CONFIG__NAME="),
            "platform name must NOT leak into the env-var key: {env_after}"
        );
    }

    // ---------- provision_typed ----------

    #[test]
    fn spin_provision_typed_writes_lowercased_variables_and_uppercased_env() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("spin.toml"),
            synthesise_spin_toml(
                TEST_COMPONENT_ID,
                Some(TEST_COMPONENT_ID),
                Path::new("spin.toml"),
                &[],
            ),
        )
        .unwrap();

        let entries = [TypedSecretEntry::new(
            "default",
            "API_TOKEN",
            "Demo_API_TOKEN",
        )];
        SpinCliAdapter
            .provision_typed(
                dir.path(),
                Some("spin.toml"),
                None,
                &entries,
                ProvisionMode::Local,
                false,
            )
            .expect("provision_typed local ok");

        let spin_after = fs::read_to_string(dir.path().join("spin.toml")).unwrap();
        assert!(
            !spin_after.contains("default = \"\""),
            "a fresh secret variable must be required: {spin_after}"
        );
        assert!(
            spin_after.contains("[variables]"),
            "root [variables] header: {spin_after}"
        );
        let parsed: toml::Value = toml::from_str(&spin_after).unwrap();
        let variable = &parsed["variables"]["demo_api_token"];
        assert_eq!(
            variable.get("required").and_then(toml::Value::as_bool),
            Some(true),
            "Spin requires an explicit required flag when no default is present"
        );
        assert_eq!(variable["secret"].as_bool(), Some(true));
        assert!(variable.get("default").is_none());
        assert!(
            spin_after.contains("[component.demo.variables]"),
            "component variables header: {spin_after}"
        );
        assert!(
            spin_after.contains(r#"demo_api_token = "{{ demo_api_token }}""#),
            "component-level template placeholder: {spin_after}"
        );

        let env_after = fs::read_to_string(dir.path().join(".env")).unwrap();
        assert!(
            env_after
                .lines()
                .any(|line| line == "# SPIN_VARIABLE_DEMO_API_TOKEN="),
            "SPIN_VARIABLE_<UPPER>= placeholder line: {env_after}"
        );
    }

    #[test]
    fn direct_typed_provision_rejects_invalid_variables_without_mutation() {
        for key in ["foo__bar", "token_2", "foo_"] {
            let dir = tempdir().unwrap();
            seed_baseline(dir.path(), TEST_COMPONENT_ID);
            let manifest = dir.path().join("spin.toml");
            let original = fs::read(&manifest).unwrap();
            let env = dir.path().join(".env");
            fs::write(&env, "# operator data\r\nTOKEN=keep\r\n").unwrap();
            let error = SpinCliAdapter
                .provision_typed(
                    dir.path(),
                    Some("spin.toml"),
                    None,
                    &[TypedSecretEntry::new("default", "credential", key)],
                    ProvisionMode::Local,
                    false,
                )
                .unwrap_err();
            assert!(error.contains("credential") && error.contains("redacted"));
            assert!(!error.contains(key));
            assert_eq!(fs::read(&manifest).unwrap(), original);
            assert_eq!(
                fs::read_to_string(&env).unwrap(),
                "# operator data\r\nTOKEN=keep\r\n"
            );
        }
    }

    #[test]
    fn spin_provision_typed_uses_explicit_component_selector() {
        let dir = tempdir().unwrap();
        // Synthesise with component_selector = "worker" so the
        // [component.worker] table exists.
        fs::write(
            dir.path().join("spin.toml"),
            synthesise_spin_toml("demo", Some("worker"), Path::new("spin.toml"), &[]),
        )
        .unwrap();

        let entries = [TypedSecretEntry::new("default", "API_TOKEN", "demo_token")];
        SpinCliAdapter
            .provision_typed(
                dir.path(),
                Some("spin.toml"),
                Some("worker"),
                &entries,
                ProvisionMode::Local,
                false,
            )
            .expect("provision_typed with selector ok");

        let spin_after = fs::read_to_string(dir.path().join("spin.toml")).unwrap();
        assert!(
            spin_after.contains("[component.worker.variables]"),
            "selector target receives placeholder: {spin_after}"
        );
        assert!(
            !spin_after.contains("[component.demo.variables]"),
            "non-selected component id must NOT receive placeholder: {spin_after}"
        );
    }

    #[test]
    fn spin_provision_typed_errors_when_component_ambiguous_and_no_selector() {
        let dir = tempdir().unwrap();
        // Multi-component spin.toml with NO selector.
        fs::write(
            dir.path().join("spin.toml"),
            "spin_manifest_version = 2\n\
             [application]\nname = \"x\"\nversion = \"0\"\n\
             [component.foo]\nsource = \"foo.wasm\"\n\
             [component.bar]\nsource = \"bar.wasm\"\n",
        )
        .unwrap();

        let entries = [TypedSecretEntry::new("default", "API_TOKEN", "demo_token")];
        let err = SpinCliAdapter
            .provision_typed(
                dir.path(),
                Some("spin.toml"),
                None,
                &entries,
                ProvisionMode::Local,
                false,
            )
            .expect_err("ambiguous component must error");
        assert!(
            err.contains("foo")
                && err.contains("bar")
                && err.contains("[adapters.spin.adapter].component"),
            "error names available component ids AND the config knob: {err}"
        );
    }

    #[test]
    fn spin_provision_typed_refreshes_sole_component_to_new_selector() {
        // Single-component spin.toml + a selector that doesn't match:
        // the operator changed `[adapters.spin.adapter].component` out
        // of phase, so re-running provision refreshes (renames) the
        // sole component to the new selector rather than erroring.
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("spin.toml"),
            synthesise_spin_toml(
                TEST_COMPONENT_ID,
                Some(TEST_COMPONENT_ID),
                Path::new("spin.toml"),
                &[],
            ),
        )
        .unwrap();

        let entries = [TypedSecretEntry::new("default", "API_TOKEN", "demo_token")];
        SpinCliAdapter
            .provision_typed(
                dir.path(),
                Some("spin.toml"),
                Some("worker"),
                &entries,
                ProvisionMode::Local,
                false,
            )
            .expect("single-component refresh must succeed");

        let after = fs::read_to_string(dir.path().join("spin.toml")).unwrap();
        let doc: toml_edit::DocumentMut = after.parse().unwrap();
        let components = doc["component"].as_table().expect("component table");
        assert!(
            components.contains_key("worker") && !components.contains_key(TEST_COMPONENT_ID),
            "sole component renamed to the new selector: {after}"
        );
        // The trigger must repoint at the renamed component, else Spin's
        // loader rejects the manifest.
        let trigger = doc["trigger"]["http"]
            .as_array_of_tables()
            .expect("trigger.http");
        assert_eq!(
            trigger.get(0).unwrap()["component"].as_str(),
            Some("worker"),
            "trigger repointed to the renamed component: {after}"
        );
    }

    #[test]
    fn spin_provision_typed_cloud_mode_is_a_no_op() {
        let dir = tempdir().unwrap();
        // Do NOT seed spin.toml — cloud mode must return an empty
        // outcome WITHOUT touching the filesystem.
        let entries = [TypedSecretEntry::new("default", "API_TOKEN", "demo_token")];
        let out = SpinCliAdapter
            .provision_typed(
                dir.path(),
                Some("spin.toml"),
                None,
                &entries,
                ProvisionMode::Cloud,
                false,
            )
            .expect("cloud mode no-op ok");
        assert!(
            out.status_lines().is_empty(),
            "cloud mode emits no status lines: {:?}",
            out.status_lines()
        );
        assert!(
            out.deployed.is_none(),
            "cloud mode carries no deployed state"
        );
        assert!(
            !dir.path().join("spin.toml").exists(),
            "cloud mode must NOT create spin.toml"
        );
        assert!(
            !dir.path().join(".env").exists(),
            "cloud mode must NOT create .env"
        );
    }

    #[test]
    fn spin_provision_typed_deduplicates_matching_variable() {
        let dir = tempdir().unwrap();
        // Operator has customised `default = "custom-fallback"` — a
        // repeat provision_typed must NOT clobber it.
        fs::write(
            dir.path().join("spin.toml"),
            "spin_manifest_version = 2\n\
             [application]\nname = \"demo\"\nversion = \"0\"\n\
             [[trigger.http]]\nroute = \"/...\"\ncomponent = \"demo\"\n\
             [component.demo]\nsource = \"demo.wasm\"\n\
             [variables]\ndemo_api_token = { default = \"custom-fallback\", secret = true }\n",
        )
        .unwrap();

        let entries = [TypedSecretEntry::new(
            "default",
            "API_TOKEN",
            "demo_api_token",
        )];
        SpinCliAdapter
            .provision_typed(
                dir.path(),
                Some("spin.toml"),
                None,
                &entries,
                ProvisionMode::Local,
                false,
            )
            .expect("idempotent provision_typed ok");

        let spin_after = fs::read_to_string(dir.path().join("spin.toml")).unwrap();
        assert!(
            spin_after.contains(r#"default = "custom-fallback""#),
            "operator's custom `default` value preserved: {spin_after}"
        );
    }

    #[test]
    fn spin_provision_typed_errors_if_spin_toml_absent() {
        let dir = tempdir().unwrap();
        // Do NOT seed spin.toml. Local mode must error naming the
        // missing baseline (the CLI bootstrap should have
        // written it).
        let entries = [TypedSecretEntry::new("default", "API_TOKEN", "demo_token")];
        let err = SpinCliAdapter
            .provision_typed(
                dir.path(),
                Some("spin.toml"),
                None,
                &entries,
                ProvisionMode::Local,
                false,
            )
            .expect_err("missing spin.toml must error");
        assert!(
            err.contains("spin.toml") && err.contains(dir.path().to_str().unwrap()),
            "error names the missing spin.toml path: {err}"
        );
    }

    // ---------- provision_local contract suite ----------
    //
    // Eight tests locking the local-mode provision contract:
    // four common tests shared with sibling adapters (first-run
    // shape, byte-identical re-provision, operator-edit
    // survival, no cloud calls) plus four Spin-specific
    // env-label alignment tests (spec §"Per-adapter test
    // contract" item 4) that guarantee Spin's three-file
    // cross-references (`.env`, `runtime-config.toml`,
    // `spin.toml`) can never drift. If any of the three sets
    // diverges, the Spin runtime lookup fails at boot with
    // "unknown key_value_stores label X".

    use super::super::env_mutation_guard;
    use std::collections::BTreeSet;

    /// Shell-script shim named `spin` that fails loudly if ever
    /// invoked. The Spin local-mode provision path is pure file
    /// editing — no shell-out — so this fake must never fire.
    /// `zero_cloud_calls` prepends the shim's directory to PATH
    /// and asserts provision still returns Ok.
    #[cfg(unix)]
    fn fake_spin_panicking() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("spin");
        fs::write(
            &script,
            "#!/usr/bin/env bash\necho 'spin was called during local provision' >&2\nexit 42\n",
        )
        .expect("write fake spin");
        let mut perms = fs::metadata(&script).expect("stat").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).expect("chmod");
        dir
    }

    /// Extract `EDGEZERO__STORES__*__NAME=<value>` values from
    /// `.env` into a set. Commented lines are skipped so the
    /// commented `__KEY` placeholders don't inflate the set.
    fn extract_env_names(env_content: &str) -> BTreeSet<String> {
        env_content
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .filter_map(|line| line.split_once('='))
            .filter(|(key, _)| key.contains("__NAME"))
            .map(|(_, val)| val.trim().to_owned())
            .collect()
    }

    /// Extract `[key_value_store.<name>]` block names from
    /// `runtime-config.toml` into a set.
    fn extract_runtime_config_store_names(doc: &toml_edit::DocumentMut) -> BTreeSet<String> {
        doc.get("key_value_store")
            .and_then(toml_edit::Item::as_table)
            .map_or_default(|tbl| tbl.iter().map(|(key, _)| key.to_owned()).collect())
    }

    /// Extract `[component.<id>].key_value_stores = [...]`
    /// array entries from `spin.toml` into a set.
    fn extract_spin_component_bindings(
        doc: &toml_edit::DocumentMut,
        component_id: &str,
    ) -> BTreeSet<String> {
        doc.get("component")
            .and_then(|item| item.get(component_id))
            .and_then(|item| item.get("key_value_stores"))
            .and_then(toml_edit::Item::as_array)
            .map_or_default(|arr| {
                arr.iter()
                    .filter_map(toml_edit::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
    }

    /// Run `SpinCliAdapter::provision(Local, dry_run=false)`
    /// with the given kv / config / secrets logical ids
    /// (platform names default to the logical ids).
    fn run_local_provision(dir: &Path, kv: &[&str], config: &[&str], secrets: &[&str]) {
        let kv_ids = ResolvedStoreId::from_logicals(kv);
        let config_ids = ResolvedStoreId::from_logicals(config);
        let secret_ids = ResolvedStoreId::from_logicals(secrets);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &kv_ids,
            secrets: &secret_ids,
        };
        SpinCliAdapter
            .provision(
                dir,
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");
    }

    // ---- Common tests (shared shape with sibling adapters) ----

    #[test]
    fn provision_local_first_run_writes_expected_files() {
        let dir = tempdir().expect("tempdir");
        seed_baseline(dir.path(), TEST_COMPONENT_ID);
        run_local_provision(dir.path(), &[TEST_KV_ID], &[TEST_CONFIG_ID], &[]);

        let spin_path = dir.path().join("spin.toml");
        let rc_path = dir.path().join("runtime-config.toml");
        let env_path = dir.path().join(".env");
        assert!(spin_path.exists(), "spin.toml must exist");
        assert!(rc_path.exists(), "runtime-config.toml must exist");
        assert!(env_path.exists(), ".env must exist");

        let spin_after = fs::read_to_string(&spin_path).unwrap();
        let rc_after = fs::read_to_string(&rc_path).unwrap();
        let env_after = fs::read_to_string(&env_path).unwrap();

        for (label, content) in [
            ("spin.toml", &spin_after),
            ("runtime-config.toml", &rc_after),
            (".env", &env_after),
        ] {
            assert!(
                content.starts_with("# edgezero-provision: v1"),
                "{label} must start with schema header: {content}"
            );
        }

        // spin.toml has both labels in [component.demo].key_value_stores.
        let spin_doc: toml_edit::DocumentMut = spin_after.parse().unwrap();
        let bindings = extract_spin_component_bindings(&spin_doc, TEST_COMPONENT_ID);
        let expected: BTreeSet<String> = [TEST_KV_ID, TEST_CONFIG_ID]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(bindings, expected, "spin.toml component bindings");

        // runtime-config.toml has [key_value_store.<label>] blocks
        // with the Spin SQLite backend defaults.
        for label in [TEST_KV_ID, TEST_CONFIG_ID] {
            assert!(
                rc_after.contains(&format!("[key_value_store.{label}]")),
                "runtime-config missing stanza for {label}: {rc_after}"
            );
        }
        assert!(
            rc_after.contains(r#"type = "spin""#),
            r#"runtime-config missing type = "spin": {rc_after}"#
        );
        assert!(
            rc_after.contains(r#"path = ".spin/sqlite_key_value.db""#),
            "runtime-config missing default SQLite path: {rc_after}"
        );

        // .env has the __NAME lines for both kinds.
        assert!(
            env_after.contains("EDGEZERO__STORES__KV__SESSIONS__NAME=sessions"),
            "KV __NAME line: {env_after}"
        );
        assert!(
            env_after.contains("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=app_config"),
            "config __NAME line: {env_after}"
        );
    }

    #[test]
    fn provision_local_re_provision_is_byte_identical() {
        let dir = tempdir().expect("tempdir");
        seed_baseline(dir.path(), TEST_COMPONENT_ID);
        run_local_provision(dir.path(), &[TEST_KV_ID], &[TEST_CONFIG_ID], &[]);
        let spin_first = fs::read(dir.path().join("spin.toml")).unwrap();
        let rc_first = fs::read(dir.path().join("runtime-config.toml")).unwrap();
        let env_first = fs::read(dir.path().join(".env")).unwrap();

        run_local_provision(dir.path(), &[TEST_KV_ID], &[TEST_CONFIG_ID], &[]);
        let spin_second = fs::read(dir.path().join("spin.toml")).unwrap();
        let rc_second = fs::read(dir.path().join("runtime-config.toml")).unwrap();
        let env_second = fs::read(dir.path().join(".env")).unwrap();

        assert_eq!(spin_first, spin_second, "spin.toml byte-identical");
        assert_eq!(rc_first, rc_second, "runtime-config.toml byte-identical");
        assert_eq!(env_first, env_second, ".env byte-identical");
    }

    /// Re-provision preserves the operator's filled-in secret and its mapping.
    #[test]
    fn provision_typed_local_re_run_preserves_operator_spin_variable_value() {
        // Operator installs a real secret value into a
        // `SPIN_VARIABLE_<UPPER>=…` line; a subsequent
        // provision_typed run must NOT clobber it. Key-normalised
        // dedup in append_lines_dedup_with_header collapses the
        // empty placeholder against the operator's value so the
        // operator edit survives byte-for-byte.
        let dir = tempdir().expect("tempdir");
        fs::write(
            dir.path().join("spin.toml"),
            synthesise_spin_toml(
                TEST_COMPONENT_ID,
                Some(TEST_COMPONENT_ID),
                Path::new("spin.toml"),
                &[],
            ),
        )
        .unwrap();

        let entries = [TypedSecretEntry::new(
            "default",
            "API_TOKEN",
            "demo_api_token",
        )];
        SpinCliAdapter
            .provision_typed(
                dir.path(),
                Some("spin.toml"),
                None,
                &entries,
                ProvisionMode::Local,
                false,
            )
            .unwrap();

        let env_path = dir.path().join(".env");
        let after_first = fs::read_to_string(&env_path).unwrap();
        assert!(
            after_first
                .lines()
                .any(|line| line == "# SPIN_VARIABLE_DEMO_API_TOKEN="),
            "first provision emits the empty SPIN_VARIABLE_ placeholder: {after_first}"
        );

        // Operator uncomments-value: fills in the real value.
        let operator_edited = after_first.replace(
            "# SPIN_VARIABLE_DEMO_API_TOKEN=",
            "SPIN_VARIABLE_DEMO_API_TOKEN=real_secret_value",
        );
        fs::write(&env_path, &operator_edited).unwrap();

        SpinCliAdapter
            .provision_typed(
                dir.path(),
                Some("spin.toml"),
                None,
                &entries,
                ProvisionMode::Local,
                false,
            )
            .unwrap();

        let after_second = fs::read_to_string(&env_path).unwrap();
        assert!(
            after_second.contains("SPIN_VARIABLE_DEMO_API_TOKEN=real_secret_value"),
            "operator value survives re-provision: {after_second}"
        );
        assert!(
            !after_second
                .lines()
                .any(|line| line == "SPIN_VARIABLE_DEMO_API_TOKEN="),
            "empty placeholder must NOT be re-added: {after_second}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn provision_local_zero_cloud_calls() {
        // Local mode is pure file editing. A fake `spin` on
        // PATH that panics on invocation must never fire — if
        // it did, the exit-42 would surface via subprocess
        // status or file-side effects (there are none).
        let _lock = env_mutation_guard().lock().expect("guard");
        let fake = fake_spin_panicking();
        let _path = PathPrepend::new(fake.path());

        let dir = tempdir().expect("tempdir");
        seed_baseline(dir.path(), TEST_COMPONENT_ID);
        run_local_provision(
            dir.path(),
            &[TEST_KV_ID],
            &[TEST_CONFIG_ID],
            &[TEST_SECRET_ID],
        );

        // Success is the assertion — provision returned Ok
        // (no shell-out to the panicking shim happened).
        assert!(dir.path().join("spin.toml").exists());
        assert!(dir.path().join("runtime-config.toml").exists());
        assert!(dir.path().join(".env").exists());
    }

    #[test]
    fn synthesised_spin_toml_honors_renamed_adapter_crate() {
        // A project with
        // `[adapters.spin.adapter].manifest = "crates/spin-server/spin.toml"`
        // + `[package].name = "spin-server"` in
        // `crates/spin-server/Cargo.toml` ended up with
        // `source = ".../demo_app_adapter_spin.wasm"` on clean-clone
        // provision because the synth ignored the adjacent
        // Cargo.toml. This test pins the fix: the synthesiser must
        // read `crates/<x>/Cargo.toml` `[package].name` and thread
        // it into both the component id and the underscored wasm
        // source path.
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        let crate_dir = root.join("crates/spin-server");
        fs::create_dir_all(&crate_dir).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"spin-server\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let outcome = SpinCliAdapter
            .synthesise_baseline_manifest(
                root,
                Some("crates/spin-server/spin.toml"),
                Some("crates/spin-server"),
                None,
                "demo-app",
                None,
                &[],
            )
            .expect("baseline synthesis succeeds for renamed crate");

        // Locate the spin.toml entry (order stable but assert by rel path).
        let (spin_rel, spin_body) = outcome
            .iter()
            .find(|(rel, _)| rel.ends_with("spin.toml"))
            .expect("spin.toml in outcome");
        assert_eq!(spin_rel, &PathBuf::from("crates/spin-server/spin.toml"));

        assert!(
            spin_body.contains(r#"name = "spin-server""#),
            "[application].name must match the renamed adapter crate: {spin_body}"
        );
        assert!(
            spin_body.contains(r#"component = "spin-server""#),
            "trigger component id must match the renamed adapter crate: {spin_body}"
        );
        assert!(
            spin_body.contains("source = \"../../target/wasm32-wasip2/release/spin_server.wasm\""),
            "wasm source path must underscore the renamed crate name (spin_server.wasm) — got: {spin_body}"
        );
        assert!(
            !spin_body.contains("demo_app_adapter_spin.wasm"),
            "wasm source MUST NOT fall back to the scaffold convention when a real Cargo.toml is present: {spin_body}"
        );
    }

    #[test]
    fn synthesised_spin_toml_honors_renamed_adapter_crate_with_nested_manifest() {
        // the adapter manifest may live at
        // a nested path (`crates/spin-server/config/spin.toml`) with
        // the Cargo.toml at the crate root one level up. The
        // synthesiser must walk from the manifest parent up to find
        // the crate's Cargo.toml before it can name the wasm
        // artifact correctly.
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        let crate_dir = root.join("crates/spin-server");
        fs::create_dir_all(crate_dir.join("config")).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"spin-server\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let outcome = SpinCliAdapter
            .synthesise_baseline_manifest(
                root,
                Some("crates/spin-server/config/spin.toml"),
                Some("crates/spin-server"),
                None,
                "demo-app",
                None,
                &[],
            )
            .expect("baseline synthesis succeeds for nested manifest");
        let (spin_rel, spin_body) = outcome
            .iter()
            .find(|(rel, _)| rel.ends_with("spin.toml"))
            .expect("spin.toml in outcome");
        assert_eq!(
            spin_rel,
            &PathBuf::from("crates/spin-server/config/spin.toml")
        );
        assert!(
            spin_body.contains(r#"name = "spin-server""#),
            "nested manifest must walk up to `crates/spin-server/Cargo.toml`: {spin_body}"
        );
        assert!(
            spin_body.contains("/release/spin_server.wasm"),
            "wasm basename must underscore the crate name (spin_server) even with a nested manifest: {spin_body}"
        );
        // Regression: the pre-fix
        // synthesiser hard-coded `../../target/...`, correct for a
        // 2-deep scaffold-convention manifest but WRONG for the
        // nested layout — it would resolve to `crates/target/...`
        // instead of the workspace's `target/...`. The full
        // 3-deep prefix (`../../../target/...`) is required.
        assert!(
            spin_body
                .contains("source = \"../../../target/wasm32-wasip2/release/spin_server.wasm\""),
            "nested manifest MUST prepend three `..` levels to reach the workspace `target/` dir: {spin_body}"
        );
    }

    #[test]
    fn synthesised_spin_toml_component_selector_does_not_leak_into_wasm_basename() {
        // `[adapters.spin.adapter].component`
        // is a Spin runtime selector, NOT the Cargo package name.
        // With `[package].name = "spin-server"` and
        // `[adapters.spin.adapter].component = "worker"`, the
        // synthesiser MUST emit `source = ".../spin_server.wasm"`
        // (the artifact Cargo actually builds), NOT
        // `source = ".../worker.wasm"`.
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        let crate_dir = root.join("crates/spin-server");
        fs::create_dir_all(&crate_dir).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"spin-server\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let outcome = SpinCliAdapter
            .synthesise_baseline_manifest(
                root,
                Some("crates/spin-server/spin.toml"),
                Some("crates/spin-server"),
                None,
                "demo-app",
                None,
                &[],
            )
            .expect("baseline synthesis succeeds");
        let (_, spin_body) = outcome
            .iter()
            .find(|(rel, _)| rel.ends_with("spin.toml"))
            .expect("spin.toml in outcome");

        // Re-synthesise with a component override to verify the
        // component selector reroutes the trigger + section
        // headers but NOT the wasm artifact basename.
        let outcome2 = SpinCliAdapter
            .synthesise_baseline_manifest(
                root,
                Some("crates/spin-server/spin.toml"),
                Some("crates/spin-server"),
                Some("worker"),
                "demo-app",
                None,
                &[],
            )
            .expect("baseline synthesis with component selector succeeds");
        let (_, spin_body2) = outcome2
            .iter()
            .find(|(rel, _)| rel.ends_with("spin.toml"))
            .expect("spin.toml in outcome");

        // Baseline: no component selector → both point at crate name.
        assert!(spin_body.contains(r#"component = "spin-server""#));
        assert!(spin_body.contains("/release/spin_server.wasm"));

        // With component selector: trigger + [component.<id>] key
        // switch to "worker"; wasm basename stays "spin_server".
        assert!(
            spin_body2.contains(r#"component = "worker""#),
            "trigger.component tracks the operator selector: {spin_body2}"
        );
        assert!(
            spin_body2.contains("[component.worker]"),
            "component table key tracks the selector: {spin_body2}"
        );
        assert!(
            spin_body2.contains("/release/spin_server.wasm"),
            "wasm basename tracks the Cargo package (spin_server), NOT the component selector (worker): {spin_body2}"
        );
        assert!(
            !spin_body2.contains("worker.wasm"),
            "wasm path MUST NOT use the component selector as its filename: {spin_body2}"
        );
        // [application].name also stays crate-anchored regardless
        // of what the component selector is.
        assert!(spin_body2.contains(r#"name = "spin-server""#));
    }

    // ---- Spin-specific env-label alignment tests ----

    #[test]
    fn provision_local_writes_expected_env_lines() {
        let dir = tempdir().expect("tempdir");
        seed_baseline(dir.path(), TEST_COMPONENT_ID);
        run_local_provision(
            dir.path(),
            &[TEST_KV_ID],
            &[TEST_CONFIG_ID],
            &[TEST_SECRET_ID],
        );
        let env_after = fs::read_to_string(dir.path().join(".env")).unwrap();
        for expected in [
            "EDGEZERO__STORES__KV__SESSIONS__NAME=sessions",
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=app_config",
            "EDGEZERO__STORES__SECRETS__DEFAULT__NAME=default",
        ] {
            assert!(
                env_after.contains(expected),
                "missing expected line `{expected}`: {env_after}"
            );
        }
    }

    /// THE contract: `.env` __NAME values, runtime-config
    /// store names, and spin.toml component bindings MUST
    /// reference the exact same set of labels. If any of the
    /// three sets diverges, the Spin runtime lookup fails at
    /// boot with "unknown `key_value_stores` label X".
    ///
    /// Only KV + config are declared here — secrets land in
    /// `.env` only (no runtime-config stanza, no spin.toml
    /// binding), so including them would break set equality
    /// by construction.
    #[test]
    fn provision_local_labels_line_up() {
        let dir = tempdir().expect("tempdir");
        seed_baseline(dir.path(), TEST_COMPONENT_ID);
        run_local_provision(
            dir.path(),
            &[TEST_KV_ID, TEST_KV_ID_ALT],
            &[TEST_CONFIG_ID],
            &[],
        );

        let env_after = fs::read_to_string(dir.path().join(".env")).unwrap();
        let rc_after = fs::read_to_string(dir.path().join("runtime-config.toml")).unwrap();
        let spin_after = fs::read_to_string(dir.path().join("spin.toml")).unwrap();
        let rc_doc: toml_edit::DocumentMut = rc_after.parse().unwrap();
        let spin_doc: toml_edit::DocumentMut = spin_after.parse().unwrap();

        let env_names = extract_env_names(&env_after);
        let runtime_config_stores = extract_runtime_config_store_names(&rc_doc);
        let spin_bindings = extract_spin_component_bindings(&spin_doc, TEST_COMPONENT_ID);

        let expected: BTreeSet<String> = [TEST_KV_ID, TEST_KV_ID_ALT, TEST_CONFIG_ID]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(env_names, expected, ".env __NAME values: {env_after}");
        assert_eq!(
            runtime_config_stores, expected,
            "runtime-config stores: {rc_after}"
        );
        assert_eq!(
            spin_bindings, expected,
            "spin.toml component bindings: {spin_after}"
        );
        // The load-bearing set-equality assertion: any drift
        // between the three files means the runtime lookup
        // fails at boot.
        assert_eq!(env_names, runtime_config_stores);
        assert_eq!(runtime_config_stores, spin_bindings);
    }

    #[test]
    fn provision_local_env_overlay_round_trips() {
        // Simulate the CLI's env-overlay resolution: the
        // process env carries the __NAME override AND the
        // constructed ResolvedStoreId reflects the resolved
        // platform binding the CLI would compute. The env
        // var itself does not drive the adapter code (which
        // consumes ProvisionStores) — the guard is there
        // because the process env is shared with parallel
        // test threads.
        let _lock = env_mutation_guard().lock().expect("guard");
        let _var = EnvOverride::set("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME", "prod_config");

        let dir = tempdir().expect("tempdir");
        seed_baseline(dir.path(), TEST_COMPONENT_ID);
        let config_ids = vec![ResolvedStoreId::new(TEST_CONFIG_ID, "prod_config")];
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        SpinCliAdapter
            .provision(
                dir.path(),
                Some("spin.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("provision with overlay ok");

        let env_after = fs::read_to_string(dir.path().join(".env")).unwrap();
        let rc_after = fs::read_to_string(dir.path().join("runtime-config.toml")).unwrap();
        let spin_after = fs::read_to_string(dir.path().join("spin.toml")).unwrap();
        let rc_doc: toml_edit::DocumentMut = rc_after.parse().unwrap();
        let spin_doc: toml_edit::DocumentMut = spin_after.parse().unwrap();

        let env_names = extract_env_names(&env_after);
        let runtime_config_stores = extract_runtime_config_store_names(&rc_doc);
        let spin_bindings = extract_spin_component_bindings(&spin_doc, TEST_COMPONENT_ID);

        let expected: BTreeSet<String> = ["prod_config".to_owned()].into_iter().collect();
        assert_eq!(env_names, expected, ".env carries prod_config: {env_after}");
        assert_eq!(runtime_config_stores, expected, "runtime-config stores");
        assert_eq!(spin_bindings, expected, "spin.toml bindings");
        assert_eq!(env_names, runtime_config_stores);
        assert_eq!(runtime_config_stores, spin_bindings);
    }

    #[test]
    fn re_provision_preserves_operator_uncommented_override() {
        // Dedup contract: first provision writes a
        // commented `# EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=<logical>_staging`
        // placeholder. Operator uncomments AND changes the value.
        // Re-run provision must:
        //   1. leave the operator line byte-for-byte,
        //   2. NOT re-add the commented placeholder (key-normalised
        //      dedup: commented and uncommented forms collapse).
        let dir = tempdir().expect("tempdir");
        seed_baseline(dir.path(), TEST_COMPONENT_ID);
        run_local_provision(dir.path(), &[], &[TEST_CONFIG_ID], &[]);

        let env_path = dir.path().join(".env");
        let after_first = fs::read_to_string(&env_path).unwrap();
        let placeholder = "# EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=app_config_staging";
        assert!(
            after_first.contains(placeholder),
            "first provision writes the commented placeholder: {after_first}"
        );

        // Operator uncomments AND edits.
        let operator_line = "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=my_custom_override";
        let operator_edited = after_first.replace(placeholder, operator_line);
        fs::write(&env_path, &operator_edited).unwrap();

        run_local_provision(dir.path(), &[], &[TEST_CONFIG_ID], &[]);

        let after_second = fs::read_to_string(&env_path).unwrap();
        assert!(
            after_second.contains(operator_line),
            "operator uncommented + edited __KEY line preserved: {after_second}"
        );
        assert!(
            !after_second.contains(placeholder),
            "commented placeholder must NOT be re-added: {after_second}"
        );

        // Exactly one line whose normalised key is the __KEY
        // env var — the uncommented operator override wins,
        // proving key-normalised dedup collapses the two forms.
        let key_lines = after_second
            .lines()
            .filter(|line| {
                let after_hash = line.trim_start().strip_prefix('#').unwrap_or(line);
                after_hash
                    .trim_start()
                    .starts_with("EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=")
            })
            .count();
        assert_eq!(
            key_lines, 1,
            "exactly one __KEY line after dedup: {after_second}"
        );
    }
}
