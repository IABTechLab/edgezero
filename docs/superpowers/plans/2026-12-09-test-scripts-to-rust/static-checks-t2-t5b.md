Part of the [test scripts to Rust plan](../2026-12-09-test-scripts-to-rust.md).
Read its Global Constraints, Context Per Task and Review Focus first.

## Shared context for T2–T7: the `check` usage string and shared rules

Each task appends its selector to the usage string `check [all|dependencies|forwarding|image-optimizer]`,
in task order: T2 `placeholder-pins`, T3 `legacy-typed-reads`, T4 `geo-dependencies|native-store-dependencies`,
T5 `feature-matrix`, T5b `ci-gate-docs`, T6 `legacy-outbound-api`, T7 `docs-contract`. After T7 it is
`check [all|dependencies|forwarding|image-optimizer|placeholder-pins|legacy-typed-reads|geo-dependencies|native-store-dependencies|feature-matrix|ci-gate-docs|legacy-outbound-api|docs-contract]`.
It is written in three places: the two `select()` error strings, help line 1, and the assertion in
the `H/src/main.rs` test `static_check_help_runs_without_provider_tools_or_fixture_output` ("the help test").

The help text is three lines:
- Line 1 is `edgezero-test-harness {usage}`.
- Line 2 stays `Repository checks; no provider runtime or fixture initialization.`
- T5 adds line 3, `` `all` excludes feature-matrix, which runs cargo check over every adapter's native feature sets. ``

`run_at()` order after T5b:
1. `image_optimizer::invalidate`
2. placeholder-pins
3. legacy-typed-reads
4. ci-gate-docs
5. dependencies
6. geo-dependencies
7. native-store-dependencies
8. forwarding
9. image-optimizer
10. feature-matrix, which runs only for `Selection::FeatureMatrix`

Rules for T2–T5b:
- No new file under `H/src/checks/` names a retired `scripts/…` path. T1's
  `retired_scripts_have_no_live_callers` scans every tracked file outside `docs/superpowers/**`,
  `docs/audits/**`, `CHANGELOG.md` and `H/src/tooling/**`.
- T2–T4 commit their recorded cases as files under `H/src/checks/`. The Rust tests read them with
  `include_str!`, and the old-script driver replays the same file, so every failing fixture is
  shown to fail the old script.
- Driver output and divergence probes go in the PR description.
- Deleting steps follow the commit recipe: record evidence, `git rm`, edit, rerun gates, then stage
  with directory pathspecs.

---

## Task T2: `check placeholder-pins`

**Files:**
- Create: `H/src/checks/placeholders.rs`. The name must not contain `pin`: the check scans `*pin*.rs`.
- Create: `H/src/checks/placeholder_pin_cases.tsv` (content below).
- Modify: `H/src/checks.rs`:
  - add `mod placeholders;` and `Selection::PlaceholderPins` (in `All`);
  - add the selector, the T2 usage string and the `run_at()` branch;
  - add `rust_sources`, `file_tree` and `replay_source_cases`;
  - extend the selection test.
- Modify: `H/src/main.rs`, the help test: use the T2 usage string.
- Modify: `crates/edgezero-core/tests/canonical_form_pins.rs:4`. It becomes
  ``//! `scripts/test_integration.sh check placeholder-pins` (per spec section 13.1) which``.
  It is a live caller and a scanned pin file. The new line has no placeholder form.
- Modify: `.github/workflows/test.yml`: delete step `No placeholder pins`.
- Modify: `H/README.md`:
  - Add `scripts/test_integration.sh check placeholder-pins` to the static-checks code block.
  - After "compiles the actual forwarding guide example.", add "`placeholder-pins` rejects
    placeholder hashes in `*pin*.rs` files under `crates/` and `examples/`, `target/` included."
  - Change the layout line `static dependency audits and forwarding doctest` to
    `static repository checks`.
- Modify: `H/src/tooling/scripts_inventory.rs`: remove the script from `PENDING`.
- Modify: `H/src/tooling/workflows.rs`: append it to `RETIRED_SCRIPTS`.
- Delete: `scripts/check_no_placeholder_pins.sh`

**Interfaces:**
- Consumes: `crate::evidence::{Result, require}`; from T1, `PENDING`, `RETIRED_SCRIPTS`,
  `retired_scripts_have_no_live_callers` and `scripts_directory_matches_the_inventory`.
- Produces, in `H/src/checks.rs`. T3 consumes all three functions.
  - `pub(super) fn rust_sources(root: &Path, keep: fn(&Path) -> bool) -> Result<Vec<(String, String)>>`.
    - It walks `root/crates` and `root/examples` recursively, `target/` included.
    - It returns `(root-relative path with '/', lossy UTF-8 text)` for every regular file passing
      `keep`, sorted by path.
    - A missing root, an unreadable directory, or any I/O error other than `NotFound` below a root
      returns `Err`. A vanished entry is skipped.
    - A symlink whose path passes `keep` returns `Err("symlinked file in a source scan: {path}")`.
      Other symlinks are ignored, and symlinked directories are not descended (`find`, `grep -r`).
  - `#[cfg(test)] pub(super) fn file_tree(files: &[(&str, &[u8])]) -> tempfile::TempDir`. A path
    ending in `/` creates an empty directory.
  - `#[cfg(test)] pub(super) fn replay_source_cases(cases: &str, run: fn(&Path) -> Result<()>) -> usize`.
    - It splits each non-`#` row with `splitn(3, '\t')` into `expected`, `path` and `line`, since
      the line may contain tabs.
    - It runs `run` on a tree of `crates/clean/tests/clean_pins.rs` (`const SHA: &str = "4f2a9c";`),
      `examples/` and `path` holding `line`.
    - `ok` must give `Ok`. Anything else must give an `Err` containing `: violation: {expected}`.
    - It panics naming the row, and returns the row count.
  - `Selection::PlaceholderPins`.

**`H/src/checks/placeholder_pin_cases.tsv`** (TAB-separated; recorded with the Step 5 driver):
```text
# expected (ok, or the text after ": violation: ")	path	line
placeholder pin — ...	crates/a/tests/pins.rs	const SHA: &str = "...";
placeholder pin — ellipsis (…)	crates/a/tests/pins.rs	const SHA: &str = "…";
placeholder pin — fixed-hex-value	crates/a/tests/pins.rs	const SHA: &str = "fixed-hex-value";
placeholder pin — FIXME_SHA	crates/a/tests/pins.rs	const SHA: &str = "FIXME_SHA";
placeholder pin — deadbeef placeholder	crates/a/tests/pins.rs	const SHA: &str = "deadbeef";
placeholder pin — <hex> placeholder	crates/a/tests/pins.rs	const SHA: &str = "<hex>";
placeholder pin — all-zero placeholder	crates/a/tests/pins.rs	const SHA: &str = "0000000000000000";
placeholder pin — deadbeef placeholder	crates/a/tests/pins.rs	/* placeholder */ const SHA: &str = "deadbeef";
placeholder pin — deadbeef placeholder	crates/a/tests/pins.rs	placeholder: "deadbeef"
placeholder pin — deadbeef placeholder	crates/a/tests/pins.rs	const SHA: &str = "deadbeef"; // TODO
placeholder pin — all-zero placeholder	crates/a/tests/pins.rs	const SHA: &str = "deadbeef0000000000000000";
placeholder pin — deadbeef placeholder	examples/b/target/debug/out/pin.rs	const SHA: &str = "deadbeef";
placeholder pin — deadbeef placeholder	crates/a/src/spin.rs	const SHA: &str = "deadbeef";
placeholder pin — deadbeef placeholder	crates/a/.pin.rs	const SHA: &str = "deadbeef";
ok	crates/a/tests/pins.rs	const SHA: &str = "000000000000000";
ok	crates/a/tests/pins.rs	const SHA: &str = "DEADBEEF";
ok	crates/a/tests/pins.rs	const SHA: &str = "deadbeef"; // placeholder until computed
ok	crates/a/tests/pins.rs	// refuses deadbeef
ok	crates/a/tests/pins.rs	// Phase A: deadbeef
ok	crates/a/tests/pins.rs	// spec section 13.1 deadbeef
ok	crates/a/src/lib.rs	const SHA: &str = "deadbeef";
ok	crates/a/src/PIN.rs	const SHA: &str = "deadbeef";
ok	crates/a/pin/lib.rs	const SHA: &str = "deadbeef";
ok	crates/a/src/pins.txt	const SHA: &str = "deadbeef";
ok	scripts/pin.rs	const SHA: &str = "deadbeef";
```

- [ ] **Step 1: Write the failing tests**
  - `placeholders.rs`:
    - `pin_scope_is_the_case_sensitive_find_glob`. `is_pin_file` is true for
      `crates/edgezero-core/tests/canonical_form_pins.rs`, `crates/x/src/spin.rs`,
      `examples/b/target/debug/out/pin.rs` and `crates/x/.pin.rs`. It is false for
      `crates/x/src/lib.rs`, `crates/x/src/PIN.rs`, `crates/x/src/pins.txt`, `crates/x/pin/lib.rs`
      and `crates/edgezero-test-harness/src/checks/placeholders.rs`.
    - `violations_name_path_line_and_label`.
      `violations("crates/a/tests/pins.rs", "// ok\nconst SHA: &str = \"deadbeef\";\n")` equals
      `["crates/a/tests/pins.rs:2:const SHA: &str = \"deadbeef\";: violation: placeholder pin — deadbeef placeholder"]`.
    - `each_matching_form_on_a_line_counts_separately`: `"deadbeef0000000000000000"` gives two
      violations, deadbeef first.
    - `placeholder_cases_match_the_recorded_script_results`. `replay_source_cases(include_str!("placeholder_pin_cases.tsv"), run)`
      returns 25.
    - `placeholder_scan_with_no_pin_files_is_an_error`. Given only `crates/a/src/lib.rs` (deadbeef)
      and `examples/`, the result is an `Err` containing
      `no pin files found under crates/ or examples/`.
    - `symlinked_pin_file_is_an_error` (unix). Given `examples/`, the clean pin file and a symlink
      `crates/a/src/link_pin.rs` pointing at a deadbeef `.txt`, the result is an `Err` containing
      `symlinked file in a source scan: crates/a/src/link_pin.rs`.
  - `checks.rs`:
    - `rust_sources_walk_crates_and_examples_including_target`.
      - Tree: `crates/a/src/lib.rs`, `crates/a/target/debug/out/gen.rs` (bytes `gen\xff`),
        `examples/b/src/pin.rs`, `crates/a/README.md`, `scripts/x.rs`.
      - Keeping `.rs` yields the three `.rs` paths under `crates/` and `examples/` in order, and
        the generated file's text is `"gen\u{fffd}"`.
      - Without `examples/` the call returns `Err`.
    - `rust_sources_reject_a_symlinked_file_they_would_read` (unix; tree `crates/a/src/lib.rs` and
      `examples/`).
      - The symlink `crates/a/src/link.rs -> lib.rs` gives an `Err` naming it.
      - With it replaced by `crates/a/src/notes.txt -> lib.rs` and the directory symlink
        `crates/b -> a`, the result is `Ok` with only `crates/a/src/lib.rs`.
    - Add `"placeholder-pins"` to `static_checks_have_one_explicit_selection_without_runtime_arguments`.

- [ ] **Step 2: Verify they fail.** Run
  `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml checks::`.
  Expected: compile errors for the missing functions.

- [ ] **Step 3: Implement**
  - `is_pin_file`: the file name ends in `.rs`, and the part before `.rs` contains `pin`.
    Case-sensitive, as `find -name "*pin*.rs"` is.
  - `violations(path, text)` checks seven `(label, needle)` pairs in order:
    - `...`;
    - `ellipsis (…)`, needle `…`;
    - `fixed-hex-value`;
    - `FIXME_SHA`;
    - `deadbeef placeholder`, needle `deadbeef`;
    - `<hex> placeholder`, needle `<hex>`;
    - `all-zero placeholder`, needle sixteen `0` (the same as `0\{16,\}`).

    Each line containing a needle emits `{path}:{n}:{line}: violation: placeholder pin — {label}`.
    A line is skipped when the text after its first `//` contains `refuses`, `placeholder`,
    `Phase A` or `spec section`.
  - `pub(super) fn run(root)` scans `rust_sources(root, is_pin_file)?`.
    - An empty list returns `Err("no pin files found under crates/ or examples/")`.
    - Violations return
      `Err("{n} placeholder pin(s) found. Replace with the real computed SHA.\n{lines}")`.
    - Otherwise it prints `placeholder pins: {n} pin files clean`.
  - `rust_sources` uses `DirEntry::file_type()`, which does not follow links, and
    `String::from_utf8_lossy`.

- [ ] **Step 4: Verify they pass.**
  - Run the three harness gates.
  - `scripts/test_integration.sh check placeholder-pins` prints
    `placeholder pins: 2 pin files clean` (`canonical_form_pins.rs` and
    `H/fixtures/request-fidelity/src/spin.rs`). Build output under `target/` can add files.
  - `scripts/test_integration.sh check` exits 0.

- [ ] **Step 5: Record the old script's results, then delete it**
  1. `bash scripts/check_no_placeholder_pins.sh` exits 0 with `placeholders.rs` present.
  2. Save the driver as `source_cases.sh` outside the repository (T3 reuses it), then run
     `R=$(git rev-parse --show-toplevel) S=$(mktemp -d) SCRIPT=check_no_placeholder_pins.sh bash source_cases.sh < crates/edgezero-test-harness/src/checks/placeholder_pin_cases.tsv`.
     ```bash
     #!/usr/bin/env bash
     # Usage: R=<repository> S=<empty scratch dir> SCRIPT=<old script name> bash source_cases.sh < <case file>
     set -u
     rows=0 mismatches=0
     while IFS=$'\t' read -r expected path line; do
       [[ -z "$expected" || "$expected" == \#* ]] && continue
       rows=$((rows + 1))
       rm -rf "$S/t"; mkdir -p "$S/t/scripts" "$S/t/crates/clean/tests" "$S/t/examples" "$(dirname "$S/t/$path")"
       cp "$R/scripts/$SCRIPT" "$S/t/scripts/"
       printf 'const SHA: &str = "4f2a9c";\n' > "$S/t/crates/clean/tests/clean_pins.rs"
       printf '%s\n' "$line" >> "$S/t/$path"
       out=$(bash "$S/t/scripts/$SCRIPT" 2>/dev/null); code=$?
       if [[ "$expected" == ok && $code == 0 ]] || [[ "$expected" != ok && $code == 1 && "$out" == *": violation: $expected"* ]]; then continue; fi
       mismatches=$((mismatches + 1)); echo "MISMATCH exit=$code $path | $line"
     done
     echo "rows: $rows mismatches: $mismatches"
     ```
     Expected: `rows: 25 mismatches: 0` (14 rejected with their labels, 11 accepted).
  3. Probe the two inputs the table cannot hold, in scratch trees with a copy of the script:
     - Empty `crates/` and `examples/`: the old script exits 0 (`no pin files found — OK`), and
       Rust returns `Err`. This divergence is deliberate.
     - The clean pin file plus a `*pin*.rs` symlink to a deadbeef file: the old script follows the
       link and exits 1, and Rust returns `Err`.
  4. `git rm scripts/check_no_placeholder_pins.sh`, then apply the edits under Files.
     `run_tests.sh` needs no edit: its `scripts/test_integration.sh check` line now runs this check.
  5. Rerun the harness gates and, because `crates/edgezero-core` changed, the six CLAUDE.md gates.

- [ ] **Step 6: Commit**
  ```sh
  git add -A crates/edgezero-test-harness crates/edgezero-core/tests scripts .github
  git commit -m "Move the placeholder pin check into the harness"
  ```

---

## Task T3: `check legacy-typed-reads`

**Files:**
- Create: `H/src/checks/legacy_typed_reads.rs` and `H/src/checks/legacy_typed_read_cases.tsv`
  (content below).
- Modify: `H/Cargo.toml`: add `regex = "=1.13.2"` to `[dependencies]`. The root workspace declares
  `regex = "1.13.1"` (root `Cargo.toml:96`), and its lock resolves `regex 1.13.2`,
  `regex-automata 0.4.19` and `regex-syntax 0.8.12`.
- Modify: `H/Cargo.lock`. It gains exactly `aho-corasick 1.1.5`, `regex 1.13.2`,
  `regex-automata 0.4.19` and `regex-syntax 0.8.12`. `memchr` stays at 2.8.4.
- Modify: `H/src/checks.rs`:
  - add `mod legacy_typed_reads;` and `Selection::LegacyTypedReads` (in `All`);
  - add the selector, the T3 usage string and the `run_at()` branch;
  - extend the selection test.
- Modify: `H/src/main.rs`, the help test: use the T3 usage string.
- Modify: `.github/workflows/test.yml`: delete step `No legacy typed reads`.
- Modify: `H/README.md`:
  - Add `scripts/test_integration.sh check legacy-typed-reads`.
  - Add "`legacy-typed-reads` rejects legacy per-leaf config and secret reads, nested `AppConfig`
    extractors and the superseded serde constructor in `.rs` files and `.rs.hbs` templates there."
- Modify: `PENDING` and `RETIRED_SCRIPTS`, as in T2.
- Delete: `scripts/check_no_legacy_typed_reads.sh`

**Interfaces:**
- Consumes: `rust_sources`, `file_tree` and `replay_source_cases` (T2); from T1, `PENDING` and `RETIRED_SCRIPTS`.
- Produces:
  - The harness's normal `regex` dependency. T4, T5b, T6 and T7 use it.
  - `Selection::LegacyTypedReads`.

**Self-scan rule.** The module is scanned. Three of its strings would match a rule, so build them
with `concat!`, breaking inside the shape:
- `concat!("nested AppConfig extractor — AppConfig<App", "Config<…>> is illegal per spec 3.3")`
- `concat!("config_out_of_date", "_from_serde")`
- the inline test line `concat!("let s = secret_store.require_str(&c", "fg.api_key);")`, with the
  expected violation built from it by `format!`

Fixtures live in the `.tsv`, which the check does not read. Add no path exclusion.
`module_source_passes_its_own_scan` and the real `check` run enforce the rule.

**`H/src/checks/legacy_typed_read_cases.tsv`** (TAB-separated; one line holds two TABs):
```text
# expected (ok, or the text after ": violation: ")	path	line
legacy per-leaf config read — use AppConfig<C> extractor instead	crates/a/src/lib.rs	let v = config_store_default()?.get("k");
legacy per-leaf config read — use AppConfig<C> extractor instead	crates/a/src/lib.rs	let v = config_store_default()? . get("k");
legacy per-leaf config read — use AppConfig<C> extractor instead	crates/a/src/lib.rs	let v = config_store_default()?	.	get("k");
legacy per-leaf secret read — use AppConfig<C> extractor instead	crates/a/src/lib.rs	let s = secret_store.require_str(&cfg.api_key);
nested AppConfig extractor — AppConfig<AppConfig<…>> is illegal per spec 3.3	examples/app-demo/src/handlers.rs	fn h(c: AppConfig<Option<AppConfig<T>>>) {}
superseded config serde constructor — use store_deserialization_from_serde	crates/a/src/lib.rs	let e = x::config_out_of_date_from_serde(err);
legacy per-leaf config read — use AppConfig<C> extractor instead	crates/a/target/gen.rs	let v = config_store_default()?.get("k");
legacy per-leaf secret read — use AppConfig<C> extractor instead	crates/a/target/gen.rs	let s = secret_store.require_str(&cfg.api_key);
superseded config serde constructor — use store_deserialization_from_serde	crates/edgezero-cli/src/bin/check_no_nested_app_config.rs	let e = x::config_out_of_date_from_serde(err);
legacy per-leaf config read — use AppConfig<C> extractor instead	crates/edgezero-cli/src/bin/check_no_nested_app_config.rs	let v = config_store_default()?.get("k");
legacy per-leaf config read — use AppConfig<C> extractor instead	crates/a/src/templates/handlers.rs.hbs	let v = config_store_default()?.get("k");
legacy per-leaf secret read — use AppConfig<C> extractor instead	crates/a/src/templates/handlers.rs.hbs	let s = secret_store.require_str(&cfg.api_key);
nested AppConfig extractor — AppConfig<AppConfig<…>> is illegal per spec 3.3	crates/a/src/templates/handlers.rs.hbs	fn h(c: AppConfig<Option<AppConfig<T>>>) {}
legacy per-leaf config read — use AppConfig<C> extractor instead	crates/a/target/gen.rs.hbs	let v = config_store_default()?.get("k");
ok	crates/a/src/lib.rs	let v = config_store_default().get("k");
ok	crates/a/src/lib.rs	let v = config_store_default()?.get_all("k");
ok	crates/a/src/lib.rs	let s = secret_store.require_str( &cfg.api_key);
ok	crates/a/src/lib.rs	let s = secret_store.require_str(&config.api_key);
ok	examples/app-demo/src/handlers.rs	fn h(a: AppConfig<T>, b: AppConfig<U>) {}
ok	crates/a/target/debug/gen.rs	fn h(c: AppConfig<Option<AppConfig<T>>>) {}
ok	crates/edgezero-cli/src/bin/check_no_nested_app_config.rs	fn h(c: AppConfig<Option<AppConfig<T>>>) {}
ok	examples/b/target/debug/build/x/out/gen.rs	let e = x::config_out_of_date_from_serde(err);
ok	crates/a/src/templates/handlers.rs.hbs	let e = x::config_out_of_date_from_serde(err);
ok	crates/a/target/gen.rs.hbs	fn h(c: AppConfig<Option<AppConfig<T>>>) {}
ok	crates/a/src/lib.rs.txt	let v = config_store_default()?.get("k");
ok	crates/a/src/lib.md	let v = config_store_default()?.get("k");
ok	scripts/lib.rs	let v = config_store_default()?.get("k");
```

- [ ] **Step 1: Write the failing tests** (`legacy_typed_reads.rs`)
  - `scan_scope_is_rust_files_and_templates`. `is_scanned_source` is true for `x/lib.rs` and
    `x/handlers.rs.hbs`. It is false for `x/lib.rs.txt`, `x/lib.md` and `x/main.hbs`.
  - `violations_name_path_line_and_rule`. With `line` being the split secret-read line above,
    `violations("crates/a/src/lib.rs", &format!("fn a() {{}}\n{line}\n"))` equals
    `[format!("crates/a/src/lib.rs:2:{line}: violation: legacy per-leaf secret read — use AppConfig<C> extractor instead")]`.
  - `typed_read_cases_match_the_recorded_script_results`: replaying `legacy_typed_read_cases.tsv`
    returns 27.
  - `legacy_typed_read_scan_with_no_sources_is_an_error`. A tree of only `crates/a/src/lib.md`
    (holding `# notes`) and `examples/` gives an `Err` containing `no Rust sources found under crates/ or examples/`.
  - `module_source_passes_its_own_scan`. `violations` over `include_str!("legacy_typed_reads.rs")`
    is empty.
  - Add `"legacy-typed-reads"` to the selection test. T2's symlink test covers this check too.

- [ ] **Step 2: Verify they fail** with `cargo test … legacy_typed_reads`. Expected: compile
  errors, because `regex` and the functions are missing.

- [ ] **Step 3: Add `regex` and implement**
  - Edit `H/Cargo.toml`, then run
    `cargo metadata --offline --manifest-path crates/edgezero-test-harness/Cargo.toml --format-version 1 > /dev/null`.
    - Expected: `Locking 4 packages`, adding exactly the four under Files. This was verified offline
      in a scratch copy at `0e595df3`, with no `--precise` needed.
    - `git diff` of `H/Cargo.lock` shows nothing else.
  - `is_scanned_source`: the file name ends in `.rs` or `.rs.hbs`.
  - `violations(path, text)` applies the rules below, in order, to each line. It emits
    `{path}:{n}:{line}: violation: {message}`, with regexes compiled once in `LazyLock`. "Under
    `target`" means some directory component of the path is `target`.

    | Rule | Pattern | Applies to | Message |
    | --- | --- | --- | --- |
    | 1 | `config_store_default\(\)\?\s*\.\s*get\(` | `.rs`, `.rs.hbs` | `legacy per-leaf config read — use AppConfig<C> extractor instead` |
    | 2 | `secret_store\.require_str\(&cfg\.` | `.rs`, `.rs.hbs` | `legacy per-leaf secret read — use AppConfig<C> extractor instead` |
    | 3 | `AppConfig<[^>]*AppConfig<` | `.rs`, `.rs.hbs`; not under `target`; not `check_no_nested_app_config.rs` | the split nested message |
    | 4 | the split `config_out_of_date_from_serde` | `.rs` only; not under `target` | `superseded config serde constructor — use store_deserialization_from_serde` |

    The patterns are the old BRE patterns, ported one for one. The "Applies to" column ports
    `--include`, `--exclude-dir=target` and `--exclude=`.
  - `run(root)` scans `rust_sources(root, is_scanned_source)?`.
    - An empty list returns `Err("no Rust sources found under crates/ or examples/")`.
    - Violations return
      `Err("{n} violation(s) found. Migrate to the AppConfig<C> blob-model extractor.\n{lines}")`.
    - Otherwise it prints `legacy typed reads: {n} source files clean`.

- [ ] **Step 4: Verify they pass.**
  - Run the harness gates.
  - `scripts/test_integration.sh check legacy-typed-reads` exits 0, and so does `scripts/test_integration.sh check`.

- [ ] **Step 5: Record the old script's results, then delete it**
  1. `bash scripts/check_no_legacy_typed_reads.sh` exits 0 with the new module present. This
     independently proves the self-scan rule.
  2. Run `R=$(git rev-parse --show-toplevel) S=$(mktemp -d) SCRIPT=check_no_legacy_typed_reads.sh bash source_cases.sh < crates/edgezero-test-harness/src/checks/legacy_typed_read_cases.tsv`.
     Expected: `rows: 27 mismatches: 0`. That is 14 rejected (including four `.rs.hbs` rows) and 13
     accepted.
  3. Probe two inputs. In both, the old script exits 0 and Rust returns `Err`; both divergences
     are deliberate:
     - a tree whose only file is `crates/a/src/lib.md` holding a config read;
     - the clean seed plus `crates/a/src/link.rs` symlinked to a config read. `grep -r` skips
       symlinks it meets while recursing.
  4. `git rm scripts/check_no_legacy_typed_reads.sh`, then apply the edits.
  5. Rerun the harness gates.

- [ ] **Step 6: Commit**: `git add -A crates/edgezero-test-harness scripts .github`, then
  `git commit -m "Move the legacy typed read check into the harness"`.

---

## Task T4: `check geo-dependencies` and `check native-store-dependencies`

**Files:**
- Create: `H/src/checks/geo_dependencies.rs`, `H/src/checks/native_store_dependencies.rs` and
  `H/src/checks/dependency_graph_mutations.txt` (content below).
- Modify: `H/src/checks/dependencies.rs`. Add the helpers below. `audit` and `audit_map_features`
  stay unchanged.
- Modify: `H/src/checks.rs`:
  - add both modules and `Selection::{GeoDependencies, NativeStoreDependencies}` (in `All`);
  - add the selectors, the T4 usage string, and both `run_at()` branches after `dependencies::run`;
  - extend the selection test.
- Modify: `H/src/main.rs`, the help test: use the T4 usage string.
- Modify: `.github/workflows/test.yml`:
  - Delete the steps `Native store dependency isolation` and `Geo dependency isolation`.
  - In `Bundled demo logging and fallback TCP contracts`, drop the
    `scripts/portable_dependency_checks.test.mjs` token from the `node --test` line. If the line
    is left empty, delete it.
- Modify: `H/src/tooling/`:
  - Delete T1's `native_store_contract` module. Its one test,
    `native_store_dependency_contract_fails_closed_on_an_aws_only_graph_error`, runs the deleted
    script.
  - Move the four paths from `PENDING` to `RETIRED_SCRIPTS`.
- Modify: `H/README.md`:
  - Add both commands.
  - Add "`geo-dependencies` and `native-store-dependencies` read isolated normal
    `cargo tree --offline --locked` graphs, each of which must contain its root package. Geo stays
    default-off and adds no dependency. Native runtimes, stores, SDKs and Tokio runtime features
    stay out of core and WASM graphs."
- Delete:
  - `scripts/check_geo_dependency_contract.sh`
  - `scripts/check_native_store_dependency_contract.sh`
  - `scripts/portable_dependency_checks.sh`
  - `scripts/portable_dependency_checks.test.mjs`

**Interfaces:**
- Consumes: `regex` (T3), `super::output`; from T1, `PENDING`, `RETIRED_SCRIPTS` and
  `native_store_contract`.
- Produces, in `dependencies.rs` (`pub(super)`):
  - `fn tree_command(root: &Path, args: &[&str]) -> Command`. It builds
    `tree --offline --locked --edges normal --prefix none --format "{p}|{f}" <args>`, run in `root`.
    The program is `CARGO`, falling back to `cargo`.
    - Native-store queries the old script ran without `--format` gain it. Every pattern there
      anchors `^name v`, so the suffix changes no match.
  - `fn normal_graph(root: &Path, args: &[&str]) -> Result<String>`. It returns
    `super::output(&mut tree_command(root, args), 16 * 1024 * 1024)`.
  - `fn has_line(graph: &str, pattern: &str) -> bool`. A per-line regex, like `grep -Eq`.
  - `fn has_root(graph: &str, package: &str) -> bool`. It matches `^{escape(package)} v[^|]+[|]`.
  - `fn package_features<'a>(graph: &'a str, package: &str) -> &'a str`. It finds the first line
    whose first `|` field starts with `"{package} v"` and returns that line's second `|` field
    unchanged (awk `$2`), or `""`. Geo's helper did not strip ` (*)`.
  - `fn has_feature(features: &str, feature: &str) -> bool`. An exact comma token, the same as
    `(^|,)f(,|$)`.
  - `fn wasm_tokio_violations(graph: &str) -> Vec<String>`. It applies to each `tokio v` line:
    - not exactly two `|` fields: `missing or malformed Tokio feature data: {line}`;
    - otherwise, for each comma feature of field 2 (minus a trailing ` (*)`) in `fs`, `full`,
      `io-std`, `io-uring`, `net`, `process`, `rt`, `rt-multi-thread`, `signal` or `time`:
      `Tokio runtime/native-I/O feature in {field 1}: {feature}`.
  - Test-only:
    - `struct GraphMutation { query: Option<String>, old_exit: i32, passes: bool, message: String, graph: Option<String> }`
      with `fn edit(&self) -> Option<(&str, Option<&str>)>`. `-` becomes `None`, `FAIL` becomes
      `None`, and `passes` is `expected == "ok"`.
    - `fn graph_mutations(check: &str) -> Vec<GraphMutation>`.
    - `fn replay(check: fn(&mut dyn FnMut(&[&str]) -> Result<String>) -> Result<()>, healthy: fn(&str) -> Option<String>, edit: Option<(&str, Option<&str>)>) -> (Result<()>, Vec<String>)`.
      It keys on `args.join(" ")` and records every call:
      - the edited query returns the edit, or `Err("injected graph failure")` for `None`;
      - other queries return `healthy(query)`, or `Err("unexpected cargo tree query: {query}")`.
- Produces, in each new module:
  - `pub(super) fn check(tree: &mut dyn FnMut(&[&str]) -> Result<String>) -> Result<()>`
  - `pub(super) fn run(root: &Path) -> Result<()>`

  `native_store_dependencies.rs` also has `fn provider_features`, which is `package_features`
  minus a trailing ` (*)` (the native-store awk helper).

**`H/src/checks/dependency_graph_mutations.txt`** (`;`-separated; recorded at `0e595df3` with the
Step 5 driver). Columns: check, query, old exit, expected result, graph.
- Query `-` means no query is edited.
- The expected result is `ok`, or text the Rust error must contain.
- In the graph column, `\n` is an escape, `FAIL` means a cargo failure, and `-` means empty output.
- Rows with old exit `0` and a non-`ok` result are the 3 deliberate root-anchoring divergences.
- One result ends with a space (`…failed: kv: ;`).

Counts: 107 rows, 47 geo and 60 native-store.
```text
# check;query;old exit;expected result;graph
geo;-;0;ok;-
geo;-p edgezero-adapter-axum --no-default-features --features axum;42;injected graph failure;FAIL
geo;-p edgezero-adapter-axum;1;Geo dependency contract: missing expected root package in native-default;edgezero-core v0.1.0|\n
geo;-p edgezero-adapter-axum;1;Geo dependency contract: missing expected root package in native-default;edgezero-adapter-axum v0.1.0 (/p)\nedgezero-core v0.1.0|\n
geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;1;Geo dependency contract: missing portable core in native-on;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront\n
geo;-p edgezero-adapter-axum --no-default-features --features axum;1;Geo dependency contract: axum missing in native-off;edgezero-adapter-axum v0.1.0|\nedgezero-core v0.1.0|\n
geo;-p edgezero-adapter-axum;1;Geo dependency contract: AWS SDK leaked into native-default;edgezero-adapter-axum v0.1.0|axum,default\nedgezero-core v0.1.0|\naws-config v1.0.0|\n
geo;-p edgezero-adapter-axum;1;Geo dependency contract: AWS SDK leaked into native-default;edgezero-adapter-axum v0.1.0|axum,default\nedgezero-core v0.1.0|\naws-sdk-s3 v1.0.0|\n
geo;-p edgezero-adapter-axum;1;Geo dependency contract: geo-cloudfront unexpectedly selected in native-default;edgezero-adapter-axum v0.1.0|axum,default,geo-cloudfront\nedgezero-core v0.1.0|\n
geo;-p edgezero-adapter-axum;0;ok;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront-extra\nedgezero-core v0.1.0|\n
geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;1;Geo dependency contract: geo-cloudfront missing in native-on;edgezero-adapter-axum v0.1.0|axum\nedgezero-core v0.1.0|\n
geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;1;Geo dependency contract: geo-cloudfront changed the isolated normal dependency set;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront\nedgezero-core v0.1.0|\nhyper v1.0.0|\n
geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;1;Geo dependency contract: geo-cloudfront changed the isolated normal dependency set;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront\nedgezero-core v0.1.1|\n
geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;0;ok;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront\nedgezero-core v0.1.0|x (*)\nedgezero-core v0.1.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nedgezero-adapter-axum v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nedgezero-store-aws v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nedgezero-store-celld v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\naxum v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\naxum-core v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nreqwest v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nhyper v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nhyper-util v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nmio v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nsocket2 v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\nipnet v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\naws-config v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: native runtime/store/SDK leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\naws-sdk-dynamodb v1.0.0|\n
geo;-p edgezero-core --no-default-features;1;Geo dependency contract: Tokio dependency leaked into portable core;edgezero-core v0.1.0|\ntokio v1.52.3|\n
geo;-p edgezero-core --no-default-features;1;Geo dependency contract: Tokio dependency leaked into portable core;edgezero-core v0.1.0|\ntokio-util v0.7.0|\n
geo;-p edgezero-adapter-cloudflare --no-default-features --features cloudflare --target wasm32-unknown-unknown;1;Geo dependency contract: Tokio runtime/native-I/O features leaked into cloudflare;edgezero-adapter-cloudflare v0.1.0|cloudflare\nedgezero-core v0.1.0|\nworker v0.8.5|http\ntokio v1.53.1|rt\n
geo;-p edgezero-adapter-cloudflare --no-default-features --features cloudflare --target wasm32-unknown-unknown;1;Geo dependency contract: missing selected platform SDK in cloudflare;edgezero-adapter-cloudflare v0.1.0|cloudflare\nedgezero-core v0.1.0|\nworker-build v0.1.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: missing selected platform SDK in fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\n
geo;-p edgezero-adapter-spin --no-default-features --features spin --target wasm32-wasip2;1;Geo dependency contract: missing selected platform SDK in spin;edgezero-adapter-spin v0.1.0|spin\nedgezero-core v0.1.0|\n
geo;-p edgezero-adapter-axum;1;Geo dependency contract: axum missing in native-default;edgezero-adapter-axum v0.1.0|default\nedgezero-core v0.1.0|\n
geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;1;Geo dependency contract: axum missing in native-on;edgezero-adapter-axum v0.1.0|geo-cloudfront\nedgezero-core v0.1.0|\n
geo;-p edgezero-adapter-axum --no-default-features --features axum;1;Geo dependency contract: AWS SDK leaked into native-off;edgezero-adapter-axum v0.1.0|axum\nedgezero-core v0.1.0|\naws-config v1.0.0|\n
geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;1;Geo dependency contract: AWS SDK leaked into native-on;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront\nedgezero-core v0.1.0|\naws-sdk-s3 v1.0.0|\n
geo;-p edgezero-adapter-axum --no-default-features --features axum;1;Geo dependency contract: geo-cloudfront unexpectedly selected in native-off;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront\nedgezero-core v0.1.0|\n
geo;-p edgezero-adapter-axum --no-default-features --features geo-cloudfront;1;Geo dependency contract: geo-cloudfront missing in native-on;edgezero-adapter-axum v0.1.0|axum,geo-cloudfront (*)\nedgezero-core v0.1.0|\n
geo;-p edgezero-core --no-default-features;1;Geo dependency contract: native runtime/store/SDK leaked into core;edgezero-core v0.1.0|\nreqwest v1.0.0|\n
geo;-p edgezero-core --no-default-features;1;Geo dependency contract: Tokio dependency leaked into portable core;edgezero-core v0.1.0|\ntokio v1.53.1|rt\n
geo;-p edgezero-adapter-cloudflare --no-default-features --features cloudflare --target wasm32-unknown-unknown;1;Geo dependency contract: native runtime/store/SDK leaked into cloudflare;edgezero-adapter-cloudflare v0.1.0|cloudflare\nedgezero-core v0.1.0|\nworker v0.8.5|http\nhyper v1.0.0|\n
geo;-p edgezero-adapter-spin --no-default-features --features spin --target wasm32-wasip2;1;Geo dependency contract: native runtime/store/SDK leaked into spin;edgezero-adapter-spin v0.1.0|spin\nedgezero-core v0.1.0|\nspin-sdk v5.0.0|\nmio v1.0.0|\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: Tokio runtime/native-I/O features leaked into fastly;edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\ntokio v1.53.1|net\n
geo;-p edgezero-adapter-spin --no-default-features --features spin --target wasm32-wasip2;1;Geo dependency contract: Tokio runtime/native-I/O features leaked into spin;edgezero-adapter-spin v0.1.0|spin\nedgezero-core v0.1.0|\nspin-sdk v5.0.0|\ntokio v1.53.1|time\n
geo;-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1;1;Geo dependency contract: missing expected root package in fastly;edgezero-core v0.1.0|\nfastly v0.13.2|\n
geo;-p edgezero-adapter-cloudflare --no-default-features --features cloudflare --target wasm32-unknown-unknown;1;Geo dependency contract: missing portable core in cloudflare;edgezero-adapter-cloudflare v0.1.0|cloudflare\nworker v0.8.5|http\n
native-store;-;0;ok;-
native-store;-p edgezero-adapter-axum --no-default-features --features aws-stores,aws-dynamodb;1;injected graph failure;FAIL
native-store;-p edgezero-core --all-features;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-core --all-features;edgezero-core v0.1.0|\ntokio v1.52.3|\n
native-store;-p edgezero-core --all-features;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-core --all-features;edgezero-core v0.1.0|\naws-sdk-dynamodb v1.0.0|\n
native-store;-p edgezero-adapter-fastly --target wasm32-wasip1 --features fastly;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-adapter-fastly --target wasm32-wasip1 --features fastly;edgezero-adapter-fastly v0.1.0|\nreqwest v1.0.0|\n
native-store;-p edgezero-adapter-spin --target wasm32-wasip2 --features spin;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-adapter-spin --target wasm32-wasip2 --features spin;edgezero-adapter-spin v0.1.0|\ncelld v1.0.0|\n
native-store;-p edgezero-adapter-cloudflare --target wasm32-unknown-unknown --features cloudflare;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-adapter-cloudflare --target wasm32-unknown-unknown --features cloudflare;edgezero-adapter-cloudflare v0.1.0|\nv8 v1.0.0|\n
native-store;-p edgezero-store-celld --target wasm32-wasip1 --no-default-features --features records;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-store-celld --target wasm32-wasip1 --no-default-features --features records;edgezero-store-celld v0.1.0|\ncelld-core v1.0.0|\n
native-store;-p edgezero-store-aws --target wasm32-wasip1 --no-default-features --features dynamodb-records;1;Native runtime/client dependency leaked into core or WASM: -p edgezero-store-aws --target wasm32-wasip1 --no-default-features --features dynamodb-records;edgezero-store-aws v0.1.0|\naws-config v1.0.0|\n
native-store;-p edgezero-adapter-spin --target wasm32-wasip2 --features spin;0;ok;edgezero-adapter-spin v0.1.0|spin\ntokio-util v0.7.0|\n
native-store;-p edgezero-adapter-spin --target wasm32-wasip2 --features spin;1;Tokio runtime/native-I/O features leaked into WASM: -p edgezero-adapter-spin --target wasm32-wasip2 --features spin;edgezero-adapter-spin v0.1.0|spin\ntokio v1.53.1|net\n
native-store;-p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum;1;AWS SDK leaked into isolated graph: -p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum;edgezero-cli v0.1.0|\naws-sdk-sts v1.0.0|\n
native-store;-p edgezero-store-aws --no-default-features;1;AWS SDK leaked into isolated graph: -p edgezero-store-aws --no-default-features;edgezero-store-aws v0.1.0|\naws-sdk-sts v1.0.0|\n
native-store;-p edgezero-store-aws --no-default-features --features appconfig-agent;1;AWS SDK leaked into isolated graph: -p edgezero-store-aws --no-default-features --features appconfig-agent;edgezero-store-aws v0.1.0|\naws-sdk-sts v1.0.0|\n
native-store;-p edgezero-adapter-axum --no-default-features --features axum;1;AWS SDK leaked into isolated graph: -p edgezero-adapter-axum --no-default-features --features axum;edgezero-adapter-axum v0.1.0|\naws-sdk-sts v1.0.0|\n
native-store;-p edgezero-adapter-axum --no-default-features --features celld-records;1;AWS SDK leaked into isolated graph: -p edgezero-adapter-axum --no-default-features --features celld-records;edgezero-adapter-axum v0.1.0|\naws-sdk-sts v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features kv;1;AWS SDK leaked into isolated graph: -p edgezero-store-celld --no-default-features --features kv;edgezero-store-celld v0.1.0|\naws-sdk-sts v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features records;1;AWS SDK leaked into isolated graph: -p edgezero-store-celld --no-default-features --features records;edgezero-store-celld v0.1.0|\naws-sdk-sts v1.0.0|\n
native-store;-p edgezero-store-aws --no-default-features --features dynamodb-kv;1;Selected AWS service SDK is missing.;edgezero-store-aws v0.1.0|dynamodb-kv\n
native-store;-p edgezero-store-aws --no-default-features --features dynamodb-records;1;Selected AWS service SDK is missing.;edgezero-store-aws v0.1.0|dynamodb-records\n
native-store;-p edgezero-store-aws --no-default-features --features secrets-manager;1;Selected AWS service SDK is missing.;edgezero-store-aws v0.1.0|secrets-manager\n
native-store;-p edgezero-store-aws --no-default-features --features dynamodb-kv;1;AWS service SDK leaked into an independently selected provider.;edgezero-store-aws v0.1.0|dynamodb-kv\naws-sdk-dynamodb v1.0.0|\naws-sdk-secretsmanager v1.0.0|\n
native-store;-p edgezero-store-aws --no-default-features --features dynamodb-records;1;AWS service SDK leaked into an independently selected provider.;edgezero-store-aws v0.1.0|dynamodb-records\naws-sdk-dynamodb v1.0.0|\naws-sdk-secretsmanager v1.0.0|\n
native-store;-p edgezero-store-aws --no-default-features --features secrets-manager;1;AWS service SDK leaked into an independently selected provider.;edgezero-store-aws v0.1.0|secrets-manager\naws-sdk-secretsmanager v1.0.0|\naws-sdk-dynamodb v1.0.0|\n
native-store;-p edgezero-adapter-axum --no-default-features --features aws-stores;1;AWS service SDK leaked into an independently selected provider.;edgezero-adapter-axum v0.1.0|aws-stores\naws-sdk-dynamodb v1.0.0|\n
native-store;-p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum;1;Live celld features leaked into isolated graph: -p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum: kv;edgezero-cli v0.1.0|\nedgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\nedgezero-store-celld v0.1.0|kv\n
native-store;-p edgezero-adapter-axum --no-default-features --features axum;1;Live celld features leaked into isolated graph: -p edgezero-adapter-axum --no-default-features --features axum: kv;edgezero-adapter-axum v0.1.0|\nedgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\nedgezero-store-celld v0.1.0|kv\n
native-store;-p edgezero-adapter-axum --no-default-features --features aws-stores,aws-dynamodb;1;Live celld features leaked into isolated graph: -p edgezero-adapter-axum --no-default-features --features aws-stores,aws-dynamodb: kv;edgezero-adapter-axum v0.1.0|\nedgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\nedgezero-store-celld v0.1.0|kv\n
native-store;-p edgezero-adapter-axum --no-default-features --features aws-dynamodb-records;1;Live celld features leaked into isolated graph: -p edgezero-adapter-axum --no-default-features --features aws-dynamodb-records: kv;edgezero-adapter-axum v0.1.0|\nedgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\nedgezero-store-celld v0.1.0|kv\n
native-store;-p edgezero-adapter-axum --no-default-features --features axum;0;ok;edgezero-adapter-axum v0.1.0|axum\nedgezero-store-celld v0.1.0|\n
native-store;-p edgezero-adapter-axum --no-default-features --features axum;0;ok;edgezero-adapter-axum v0.1.0|axum\nedgezero-store-celld v0.1.0| (*)\n
native-store;-p edgezero-adapter-axum --no-default-features --features aws-dynamodb;1;Explicit DynamoDB record feature forwarding failed.;edgezero-adapter-axum v0.1.0|aws-dynamodb\nedgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\n
native-store;-p edgezero-adapter-axum --no-default-features --features aws-dynamodb-records;1;Explicit DynamoDB record feature forwarding failed.;edgezero-adapter-axum v0.1.0|aws-dynamodb-records\nedgezero-store-aws v0.1.0|dynamodb-kv\n
native-store;-p edgezero-adapter-axum --no-default-features --features celld-kv;1;Explicit celld record feature forwarding failed.;edgezero-adapter-axum v0.1.0|celld-kv\nedgezero-store-celld v0.1.0|kv,records\n
native-store;-p edgezero-adapter-axum --no-default-features --features celld-records;1;Explicit celld record feature forwarding failed.;edgezero-adapter-axum v0.1.0|celld-records\nedgezero-store-celld v0.1.0|kv\n
native-store;-p edgezero-store-celld --no-default-features;1;Runtime/client dependency leaked into settings-only celld.;edgezero-store-celld v0.1.0|\nreqwest v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features;1;Runtime/client dependency leaked into settings-only celld.;edgezero-store-celld v0.1.0|\ntokio v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features;1;Runtime/client dependency leaked into settings-only celld.;edgezero-store-celld v0.1.0|\nedgezero-core v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features;1;Runtime/client dependency leaked into settings-only celld.;edgezero-store-celld v0.1.0|\naws-config v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features;1;Runtime/client dependency leaked into settings-only celld.;edgezero-store-celld v0.1.0|\naws-sdk-s3 v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features;0;ok;edgezero-store-celld v0.1.0|\ntokio-util v0.7.0|\n
native-store;-p edgezero-store-celld --no-default-features --features kv;1;Server/Worker/adapter dependency leaked into celld provider: kv;edgezero-store-celld v0.1.0|kv\ncelld v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features kv;1;Server/Worker/adapter dependency leaked into celld provider: kv;edgezero-store-celld v0.1.0|kv\ncelld-core v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features kv;1;Server/Worker/adapter dependency leaked into celld provider: kv;edgezero-store-celld v0.1.0|kv\nv8 v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features kv;1;Server/Worker/adapter dependency leaked into celld provider: kv;edgezero-store-celld v0.1.0|kv\nworker v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features kv;1;Server/Worker/adapter dependency leaked into celld provider: kv;edgezero-store-celld v0.1.0|kv\nworker-build v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features kv;1;Server/Worker/adapter dependency leaked into celld provider: kv;edgezero-store-celld v0.1.0|kv\nedgezero-adapter-axum v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features records;1;Server/Worker/adapter dependency leaked into celld provider: records;edgezero-store-celld v0.1.0|records\ncelld v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features records;1;Server/Worker/adapter dependency leaked into celld provider: records;edgezero-store-celld v0.1.0|records\ncelld-core v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features records;1;Server/Worker/adapter dependency leaked into celld provider: records;edgezero-store-celld v0.1.0|records\nv8 v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features records;1;Server/Worker/adapter dependency leaked into celld provider: records;edgezero-store-celld v0.1.0|records\nworker v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features records;1;Server/Worker/adapter dependency leaked into celld provider: records;edgezero-store-celld v0.1.0|records\nworker-build v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features records;1;Server/Worker/adapter dependency leaked into celld provider: records;edgezero-store-celld v0.1.0|records\nedgezero-adapter-axum v1.0.0|\n
native-store;-p edgezero-store-celld --no-default-features --features kv;1;Celld service feature isolation failed: kv: ;edgezero-store-celld v0.1.0|\n
native-store;-p edgezero-store-celld --no-default-features --features kv;1;Celld service feature isolation failed: kv: kv,config;edgezero-store-celld v0.1.0|kv,config\n
native-store;-p edgezero-store-celld --no-default-features --features records;1;Celld service feature isolation failed: records: records,records-v2;edgezero-store-celld v0.1.0|records,records-v2\n
native-store;-p edgezero-store-celld --no-default-features --features records;0;ok;edgezero-store-celld v0.1.0|records (*)\n
native-store;-p edgezero-core --all-features;0;Missing root package in isolated graph: -p edgezero-core --all-features;-
native-store;-p edgezero-adapter-fastly --target wasm32-wasip1 --features fastly;0;Missing root package in isolated graph: -p edgezero-adapter-fastly --target wasm32-wasip1 --features fastly;-
native-store;-p edgezero-store-aws --no-default-features;0;Missing root package in isolated graph: -p edgezero-store-aws --no-default-features;-
```

**Healthy graphs.** Each test module's `fn healthy(query) -> Option<String>` mirrors the driver.
- A query outside `QUERIES` returns `None`.
- A query the driver `put`s returns that graph.
- Any other query returns `"{p} v0.1.0|{f}\n"`. For geo with `p != "edgezero-core"`, it is followed
  by `"edgezero-core v0.1.0|\n"`.

Geo `QUERIES` (7, the old script's order):
```text
-p edgezero-adapter-axum
-p edgezero-adapter-axum --no-default-features --features axum
-p edgezero-adapter-axum --no-default-features --features geo-cloudfront
-p edgezero-core --no-default-features
-p edgezero-adapter-cloudflare --no-default-features --features cloudflare --target wasm32-unknown-unknown
-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1
-p edgezero-adapter-spin --no-default-features --features spin --target wasm32-wasip2
```
Native-store `QUERIES` (22 distinct, first-use order; the old script makes 33 calls):
```text
-p edgezero-core --all-features
-p edgezero-adapter-cloudflare --target wasm32-unknown-unknown --features cloudflare
-p edgezero-adapter-fastly --target wasm32-wasip1 --features fastly
-p edgezero-adapter-spin --target wasm32-wasip2 --features spin
-p edgezero-store-aws --target wasm32-wasip1 --no-default-features --features dynamodb-records
-p edgezero-store-celld --target wasm32-wasip1 --no-default-features --features records
-p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum
-p edgezero-store-aws --no-default-features
-p edgezero-store-aws --no-default-features --features appconfig-agent
-p edgezero-adapter-axum --no-default-features --features axum
-p edgezero-store-aws --no-default-features --features dynamodb-kv
-p edgezero-store-aws --no-default-features --features dynamodb-records
-p edgezero-store-aws --no-default-features --features secrets-manager
-p edgezero-adapter-axum --no-default-features --features aws-stores
-p edgezero-adapter-axum --no-default-features --features aws-stores,aws-dynamodb
-p edgezero-adapter-axum --no-default-features --features aws-dynamodb-records
-p edgezero-adapter-axum --no-default-features --features celld-records
-p edgezero-adapter-axum --no-default-features --features aws-dynamodb
-p edgezero-adapter-axum --no-default-features --features celld-kv
-p edgezero-store-celld --no-default-features
-p edgezero-store-celld --no-default-features --features kv
-p edgezero-store-celld --no-default-features --features records
```

- [ ] **Step 1: Write the failing tests**
  - Each new module:
    - `{geo,native_store}_queries_the_scripted_graphs_in_order`. `replay(check, healthy, None)` is
      `Ok`, and its distinct calls equal `QUERIES`.
    - `{geo,native_store}_graph_mutations_match_the_recorded_script_results`. There are 47 and 60
      rows. A row is `Ok` when `passes`, otherwise an `Err` containing `message`.
    - geo: `geo_real_graph_error_is_not_reported_as_success`. An edit of `(QUERIES[1], None)` fails
      with `injected graph failure` as the last call.
    - native-store: `aws_only_graph_error_fails_closed`. The same check on the
      `--features aws-stores,aws-dynamodb` query; it replaces the T1 test.
  - Each module's `fn replay_rows(prefix)` replays the rows whose result starts with `prefix`, with
    at least one row. Each named test below is that single call.
    - geo, with each prefix after `Geo dependency contract: `:
      - `graph_without_its_root_package_fails` (`missing expected root package`)
      - `graph_without_portable_core_fails` (`missing portable core`)
      - `native_graph_without_axum_fails` (`axum missing`)
      - `aws_sdk_in_a_native_graph_fails` (`AWS SDK leaked`)
      - `default_off_geo_cloudfront_selected_fails` (`geo-cloudfront unexpectedly selected`)
      - `requested_geo_cloudfront_missing_fails` (`geo-cloudfront missing`)
      - `geo_cloudfront_changing_the_package_set_fails` (`geo-cloudfront changed`)
      - `native_runtime_in_a_portable_graph_fails` (`native runtime/store/SDK leaked`)
      - `tokio_package_in_portable_core_fails` (`Tokio dependency leaked`)
      - `tokio_runtime_feature_on_wasm_fails` (`Tokio runtime/native-I/O`)
      - `missing_platform_sdk_fails` (`missing selected platform SDK`)
      - `graph_rows_that_the_script_accepted_pass` (`ok`)
    - native-store:
      - `graph_without_its_root_package_fails` (`Missing root package in isolated graph`)
      - `native_runtime_in_core_or_wasm_fails` (`Native runtime/client dependency leaked`)
      - `tokio_runtime_feature_on_wasm_fails` (`Tokio runtime/native-I/O features leaked into WASM`)
      - `aws_sdk_in_an_isolated_graph_fails` (`AWS SDK leaked into isolated graph`)
      - `selected_aws_service_sdk_must_be_present` (`Selected AWS service SDK is missing.`)
      - `aws_service_sdk_must_not_cross_providers` (`AWS service SDK leaked into an independently`)
      - `live_celld_features_must_stay_off` (`Live celld features leaked`)
      - `dynamodb_record_forwarding_must_be_explicit` (`Explicit DynamoDB record feature forwarding failed.`)
      - `celld_record_forwarding_must_be_explicit` (`Explicit celld record feature forwarding failed.`)
      - `settings_only_celld_rejects_runtime_dependencies` (`Runtime/client dependency leaked into settings-only celld.`)
      - `celld_provider_rejects_server_worker_and_adapter_dependencies` (`Server/Worker/adapter dependency leaked`)
      - `celld_service_features_are_isolated` (`Celld service feature isolation failed`)
      - `graph_rows_that_the_script_accepted_pass` (`ok`)
  - Each geo rejection branch has a row for every graph it guards:
    - AWS and axum in all three native graphs;
    - geo-cloudfront off in native-default and native-off;
    - native runtime in core and each WASM graph;
    - Tokio features in each WASM graph.

    In core, the package guard rejects any `tokio v` line before the feature guard runs. The row
    with `tokio v1.53.1|rt` pins that order. The ` (*)` root row pins the unstripped geo feature
    read.
  - `dependencies.rs`:
    - `normal_graphs_are_offline_locked_normal_edge_trees`: the exact argument vector and current
      directory of `tree_command`.
    - `package_features_read_the_raw_feature_field_of_the_first_root_line`. Over
      `x v1|a|b\nedgezero-adapter-axum-extra v1|z\nedgezero-adapter-axum v0.1.0|axum,geo-cloudfront (*)\nedgezero-adapter-axum v0.1.0|other\n`
      it gives `axum,geo-cloudfront (*)` for the axum adapter, `a` for `x` and `""` for `missing`.
      `has_feature(…, "geo-cloudfront")` on the first of these is false.
    - `portable_graphs_have_no_tokio_violations`: the five Node accept graphs plus
      `tokio-util v0.7.16|rt\n`.
    - `every_tokio_runtime_feature_is_rejected`: `tokio v1.52.3|io-util,{f},sync\n` gives exactly
      one violation per feature, for all ten.
    - `every_tokio_version_is_checked_including_duplicate_markers`:
      `tokio v1.52.3|\ntokio v1.53.0|rt (*)\n` gives the `v1.53.0: rt` violation.
    - `missing_or_malformed_tokio_feature_data_is_rejected`: `tokio v1.52.3` and
      `tokio v1.52.3|rt|extra`.
    - `only_root_anchoring_diverges_from_the_recorded_script_results`. Exactly 3 rows have
      `old_exit == 0 && !passes`, all native-store `Missing root package in isolated graph` rows.
  - Case accounting: `portable_dependency_checks.test.mjs` runs 21 cases from 5 `test(` sites.
    - 5 accept and 10 feature cases go to the tests above, plus 1 version and 2 malformed cases.
    - The 3 "still rejects … in core" cases become table rows: the geo `tokio v1.52.3` core row and
      the two native-store `-p edgezero-core --all-features` rows.
  - Add both selector names to the selection test.

- [ ] **Step 2: Verify they fail** with `cargo test … dependencies`. Expected: compile errors.

- [ ] **Step 3: Implement**
  - `geo_dependencies::check` follows the old geo script, with queries in `QUERIES` order.
    - Check failures become `Geo dependency contract: {message}`. Graph errors propagate unchanged.
    - Each fetch requires `has_root` for its root and for `edgezero-core`.
    - Feature checks read `package_features` unstripped.
    - The package-set check compares the first `|` fields of native-off and native-on. The error
      lists the added and removed lines.
    - The SDK check uses `has_root`.
  - `native_store_dependencies::check` follows the old native-store script and keeps its messages
    verbatim, with `{args}` being the query text. After every fetch it requires `has_root` for the
    `-p` package, otherwise `Err("Missing root package in isolated graph: {args}")`.
  - Each `run(root)` calls `check(&mut |args| normal_graph(root, args))` and prints the old success
    line verbatim:
    - `Geo default-off, native dependency equality, and portable isolation graphs passed.`
    - `Native store SDK, WASM runtime features and celld feature isolation graphs passed.`
  - `graph_mutations` uses `include_str!`, skips `#` lines and splits rows with `splitn(5, ';')`.
  - Neither check joins `Selection::Dependencies`. `dependency_checks_share_one_metadata_snapshot_per_workspace`
    asserts that `check dependencies` makes exactly 4 cargo calls.

- [ ] **Step 4: Verify they pass.**
  - Run the harness gates.
  - `scripts/test_integration.sh check geo-dependencies` and
    `scripts/test_integration.sh check native-store-dependencies` exit 0 with the success lines.
    A pass on the real tree shows root anchoring rejects no real graph.
  - `CARGO_NET_OFFLINE=true scripts/test_integration.sh check` exits 0.

- [ ] **Step 5: Record the old scripts' results, then delete them**
  1. Save the driver outside the repository and run
     `R=$(git rev-parse --show-toplevel) S=$(mktemp -d) bash t4.sh < crates/edgezero-test-harness/src/checks/dependency_graph_mutations.txt`.
     ```bash
     #!/usr/bin/env bash
     # Usage: R=<repository> S=<empty scratch dir> bash t4.sh < dependency_graph_mutations.txt
     set -u
     mkdir -p "$S/bin"
     cat > "$S/bin/cargo" <<'FAKE'
     #!/usr/bin/env bash
     shift
     while [[ $# -gt 0 ]]; do
       case "$1" in --offline|--locked) shift ;; --edges|--prefix|--format) shift 2 ;; *) break ;; esac
     done
     key="$*" package='' features=''
     while [[ $# -gt 0 ]]; do
       case "$1" in -p) package="$2"; shift 2 ;; --features) features="$2"; shift 2 ;; *) shift ;; esac
     done
     file="$GRAPHS/${key// /_}"
     if [[ -f "$file" ]]; then
       [[ "$(cat "$file")" == FAIL ]] && { echo 'injected graph failure' >&2; exit 42; }
       cat "$file"; exit 0
     fi
     printf '%s v0.1.0|%s\n' "$package" "$features"
     [[ "$GEO" == 1 && "$package" != edgezero-core ]] && printf 'edgezero-core v0.1.0|\n'
     exit 0
     FAKE
     chmod +x "$S/bin/cargo"
     put() { printf '%b' "$2" > "$GRAPHS/${1// /_}"; }
     healthy() {
       GRAPHS="$S/graphs"; rm -rf "$GRAPHS"; mkdir -p "$GRAPHS"
       if [[ "$1" == geo ]]; then
         GEO=1
         put '-p edgezero-adapter-axum' 'edgezero-adapter-axum v0.1.0|axum,default\nedgezero-core v0.1.0|\n'
         put '-p edgezero-adapter-axum --no-default-features --features geo-cloudfront' 'edgezero-adapter-axum v0.1.0|axum,geo-cloudfront\nedgezero-core v0.1.0|\n'
         put '-p edgezero-adapter-cloudflare --no-default-features --features cloudflare --target wasm32-unknown-unknown' 'edgezero-adapter-cloudflare v0.1.0|cloudflare\nedgezero-core v0.1.0|\nworker v0.8.5|http\ntokio v1.53.1|\n'
         put '-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1' 'edgezero-adapter-fastly v0.1.0|fastly\nedgezero-core v0.1.0|\nfastly v0.13.2|\n'
         put '-p edgezero-adapter-spin --no-default-features --features spin --target wasm32-wasip2' 'edgezero-adapter-spin v0.1.0|spin\nedgezero-core v0.1.0|\nspin-sdk v5.0.0|\n'
       else
         GEO=0
         put '-p edgezero-store-aws --no-default-features --features dynamodb-kv' 'edgezero-store-aws v0.1.0|dynamodb-kv\naws-sdk-dynamodb v1.0.0|\n'
         put '-p edgezero-store-aws --no-default-features --features dynamodb-records' 'edgezero-store-aws v0.1.0|dynamodb-records\naws-sdk-dynamodb v1.0.0|\n'
         put '-p edgezero-store-aws --no-default-features --features secrets-manager' 'edgezero-store-aws v0.1.0|secrets-manager\naws-sdk-secretsmanager v1.0.0|\n'
         put '-p edgezero-adapter-axum --no-default-features --features aws-dynamodb' 'edgezero-adapter-axum v0.1.0|aws-dynamodb\nedgezero-store-aws v0.1.0|dynamodb-kv\n'
         put '-p edgezero-adapter-axum --no-default-features --features aws-dynamodb-records' 'edgezero-adapter-axum v0.1.0|aws-dynamodb-records\nedgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\n'
         put '-p edgezero-adapter-axum --no-default-features --features celld-kv' 'edgezero-adapter-axum v0.1.0|celld-kv\nedgezero-store-celld v0.1.0|kv\n'
         put '-p edgezero-adapter-axum --no-default-features --features celld-records' 'edgezero-adapter-axum v0.1.0|celld-records\nedgezero-store-celld v0.1.0|kv,records\n'
       fi
     }
     mismatches=0 divergences=0
     while IFS=';' read -r check query old expected graph; do
       [[ -z "$check" || "$check" == \#* ]] && continue
       healthy "$check"
       [[ "$graph" == - ]] && graph=''
       [[ "$query" != - ]] && put "$query" "$graph"
       PATH="$S/bin:$PATH" GRAPHS="$GRAPHS" GEO="$GEO" bash "$R/scripts/check_${check//-/_}_dependency_contract.sh" >/dev/null 2>"$S/stderr"
       code=$?
       stderr=$(grep -v '^[-+@ ]' "$S/stderr" | tail -1); stderr=${stderr:-ok}
       if [[ "$old" == 0 && "$expected" != ok ]]; then
         [[ "$code" == 0 && "$stderr" == ok ]] && divergences=$((divergences + 1)) || { mismatches=$((mismatches + 1)); echo "MISMATCH $check;$query;$code;$stderr"; }
       elif [[ "$code" != "$old" || "$stderr" != "$expected" ]]; then
         mismatches=$((mismatches + 1)); echo "MISMATCH $check;$query;$code;$stderr"
       fi
     done
     echo "mismatches: $mismatches"
     echo "expected divergences: $divergences"
     ```
     Expected: `mismatches: 0` and `expected divergences: 3`. Agreeing rows match the old exit code
     and the last stderr line. The divergent rows show the old script passing an empty graph.
  2. In a scratch copy of `scripts/`, `node --test scripts/portable_dependency_checks.test.mjs`
     gives `# pass 21`.
  3. `git rm` the four scripts, then apply the edits. `run_tests.sh` needs no edit:
     `scripts/test_integration.sh check` now covers both graphs locally.
  4. Rerun the harness gates.

- [ ] **Step 6: Commit**: `git add -A crates/edgezero-test-harness scripts .github`, then
  `git commit -m "Move the Geo and native store dependency checks into the harness"`.

---

## Task T5: `check feature-matrix`

**Files:**
- Create: `H/src/checks/feature_matrix.rs`
- Modify: `H/src/checks.rs`:
  - add `pub(crate) mod feature_matrix;` and `Selection::FeatureMatrix`, which is not in `All`;
  - add the selector, the T5 usage string and help line 3;
  - add the last `run_at()` branch;
  - extend the selection test.
- Modify: `H/src/main.rs`, the help test: assert the T5 usage string and the line-3 sentence.
- Modify: `H/src/runners/ci.rs`, `run`. Replace the `phase("spin", "feature-matrix", …)?;` call
  (lines 293–304 at `0e595df3`) with:
  ```rust
  for (label, mut command) in crate::checks::feature_matrix::commands("spin", "wasm32-wasip2")? {
      phase("spin", &format!("feature-matrix-{label}"), &mut command, &repo, run, records)?;
  }
  ```
- Modify: `H/src/runners/ci/platforms.rs`, `run`. Make the same change to the
  `phase(adapter, "feature-matrix", …)?;` call inside `if adapter != "axum"` (lines 400–407), using
  `adapter, target` and the run directory `output`.
- Modify: `H/src/evidence/cutover/reviewed_owners.json`.
  - In the CI runner, the registry fingerprints only `src/runners/ci.rs:run`, `validate_markers`
    and `phase_with_exit`. No `platforms.rs` function is fingerprinted.
  - The Spin edit makes
    `registered_executable_selectors_dispatch_and_controllers_retain_reviewed_ownership` fail, and
    its `assert_eq!` prints the actual map.
  - Copy only the new `src/runners/ci.rs:run` value. List it in the PR as an executable-owner change
    that needs explicit review.
  - T12b changes `src/runners/ci.rs:run` again. Whichever of the two lands second recomputes the value; in task
    order that is T12b.
- Modify: `.github/workflows/test.yml`, step `Check native adapter feature matrices`. Its `run:`
  becomes `CARGO_NET_OFFLINE=true scripts/test_integration.sh check feature-matrix`. The name,
  `if:` and position stay.
- Modify: `scripts/run_tests.sh`, section `Adapter Native Feature Matrices`. The loop becomes
  `run env CARGO_NET_OFFLINE=true scripts/test_integration.sh check feature-matrix`, the CI line in
  the form T13's parity test compares.
- Modify: `H/src/tooling/workflows.rs`. These are T1 ports:
  - `rustdoc_and_repository_audits_run_once_in_the_workspace_host`. The owner of
    `scripts/test_integration.sh check` is matched on the exact run
    `CARGO_NET_OFFLINE=true scripts/test_integration.sh check`. A substring now finds two steps.
    Add an assertion that exactly one workspace `host-tests` step runs the `check feature-matrix` line.
  - `every_adapter_uses_the_same_ci_and_local_suite_entrypoint`. The vacuous
    `check_adapter_feature_matrix.sh {a} wasm32-` absence check becomes "`run_tests.sh` has the
    `run env … check feature-matrix` line".
  - `consolidated_static_checks_follow_every_locked_dependency_fetch` is unchanged. Its first
    matching step is still `Repository dependency and forwarding checks`.
  - Move `scripts/check_adapter_feature_matrix.sh` from `PENDING` to `RETIRED_SCRIPTS`.
- Modify: `H/README.md`:
  - Add the command.
  - Add "`check feature-matrix` runs `cargo check` over eight feature sets for each adapter's
    native build. Because it compiles, plain `check` does not run it. The CI suite runs the
    Cloudflare, Fastly and Spin target matrices as `feature-matrix-*` phases."
- Delete: `scripts/check_adapter_feature_matrix.sh`

**Decisions.**
- `check` alone excludes `feature-matrix`. It runs 32 `cargo check --all-targets` builds; CI already
  runs it as its own step after `Check feature compilation`.
- `check feature-matrix` takes no arguments and runs the four native matrices. The WASM-target
  matrices run only inside `--suite ci`, through `commands()`.
- Failure output:
  - The old step streamed Cargo's output into the job log. CI uploads only
    `fixtures/reusable-app/.runs/`, and `output_until` keeps only the first 32 KiB of each stream.
    Cargo's errors come last.
  - So `run` logs each set and, on failure, prints the last 64 KiB of that log.
  - This does not depend on how long a cold build's output is, which was not measured.
  - CI phases keep `phase_with_exit`'s 64 KiB excerpt. Their full logs land in the `--output`
    directory under `reusable-app/.runs/`, which `Preserve provider lifecycle evidence` uploads.

**Interfaces:**
- Consumes: `crate::Process` (`spawn`, `wait_success`), the CI runner's `phase()` and the T1 tests
  named above.
- Produces:
  - `pub(crate) fn commands(adapter: &str, target: &str) -> Result<Vec<(String, Command)>>`. Each
    label is `none` or the feature list, and each program is `cargo` from `PATH`, like
    `ci_cargo_command`.
  - `fn run_with(root: &Path, exec: &mut dyn FnMut(&mut Command) -> Result<()>) -> Result<()>`
  - `fn log_tail(path: &Path, limit: u64) -> Result<String>`
  - `pub(super) fn run(root: &Path) -> Result<()>`
  - `Selection::FeatureMatrix`

- [ ] **Step 1: Write the failing tests** (`feature_matrix.rs`)
  - `feature_matrix_accepts_only_supported_adapter_target_pairs`:
    - accepted: the four adapters with `native`, plus `cloudflare/wasm32-unknown-unknown`,
      `fastly/wasm32-wasip1` and `spin/wasm32-wasip2`;
    - rejected: `axum/wasm32-wasip1`, `cloudflare/wasm32-wasip1`, `fastly/wasm32-unknown-unknown`,
      `spin/wasm32-wasip1`, `unknown/native`, `axum/""` and `""/native`, each with exactly
      `unsupported adapter/target pair: {adapter}:{target}`.
  - `feature_matrix_checks_eight_feature_sets_in_script_order`. Spin's labels are `none`, `spin`,
    `cli`, `test-utils`, `spin,cli`, `spin,test-utils`, `cli,test-utils` and `spin,cli,test-utils`,
    and every program is `cargo`.
  - `feature_matrix_arguments_match_the_script`:
    - spin set 0 is
      `check --offline --locked --package edgezero-adapter-spin --no-default-features --all-targets --target wasm32-wasip2`;
    - set 7 appends `--features spin,cli,test-utils`;
    - axum sets have no `--target`.
  - `native_matrix_covers_four_adapters_and_stops_at_the_first_failure`:
    - 32 calls in `/repository`, with call `8i` for adapter `i` of axum, cloudflare, fastly and
      spin, and no `--target`;
    - an `exec` that fails on call 2 stops there, with an error containing
      `edgezero-adapter-axum native features=[axum]`.
  - `failure_output_keeps_the_end_of_a_long_cargo_log`. After 100 KiB of `Compiling` lines and a
    final `error[E0425]` line, `log_tail(&log, 64 * 1024)` is at most 64 KiB and ends with the
    error line.
  - `checks.rs`: accept `"feature-matrix"`, and reject `["feature-matrix", "spin", "wasm32-wasip2"]`.

- [ ] **Step 2: Verify they fail** with `cargo test … feature_matrix`.

- [ ] **Step 3: Implement**
  - `commands` accepts exactly the seven pairs. Its feature sets, in order, are `""`, `{a}`, `cli`,
    `test-utils`, `{a},cli`, `{a},test-utils`, `cli,test-utils` and `{a},cli,test-utils`.
    `--target` comes before `--features` and is omitted for `native`.
  - `run_with` iterates axum, cloudflare, fastly and spin with `native`. For each set it:
    - prints `==> edgezero-adapter-{a} native features=[{label}]`;
    - sets `current_dir(root)`;
    - returns the first `exec` error as
      `feature matrix edgezero-adapter-{a} native features=[{label}]: {error}`.

    At the end it prints `feature matrices: axum, cloudflare, fastly and spin native feature sets passed`.
  - `run`:
    - logs each set in a `tempfile::tempdir()` through `Process::spawn(command, &log)?.wait_success()`,
      which brings `CANCELLED` handling and process-group cleanup, with no deadline, like the old
      script;
    - on failure, prints `log_tail(&log, 64 * 1024)` to stderr, keeps the directory and appends
      `; logs: {dir}`.
  - In CI each set becomes its own `phase` with log `feature-matrix-{label}.log`. Nothing reads
    `ci-phase` records or `feature-matrix` logs:
    - outside `docs/superpowers`, `git grep feature-matrix` finds only the two call sites, the CI
      step and the script;
    - no inventory `artifact_path` names a `feature-matrix` log;
    - the capped `read_events` calls in `ci.rs` read nested suites' `events.jsonl`.

- [ ] **Step 4: Verify they pass.**
  - Run the harness gates.
  - `scripts/test_integration.sh check feature-matrix` exits 0 after 32 `==>` headers.
  - `scripts/test_integration.sh check` still takes seconds and runs no `cargo check`.
  - The three `wasm tests` CI jobs each write eight `feature-matrix-*.log` files.

- [ ] **Step 5: Record the old script's results, then delete it**
  1. Run `R=$(git rev-parse --show-toplevel) S=$(mktemp -d) bash t5.sh`.
     ```bash
     #!/usr/bin/env bash
     # Usage: R=<repository> S=<empty scratch dir> bash t5.sh
     set -u
     mkdir -p "$S/bin"
     printf '#!/bin/sh\nprintf "%%s\\n" "$*" >> "$CALLS"\nexit "${CARGO_STATUS:-0}"\n' > "$S/bin/cargo"; chmod +x "$S/bin/cargo"
     for pair in 'spin wasm32-wasip2' 'axum native'; do
       : > "$S/calls"; PATH="$S/bin:$PATH" CALLS="$S/calls" bash "$R/scripts/check_adapter_feature_matrix.sh" $pair; echo "exit=$?"; cat "$S/calls"
     done
     : > "$S/calls"; PATH="$S/bin:$PATH" CALLS="$S/calls" CARGO_STATUS=101 bash "$R/scripts/check_adapter_feature_matrix.sh" fastly native > /dev/null
     echo "failing cargo exit=$? calls=$(wc -l < "$S/calls")"
     for args in 'axum wasm32-wasip1' 'cloudflare wasm32-wasip1' 'fastly wasm32-unknown-unknown' 'spin wasm32-wasip1' 'unknown native' 'spin' 'spin native extra'; do
       PATH="$S/bin:$PATH" CALLS="$S/calls" bash "$R/scripts/check_adapter_feature_matrix.sh" $args 2>&1 | head -1; echo "exit=${PIPESTATUS[0]} <= $args"
     done
     ```
     Expected, recorded at `0e595df3`:
     - Both pairs exit 0, with the eight argument lines and headers the tests expect.
     - The failing cargo gives `exit=101` after one call.
     - The five unsupported pairs exit 2 with `unsupported adapter/target pair: …`.
     - `spin` and `spin native extra` exit 2 with `usage: …`. They have no Rust equivalent,
       because the selector takes no arguments.
  2. `git rm scripts/check_adapter_feature_matrix.sh`, then apply the edits.
  3. Rerun the harness gates.

- [ ] **Step 6: Commit**: `git add -A crates/edgezero-test-harness scripts .github`, then
  `git commit -m "Move the adapter feature matrix into the harness"`.

---

## Task T5b: `check ci-gate-docs`

The check ports `scripts/check_ci_gate_docs.sh` and the 14 cases in `scripts/test_ci_gate_docs.sh`,
keeping their semantics exactly:
- The commands under CLAUDE.md's `## CI Gates` must equal, in order, the numbered commands in
  `.claude/commands/check-ci.md`.
- The `/check-ci` row must say `Run all N CI gate checks locally`.

It joins bare `check`.

**Files:**
- Create: `H/src/checks/ci_gate_docs.rs`
- Modify: `H/src/checks.rs`:
  - add `mod ci_gate_docs;` and `Selection::CiGateDocs` (in `All`);
  - add the selector, the T5b usage string and the `run_at()` branch after legacy-typed-reads;
  - extend the selection test.
- Modify: `H/src/main.rs`, the help test: use the T5b usage string.
- Modify: `.github/workflows/test.yml`. Delete step `Local CI gate documentation agrees`
  (`./scripts/check_ci_gate_docs.sh` and `bash scripts/test_ci_gate_docs.sh`). The check now runs
  in `Repository dependency and forwarding checks`, and its tests in the harness `cargo test` line
  of `Lifecycle fixture host tests`. Both are workspace steps, like the old one.
- Modify: `H/README.md`:
  - Add `scripts/test_integration.sh check ci-gate-docs`.
  - Add "`ci-gate-docs` requires the commands under CLAUDE.md's `## CI Gates` to equal, in order,
    the numbered commands in `.claude/commands/check-ci.md`, and the `/check-ci` row to state their
    count."
- Modify: `H/src/tooling/`. Move both scripts from `PENDING` to `RETIRED_SCRIPTS`. No other ported
  assertion names them or the step: at `0e595df3`, `ci_tooling.test.mjs` mentions neither.
- Delete: `scripts/check_ci_gate_docs.sh`, `scripts/test_ci_gate_docs.sh`

**Interfaces:**
- Consumes: `regex` (T3), `file_tree` (T2), `PENDING` and `RETIRED_SCRIPTS` (T1).
- Produces:
  - `fn gate_commands(text: &str, whole_file: bool) -> String`. It ports the awk function plus
    the shell's `$(…)` capture: commands joined by `\n`, with trailing `\n` trimmed.
  - `fn check(root: &Path) -> Result<usize>`, which returns the gate count.
  - `pub(super) fn run(root: &Path) -> Result<()>`.
  - `Selection::CiGateDocs`.
- T13 edits CLAUDE.md. A change to its `## CI Gates` list must update `.claude/commands/check-ci.md`
  in the same commit, and this check enforces it.

- [ ] **Step 1: Write the failing tests** (`ci_gate_docs.rs`)

  `fn fixture()` writes the old `reset_fixture` files through `file_tree`. `fn edit(root, file,
  old, new)` replaces the first occurrence.

  `CLAUDE.md`:
  ```text
  # Conventions
  1. `outside-before`
  ## CI Gates
  1. `cargo fmt --all -- --check`
  2. `cargo test --workspace --all-targets`
  ## Commands
  1. `outside-after`
  | `/check-ci` | Run all 2 CI gate checks locally |
  ```
  `.claude/commands/check-ci.md`:
  ```text
  Run the commands below sequentially.
  1. `cargo fmt --all -- --check`
  2. `cargo test --workspace --all-targets`
  ```

  | Rust test | Shell cases | Expectation (failures: `Err` containing the text) |
  | --- | --- | --- |
  | `matching_commands_ignore_numbered_lines_outside_the_section` | 1 | `Ok(2)`; the root is explicit, so the working directory never matters |
  | `same_count_drift_in_either_file_fails` | 2, 4 | `cargo fmt --all -- --check` → `cargo fmt --all`, in each file: `ordered gate commands differ` |
  | `missing_either_file_fails` | 3, 5 | `missing CLAUDE.md`; `missing .claude/commands/check-ci.md` |
  | `reordered_commands_fail` | 6 | local commands swapped: `ordered gate commands differ` |
  | `missing_ci_gates_section_fails` | 7 | `## CI Gates` → `## Other checks`: `no commands found` |
  | `empty_ci_gates_section_fails` | 8 | both gate lines emptied: `no commands found` |
  | `empty_local_command_list_fails` | 9 | check-ci.md = `Run checks.`: `ordered gate commands differ` |
  | `extra_local_gate_fails_until_documented_and_counted` | 10–12 | one fixture, in sequence: ``3. `cargo check --workspace` `` appended locally gives `ordered gate commands differ`; adding it before `## Commands` gives `Run all 3 CI gate checks locally`; then fixing the row gives `Ok(3)` |
  | `missing_command_table_row_fails` | 13 | the row's `` `/check-ci` `` cell becomes `` `/other` ``: `CLAUDE.md /check-ci row must say` |
  | `section_stops_at_the_next_level_two_heading` | 14 | `## Commands` → `## CI Gates follow-up`: `Ok(2)` |

  `gate_commands_follow_the_old_line_rules`. Each rule below matches an old-script probe in Step 5:
  - a `### ` heading does not end the section;
  - text after the closing backtick, or indentation, makes a line not a command;
  - inner backticks stay (``1. `a` and `b` `` gives ``a` and `b``);
  - `## CI Gates ` with a trailing space is not the heading;
  - CRLF lines match nothing, so split on `\n`, never `str::lines()`;
  - with `whole_file`, a file's own `## CI Gates` still ends the scan at the next `## `;
  - a list whose only gate is `1.` with two adjacent backticks yields `""`, and `check` fails with
    `no commands found`;
  - a trailing empty command is dropped, as the capture did.

  `any_check_ci_row_may_carry_the_count`: two `/check-ci` rows saying 2 and 1, with one gate, give
  `Ok(1)`.

  Add `"ci-gate-docs"` to the selection test.

- [ ] **Step 2: Verify they fail** with `cargo test … ci_gate_docs`.

- [ ] **Step 3: Implement**
  - `gate_commands`: split on `\n`.
    - A line equal to `## CI Gates` sets `in_gates` and is skipped.
    - While `in_gates`, a line starting with `## ` stops the scan.
    - When `whole_file || in_gates`, a line matching ``^[0-9]+\. `(.*)`$`` yields its group. The
      match is greedy, and `.` excludes only `\n`, so a trailing `\r` fails.
  - `check` runs these checks in order. Errors are prefixed `ci gate docs: `.
    1. Each of `CLAUDE.md` and `.claude/commands/check-ci.md`, in that order, must be a file, or
       the error is `missing {file}`.
    2. If `expected = gate_commands(CLAUDE.md, false)` is empty, the error is
       `no commands found in CLAUDE.md CI Gates section`.
    3. If `gate_commands(check-ci.md, true) != expected`, the error is
       `ordered gate commands differ between CLAUDE.md and .claude/commands/check-ci.md`.
    4. Set `count = expected.split('\n').count()`.
    5. Unless some line starting with `` | `/check-ci` `` contains
       `Run all {count} CI gate checks locally`, the error is
       `CLAUDE.md /check-ci row must say: Run all {count} CI gate checks locally`.
  - `run` prints `ci gate docs: {n} gate commands agree`.

- [ ] **Step 4: Verify they pass.**
  - Run the harness gates.
  - `scripts/test_integration.sh check ci-gate-docs` prints `ci gate docs: 6 gate commands agree`.
  - `scripts/test_integration.sh check` prints the same line, which proves `All` includes it.

- [ ] **Step 5: Record the old script's results, then delete it**
  1. `TMPDIR=$(mktemp -d) bash scripts/test_ci_gate_docs.sh`. Expected: 14 `PASS` lines. The old
     script rejects the 11 failing fixtures and accepts the other 3.
  2. Run `R=$(git rev-parse --show-toplevel) S=$(mktemp -d) bash t5b.sh`.
     ```bash
     #!/usr/bin/env bash
     # Usage: R=<repository> S=<empty scratch dir> bash t5b.sh
     set -u
     mkdir -p "$S/repo/scripts" "$S/repo/.claude/commands"
     cp "$R/scripts/check_ci_gate_docs.sh" "$S/repo/scripts/"
     probe() { # $1 = CLAUDE.md, $2 = check-ci.md, both printf formats
       printf "$1" > "$S/repo/CLAUDE.md"; printf "$2" > "$S/repo/.claude/commands/check-ci.md"
       (cd "$S" && bash repo/scripts/check_ci_gate_docs.sh > /dev/null 2>&1); printf '%s ' "$?"
     }
     row='| `/check-ci` | Run all %s CI gate checks locally |\n'
     probe "## CI Gates\n1. \`\`\n$(printf "$row" 1)" '1. ``\n'
     probe "## CI Gates\n1. \`a\`\n2. \`\`\n$(printf "$row" 1)" '1. `a`\n'
     probe "## CI Gates\n1. \`a\`\n### Detail\n2. \`b\`\n## Next\n$(printf "$row" 2)" '1. `a`\n2. `b`\n'
     probe "## CI Gates\n1. \`a\`\n2. \`b\` (slow)\n   3. \`c\`\n$(printf "$row" 1)" '1. `a`\n'
     probe "## CI Gates\n1. \`a\`\n$(printf "$row" 1)" '1. `a`\n## CI Gates\n## Next\n2. `b`\n'
     probe "## CI Gates\n1. \`a\` and \`b\`\n$(printf "$row" 1)" '1. `a` and `b`\n'
     probe "## CI Gates \n1. \`a\`\n$(printf "$row" 1)" '1. `a`\n'
     probe "## CI Gates\n1. \`a\`\n$(printf "$row" 2)\n$(printf "$row" 1)" '1. `a`\n'
     probe "## CI Gates\r\n1. \`a\`\r\n$(printf "$row" 1)\r\n" '1. `a`\r\n'
     probe "## CI Gates\n1. \`a\`\r\n$(printf "$row" 1)" '1. `a`\n'
     echo
     ```
     Expected, recorded at `0e595df3`: `1 0 0 0 0 0 1 0 1 1`.
     - Fail: the empty-only list, the trailing-space heading and both CRLF probes.
     - Pass: the trailing empty command, `###`, trailing text and indentation, the own-heading
       stop, inner backticks and the second row.
  3. `git rm scripts/check_ci_gate_docs.sh scripts/test_ci_gate_docs.sh`, then apply the edits.
     - `rg -n 'CI gate documentation|ci_gate_docs' crates/edgezero-test-harness/src/tooling`
       prints only the `PENDING`/`RETIRED_SCRIPTS` lines. If T1 ported an assertion naming the
       step, point it at `check ci-gate-docs`.
     - `run_tests.sh` needs no edit; it now runs this check locally.
  4. Rerun the harness gates.

- [ ] **Step 6: Commit**: `git add -A crates/edgezero-test-harness scripts .github`, then
  `git commit -m "Move the CI gate documentation check into the harness"`.

---

## Verified Facts: T2–T5b

These facts were recorded at `0e595df3`; line numbers quoted inside the tasks are not repeated
here. The drivers ran under macOS `bash` with `/usr/bin/grep` (BSD 2.6.0). CI's GNU grep accepts
the same `\|`, `\s` and `\{16,\}`.

- `H/src/checks.rs`:
  - `select()` is at 100–115, and the two-line help at 120;
  - `output_until` keeps the first 32 KiB of each stream in its error (183–187).
- `H/src/main.rs`:
  - `check` dispatch is at 752–758;
  - the help test is at 1266;
  - `dependency_checks_share_one_metadata_snapshot_per_workspace` (1419) expects 4 cargo calls.
- `H/src/runners/ci.rs`: `phase_with_exit` (176) prints the first 64 KiB of a failed log and is
  the only writer of `ci-phase` records (193).
- `reviewed_owners.json` lines 8–10 pin `ci.rs:{run,validate_markers,phase_with_exit}`.
  `registry_fingerprints` lists no `platforms.rs` function.
- `test.yml` `host-tests` steps used here:
  - `No placeholder pins`: 81–83
  - `Local CI gate documentation agrees`: 85–89
  - `No legacy typed reads`: 98–100
  - `Repository dependency and forwarding checks`: 118–120
  - `Lifecycle fixture host tests`: 228–238, with the harness `cargo test` at 232
  - `Native store dependency isolation`: 300–302
  - `Geo dependency isolation`: 304–306
  - `Bundled demo logging and fallback TCP contracts`: 405–409 (cli)
  - `Check native adapter feature matrices`: 444–449
- CI uploads only `reusable-app/.runs/` (test.yml 269, 874).
- `run_tests.sh:63` runs `scripts/test_integration.sh check`; lines 80–83 loop the native matrix.
- Live callers of the deleted scripts (`git grep`, outside `docs/superpowers`):
  - `test.yml` 83, 88, 89, 100, 302, 306, 408 and 448;
  - `canonical_form_pins.rs:4`;
  - `ci.rs:297` and `platforms.rs:403`;
  - `run_tests.sh:82`;
  - `ci_tooling.test.mjs:82` and `:357` (ported by T1).

  No live guide and no inventory command (of 514 cases) names them.
- Scan sets:
  - The pin files are `canonical_form_pins.rs` and `H/fixtures/request-fidelity/src/spin.rs`.
  - 507 `.rs` files and 9 `.rs.hbs` templates are tracked.
  - There are no symlinks under `crates/` or `examples/`, tracked or untracked, even in a checkout
    with `target/`.
  - The typed-read script includes `*.rs.hbs` for patterns 1–3 only.
- `regex`:
  - The root lock resolves `regex 1.13.2`, `regex-automata 0.4.19`, `regex-syntax 0.8.12`,
    `aho-corasick 1.1.5` and `memchr 2.8.4`.
  - The harness lock has no `regex`; its `memchr` is 2.8.4.
  - In a scratch copy, adding `regex = "=1.13.2"` locked exactly those four packages offline.
- The placeholder, typed-read, geo, native-store and gate-docs scripts pass on the tree. Geo took
  1.3 s and native store 4.2 s, warm. The feature-matrix script ran only under a fake `cargo`.
  All 22 native-store queries print their root line.
- `portable_dependency_checks.test.mjs` runs 21 cases from 5 `test(` sites (`# pass 21`).
  `test_ci_gate_docs.sh` passes all 14 cases.
- CLAUDE.md and `check-ci.md` list the same 6 gates, and the row says `Run all 6`.
- Driver results:
  - `source_cases.sh`: 25 and 27 rows, 0 mismatches each.
  - T4: 107 rows, 0 mismatches and 3 divergences.
  - Deliberately wrong rows make both drivers report mismatches.
