use edgezero_adapter::env_records::encode_value;
use edgezero_core::manifest::CLOUDFLARE_KV_SHARDS as SHARD_BINDING;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use edgezero_adapter::cli_support::{ManifestLock, atomically_replace_file};
use edgezero_adapter::env_file::{
    EDGEZERO_PROVISION_HEADER, append_lines_dedup_with_header, preserved_name_conflicts,
};
use edgezero_adapter::registry::{AdapterDeployedState, ProvisionOutcome, ProvisionStores};

use super::provision_cloud::is_real_namespace_id;

/// Durable Object class name backing Cloudflare record-capable KV stores.
pub(super) const RECORD_SHARD_CLASS_NAME: &str = "EdgeZeroRecordShard";

/// Wrangler SQLite migration tag for [`RECORD_SHARD_CLASS_NAME`].
const RECORD_MIGRATION_TAG: &str = "edgezero-records-v1";

/// If `path` already declares a `[[kv_namespaces]]` entry with
/// `binding = binding` AND its `id` looks like a real Cloudflare
/// namespace id, return that id. Returns `Ok(None)` if the binding
/// is absent OR present with a placeholder id (so provision can
/// treat both cases as "needs (re-)create"). A failure to read /
/// parse the file is a hard error -- provision needs an authoritative
/// answer.
pub(super) fn existing_real_namespace_id(
    path: &Path,
    binding: &str,
) -> Result<Option<String>, String> {
    let Some(existing) = read_namespace_id(path, binding)? else {
        return Ok(None);
    };
    if is_real_namespace_id(&existing) {
        Ok(Some(existing))
    } else {
        Ok(None)
    }
}

/// Internal: look up `binding`'s `id` in `wrangler.toml` without
/// the "did you run provision?" error path that `find_namespace_id`
/// adds. Missing file -> `Ok(None)`. Returns the raw id whether or
/// not it looks like a real Cloudflare id.
///
/// Errors loudly if `kv_namespaces` exists but is neither an
/// array-of-tables nor an inline-array (e.g. the operator typed
/// `kv_namespaces = "oops"`). Silently returning `None` there
/// surfaces downstream as "did you run provision?" -- misleading,
/// because the actual problem is a malformed manifest.
pub(super) fn read_namespace_id(path: &Path, binding: &str) -> Result<Option<String>, String> {
    read_namespace_field(path, binding, "id")
}

pub(super) fn read_preview_namespace_id(
    path: &Path,
    binding: &str,
) -> Result<Option<String>, String> {
    read_namespace_field(path, binding, "preview_id")
}

fn read_namespace_field(path: &Path, binding: &str, field: &str) -> Result<Option<String>, String> {
    use toml_edit::{DocumentMut, Item, Value};

    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("failed to read {}: {err}", path.display())),
    };
    let doc: DocumentMut = raw.parse().map_err(|_err| {
        format!(
            "failed to parse {} (parse details redacted)",
            path.display()
        )
    })?;
    let id = match doc.get("kv_namespaces") {
        Some(Item::ArrayOfTables(arr)) => arr.iter().find_map(|table| {
            if table.get("binding").and_then(Item::as_str) == Some(binding) {
                table.get(field).and_then(Item::as_str).map(str::to_owned)
            } else {
                None
            }
        }),
        Some(Item::Value(Value::Array(arr))) => arr.iter().find_map(|item| {
            let table = item.as_inline_table()?;
            if table.get("binding").and_then(Value::as_str) == Some(binding) {
                table.get(field).and_then(Value::as_str).map(str::to_owned)
            } else {
                None
            }
        }),
        Some(other) => {
            return Err(format!(
                "{}: `kv_namespaces` exists but is neither `[[kv_namespaces]]` (array-of-tables) nor an inline array of `{{ binding, id }}` records; got TOML item of type `{}`",
                path.display(),
                item_kind(other)
            ));
        }
        None => None,
    };
    Ok(id)
}

/// Refuse to provision a new namespace when `wrangler.toml`'s
/// `kv_namespaces` exists in a form that `upsert_kv_namespace`
/// can't write back to. Today that means the inline-array form
/// (`kv_namespaces = [{ binding = "...", id = "..." }]`), which
/// `read_namespace_id` tolerates but `upsert_kv_namespace`'s
/// `as_array_of_tables_mut()` rejects. Without this guard, the
/// orphan-namespace hazard documented in `upsert_kv_namespace`
/// reappears: `wrangler kv namespace create` succeeds, then
/// upsert errors out and the new namespace lingers on
/// Cloudflare with no local writeback to track it. Missing or
/// array-of-tables forms are OK.
pub(super) fn check_kv_namespaces_writeback_shape(path: &Path) -> Result<(), String> {
    use toml_edit::{DocumentMut, Item, Value};

    let raw = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("failed to read {}: {err}", path.display())),
    };
    let doc: DocumentMut = raw.parse().map_err(|_err| {
        format!(
            "failed to parse {} (parse details redacted)",
            path.display()
        )
    })?;
    match doc.get("kv_namespaces") {
        None | Some(Item::ArrayOfTables(_)) => Ok(()),
        Some(Item::Value(Value::Array(_))) => Err(format!(
            "{}: `kv_namespaces` is declared as an inline array (`kv_namespaces = [{{ binding = \"...\", id = \"...\" }}]`); provision can only write back through the `[[kv_namespaces]]` array-of-tables form. Convert each entry to a `[[kv_namespaces]]` block BEFORE re-running provision; otherwise a successful `wrangler kv namespace create` would leave the new namespace orphaned on Cloudflare with no local entry to track it.",
            path.display()
        )),
        Some(other) => Err(format!(
            "{}: `kv_namespaces` exists but is neither `[[kv_namespaces]]` (array-of-tables) nor an inline array of `{{ binding, id }}` records; got TOML item of type `{}`. Convert it manually before re-running provision.",
            path.display(),
            item_kind(other)
        )),
    }
}

/// One-line label for a `toml_edit::Item` (for diagnostic
/// messages -- not a canonical TOML type description).
fn item_kind(item: &toml_edit::Item) -> &'static str {
    use toml_edit::{Item, Value};
    match item {
        Item::None => "none",
        Item::Value(Value::String(_)) => "string",
        Item::Value(Value::Integer(_)) => "integer",
        Item::Value(Value::Float(_)) => "float",
        Item::Value(Value::Boolean(_)) => "boolean",
        Item::Value(Value::Datetime(_)) => "datetime",
        Item::Value(Value::Array(_)) => "array",
        Item::Value(Value::InlineTable(_)) => "inline-table",
        Item::Table(_) => "table",
        Item::ArrayOfTables(_) => "array-of-tables",
    }
}

/// Set `table[key] = new` while PRESERVING the existing value's decor
/// (a trailing inline comment on the line survives). `Table::insert`
/// replaces the whole `Item`, dropping that decor; for an in-place
/// value update we clone the old decor onto the replacement. When the
/// key is absent or isn't a scalar value, fall back to a plain insert.
fn set_str_preserving_decor(table: &mut toml_edit::Table, key: &str, new: &str) {
    if let Some(existing) = table.get_mut(key).and_then(toml_edit::Item::as_value_mut) {
        let mut replacement = toml_edit::Value::from(new);
        *replacement.decor_mut() = existing.decor().clone();
        *existing = replacement;
    } else {
        table.insert(key, toml_edit::value(new));
    }
}

/// Insert OR update the `[[kv_namespaces]]` entry for `binding`,
/// rewriting `id` if the binding already exists (e.g. provision
/// is replacing a `local-dev-placeholder`). Used by provision so
/// re-running on a scaffolded wrangler.toml replaces the placeholder
/// with the real id instead of silently skipping.
///
/// The `id` value is updated IN PLACE, preserving its decor (a
/// trailing inline comment such as `id = "old"  # note` survives the
/// rewrite) per the spec's byte-preserving merge contract. Sibling
/// fields under the same `[[kv_namespaces]]` table are untouched.
///
/// Concurrency: `path` is a [`ManifestLock::target`] and the caller
/// holds that lock. Cloud provision takes it before the idempotency
/// check and keeps it across `wrangler kv namespace create`, so a
/// concurrent run waits, then sees the recorded id instead of creating
/// a duplicate namespace. The lock covers this one file: runs from other
/// checkouts can still each create one.
pub(super) fn upsert_kv_namespace(path: &Path, binding: &str, id: &str) -> Result<(), String> {
    use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};

    // Treat NotFound as "start with empty document" symmetrically with
    // `read_namespace_id` so the orphan-namespace hazard goes away: if
    // wrangler.toml is missing entirely (e.g. operator deleted it
    // between scaffold and provision), the upsert that follows a
    // successful `wrangler kv namespace create` would otherwise error
    // out, leaving the remote namespace orphaned.
    let raw = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("failed to read {}: {err}", path.display())),
    };
    let mut doc: DocumentMut = raw.parse().map_err(|_err| {
        format!(
            "failed to parse {} (parse details redacted)",
            path.display()
        )
    })?;

    let entry = doc
        .entry("kv_namespaces")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
    let arr_of_tables = entry.as_array_of_tables_mut().ok_or_else(|| {
        format!(
            "{}: `kv_namespaces` exists but is not an array-of-tables (`[[kv_namespaces]]`); convert it manually before re-running provision",
            path.display()
        )
    })?;

    let existing_idx = arr_of_tables
        .iter()
        .position(|table| table.get("binding").and_then(Item::as_str) == Some(binding));
    if let Some(idx) = existing_idx {
        if let Some(existing) = arr_of_tables.get_mut(idx) {
            set_str_preserving_decor(existing, "id", id);
        }
    } else {
        let mut new_table = Table::new();
        new_table.insert("binding", value(binding));
        new_table.insert("id", value(id));
        arr_of_tables.push(new_table);
    }

    atomically_replace_file(path, &raw, &doc.to_string())
}

// Wrangler accepts both arrays of tables and arrays of inline tables.
fn has_binding(entries: Option<&toml_edit::Item>, field: &str, name: &str) -> bool {
    entries.is_some_and(|items| {
        (0..)
            .map_while(|index: usize| items.get(index))
            .any(|entry| entry.get(field).and_then(toml_edit::Item::as_str) == Some(name))
    })
}

// Inspect the original document: new config bindings are not evidence of a cutover.
// Neither source records the old store kind, so overlap is not proof of ownership.
pub(super) fn prepare_application_kv(
    doc: &mut toml_edit::DocumentMut,
    wrangler_path: &Path,
    stores: &ProvisionStores<'_>,
    deployed: Option<&AdapterDeployedState>,
) -> Result<Vec<String>, String> {
    if stores.kv.is_empty() {
        let bindings = doc
            .get("durable_objects")
            .and_then(|table| table.get("bindings"));
        if has_binding(bindings, "name", SHARD_BINDING) {
            validate_record_binding(doc, stores)?;
        }
        return Ok(Vec::new());
    }

    let mut warnings = Vec::new();
    for store in stores.kv {
        let tracked = deployed.is_some_and(|state| {
            ["kv_namespaces", "preview_kv_namespaces"]
                .iter()
                .any(|key| {
                    state
                        .sub_tables
                        .get(*key)
                        .is_some_and(|ids| ids.contains_key(&store.logical))
                })
        });
        let bound = has_binding(doc.get("kv_namespaces"), "binding", &store.platform);
        if !tracked && !bound {
            continue;
        }
        warnings.push(format!(
            "warning: application KV `{}` now uses Durable Objects. Existing Workers KV data is not migrated or read by application KV. Back it up and verify the cutover before deploying.",
            store.logical,
        ));
        for config in stores.config {
            if (tracked && config.logical == store.logical)
                || (bound && config.platform == store.platform)
            {
                warnings.push(format!(
                    "warning: config `{}` may reuse this namespace; verify its target before `config push`.",
                    config.logical,
                ));
            }
        }
    }
    upsert_record_durable_object_in_doc(doc, wrangler_path, stores)?;
    Ok(warnings)
}

fn validate_record_binding(
    doc: &toml_edit::DocumentMut,
    stores: &ProvisionStores<'_>,
) -> Result<(), String> {
    let resolved_collision = stores
        .config
        .iter()
        .chain(stores.secrets)
        .any(|store| store.platform == SHARD_BINDING);
    let existing_kv = has_binding(doc.get("kv_namespaces"), "binding", SHARD_BINDING);
    if resolved_collision
        || existing_kv
        || doc
            .get("vars")
            .and_then(|vars| vars.get(SHARD_BINDING))
            .is_some()
    {
        return Err(format!(
            "Cloudflare record binding `{SHARD_BINDING}` collides with a store or Wrangler variable"
        ));
    }
    Ok(())
}

// A rename can move existing data in either direction. A transfer's source
// belongs to another Worker; only its destination changes our namespace.
fn moves_record_shard(migration: &toml_edit::Table) -> bool {
    use toml_edit::Item;

    ["renamed_classes", "transferred_classes"]
        .iter()
        .any(|&kind| {
            let Some(entries) = migration.get(kind) else {
                return false;
            };
            // Item::get indexes both inline arrays and [[migrations.*]] tables.
            (0..)
                .map_while(|index: usize| entries.get(index))
                .any(|entry| {
                    let is_shard = |field: &str| {
                        entry.get(field).and_then(Item::as_str) == Some(RECORD_SHARD_CLASS_NAME)
                    };
                    is_shard("to") || (kind == "renamed_classes" && is_shard("from"))
                })
        })
}

/// Idempotently upsert `[[durable_objects.bindings]]` and the SQLite
/// `[[migrations]]` entry for [`RECORD_SHARD_CLASS_NAME`] into `doc`.
fn upsert_record_durable_object_in_doc(
    doc: &mut toml_edit::DocumentMut,
    wrangler_path: &Path,
    stores: &ProvisionStores<'_>,
) -> Result<(), String> {
    use toml_edit::{Array, ArrayOfTables, Item, Table, value};

    validate_record_binding(doc, stores)?;
    let do_item = doc.entry("durable_objects").or_insert_with(|| {
        let mut tbl = Table::new();
        tbl.set_implicit(true);
        Item::Table(tbl)
    });
    let do_table = do_item.as_table_mut().ok_or_else(|| {
        format!(
            "{}: `durable_objects` exists but is not a TOML table; convert it manually before re-running provision",
            wrangler_path.display()
        )
    })?;
    let bindings_item = do_table
        .entry("bindings")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
    let bindings = bindings_item.as_array_of_tables_mut().ok_or_else(|| {
        format!(
            "{}: `durable_objects.bindings` exists but is not `[[durable_objects.bindings]]`; convert it manually before re-running provision",
            wrangler_path.display()
        )
    })?;

    let mut bound = false;
    for existing in bindings
        .iter()
        .filter(|table| table.get("name").and_then(Item::as_str) == Some(SHARD_BINDING))
    {
        if bound
            || existing.get("class_name").and_then(Item::as_str) != Some(RECORD_SHARD_CLASS_NAME)
            || existing.contains_key("script_name")
        {
            return Err(format!(
                "{}: Durable Object binding `{SHARD_BINDING}` already exists and does not uniquely bind the local `{RECORD_SHARD_CLASS_NAME}` class",
                wrangler_path.display()
            ));
        }
        bound = true;
    }
    if !bound {
        let mut entry = Table::new();
        entry.insert("name", value(SHARD_BINDING));
        entry.insert("class_name", value(RECORD_SHARD_CLASS_NAME));
        bindings.push(entry);
    }

    let migrations_item = doc
        .entry("migrations")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
    let migrations = migrations_item.as_array_of_tables_mut().ok_or_else(|| {
        format!(
            "{}: `migrations` exists but is not `[[migrations]]`; convert it manually before re-running provision",
            wrangler_path.display()
        )
    })?;
    // Only the last lifecycle event for this class describes the live binding.
    let mut sqlite_class = None;
    let mut reserved_tag = false;
    for table in migrations.iter() {
        if moves_record_shard(table) {
            return Err(format!(
                "{}: migration renames or transfers `{RECORD_SHARD_CLASS_NAME}`; verify its storage backend and provision the binding manually",
                wrangler_path.display()
            ));
        }
        let includes_shard = |key: &str| {
            table
                .get(key)
                .and_then(Item::as_array)
                .is_some_and(|classes| {
                    classes
                        .iter()
                        .any(|val| val.as_str() == Some(RECORD_SHARD_CLASS_NAME))
                })
        };
        reserved_tag |= table.get("tag").and_then(Item::as_str) == Some(RECORD_MIGRATION_TAG);
        let sqlite = includes_shard("new_sqlite_classes");
        if sqlite || includes_shard("new_classes") || includes_shard("deleted_classes") {
            sqlite_class = Some(sqlite);
        }
    }
    if sqlite_class == Some(false) || (sqlite_class.is_none() && reserved_tag) {
        return Err(format!(
            "{}: migration history conflicts with SQLite class `{RECORD_SHARD_CLASS_NAME}` or tag `{RECORD_MIGRATION_TAG}`; resolve manually",
            wrangler_path.display()
        ));
    }
    if sqlite_class.is_none() {
        let mut migration = Table::new();
        migration.insert("tag", value(RECORD_MIGRATION_TAG));
        let mut classes = Array::new();
        classes.push(RECORD_SHARD_CLASS_NAME);
        migration.insert("new_sqlite_classes", value(classes));
        migrations.push(migration);
    }
    Ok(())
}

/// Read `wrangler.toml`, returning its raw text (what
/// [`atomically_replace_file`] compares against) and the parsed document.
pub(super) fn read_wrangler(
    wrangler_path: &Path,
) -> Result<(String, toml_edit::DocumentMut), String> {
    let raw = fs::read_to_string(wrangler_path)
        .map_err(|err| format!("failed to read {}: {err}", wrangler_path.display()))?;
    let doc = raw.parse().map_err(|_err| {
        format!(
            "failed to parse {} (parse details redacted)",
            wrangler_path.display()
        )
    })?;
    Ok((raw, doc))
}

/// As with [`upsert_kv_namespace`], the caller holds the manifest lock.
pub(super) fn upsert_record_durable_object_file(
    wrangler_path: &Path,
    stores: &ProvisionStores<'_>,
) -> Result<(), String> {
    // Re-read after cloud provision has written any newly created config bindings.
    let (raw, mut doc) = read_wrangler(wrangler_path)?;
    upsert_record_durable_object_in_doc(&mut doc, wrangler_path, stores)?;
    atomically_replace_file(wrangler_path, &raw, &doc.to_string())
}

/// Local-mode provision arm: rewrite `[[kv_namespaces]]` entries in
/// the adapter's `wrangler.toml` for each config
/// store, applying the deployed-precedence rule.
///
/// Precedence for the `id` cell of each entry:
/// 1. `deployed.sub_tables["kv_namespaces"][store.logical]` — the
///    cloud-side id recorded from a prior Cloud provision.
/// 2. The existing local `id` on a `[[kv_namespaces]]` entry whose
///    `binding` matches `store.platform`. Preserves operator-set
///    ids on file-based (no-cloud) setups.
/// 3. `format!("<placeholder-namespace-id-{}>", store.logical)`.
///
/// `preview_id` is written ONLY from
/// `deployed.sub_tables["preview_kv_namespaces"][store.logical]`; it
/// is never synthesised (matches the Cloud arm, which also omits
/// `preview_id` unless the operator provides one).
///
/// **Lookups use `store.logical`** (env-overlay-independent, stable
/// across machines); **TOML cells use `store.platform`** (env-overlay
/// resolved binding name teammates can vary via
/// `EDGEZERO__STORES__<KIND>__<ID>__NAME`).
///
/// Assumes `wrangler.toml` already exists at the resolved path
/// (the CLI bootstrap writes it before provision runs); if it
/// is missing, returns an error naming the path rather than silently
/// re-synthesising, since the adapter trait does not receive an
/// `app_name` to synthesise with.
pub(super) fn provision(
    manifest_root: &Path,
    adapter_manifest_path: Option<&str>,
    stores: &ProvisionStores<'_>,
    deployed: Option<&AdapterDeployedState>,
    dry_run: bool,
) -> Result<ProvisionOutcome, String> {
    // `build_dev_vars_lines` upper-cases each logical id into an
    // `EDGEZERO__STORES__<KIND>__<LOGICAL>__NAME` line; ids differing
    // only by case would collapse onto one variable and `env_file`'s
    // dedup would silently drop the loser. Reject before any write.
    stores.reject_case_colliding_logical_ids()?;

    let wrangler_rel = adapter_manifest_path.unwrap_or("wrangler.toml");
    let wrangler_path = manifest_root.join(wrangler_rel);
    if !wrangler_path.exists() {
        return Err(format!(
            "expected wrangler.toml at {} (the CLI bootstrap should have written it before provision ran)",
            wrangler_path.display()
        ));
    }
    let lock = (!dry_run)
        .then(|| ManifestLock::acquire(&wrangler_path))
        .transpose()?;
    let target = lock
        .as_ref()
        .map_or(wrangler_path.as_path(), ManifestLock::target);
    let (raw, mut doc) = read_wrangler(target)?;
    let mut status_lines =
        provision_local_wrangler_entries(&mut doc, &wrangler_path, stores, deployed)?;

    if !dry_run {
        atomically_replace_file(target, &raw, &doc.to_string())?;
    }

    // `.dev.vars` lives NEXT TO the resolved wrangler.toml so
    // `wrangler dev` picks it up automatically for nested layouts
    // (e.g. `adapter_manifest_path = "crates/cf/wrangler.toml"`).
    let dev_vars_path = wrangler_path
        .parent()
        .unwrap_or(manifest_root)
        .join(".dev.vars");
    let (name_lines, comment_lines) = match build_dev_vars_lines(stores) {
        Ok(lines) => lines,
        Err(error) => return Err(error.to_owned()),
    };
    // Keep operator records insert-only and report active name mismatches;
    // changing the resolved binding must not silently rewrite their values.
    status_lines.extend(
        preserved_name_conflicts(&dev_vars_path, &name_lines)
            .map_err(|error| format!("read {}: {error}", dev_vars_path.display()))?,
    );
    append_lines_dedup_with_header(
        &dev_vars_path,
        Some(EDGEZERO_PROVISION_HEADER),
        &name_lines,
        dry_run,
    )
    .map_err(|err| format!("write {}: {err}", dev_vars_path.display()))?;
    append_lines_dedup_with_header(
        &dev_vars_path,
        Some(EDGEZERO_PROVISION_HEADER),
        &comment_lines,
        dry_run,
    )
    .map_err(|err| format!("write {}: {err}", dev_vars_path.display()))?;
    status_lines.push(format!(
        "cloudflare: checked {} candidate .dev.vars entries in {}",
        name_lines.len().saturating_add(comment_lines.len()),
        dev_vars_path.display()
    ));

    Ok(ProvisionOutcome::from_status_lines(status_lines))
}

fn provision_local_wrangler_entries(
    doc: &mut toml_edit::DocumentMut,
    wrangler_path: &Path,
    stores: &ProvisionStores<'_>,
    deployed: Option<&AdapterDeployedState>,
) -> Result<Vec<String>, String> {
    let mut status_lines = prepare_application_kv(doc, wrangler_path, stores, deployed)?;
    for store in stores.config {
        // Lookups use LOGICAL id.
        let deployed_id = deployed
            .and_then(|state| state.sub_tables.get("kv_namespaces"))
            .and_then(|kv| kv.get(&store.logical))
            .map(String::as_str);
        let deployed_preview = deployed
            .and_then(|state| state.sub_tables.get("preview_kv_namespaces"))
            .and_then(|kv| kv.get(&store.logical))
            .map(String::as_str);
        // A tracked id must be a REAL Cloudflare namespace id -- consistent
        // with cloud provision, which rejects the same malformed value. A
        // hand-edited / corrupt id (e.g. `abc123`) written into the local
        // wrangler.toml would make `wrangler dev` bind a fake namespace.
        if let Some(id) = deployed_id
            && !super::provision_cloud::is_real_namespace_id(id)
        {
            return Err(format!(
                "tracked KV namespace id `{id}` for binding `{}` (logical id `{}`) is not a valid Cloudflare namespace id (32-char lowercase hex). Fix or remove `[adapters.cloudflare.deployed].kv_namespaces.{}` in edgezero.toml.",
                store.platform, store.logical, store.logical
            ));
        }
        let placeholder = format!("<placeholder-namespace-id-{}>", store.logical);

        // TOML cells use PLATFORM binding.
        let resolved_id = upsert_kv_namespace_entry(
            doc,
            wrangler_path,
            &store.platform,
            deployed_id,
            deployed_preview,
            &placeholder,
        )?;
        status_lines.push(format!(
            "cloudflare: kv binding `{}` -> id `{}` (logical id `{}`) in {}",
            store.platform,
            resolved_id,
            store.logical,
            wrangler_path.display(),
        ));
    }
    if !stores.kv.is_empty() {
        status_lines.push(format!(
            "cloudflare: durable object binding `{}` -> class `{RECORD_SHARD_CLASS_NAME}` (SQLite migration `{RECORD_MIGRATION_TAG}`) in {}",
            SHARD_BINDING,
            wrangler_path.display(),
        ));
    }
    Ok(status_lines)
}

/// Build the `.dev.vars` line set emitted by [`provision`].
///
/// One `EDGEZERO__STORES__<KIND>__<LOGICAL_UPPER>__NAME="<platform>"`
/// entry per declared store (KV / CONFIG / SECRETS). CONFIG stores
/// additionally get a **commented** `__KEY` placeholder — Cloudflare
/// has no way to preview the KEY overlay at provision time, so we
/// hint the shape and let the operator uncomment + fill it in.
///
/// Dedup responsibility is delegated to
/// [`edgezero_adapter::env_file::append_lines_dedup`]: because the
/// commented and uncommented forms normalise to the same key, an
/// operator who already uncommented + edited a KEY line survives a
/// re-run of provision — the commented placeholder is not re-added.
///
/// Returns `(name_lines, comment_lines)`: the `__NAME` overlay lines
/// (insert-only, with active mismatches reported) and the commented `__KEY`
/// placeholders (operator-owned, insert-only) split apart.
fn build_dev_vars_lines(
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
            match encode_value(&store.platform, true) {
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
            r#"# EDGEZERO__STORES__CONFIG__{logical_upper}__KEY="{logical}_staging""#
        ));
    }
    Ok((name_lines, comment_lines))
}

/// In-memory upsert of a single `[[kv_namespaces]]` entry inside
/// `doc`, matched by `binding = platform`. Precedence for the
/// resolved id and `preview_id` is documented on [`provision`].
///
/// Returns the id cell as written so the caller can name it in the
/// operator-facing status line.
///
/// Errors if `kv_namespaces` exists but is not an array-of-tables --
/// symmetric with [`upsert_kv_namespace`]'s check. Missing
/// `kv_namespaces` is created as an empty array-of-tables and the
/// new entry appended.
fn upsert_kv_namespace_entry(
    doc: &mut toml_edit::DocumentMut,
    path: &Path,
    platform: &str,
    deployed_id: Option<&str>,
    deployed_preview: Option<&str>,
    placeholder: &str,
) -> Result<String, String> {
    use toml_edit::{ArrayOfTables, Item, Table, value};

    let entry = doc
        .entry("kv_namespaces")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
    let arr = entry.as_array_of_tables_mut().ok_or_else(|| {
        format!(
            "{}: `kv_namespaces` exists but is not an array-of-tables (`[[kv_namespaces]]`); convert it manually before re-running provision",
            path.display()
        )
    })?;

    let existing_idx = arr
        .iter()
        .position(|table| table.get("binding").and_then(Item::as_str) == Some(platform));
    let resolved_id = if let Some(idx) = existing_idx {
        // Existing entry: replace id from deployed if present,
        // otherwise leave existing id in place (operator-set /
        // prior placeholder). Only fall back to a fresh placeholder
        // if the existing entry has NO id at all.
        let existing_id = arr
            .get(idx)
            .and_then(|table| table.get("id").and_then(Item::as_str).map(str::to_owned));
        let resolved = deployed_id
            .map(str::to_owned)
            .or(existing_id)
            .unwrap_or_else(|| placeholder.to_owned());
        if let Some(table) = arr.get_mut(idx) {
            set_str_preserving_decor(table, "id", &resolved);
            if let Some(preview) = deployed_preview {
                set_str_preserving_decor(table, "preview_id", preview);
            }
        }
        resolved
    } else {
        // No matching entry: append a new `[[kv_namespaces]]` table.
        let resolved = deployed_id.unwrap_or(placeholder).to_owned();
        let mut new_table = Table::new();
        new_table.insert("binding", value(platform));
        new_table.insert("id", value(&resolved));
        if let Some(preview) = deployed_preview {
            new_table.insert("preview_id", value(preview));
        }
        arr.push(new_table);
        resolved
    };
    Ok(resolved_id)
}

#[cfg(test)]
mod tests {
    use super::super::CloudflareCliAdapter;
    #[cfg(unix)]
    use super::super::path_mutation_guard;
    use super::super::run::synthesise_wrangler_toml;
    use super::*;

    use edgezero_adapter::env_file::EDGEZERO_PROVISION_HEADER;
    use edgezero_adapter::registry::{
        Adapter as _, AdapterDeployedState, ProvisionMode, ProvisionStores, ResolvedStoreId,
    };
    use edgezero_core::test_env::PathPrepend;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;
    use tempfile::tempdir;

    const TEST_KV_ID: &str = "sessions";
    const TEST_CONFIG_ID: &str = "app_config";
    const TEST_SECRET_ID: &str = "default";

    #[test]
    fn malformed_env_error_names_file_without_disclosing_value() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("wrangler.toml"), "name = 'test'\n").unwrap();
        let env_path = dir.path().join(".dev.vars");
        let original = "UNTERM='PRIVATE_ENV_SENTINEL\n";
        fs::write(&env_path, original).unwrap();
        let stores = ProvisionStores {
            config: &[],
            kv: &[],
            secrets: &[],
        };
        let error = provision(dir.path(), Some("wrangler.toml"), &stores, None, false).unwrap_err();
        assert!(error.contains(&env_path.display().to_string()), "{error}");
        assert!(!error.contains("PRIVATE_ENV_SENTINEL"), "{error}");
        assert_eq!(fs::read_to_string(env_path).unwrap(), original);
    }

    #[test]
    fn local_provision_parse_errors_redact_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wrangler.toml");
        let original = "[vars]\ntoken='PRIVATE_PARSE_SENTINEL' broken\n";
        fs::write(&path, original).unwrap();
        let stores = ProvisionStores {
            config: &[],
            kv: &[],
            secrets: &[],
        };
        let error = provision(dir.path(), Some("wrangler.toml"), &stores, None, false).unwrap_err();
        assert!(error.contains("parse"), "{error}");
        assert!(!error.contains("PRIVATE_PARSE_SENTINEL"), "{error}");
        assert_eq!(fs::read_to_string(path).unwrap(), original);
    }

    /// A wrangler shim that fails loudly if invoked. Used by
    /// `provision_local_zero_cloud_calls` to prove local-mode
    /// provision never shells out to the real Cloudflare CLI:
    /// if provision returns `Ok(_)` with THIS script on PATH,
    /// the shim was NEVER called.
    #[cfg(unix)]
    fn fake_wrangler_panicking() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempdir().expect("tempdir");
        let script_path = dir.path().join("wrangler");
        fs::write(
            &script_path,
            "#!/bin/sh\necho 'wrangler was called during local provision' >&2\nexit 42\n",
        )
        .expect("write fake wrangler");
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

    /// Build an `AdapterDeployedState` with a single
    /// `kv_namespaces.<logical> = <namespace_id>` mapping. Keeps the
    /// per-test fixture terse.
    fn deployed_kv(logical: &str, namespace_id: &str) -> AdapterDeployedState {
        let mut kv = BTreeMap::new();
        kv.insert(logical.to_owned(), namespace_id.to_owned());
        let mut state = AdapterDeployedState::default();
        state.sub_tables.insert("kv_namespaces".to_owned(), kv);
        state
    }

    /// Provision must take the manifest lock before it reads, so an edit another
    /// writer lands while holding the lock survives.
    #[test]
    fn local_provision_waits_for_manifest_lock_before_reading() {
        let dir = tempdir().unwrap();
        let path = write_wrangler(dir.path(), "name = \"demo\"\n");
        let guard = ManifestLock::acquire(&path).unwrap();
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
        atomically_replace_file(
            guard.target(),
            "name = \"demo\"\n",
            "name = \"demo\"\nmain = \"sibling\"\n",
        )
        .unwrap();
        drop(guard);
        worker.join().unwrap().unwrap();
        assert!(early.is_err(), "provision bypassed the manifest lock");
        let after = fs::read_to_string(&path).unwrap();
        assert!(after.contains("main = \"sibling\""), "{after}");
        assert!(after.contains(TEST_CONFIG_ID), "{after}");
    }

    #[test]
    fn local_provision_dry_run_creates_no_files() {
        let dir = tempdir().unwrap();
        write_wrangler(dir.path(), "name = \"demo\"\n");
        let config = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
        let stores = ProvisionStores {
            config: &config,
            kv: &[],
            secrets: &[],
        };
        provision(dir.path(), Some("wrangler.toml"), &stores, None, true).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    // ---------- read_namespace_id ----------

    #[test]
    fn read_namespace_id_errors_when_kv_namespaces_is_non_array_value() {
        // `kv_namespaces = "oops"` is a malformed manifest. Silently
        // returning None there bubbles up as "did you run provision?"
        // -- a misleading error. The right surface is "manifest
        // doesn't match the expected shape".
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(dir.path(), "name = \"demo\"\nkv_namespaces = \"oops\"\n");
        let err = read_namespace_id(&path, TEST_CONFIG_ID)
            .expect_err("non-array kv_namespaces must error");
        assert!(
            err.contains("array-of-tables") || err.contains("inline array"),
            "error names the expected shapes: {err}"
        );
        assert!(
            err.contains("string"),
            "error names the offending kind: {err}"
        );
    }

    // ---------- upsert_kv_namespace ----------

    #[test]
    fn upsert_kv_namespace_replaces_placeholder_id_for_existing_binding() {
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            "[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"local-dev-placeholder\"\n",
        );
        upsert_kv_namespace(&path, TEST_KV_ID, "00112233445566778899aabbccddeeff").expect("upsert");
        let after = fs::read_to_string(&path).expect("read");
        assert!(
            after.contains("id = \"00112233445566778899aabbccddeeff\""),
            "placeholder replaced: {after}"
        );
        assert!(
            !after.contains("local-dev-placeholder"),
            "placeholder removed: {after}"
        );
        assert_eq!(
            after.matches("binding = \"sessions\"").count(),
            1,
            "no duplicate binding: {after}"
        );
    }

    #[test]
    fn upsert_kv_namespace_appends_when_binding_absent() {
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(dir.path(), "name = \"demo\"\n");
        upsert_kv_namespace(&path, TEST_KV_ID, "00112233445566778899aabbccddeeff").expect("upsert");
        let after = fs::read_to_string(&path).expect("read");
        assert!(
            after.contains("binding = \"sessions\"")
                && after.contains("id = \"00112233445566778899aabbccddeeff\""),
            "appended new entry: {after}"
        );
        assert!(
            after.contains("name = \"demo\""),
            "preserved original keys: {after}"
        );
    }

    #[test]
    fn upsert_kv_namespace_appends_next_to_existing_entries() {
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            "[[kv_namespaces]]\nbinding = \"cache\"\nid = \"old\"\n",
        );
        upsert_kv_namespace(&path, TEST_KV_ID, "00112233445566778899aabbccddeeff").expect("upsert");
        let after = fs::read_to_string(&path).expect("read");
        assert!(
            after.contains("binding = \"cache\"") && after.contains("id = \"old\""),
            "existing entry kept: {after}"
        );
        assert!(
            after.contains("binding = \"sessions\""),
            "new entry added: {after}"
        );
        assert_eq!(
            after.matches("[[kv_namespaces]]").count(),
            2,
            "two entries: {after}"
        );
    }

    #[test]
    fn upsert_kv_namespace_preserves_top_comments() {
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            "# managed by hand -- please keep this line\nname = \"my-worker\"\n",
        );
        upsert_kv_namespace(&path, TEST_KV_ID, "00112233445566778899aabbccddeeff").expect("upsert");
        let after = fs::read_to_string(&path).expect("read");
        assert!(
            after.contains("# managed by hand"),
            "preserved comment: {after}"
        );
    }

    #[test]
    fn upsert_kv_namespace_preserves_sibling_fields_on_existing_entry() {
        // toml_edit replaces only the `id` Item when we update it;
        // sibling fields on the same `[[kv_namespaces]]` table
        // (e.g. `preview_id`, custom annotations the user added)
        // must survive the rewrite. Pinning this so a future
        // toml_edit upgrade or a refactor can't silently drop
        // operator data.
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            "[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"local-dev-placeholder\"\npreview_id = \"local-preview\"\ndescription = \"hand-added by ops\"\n",
        );
        upsert_kv_namespace(&path, TEST_KV_ID, "00112233445566778899aabbccddeeff").expect("upsert");
        let after = fs::read_to_string(&path).expect("read");
        assert!(
            after.contains("id = \"00112233445566778899aabbccddeeff\""),
            "id rewritten: {after}"
        );
        assert!(
            after.contains("preview_id = \"local-preview\""),
            "preserved preview_id: {after}"
        );
        assert!(
            after.contains("description = \"hand-added by ops\""),
            "preserved description: {after}"
        );
    }

    #[test]
    fn upsert_kv_namespace_preserves_inline_comment_on_id_line() {
        // Byte-preserving merge contract: updating `id` in place must
        // keep a trailing inline comment on that line, not drop it as a
        // plain `insert` (whole-item replace) would.
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            "[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"local-dev-placeholder\"  # set by ops\n",
        );
        upsert_kv_namespace(&path, TEST_KV_ID, "00112233445566778899aabbccddeeff").expect("upsert");
        let after = fs::read_to_string(&path).expect("read");
        assert!(
            after.contains("00112233445566778899aabbccddeeff") && after.contains("# set by ops"),
            "the id value updated but its trailing comment survives: {after}"
        );
    }

    #[test]
    fn upsert_kv_namespace_creates_file_when_wrangler_toml_missing() {
        // Orphan-namespace hazard: if `wrangler kv namespace create`
        // succeeds but wrangler.toml is missing at writeback time,
        // erroring here would leave the remote namespace orphaned
        // with no local reference. Symmetric with read_namespace_id's
        // NotFound -> Ok(None) behaviour: upsert treats NotFound as
        // "start with empty document" and writes the entry.
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("missing.toml");
        assert!(!path.exists(), "precondition: file must not exist");
        upsert_kv_namespace(&path, TEST_KV_ID, "00112233445566778899aabbccddeeff")
            .expect("missing file is permissive");
        let after = fs::read_to_string(&path).expect("file now exists");
        assert!(
            after.contains("binding = \"sessions\""),
            "created file with new entry: {after}"
        );
        assert!(
            after.contains("id = \"00112233445566778899aabbccddeeff\""),
            "id written: {after}"
        );
    }

    // ---------- writeback shape pre-check ----------

    #[test]
    fn check_kv_namespaces_writeback_shape_ok_when_file_missing() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("missing.toml");
        check_kv_namespaces_writeback_shape(&path)
            .expect("missing file is permissive (upsert creates it)");
    }

    #[test]
    fn check_kv_namespaces_writeback_shape_ok_when_kv_namespaces_absent() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("wrangler.toml");
        fs::write(&path, "name = \"demo\"\n").expect("write wrangler.toml");
        check_kv_namespaces_writeback_shape(&path).expect("no kv_namespaces => OK");
    }

    #[test]
    fn check_kv_namespaces_writeback_shape_ok_when_array_of_tables() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("wrangler.toml");
        fs::write(
            &path,
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"local-dev-placeholder\"\n",
        )
        .expect("write wrangler.toml");
        check_kv_namespaces_writeback_shape(&path)
            .expect("[[kv_namespaces]] is the writeback-supported shape");
    }

    #[test]
    fn check_kv_namespaces_writeback_shape_rejects_inline_array_with_actionable_message() {
        // Regression for the orphan-namespace hazard: pre-fix, a
        // `kv_namespaces = [{ binding = "sessions" }]` manifest (no
        // id present) made `read_namespace_id` return None ("not yet
        // provisioned") so provision shelled `wrangler kv namespace
        // create` successfully, then `upsert_kv_namespace`'s
        // `as_array_of_tables_mut()` returned None and the upsert
        // errored — leaving the freshly-created namespace orphaned
        // on Cloudflare. The pre-flight rejects the inline-array
        // shape BEFORE any account-side call.
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("wrangler.toml");
        fs::write(
            &path,
            "name = \"demo\"\nkv_namespaces = [{ binding = \"sessions\" }]\n",
        )
        .expect("write wrangler.toml");
        let err = check_kv_namespaces_writeback_shape(&path)
            .expect_err("inline-array form must be rejected before provision shells out");
        assert!(
            err.contains("inline array")
                && err.contains("[[kv_namespaces]]")
                && err.contains("orphaned"),
            "error must name the inline-array form, the supported [[kv_namespaces]] form, AND the orphan hazard so the operator knows what's at stake: {err}"
        );
    }

    // ---------- provision (Local mode) ----------

    #[test]
    fn cloudflare_local_provision_emits_bindings_with_placeholders_when_no_deployed() {
        // [stores.config].ids = ["sessions"], no deployed block.
        // Expect the freshly-written entry to carry the placeholder id,
        // and NOT emit a preview_id at all (deployed lookup only).
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            &synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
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
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");
        assert!(
            out.deployed.is_none(),
            "local provision must not repopulate deployed: {:?}",
            out.deployed
        );
        let after = fs::read_to_string(&path).expect("read");
        assert!(
            after.contains("[[kv_namespaces]]"),
            "array-of-tables header emitted: {after}"
        );
        assert!(
            after.contains("binding = \"sessions\""),
            "binding named after logical (no env overlay): {after}"
        );
        assert!(
            after.contains("id = \"<placeholder-namespace-id-sessions>\""),
            "placeholder id derived from logical: {after}"
        );
        assert!(
            !after.contains("preview_id"),
            "preview_id must NOT be synthesised without deployed data: {after}"
        );
    }

    #[test]
    fn cloudflare_local_provision_uses_deployed_namespace_id_when_set() {
        // Deployed carries a REAL 32-char namespace id. Expect the id cell in
        // wrangler.toml to be that id (deployed wins over placeholder).
        const REAL_ID: &str = "abcdefabcdefabcdefabcdefabcdef00";
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            &synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
        );
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let state = deployed_kv(TEST_KV_ID, REAL_ID);
        let out = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                Some(&state),
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");
        assert!(out.deployed.is_none());
        let after = fs::read_to_string(&path).expect("read");
        assert!(
            after.contains(&format!("id = \"{REAL_ID}\"")),
            "deployed id wins over placeholder: {after}"
        );
        assert!(
            !after.contains("<placeholder-namespace-id-sessions>"),
            "no placeholder emitted when deployed provides an id: {after}"
        );
    }

    #[test]
    fn cloudflare_local_provision_rejects_malformed_tracked_id() {
        // A malformed tracked id must be refused locally too -- cloud already
        // rejects the same value, and writing it into wrangler.toml would bind
        // a fake namespace under `wrangler dev`.
        let dir = tempdir().expect("tempdir");
        write_wrangler(
            dir.path(),
            &synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
        );
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let state = deployed_kv(TEST_KV_ID, "abc123");
        let Err(err) = CloudflareCliAdapter.provision(
            dir.path(),
            Some("wrangler.toml"),
            None,
            &stores,
            Some(&state),
            ProvisionMode::Local,
            false,
        ) else {
            panic!("a malformed tracked id must be refused in local provision");
        };
        assert!(
            err.contains("abc123") && err.contains("not a valid"),
            "error explains the malformed tracked id: {err}"
        );
    }

    #[test]
    fn cloudflare_local_provision_preserves_sibling_operator_keys() {
        // Operator hand-added `usage_model = "bundled"` on the
        // [[kv_namespaces]] table. Provision must overwrite `id` from
        // deployed but leave `usage_model` untouched.
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"operator-set\"\nusage_model = \"bundled\"\n",
        );
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let state = deployed_kv(TEST_KV_ID, "0123456789abcdef0123456789abcd01");
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                Some(&state),
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");
        let after = fs::read_to_string(&path).expect("read");
        assert!(
            after.contains("id = \"0123456789abcdef0123456789abcd01\""),
            "deployed id wins over existing local id: {after}"
        );
        assert!(
            after.contains("usage_model = \"bundled\""),
            "operator sibling key preserved: {after}"
        );
        assert_eq!(
            after.matches("binding = \"sessions\"").count(),
            1,
            "no duplicate binding entry: {after}"
        );
    }

    #[test]
    fn cloudflare_local_provision_falls_back_to_existing_local_id_when_no_deployed() {
        // No deployed. Existing local id = "operator-set" is
        // preserved (precedence: deployed -> existing -> placeholder).
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            "name = \"demo\"\n[[kv_namespaces]]\nbinding = \"sessions\"\nid = \"operator-set\"\n",
        );
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");
        let after = fs::read_to_string(&path).expect("read");
        assert!(
            after.contains("id = \"operator-set\""),
            "existing local id preserved when no deployed: {after}"
        );
        assert!(
            !after.contains("<placeholder-namespace-id-sessions>"),
            "no placeholder emitted when existing id is present: {after}"
        );
    }

    #[test]
    fn cloudflare_local_provision_resolves_nested_adapter_manifest_path() {
        // Mirrors the app-demo layout: adapter_manifest_path =
        // "crates/cf/wrangler.toml". Pre-seed the nested file (Task
        // 8b's CLI bootstrap does this before provision runs).
        // Assert the upsert lands in the nested file and NOT in a
        // sibling wrangler.toml at manifest_root.
        let dir = tempdir().expect("tempdir");
        let nested_dir = dir.path().join("crates").join("cf");
        fs::create_dir_all(&nested_dir).expect("mkdir nested");
        let nested_path = nested_dir.join("wrangler.toml");
        fs::write(
            &nested_path,
            synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
        )
        .expect("seed nested");
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("crates/cf/wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");
        let after = fs::read_to_string(&nested_path).expect("read nested");
        assert!(
            after.contains("binding = \"sessions\""),
            "upsert landed in nested wrangler.toml: {after}"
        );
        assert!(
            after.contains("id = \"<placeholder-namespace-id-sessions>\""),
            "placeholder id written into nested wrangler.toml: {after}"
        );
        // A sibling wrangler.toml at manifest_root must NOT have
        // been created.
        assert!(
            !dir.path().join("wrangler.toml").exists(),
            "no sibling wrangler.toml at manifest_root: {}",
            dir.path().display()
        );
    }

    #[test]
    fn cloudflare_local_provision_errors_if_manifest_absent() {
        // Same nested path, but no pre-seed. The adapter trait
        // doesn't receive app_name -- provision cannot synthesise
        // the manifest itself; that's the job.
        let dir = tempdir().expect("tempdir");
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let err = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("crates/cf/wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect_err("missing wrangler.toml must error");
        assert!(
            err.contains("crates/cf/wrangler.toml") || err.contains("crates\\cf\\wrangler.toml"),
            "error names the missing path: {err}"
        );
        assert!(
            err.contains("wrangler.toml"),
            "error mentions wrangler.toml: {err}"
        );
    }

    #[test]
    fn cloudflare_local_provision_writes_platform_binding_looks_up_deployed_by_logical() {
        // Env-overlay round-trip. Simulates
        //   EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=prod_config
        // via ResolvedStoreId::new(logical, platform).
        //
        // Deployed is keyed by LOGICAL ("app_config"); the binding
        // cell in wrangler.toml must be PLATFORM ("prod_config").
        // Bug that collapses the split would either write
        //   binding = "app_config"    (wrong: platform ignored)
        // OR fail to find the deployed id (wrong: lookup used
        // platform instead of logical).
        let dir = tempdir().expect("tempdir");
        let path = write_wrangler(
            dir.path(),
            &synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
        );
        let config_ids = vec![ResolvedStoreId::new(TEST_CONFIG_ID, "prod_config")];
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        let state = deployed_kv(TEST_CONFIG_ID, "0123456789abcdef0123456789abcd02");
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                Some(&state),
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");
        let after = fs::read_to_string(&path).expect("read");
        assert!(
            after.contains("binding = \"prod_config\""),
            "binding cell uses PLATFORM name: {after}"
        );
        assert!(
            !after.contains("binding = \"app_config\""),
            "logical id must NOT leak into the binding cell: {after}"
        );
        assert!(
            after.contains("id = \"0123456789abcdef0123456789abcd02\""),
            "deployed id resolved via LOGICAL lookup: {after}"
        );
    }

    // ---------- provision (Local mode) — .dev.vars emission ----------

    #[test]
    fn cloudflare_local_provision_writes_dev_vars_name_lines() {
        // Fixture: [stores.config].ids = ["app_config"],
        // [stores.kv].ids = ["sessions"]. No .dev.vars pre-existing.
        // Provision must land the file next to wrangler.toml with a
        // __NAME line per store and a commented __KEY placeholder for
        // the config store.
        let dir = tempdir().expect("tempdir");
        write_wrangler(
            dir.path(),
            &synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
        );
        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &kv_ids,
            secrets: &[],
        };
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");
        let dev_vars = fs::read_to_string(dir.path().join(".dev.vars")).expect("read .dev.vars");
        assert!(
            dev_vars.contains(r#"EDGEZERO__STORES__KV__SESSIONS__NAME="sessions""#),
            "KV __NAME line present: {dev_vars}"
        );
        assert!(
            dev_vars.contains(r#"EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME="app_config""#),
            "CONFIG __NAME line present: {dev_vars}"
        );
        assert!(
            dev_vars
                .contains(r#"# EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY="app_config_staging""#),
            "commented CONFIG __KEY placeholder present: {dev_vars}"
        );
    }

    #[test]
    fn cloudflare_local_provision_dev_vars_dedup_respects_commented_overrides() {
        // Operator has already uncommented + edited the KEY line.
        // Re-running provision must NOT re-add the commented
        // placeholder — normalised_key collapses commented and
        // uncommented forms, so the operator's value survives.
        let dir = tempdir().expect("tempdir");
        write_wrangler(
            dir.path(),
            &synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
        );
        let dev_vars_path = dir.path().join(".dev.vars");
        fs::write(
            &dev_vars_path,
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=\"real_staging\"\n",
        )
        .expect("seed .dev.vars");

        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");
        let dev_vars = fs::read_to_string(&dev_vars_path).expect("read .dev.vars");
        assert!(
            dev_vars.contains(r#"EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY="real_staging""#),
            "operator's uncommented KEY line survives: {dev_vars}"
        );
        assert!(
            !dev_vars
                .contains(r#"# EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY="app_config_staging""#),
            "commented placeholder must NOT be re-added: {dev_vars}"
        );
        // Exactly one line whose normalised key matches the KEY
        // env-var name. The uncommented one wins.
        let key_lines = dev_vars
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
            "exactly one KEY line remains after dedup: {dev_vars}"
        );
    }

    #[test]
    fn cloudflare_local_provision_dev_vars_preserves_operator_name_records() {
        // Re-provision must preserve active, commented, duplicate and quoted records.
        let dir = tempdir().expect("tempdir");
        write_wrangler(
            dir.path(),
            &synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
        );
        let dev_vars_path = dir.path().join(".dev.vars");

        // First provision with platform `app_config`.
        let first_ids = vec![ResolvedStoreId::new(TEST_CONFIG_ID, "app_config")];
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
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
        let first = fs::read_to_string(&dev_vars_path).expect("read .dev.vars");
        let operator = first.replace("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=\"app_config\"", "# EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=disabled\r\nEDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=operator\r\nEDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=duplicate\r\nTOKEN=\"first\r\nEDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=inside secret\r\nlast\"");
        fs::write(&dev_vars_path, &operator).unwrap();

        // Reprovision with the platform renamed to `prod_config`.
        let second_ids = vec![ResolvedStoreId::new(TEST_CONFIG_ID, "prod_config")];
        let outcome = CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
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

        let after = fs::read_to_string(&dev_vars_path).expect("read .dev.vars");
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
        assert!(diagnostics.contains(dev_vars_path.to_string_lossy().as_ref()));
        assert!(!diagnostics.contains("inside secret"));
        assert!(!diagnostics.contains("disabled"));
    }

    #[test]
    fn cloudflare_local_provision_dev_vars_uses_platform_name_when_env_overlay_active() {
        // Env-overlay round-trip. Simulates
        //   EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=prod_config
        // via ResolvedStoreId::new(logical, platform). The emitted
        // __NAME line's VALUE must be the env-resolved platform
        // (`prod_config`); the ENV-VAR KEY must still use the
        // LOGICAL id in upper-case (`APP_CONFIG`) so the runtime's
        // env-overlay lookup finds it.
        let dir = tempdir().expect("tempdir");
        write_wrangler(
            dir.path(),
            &synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
        );
        let config_ids = vec![ResolvedStoreId::new(TEST_CONFIG_ID, "prod_config")];
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &[],
            secrets: &[],
        };
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("local provision succeeds");
        let dev_vars = fs::read_to_string(dir.path().join(".dev.vars")).expect("read .dev.vars");
        assert!(
            dev_vars.contains(r#"EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME="prod_config""#),
            "value uses PLATFORM name, env-var key uses LOGICAL: {dev_vars}"
        );
        assert!(
            !dev_vars.contains("EDGEZERO__STORES__CONFIG__PROD_CONFIG__NAME="),
            "platform name must NOT leak into the env-var key: {dev_vars}"
        );
    }

    #[test]
    fn synthesised_wrangler_paths_resolve_to_declared_crate_with_optional_dot_prefixes() {
        for (crate_decl, crate_location) in [
            (".", ""),
            ("./", ""),
            ("././", ""),
            ("", ""),
            ("crates/cf", "crates/cf"),
            ("./crates/cf", "crates/cf"),
            (".hidden", ".hidden"),
        ] {
            for prefix in ["", "./"] {
                for nested in ["", "config", "config/deep"] {
                    let dir = tempdir().unwrap();
                    let root = dir.path();
                    let crate_dir = root.join(crate_location);
                    let manifest_rel = Path::new(prefix)
                        .join(crate_location)
                        .join(nested)
                        .join("wrangler.toml");
                    let manifest_dir = root.join(&manifest_rel).parent().unwrap().to_path_buf();
                    fs::create_dir_all(&manifest_dir).unwrap();
                    fs::create_dir_all(crate_dir.join("src")).unwrap();
                    fs::create_dir_all(crate_dir.join("build/worker")).unwrap();
                    fs::write(
                        crate_dir.join("Cargo.toml"),
                        "[package]\nname='custom-cf'\nversion='0.1.0'\n",
                    )
                    .unwrap();
                    let shim = crate_dir.join("build/worker/shim.mjs");
                    fs::write(&shim, "export default {};\n").unwrap();
                    let outcome = CloudflareCliAdapter
                        .synthesise_baseline_manifest(
                            root,
                            manifest_rel.to_str(),
                            Some(crate_decl),
                            None,
                            "demo",
                            None,
                            &[],
                        )
                        .unwrap();
                    let (relative, body) = outcome.into_iter().next().unwrap();
                    assert_eq!(relative, manifest_rel);
                    let doc: toml_edit::DocumentMut = body.parse().unwrap();
                    assert_eq!(doc["name"].as_str(), Some("custom-cf"));
                    let main = doc["main"].as_str().unwrap();
                    assert_eq!(
                        manifest_dir.join(main).canonicalize().unwrap(),
                        shim.canonicalize().unwrap(),
                        "crate={crate_decl:?}, manifest={manifest_rel:?}, main={main}"
                    );
                    let watch = doc["build"]
                        .get("watch_dir")
                        .and_then(toml_edit::Item::as_str)
                        .unwrap_or("./src");
                    assert_eq!(
                        manifest_dir.join(watch).canonicalize().unwrap(),
                        crate_dir.join("src").canonicalize().unwrap(),
                        "crate={crate_decl:?}, manifest={manifest_rel:?}, watch_dir={watch}"
                    );
                }
            }
        }
    }

    #[test]
    fn synthesised_wrangler_toml_honors_renamed_adapter_crate() {
        // with
        // `[adapters.cloudflare.adapter].manifest = "crates/cf-worker/wrangler.toml"`
        // + `[package].name = "cf-worker"`, clean-clone provision
        // must emit `name = "cf-worker"` — NOT the fallback
        // `demo-app-adapter-cloudflare`. Also covers the nested
        // manifest shape: the Cargo.toml sits at
        // `crates/cf-worker/Cargo.toml` while the manifest may be
        // one directory deeper (`crates/cf-worker/config/wrangler.toml`).
        let dir = tempdir().unwrap();
        let root = dir.path();
        let crate_dir = root.join("crates/cf-worker");
        fs::create_dir_all(crate_dir.join("config")).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"cf-worker\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let outcome = CloudflareCliAdapter
            .synthesise_baseline_manifest(
                root,
                Some("crates/cf-worker/config/wrangler.toml"),
                Some("crates/cf-worker"),
                None,
                "demo-app",
                None,
                &[],
            )
            .expect("baseline synthesis succeeds for nested renamed crate");
        let (rel, body) = outcome.into_iter().next().unwrap();
        assert_eq!(rel, PathBuf::from("crates/cf-worker/config/wrangler.toml"));
        assert!(
            body.contains(r#"name = "cf-worker""#),
            "wrangler.toml must name the renamed adapter crate (cf-worker) — got: {body}"
        );
        assert!(
            !body.contains(r#"name = "demo-app-adapter-cloudflare""#),
            "MUST NOT fall back to scaffold convention when the Cargo.toml exists further up: {body}"
        );
    }

    #[test]
    fn synthesis_refuses_a_worker_name_wrangler_rejects() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let crate_dir = root.join("crates/worker");
        fs::create_dir_all(&crate_dir).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"DemoWorker\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let synthesise = |crate_rel: Option<&str>, app_name: &str| {
            CloudflareCliAdapter.synthesise_baseline_manifest(
                root,
                Some("crates/worker/wrangler.toml"),
                crate_rel,
                None,
                app_name,
                None,
                &[],
            )
        };
        let error = synthesise(Some("crates/worker"), "demo")
            .expect_err("a mixed-case Worker name must not reach wrangler.toml");
        assert!(error.contains("`DemoWorker`"), "{error}");
        fs::remove_file(crate_dir.join("Cargo.toml")).unwrap();
        let derived = synthesise(None, "DemoApp").expect_err("derived app name is checked too");
        assert!(
            derived.contains("`DemoApp-adapter-cloudflare`"),
            "{derived}"
        );

        fs::write(
            crate_dir.join("wrangler.toml"),
            "name = \"legacy-worker\"\n",
        )
        .unwrap();
        synthesise(None, "DemoApp").expect("an existing wrangler.toml keeps its Worker name");
    }

    // ---------- provision_local_ contract suite (spec §"Per-adapter test contract") ----------

    #[test]
    fn provision_local_first_run_writes_expected_files() {
        // First-run fixture: empty crate dir, no wrangler.toml, no
        // .dev.vars. The CLI's bootstrap layer (the
        // `write_baseline_to_disk`) normally primes wrangler.toml via
        // `synthesise_baseline_manifest` BEFORE provision runs; this
        // test mirrors that step directly, then calls
        // `provision(Local)` on the seed.
        //
        // Contract: `wrangler.toml` lands at the resolved path;
        // `.dev.vars` lands next to it; BOTH files carry the
        // `# edgezero-provision: v1` schema header; wrangler.toml has a `[[kv_namespaces]]` entry bound to
        // `sessions`; `.dev.vars` has the __NAME overlay line.
        let dir = tempdir().expect("tempdir");
        let wrangler_path = dir.path().join("wrangler.toml");
        fs::write(
            &wrangler_path,
            synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
        )
        .expect("bootstrap wrangler.toml");
        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("first-run local provision succeeds");
        assert!(
            wrangler_path.exists(),
            "wrangler.toml exists at resolved path"
        );
        let dev_vars_path = dir.path().join(".dev.vars");
        assert!(
            dev_vars_path.exists(),
            ".dev.vars lands next to wrangler.toml: {}",
            dev_vars_path.display()
        );
        let wrangler = fs::read_to_string(&wrangler_path).expect("read wrangler.toml");
        assert!(
            wrangler.starts_with(EDGEZERO_PROVISION_HEADER),
            "wrangler.toml starts with schema header: {wrangler}"
        );
        assert!(wrangler.contains("EDGEZERO_RECORD_SHARDS"));
        assert!(!wrangler.contains("[[kv_namespaces]]"));
        let dev_vars = fs::read_to_string(&dev_vars_path).expect("read .dev.vars");
        assert!(
            dev_vars.starts_with(EDGEZERO_PROVISION_HEADER),
            ".dev.vars starts with schema header: {dev_vars}"
        );
        assert!(
            dev_vars.contains(r#"EDGEZERO__STORES__KV__SESSIONS__NAME="sessions""#),
            ".dev.vars carries the __NAME overlay: {dev_vars}"
        );
    }

    /// Locks the header-preservation contract for the case the sibling
    /// first-run test misses. The seeded fixture there uses
    /// `synthesise_wrangler_toml("demo", "build/worker/shim.mjs")` which ALREADY carries the
    /// header at line 1 -- a merge bug that stripped the header on
    /// re-serialisation would pass `starts_with(EDGEZERO_PROVISION_HEADER)`
    /// only because the seed matched, not because provision preserved it.
    /// This test starts from a wrangler.toml with the schema header at
    /// line 1 AND a couple of operator-added TOML lines, runs provision,
    /// and asserts the header STILL sits at line 1 on the output.
    #[test]
    fn provision_local_preserves_schema_header_at_line_1_after_merge() {
        let dir = tempdir().expect("tempdir");
        let wrangler_path = dir.path().join("wrangler.toml");
        // Seed matches the synthesiser shape, then adds an operator's
        // `main =` line below the header. If provision's toml_edit
        // round-trip re-orders root decor or drops the leading comment,
        // the header slides down.
        fs::write(
            &wrangler_path,
            "# edgezero-provision: v1\nname = \"demo\"\ncompatibility_date = \"2024-01-01\"\nmain = \"src/index.ts\"\n",
        )
        .expect("seed wrangler.toml");

        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("provision must succeed on a seeded wrangler.toml with operator edits");

        let wrangler = fs::read_to_string(&wrangler_path).expect("read wrangler.toml");
        let first_line = wrangler.lines().next().unwrap_or_default();
        assert_eq!(
            first_line, "# edgezero-provision: v1",
            "schema header must sit at line 1 after merge (bare `.starts_with(...)` masks a merge bug that slides the header down): {wrangler}"
        );
        // Operator's line still present.
        assert!(
            wrangler.contains("main = \"src/index.ts\""),
            "operator's `main` key must survive the merge: {wrangler}"
        );
    }

    #[test]
    fn provision_local_re_provision_is_byte_identical() {
        // Re-running provision on an already-provisioned fixture must
        // produce byte-identical wrangler.toml and .dev.vars — the
        // second run is a no-op at the file level. Any drift here
        // (rewriting a differently-formatted TOML, re-appending the
        // header, appending a duplicate __NAME line) would surface as
        // a byte mismatch.
        let dir = tempdir().expect("tempdir");
        let wrangler_path = dir.path().join("wrangler.toml");
        fs::write(
            &wrangler_path,
            synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
        )
        .expect("bootstrap wrangler.toml");
        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &kv_ids,
            secrets: &[],
        };
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("first local provision succeeds");
        let dev_vars_path = dir.path().join(".dev.vars");
        let wrangler_first = fs::read(&wrangler_path).expect("read wrangler.toml (first run)");
        let dev_vars_first = fs::read(&dev_vars_path).expect("read .dev.vars (first run)");
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("second local provision succeeds");
        let wrangler_second = fs::read(&wrangler_path).expect("read wrangler.toml (second run)");
        let dev_vars_second = fs::read(&dev_vars_path).expect("read .dev.vars (second run)");
        assert_eq!(
            wrangler_first, wrangler_second,
            "wrangler.toml must be byte-identical across two provision runs"
        );
        assert_eq!(
            dev_vars_first, dev_vars_second,
            ".dev.vars must be byte-identical across two provision runs"
        );
    }

    #[cfg(unix)]
    #[test]
    fn provision_local_zero_cloud_calls() {
        // Install a panicking `wrangler` shim on PATH: if ever
        // invoked, it prints to stderr and exits 42, which surfaces
        // as an `Err` out of any `Command::new("wrangler").output()`
        // caller. `provision(Local)` MUST NOT shell out — it operates
        // purely on local files (wrangler.toml + .dev.vars). A
        // successful `Ok(_)` here is the proof: had a regression
        // routed Local through a shell-out path, the shim would have
        // failed loudly instead.
        let _lock = path_mutation_guard().lock().expect("guard");
        let dir = tempdir().expect("tempdir");
        let wrangler_path = dir.path().join("wrangler.toml");
        fs::write(
            &wrangler_path,
            synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
        )
        .expect("bootstrap wrangler.toml");
        let fake = fake_wrangler_panicking();
        let _path = PathPrepend::new(fake.path());

        let kv_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_KV_ID]);
        let config_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_CONFIG_ID]);
        let secret_ids: Vec<ResolvedStoreId> = ResolvedStoreId::from_logicals(&[TEST_SECRET_ID]);
        let stores = ProvisionStores {
            config: &config_ids,
            kv: &kv_ids,
            secrets: &secret_ids,
        };
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("local provision must not shell out to wrangler");
    }

    #[test]
    fn provision_local_record_stores_upsert_durable_object_and_skip_kv_namespace() {
        let dir = tempdir().expect("tempdir");
        let wrangler_path = dir.path().join("wrangler.toml");
        fs::write(
            &wrangler_path,
            synthesise_wrangler_toml("demo", "build/worker/shim.mjs"),
        )
        .expect("bootstrap wrangler.toml");

        let kv_ids = ResolvedStoreId::from_logicals(&["identity", "cache"]);
        let stores = ProvisionStores {
            config: &[],
            kv: &kv_ids,
            secrets: &[],
        };

        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("first local record provision");
        // Second run must be idempotent (no duplicate binding or migration).
        CloudflareCliAdapter
            .provision(
                dir.path(),
                Some("wrangler.toml"),
                None,
                &stores,
                None,
                ProvisionMode::Local,
                false,
            )
            .expect("idempotent second local record provision");

        let rendered = fs::read_to_string(&wrangler_path).expect("read wrangler.toml");
        assert!(!rendered.contains("[[kv_namespaces]]"), "{rendered}");
        assert!(!rendered.contains("binding = \"identity\""), "{rendered}");
        assert_eq!(rendered.matches("[[durable_objects.bindings]]").count(), 1);
        assert!(
            rendered.contains("name = \"EDGEZERO_RECORD_SHARDS\""),
            "{rendered}"
        );
        assert!(
            rendered.contains("class_name = \"EdgeZeroRecordShard\""),
            "{rendered}"
        );
        assert_eq!(rendered.matches("[[migrations]]").count(), 1);
        assert!(
            rendered.contains("tag = \"edgezero-records-v1\""),
            "{rendered}"
        );
        assert!(
            rendered.contains("new_sqlite_classes = [\"EdgeZeroRecordShard\"]"),
            "{rendered}"
        );

        let dev_vars = fs::read_to_string(dir.path().join(".dev.vars")).expect("read .dev.vars");
        assert!(
            dev_vars.contains("EDGEZERO__STORES__KV__IDENTITY__NAME=\"identity\""),
            "{dev_vars}"
        );
        assert!(
            dev_vars.contains("EDGEZERO__STORES__KV__CACHE__NAME=\"cache\""),
            "{dev_vars}"
        );
    }
}
