//! Line-oriented env-file dedup shared by all adapters that
//! write provision-owned `.env` / `.dev.vars` files. Key-
//! normalised: a line whose key matches an existing commented
//! OR uncommented entry is skipped. See spec §"Merge mechanics"
//! → "Line-oriented".

use crate::atomic_file;
use crate::env_records::{decode_value, records};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

/// Schema-version header prepended to every provision-written
/// line-oriented file (`.env`, `.dev.vars`). Matches the header
/// synthesised TOML files (`wrangler.toml`, `fastly.toml`,
/// `spin.toml`, `runtime-config.toml`) carry. Kept as a single
/// crate-level constant so a future spec bump touches one line.
pub const EDGEZERO_PROVISION_HEADER: &str = "# edgezero-provision: v1";

/// Append each `<key>=<value>` line iff its normalised key does
/// NOT already appear in the file (commented OR uncommented).
/// Existing lines are preserved byte-for-byte. Creates the file
/// (and parent dirs) when absent.
///
/// Returns `Ok(true)` when the file was actually written (new lines
/// and/or a header landed) and `Ok(false)` when the call was a no-op
/// (everything deduped, or `dry_run`), so callers can report accurately
/// instead of counting candidates as writes.
///
/// # Errors
/// Returns an error string when the file cannot be read, when
/// the parent directory cannot be created, or when the write
/// fails.
#[inline]
pub fn append_lines_dedup(
    path: &Path,
    new_lines: &[String],
    dry_run: bool,
) -> Result<bool, String> {
    append_lines_dedup_with_header(path, None, new_lines, dry_run)
}

/// Same as [`append_lines_dedup`], but also ensures the file's first
/// content line is `header`. When `Some(hdr)` and the existing file
/// does not already contain a trimmed line matching `hdr`, the header
/// is prepended to the write output. Matches the spec's schema-
/// version-header contract: each provision-written line-oriented
/// file starts with `# edgezero-provision: v1` (or the equivalent
/// version comment), and re-provision does not duplicate it.
///
/// The header is compared to existing lines via trimmed-equality —
/// `normalised_key` returns `None` for comment-only lines like the
/// header, so the ordinary dedup path can't self-check it.
///
/// # Errors
/// Same as [`append_lines_dedup`].
#[inline]
pub fn append_lines_dedup_with_header(
    path: &Path,
    header: Option<&str>,
    new_lines: &[String],
    dry_run: bool,
) -> Result<bool, String> {
    reject_symlinked_target(path)?;
    let mut existing = String::new();
    if path.exists() {
        existing =
            fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    }
    validate_existing_records(&existing)?;
    // Seeded from the file's keys, then GROWN as we append so duplicate
    // keys WITHIN this batch are also deduped -- otherwise two new lines
    // sharing a key (e.g. two typed secrets that resolve to the same key)
    // both land, and a trailing blank-valued duplicate can win at load.
    let mut existing_keys: BTreeSet<String> = records(&existing)
        .iter()
        .filter_map(|record| record.assignment.map(|entry| entry.key.to_owned()))
        .collect();

    // Header decision: prepend only when the caller asked for one AND
    // the existing file has no trimmed-equal line already. Empty files
    // ("" plus absent) count as "no header present" so a fresh
    // provision writes it.
    let header_needed = header.filter(|hdr| {
        let trimmed_hdr = hdr.trim();
        !records(&existing)
            .iter()
            .any(|record| record.raw.trim() == trimmed_hdr)
    });

    let mut to_append = String::new();
    for line in new_lines {
        // Reject embedded newlines: a KEY=VALUE with a `\n` in the
        // VALUE would split into TWO lines in the emitted file, the
        // second of which the runtime env-loader picks up as an
        // arbitrary KEY=VALUE injection (spec §"env-file format
        // integrity"). The value is either an operator-provided env
        // override or a placeholder we control; both must be single-
        // line by contract.
        if line.contains('\n') || line.contains('\r') || line.contains('\0') {
            return Err(format!(
                "refusing to write line-oriented entry with embedded newline/carriage-return to {} -- \
                 an env-var value with `\\n` or `\\r` would split into multiple lines and let a \
                 downstream reader see an unintended KEY=VALUE injection",
                path.display()
            ));
        }
        let Some(key) = normalised_key(line) else {
            continue;
        };
        if existing_keys.contains(&key) {
            continue;
        }
        existing_keys.insert(key);
        to_append.push_str(line);
        if !line.ends_with('\n') {
            to_append.push('\n');
        }
    }

    // `dry_run` previews only: never touch the file or its mode.
    if dry_run {
        return Ok(false);
    }
    // Nothing to append and no header to prepend -- content is already
    // current. Still REPAIR the permissions of an existing file so an
    // idempotent re-provision tightens a 0644 secret-carriage file left
    // by an older run (before the 0600 tighten) or created out-of-band
    // down to 0600. No content was written, so still report `false`.
    if to_append.is_empty() && header_needed.is_none() {
        #[cfg(unix)]
        if path.exists() {
            set_restrictive_mode(path)?;
        }
        return Ok(false);
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }

    let mut combined = String::new();
    if let Some(hdr) = header_needed {
        combined.push_str(hdr);
        if !hdr.ends_with('\n') {
            combined.push('\n');
        }
    }
    combined.push_str(&existing);
    if !combined.is_empty() && !combined.ends_with(['\n', '\r']) {
        combined.push('\n');
    }
    combined.push_str(&to_append);
    atomic_file::replace(path, combined.as_bytes(), None)
        .map_err(|err| format!("write {}: {err}", path.display()))?;

    // The sibling file starts private. Ensure the final mode is exactly 0600,
    // including when a restrictive umask masked creation bits. Surface failures.
    #[cfg(unix)]
    set_restrictive_mode(path)?;
    Ok(true)
}

/// Describe preserved active store-name records that differ from the resolved
/// bindings. Only exact expected `EDGEZERO__STORES__*__NAME` keys are inspected;
/// other env values and quoted continuations never enter diagnostics. Multiline
/// selector values are redacted. A missing file produces no messages or writes.
///
/// # Errors
/// Returns an error for unreadable, symlinked or malformed env input.
#[inline]
pub fn preserved_name_conflicts(
    path: &Path,
    expected_lines: &[String],
) -> Result<Vec<String>, String> {
    reject_symlinked_target(path)?;
    let existing = match fs::read_to_string(path) {
        Ok(body) => body,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    validate_existing_records(&existing)?;
    let mut expected = BTreeMap::new();
    for line in expected_lines {
        for record in records(line) {
            if let Some(entry) = record.assignment
                && !entry.commented
                && entry.key.starts_with("EDGEZERO__STORES__")
                && entry.key.ends_with("__NAME")
            {
                expected
                    .entry(entry.key.to_owned())
                    .or_insert(decode_value(entry)?);
            }
        }
    }
    let mut messages = Vec::new();
    for record in records(&existing) {
        let Some(entry) = record.assignment.filter(|entry| !entry.commented) else {
            continue;
        };
        let Some(resolved) = expected.get(entry.key) else {
            continue;
        };
        let current = decode_value(entry)?;
        if current == *resolved {
            continue;
        }
        let displayed = if current.contains(['\r', '\n']) {
            "<multiline value>"
        } else {
            &current
        };
        messages.push(format!(
            "{}:{}: preserving active {}={displayed:?}; resolved binding is {resolved:?}. Update this operator-owned record if the new binding is intended.",
            path.display(), record.line, entry.key,
        ));
    }
    Ok(messages)
}

/// Upsert each managed `<key>=<value>` line into `path`, CONVERGING an
/// existing file to the managed values instead of skipping keys that
/// already appear.
///
/// For every managed line whose normalised key matches an EXISTING line
/// in the file, the existing line's value is replaced in place (first
/// occurrence wins; any later duplicate of that same key is dropped).
/// A managed key that is absent is appended. Every operator-authored
/// line -- other keys, comment-only lines, blanks -- is preserved
/// verbatim and in order. Within `managed_lines`, a later line sharing a
/// key with an earlier one is ignored (the FIRST is authoritative,
/// matching [`append_lines_dedup_with_header`]'s within-batch dedup).
///
/// This helper deliberately owns the supplied values. Provision hints use
/// [`append_lines_dedup_with_header`] instead, preserving operator overrides.
/// There are currently no in-tree production callers of this explicit upsert API.
///
/// Returns `Ok(true)` when the file content actually changed and
/// `Ok(false)` on a no-op (content already current, or `dry_run`). Like
/// the append fn, a no-op still repairs an existing file's mode to 0600.
///
/// # Errors
/// Same as [`append_lines_dedup_with_header`].
#[inline]
pub fn upsert_lines_with_header(
    path: &Path,
    header: Option<&str>,
    managed_lines: &[String],
    dry_run: bool,
) -> Result<bool, String> {
    reject_symlinked_target(path)?;
    let mut existing = String::new();
    if path.exists() {
        existing =
            fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    }

    // Ordered managed set, first-wins per normalised key. Reject embedded
    // newlines/carriage-returns for the same env-injection reason the
    // append path does.
    let mut managed: Vec<(String, &str)> = Vec::with_capacity(managed_lines.len());
    let mut managed_keys: BTreeSet<String> = BTreeSet::new();
    for line in managed_lines {
        if line.contains('\n') || line.contains('\r') || line.contains('\0') {
            return Err(format!(
                "refusing to write line-oriented entry with embedded newline/carriage-return to {} -- \
                 an env-var value with `\\n` or `\\r` would split into multiple lines and let a \
                 downstream reader see an unintended KEY=VALUE injection",
                path.display()
            ));
        }
        let Some(key) = normalised_key(line) else {
            continue;
        };
        if managed_keys.insert(key.clone()) {
            managed.push((key, line.as_str()));
        }
    }

    validate_existing_records(&existing)?;
    let mut consumed: BTreeSet<String> = BTreeSet::new();
    let mut combined = String::new();
    if let Some(hdr) = header.filter(|hdr| {
        !records(&existing)
            .iter()
            .any(|record| record.raw.trim() == hdr.trim())
    }) {
        combined.push_str(hdr);
        if !hdr.ends_with('\n') {
            combined.push('\n');
        }
    }
    for record in records(&existing) {
        if let Some(entry) = record.assignment
            && managed_keys.contains(entry.key)
        {
            if consumed.insert(entry.key.to_owned()) {
                let replacement = managed
                    .iter()
                    .find(|(key, _)| key == entry.key)
                    .map_or(record.raw, |(_, line)| *line);
                combined.push_str(replacement);
                if record.raw.ends_with("\r\n") {
                    combined.push_str("\r\n");
                } else if record.raw.ends_with('\n') {
                    combined.push('\n');
                } else if record.raw.ends_with('\r') {
                    combined.push('\r');
                } else {
                    // Preserve the absence of a final newline.
                }
            }
        } else {
            combined.push_str(record.raw);
        }
    }
    for (key, value) in &managed {
        if !consumed.contains(key) {
            if !combined.is_empty() && !combined.ends_with(['\n', '\r']) {
                combined.push('\n');
            }
            combined.push_str(value);
            combined.push('\n');
        }
    }

    // `dry_run` previews only: never touch the file or its mode.
    if dry_run {
        return Ok(false);
    }
    // Content already current: no write, but still repair a loose mode on
    // an existing file (symmetric with the append fn). Report `false`.
    if combined == existing {
        #[cfg(unix)]
        if path.exists() {
            set_restrictive_mode(path)?;
        }
        return Ok(false);
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    atomic_file::replace(path, combined.as_bytes(), None)
        .map_err(|err| format!("write {}: {err}", path.display()))?;
    #[cfg(unix)]
    set_restrictive_mode(path)?;
    Ok(true)
}

fn validate_existing_records(body: &str) -> Result<(), String> {
    if records(body)
        .iter()
        .any(|record| record.assignment.is_some_and(|entry| !entry.terminated))
    {
        return Err("refusing to edit an env file with an unterminated quoted value".to_owned());
    }
    Ok(())
}

/// Reject a target whose final component is a symlink, before a
/// provision/push write follows it.
///
/// Provision- and push-owned local files (`.env` / `.dev.vars` /
/// `.edgezero/.env`, Axum's `.edgezero/local-config-*.json`, Spin's
/// local KV `SQLite` db) are written with `fs::write` / `File::create`
/// / `Connection::open`, all of which FOLLOW a symlinked final
/// component and truncate (or create) the link's target. An operator
/// -- or a hostile tree fetched by CI -- that plants a symlink where
/// one of these files is expected would have the provision/push write
/// attacker-influenced content into the link's target, outside the
/// project tree.
///
/// `symlink_metadata` does not follow links, so a dangling symlink
/// (`is_symlink() == true`, target missing) is caught as well --
/// which matters, since a write through a dangling link happily
/// CREATES the target.
///
/// Scope: this guards the final component only. Symlink safety for
/// the parent chain belongs to the caller that resolves the path
/// against the project root -- see `edgezero-cli`'s `path_safety`,
/// which walks the manifest-declared components. This helper is a
/// generic writer and has no project root to bound a walk against.
///
/// # Errors
/// Returns an error when `path`'s final component is a symlink, or
/// when its metadata can't be read for a reason other than "missing".
#[inline]
pub fn reject_symlinked_target(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(md) if md.file_type().is_symlink() => Err(format!(
            "refusing to write `{}`: it is a symlink, and the write would follow the link \
             and overwrite (or create) its target outside the project tree. Replace the \
             symlink with a regular file",
            path.display()
        )),
        // Not a symlink, or does not exist yet (the common
        // first-provision case): nothing to reject.
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        // Anything else (permission denied on the parent, etc.) is
        // surfaced rather than silently treated as "safe".
        Err(err) => Err(format!(
            "failed to inspect `{}` for symlink safety: {err}",
            path.display()
        )),
    }
}

/// Reject a symlink at ANY existing component from `start` down to
/// `candidate`, before a caller creates directories or opens/writes a
/// file at `candidate`.
///
/// [`reject_symlinked_target`] only guards the final component; a
/// symlinked INTERMEDIATE directory (e.g. a `.spin` that points
/// elsewhere) would still have `create_dir_all` / a subsequent open
/// escape the project tree. This walks each component instead, bounded
/// by `start` -- a trusted root inside the project, such as the
/// manifest root -- so legitimate symlinks ABOVE the project (macOS's
/// `/tmp -> /private/tmp`, say) are never inspected.
///
/// Components that don't exist yet are fine (first write creates them
/// from EdgeZero-owned code). `symlink_metadata` doesn't follow links,
/// so a dangling symlink is caught too.
///
/// # Errors
/// Returns an error naming the offending symlinked component, or a
/// non-`NotFound` metadata read failure.
#[inline]
pub fn reject_symlink_components(start: &Path, candidate: &Path) -> Result<(), String> {
    let mut walk = start.to_path_buf();
    for comp in candidate
        .strip_prefix(start)
        .unwrap_or(candidate)
        .components()
    {
        walk.push(comp.as_os_str());
        match fs::symlink_metadata(&walk) {
            Ok(md) if md.file_type().is_symlink() => {
                return Err(format!(
                    "refusing to use `{}`: `{}` is a symlink, so the write would escape the \
                     project tree. Replace it with a regular file or directory",
                    candidate.display(),
                    walk.display()
                ));
            }
            // Missing intermediate is fine -- EdgeZero creates it.
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Ok(_) => {}
            Err(err) => {
                return Err(format!(
                    "failed to inspect `{}` for symlink safety: {err}",
                    walk.display()
                ));
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn set_restrictive_mode(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(|err| format!("chmod 0600 {}: {err}", path.display()))
}

/// Strip at most ONE leading `#` + adjacent whitespace, then
/// parse `<key>=<value>` and return the trimmed key. Returns
/// `None` for blank lines and comment-only lines.
///
/// Single-`#` semantics matter: `## KEY=value` (double hash —
/// the markdown-style heading shape some operators use as
/// section separators inside `.env` files) is NOT treated as
/// a commented `KEY=value` line; it returns `Some("# KEY")`
/// (with the second `#` embedded in the key) so dedup does NOT
/// collapse `## KEY=v` and `KEY=v` into each other.
pub(crate) fn normalised_key(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    // Strip exactly ONE leading `#`, then any whitespace that
    // follows it — `# KEY=value`, `#KEY=value`, and `KEY=value`
    // all normalise to the same key; `## KEY` does NOT.
    let after_hash = trimmed.strip_prefix('#').unwrap_or(trimmed);
    let stripped = after_hash.trim_start();
    let (raw_key, _) = stripped.split_once('=')?;
    let key = raw_key.trim();
    if key.is_empty() {
        None
    } else {
        Some(key.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn name_conflicts_ignore_comments_secret_continuations_and_equivalent_quotes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        let key = "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME";
        let body = format!(
            "{key}=\"app_config\"\r\n# {key}=disabled\r\nTOKEN=\"first\r\n{key}=PRIVATE_CONTINUATION\r\nlast\"\r\nOTHER=PRIVATE_SIBLING\r\n"
        );
        fs::write(&path, &body).unwrap();
        let conflicts = preserved_name_conflicts(&path, &[format!("{key}=app_config")]).unwrap();
        assert!(conflicts.is_empty(), "{conflicts:?}");
        assert_eq!(fs::read_to_string(path).unwrap(), body);
    }

    #[test]
    fn name_conflicts_redact_multiline_selectors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        let key = "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME";
        let body = format!("{key}=\"PRIVATE_FIRST\nPRIVATE_LAST\"\n");
        fs::write(&path, &body).unwrap();
        let diagnostics = preserved_name_conflicts(&path, &[format!("{key}=prod_config")])
            .unwrap()
            .join("\n");
        assert!(diagnostics.contains("<multiline value>"));
        assert!(diagnostics.contains("prod_config"));
        assert!(!diagnostics.contains("PRIVATE_"));
        assert_eq!(fs::read_to_string(path).unwrap(), body);
    }

    #[test]
    fn name_conflict_inspection_does_not_create_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("missing");
        let path = parent.join(".env");
        let conflicts = preserved_name_conflicts(&path, &[]).unwrap();
        assert!(conflicts.is_empty(), "{conflicts:?}");
        assert!(!parent.exists());
    }
    #[cfg(unix)]
    #[test]
    fn append_atomically_replaces_the_file_without_changing_existing_links() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        let link = dir.path().join("old-env");
        fs::write(&path, "TOKEN=operator-secret\n").unwrap();
        fs::hard_link(&path, &link).unwrap();
        append_lines_dedup(&path, &["NEW_KEY=value".to_owned()], false).unwrap();
        assert_eq!(fs::read_to_string(link).unwrap(), "TOKEN=operator-secret\n");
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    #[test]
    fn managed_upsert_preserves_quoted_records_and_line_endings() {
        for quote in ['\'', '"', '`'] {
            let dir = TempDir::new().unwrap();
            let path = dir.path().join(".env");
            let secret = format!(
                "TOKEN={quote}line one\r\nMANAGED=inside secret\r\n# edgezero-provision: v1\r\nline four{quote}\r\n"
            );
            let original = format!("{secret}MANAGED=old\r\nKEEP=bytes");
            fs::write(&path, original).unwrap();
            upsert_lines_with_header(
                &path,
                Some(EDGEZERO_PROVISION_HEADER),
                &["MANAGED=new".to_owned()],
                false,
            )
            .unwrap();
            let result = fs::read_to_string(&path).unwrap();
            assert_eq!(
                result,
                format!("{EDGEZERO_PROVISION_HEADER}\n{secret}MANAGED=new\r\nKEEP=bytes")
            );
        }
    }

    #[test]
    fn append_does_not_deduplicate_against_secret_continuations() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        fs::write(&path, "TOKEN=`first\nMANAGED=inside\nlast`\n").unwrap();
        append_lines_dedup(&path, &["MANAGED=outside".to_owned()], false).unwrap();
        assert!(
            fs::read_to_string(path)
                .unwrap()
                .ends_with("MANAGED=outside\n")
        );
    }

    /// Regression: a symlinked
    /// `.env` let provision write THROUGH the link and clobber a file
    /// outside the project tree, then chmod that victim to 0600.
    #[cfg(unix)]
    #[test]
    fn refuses_to_write_through_a_symlinked_target() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new().unwrap();
        let victim = dir.path().join("victim-outside-project");
        fs::write(&victim, "OPERATOR DATA\n").unwrap();
        let link = dir.path().join(".env");
        symlink(&victim, &link).unwrap();

        let err = append_lines_dedup(&link, &["INJECTED=value".to_owned()], false)
            .expect_err("a symlinked env-file target must be refused");
        assert!(err.contains("is a symlink"), "{err}");

        // The load-bearing assertion: the link target is untouched.
        assert_eq!(fs::read_to_string(&victim).unwrap(), "OPERATOR DATA\n");
    }

    /// A DANGLING symlink is the nastier case: `fs::write` through it
    /// CREATES the target, so "the target doesn't exist" is not a
    /// reason to allow the write.
    #[cfg(unix)]
    #[test]
    fn refuses_to_write_through_a_dangling_symlink() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new().unwrap();
        let victim = dir.path().join("does-not-exist-yet");
        let link = dir.path().join(".env");
        symlink(&victim, &link).unwrap();

        let err = append_lines_dedup(&link, &["INJECTED=value".to_owned()], false)
            .expect_err("a dangling symlink target must be refused");
        assert!(err.contains("is a symlink"), "{err}");
        assert!(
            !victim.exists(),
            "the refused write must not have created the link target"
        );
    }

    #[test]
    fn appends_new_lines_and_skips_existing_keys() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        fs::write(&path, "AAA=existing\n").unwrap();
        append_lines_dedup(&path, &["AAA=NEW".to_owned(), "BBB=NEW".to_owned()], false).unwrap();
        let after = fs::read_to_string(&path).unwrap();
        // AAA stays at the operator value; BBB appended.
        assert!(after.contains("AAA=existing"));
        assert!(after.contains("BBB=NEW"));
        assert!(!after.contains("AAA=NEW"));
    }

    #[test]
    fn dedup_treats_commented_and_uncommented_form_as_same_key() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        // Operator already uncommented + edited the override line.
        fs::write(&path, "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=staging\n").unwrap();
        // Re-provision would otherwise re-add the commented form.
        append_lines_dedup(
            &path,
            &["# EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY=app_config".to_owned()],
            false,
        )
        .unwrap();
        let after = fs::read_to_string(&path).unwrap();
        let occurrences = after
            .lines()
            .filter(|line| {
                normalised_key(line).as_deref() == Some("EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY")
            })
            .count();
        assert_eq!(
            occurrences, 1,
            "commented override must NOT reappear: {after}"
        );
    }

    #[test]
    fn dedup_collapses_duplicate_keys_within_one_batch() {
        // Two batched entries sharing a key (e.g. two typed secrets that
        // resolve to the same key) must collapse to the FIRST — otherwise
        // a trailing blank-valued duplicate can win at load time.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        append_lines_dedup(
            &path,
            &[
                "DEMO_API_TOKEN=real".to_owned(),
                "DEMO_API_TOKEN=".to_owned(),
            ],
            false,
        )
        .unwrap();
        let after = fs::read_to_string(&path).unwrap();
        let occurrences = after
            .lines()
            .filter(|line| normalised_key(line).as_deref() == Some("DEMO_API_TOKEN"))
            .count();
        assert_eq!(
            occurrences, 1,
            "duplicate batch keys must collapse: {after}"
        );
        assert!(
            after.contains("DEMO_API_TOKEN=real"),
            "the FIRST occurrence must win: {after}"
        );
    }

    #[test]
    fn dry_run_makes_no_write() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        fs::write(&path, "KEEP=me\n").unwrap();
        let before = fs::metadata(&path).unwrap().modified().unwrap();
        append_lines_dedup(&path, &["NEW=x".to_owned()], true).unwrap();
        let after = fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn normalised_key_strips_at_most_one_leading_hash() {
        // Uncommented and single-hash forms dedup against each other:
        assert_eq!(normalised_key("KEY=v"), Some("KEY".into()));
        assert_eq!(normalised_key("#KEY=v"), Some("KEY".into()));
        assert_eq!(normalised_key("# KEY=v"), Some("KEY".into()));
        assert_eq!(normalised_key("  # KEY=v"), Some("KEY".into()));

        // Double-hash leaves the second `#` in the key → DIFFERENT
        // normalised key. Operator section separators using `## …`
        // stay intact.
        assert_eq!(normalised_key("## KEY=v"), Some("# KEY".into()));

        // Comment-only lines return None.
        assert_eq!(normalised_key("# comment"), None);
        assert_eq!(normalised_key("### header"), None);
        assert_eq!(normalised_key(""), None);
    }

    #[test]
    fn rejects_new_lines_with_embedded_newline_to_prevent_env_injection() {
        // An operator whose env-overlay value contains `\n` would
        // otherwise split into a second `KEY=VALUE` line on emit,
        // silently injecting an unintended env-var into the runtime.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        let injection = "EDGEZERO__STORES__KV__SESSIONS__NAME=sess\nMALICIOUS=1".to_owned();
        let err = append_lines_dedup(&path, &[injection], false)
            .expect_err("newline in value must be rejected");
        assert!(
            err.contains("embedded newline"),
            "error names the defect: {err}"
        );
        // File must not have been written.
        assert!(
            !path.exists(),
            "no file created on rejection: {}",
            path.display()
        );
    }

    #[test]
    fn rejects_new_lines_with_embedded_carriage_return() {
        // CR-only injection would work on Windows-style parsers; also
        // reject so the contract is line-terminator-agnostic.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        let injection = "KEY=value\rSECOND=2".to_owned();
        let err = append_lines_dedup(&path, &[injection], false).expect_err("CR must be rejected");
        assert!(
            err.contains("carriage-return"),
            "error names the defect: {err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn written_file_has_mode_0600_to_protect_operator_secrets() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".dev.vars");
        append_lines_dedup(&path, &["SECRET_KEY=placeholder".to_owned()], false).unwrap();
        let meta = fs::metadata(&path).unwrap();
        let mode = meta.permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "provision-written env files must be owner-read/write only; got {mode:o}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn noop_reprovision_repairs_loose_permissions_to_0600() {
        use std::os::unix::fs::PermissionsExt as _;
        // A pre-existing env file left world-readable (0644) with content
        // that is already current -- an idempotent re-provision has nothing
        // to append, but must still tighten the mode to 0600.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".dev.vars");
        fs::write(&path, "SECRET_KEY=placeholder\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        let wrote =
            append_lines_dedup(&path, &["SECRET_KEY=placeholder".to_owned()], false).unwrap();
        assert!(
            !wrote,
            "no new content should be appended on a re-provision"
        );
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "a no-op re-provision must repair 0644 -> 0600; got {mode:o}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn dry_run_noop_does_not_touch_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        // dry-run previews only: it must not chmod the existing file.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".dev.vars");
        fs::write(&path, "SECRET_KEY=placeholder\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        append_lines_dedup(&path, &["SECRET_KEY=placeholder".to_owned()], true).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o644,
            "dry-run must leave permissions untouched; got {mode:o}"
        );
    }

    #[test]
    fn creates_file_when_absent() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("nested/subdir/.env");
        assert!(!path.exists());
        append_lines_dedup(&path, &["NEW=x".to_owned()], false).unwrap();
        assert!(path.exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), "NEW=x\n");
    }

    #[test]
    fn header_is_prepended_on_first_write() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        append_lines_dedup_with_header(
            &path,
            Some("# edgezero-provision: v1"),
            &["AAA=1".to_owned()],
            false,
        )
        .unwrap();
        let after = fs::read_to_string(&path).unwrap();
        assert!(
            after.starts_with("# edgezero-provision: v1"),
            "header must be first line: {after}"
        );
        assert!(after.contains("AAA=1"));
    }

    #[test]
    fn header_is_not_reprepended_when_already_present() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        fs::write(&path, "# edgezero-provision: v1\nAAA=existing\n").unwrap();
        append_lines_dedup_with_header(
            &path,
            Some("# edgezero-provision: v1"),
            &["BBB=NEW".to_owned()],
            false,
        )
        .unwrap();
        let after = fs::read_to_string(&path).unwrap();
        let header_count = after
            .lines()
            .filter(|line| line.trim() == "# edgezero-provision: v1")
            .count();
        assert_eq!(header_count, 1, "header must appear exactly once: {after}");
        assert!(after.contains("AAA=existing"));
        assert!(after.contains("BBB=NEW"));
    }

    #[test]
    fn header_is_prepended_when_operator_file_has_no_header() {
        // Operator wrote the file by hand before provision ever ran;
        // a subsequent provision must prepend the header.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        fs::write(&path, "AAA=operator_set\n").unwrap();
        append_lines_dedup_with_header(
            &path,
            Some("# edgezero-provision: v1"),
            &["BBB=NEW".to_owned()],
            false,
        )
        .unwrap();
        let after = fs::read_to_string(&path).unwrap();
        assert!(
            after.starts_with("# edgezero-provision: v1"),
            "header must be prepended above operator content: {after}"
        );
        assert!(after.contains("AAA=operator_set"));
        assert!(after.contains("BBB=NEW"));
    }

    #[test]
    fn header_matches_ignore_leading_and_trailing_whitespace() {
        // If the operator hand-indented the header, we still count
        // it as present and don't add a second one.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        fs::write(&path, "  # edgezero-provision: v1  \nAAA=x\n").unwrap();
        append_lines_dedup_with_header(
            &path,
            Some("# edgezero-provision: v1"),
            &["BBB=x".to_owned()],
            false,
        )
        .unwrap();
        let after = fs::read_to_string(&path).unwrap();
        let header_count = after
            .lines()
            .filter(|line| line.trim() == "# edgezero-provision: v1")
            .count();
        assert_eq!(header_count, 1, "trim-equality must dedup: {after}");
    }

    #[test]
    fn upsert_replaces_existing_value_appends_missing_and_preserves_operator_lines() {
        // Upsert must CONVERGE: rewrite the value of a managed key that
        // already exists, append a managed key that is absent, and leave
        // operator-authored lines (other keys, comments, blanks) intact
        // and in order.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        fs::write(
            &path,
            "# operator note\nEDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=app_config\n\nOPERATOR_SECRET=keepme\n",
        )
        .unwrap();
        let changed = upsert_lines_with_header(
            &path,
            None,
            &[
                "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=prod_config".to_owned(),
                "EDGEZERO__STORES__KV__SESSIONS__NAME=sessions".to_owned(),
            ],
            false,
        )
        .unwrap();
        assert!(changed, "a value replacement + append must report a write");
        let after = fs::read_to_string(&path).unwrap();
        // Managed value converged to the new platform name.
        assert!(
            after.contains("EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=prod_config"),
            "existing managed value replaced: {after}"
        );
        assert!(
            !after.contains("=app_config\n") && !after.ends_with("=app_config"),
            "stale value must not linger: {after}"
        );
        // Absent managed key appended.
        assert!(
            after.contains("EDGEZERO__STORES__KV__SESSIONS__NAME=sessions"),
            "absent managed key appended: {after}"
        );
        // Operator lines preserved.
        assert!(
            after.contains("# operator note"),
            "comment preserved: {after}"
        );
        assert!(
            after.contains("OPERATOR_SECRET=keepme"),
            "operator key preserved: {after}"
        );
    }

    #[test]
    fn upsert_is_a_no_op_when_values_already_current() {
        // Re-running upsert with the same managed values must not rewrite
        // the file (returns false), so a converged file is stable.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        fs::write(
            &path,
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=prod_config\n",
        )
        .unwrap();
        let changed = upsert_lines_with_header(
            &path,
            None,
            &["EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME=prod_config".to_owned()],
            false,
        )
        .unwrap();
        assert!(!changed, "unchanged content must report no write");
    }

    #[test]
    fn upsert_drops_later_duplicate_of_a_managed_key() {
        // A file carrying two lines for the same managed key converges to
        // ONE line at the first position, holding the managed value.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        fs::write(
            &path,
            "EDGEZERO__STORES__KV__SESSIONS__NAME=old_a\nKEEP=me\nEDGEZERO__STORES__KV__SESSIONS__NAME=old_b\n",
        )
        .unwrap();
        upsert_lines_with_header(
            &path,
            None,
            &["EDGEZERO__STORES__KV__SESSIONS__NAME=sessions".to_owned()],
            false,
        )
        .unwrap();
        let after = fs::read_to_string(&path).unwrap();
        let occurrences = after
            .lines()
            .filter(|line| {
                normalised_key(line).as_deref() == Some("EDGEZERO__STORES__KV__SESSIONS__NAME")
            })
            .count();
        assert_eq!(
            occurrences, 1,
            "duplicate managed-key lines collapse: {after}"
        );
        assert!(
            after.contains("KEEP=me"),
            "operator line preserved: {after}"
        );
        assert!(!after.contains("old_b"), "later duplicate dropped: {after}");
    }

    #[test]
    fn upsert_prepends_header_and_creates_file_when_absent() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("nested/.env");
        let changed = upsert_lines_with_header(
            &path,
            Some(EDGEZERO_PROVISION_HEADER),
            &["EDGEZERO__STORES__KV__SESSIONS__NAME=sessions".to_owned()],
            false,
        )
        .unwrap();
        assert!(changed);
        let after = fs::read_to_string(&path).unwrap();
        assert!(
            after.starts_with(EDGEZERO_PROVISION_HEADER),
            "header prepended: {after}"
        );
        assert!(after.contains("EDGEZERO__STORES__KV__SESSIONS__NAME=sessions"));
    }

    #[test]
    fn upsert_dry_run_does_not_write() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        upsert_lines_with_header(
            &path,
            Some(EDGEZERO_PROVISION_HEADER),
            &["EDGEZERO__STORES__KV__SESSIONS__NAME=sessions".to_owned()],
            true,
        )
        .unwrap();
        assert!(!path.exists(), "dry-run must not create the file");
    }

    #[test]
    fn header_dry_run_does_not_write() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(".env");
        // File missing entirely — dry-run must NOT create it.
        append_lines_dedup_with_header(
            &path,
            Some("# edgezero-provision: v1"),
            &["AAA=x".to_owned()],
            true,
        )
        .unwrap();
        assert!(!path.exists(), "dry-run must not create file");
    }
}
