Part of the [test scripts to Rust plan](../2026-12-09-test-scripts-to-rust.md).
Read its Global Constraints, Context Per Task and Review Focus first.

## Shared context for T6 and T7: porting rules

Line citations are at `0e595df3`. `sh:` means `scripts/check_outbound_legacy_api.sh` (1,232 lines,
byte-identical to `e0bf8402`). `mjs:` means `scripts/check_outbound_docs_contract.mjs` (2,988 lines).

1. **JavaScript regex semantics.** Copy every JavaScript regex verbatim and compile it with
   `text::js_regex(pattern, flags)`. That function rewrites escapes inside and outside classes:
   - `\b`/`\B` become `(?-u:\b)`/`(?-u:\B)`.
   - `\w \W \d \D` become `[0-9A-Za-z_] [^0-9A-Za-z_] [0-9] [^0-9]`.
   - `\s`/`\S` become `[JS_SPACE]`/`[^JS_SPACE]`. `JS_SPACE` is the ECMAScript set:
     `\t \n \x0B \x0C \r`, space, `\u{A0} \u{1680} \u{2000}-\u{200A} \u{2028} \u{2029} \u{202F} \u{205F} \u{3000} \u{FEFF}`.
   - An unescaped `.` outside a class becomes `[^\n\r\u{2028}\u{2029}]`.
   - Flag `i` becomes `(?i)` and `m` becomes `(?mR)`. Flags `g` and `u` are ignored.

   `is_js_space`, `js_trim` and `collapse_js_space` use the same set. The only lookaheads are at
   `mjs:549`, `:850` and `:855`; T7 replaces them. The legacy scanner has none.
2. **Text and offsets.** Read every scanned file with `String::from_utf8_lossy(&fs::read(path)?)`.
   The forms scanner reads `reviewed_cases.json.gz`, which is not UTF-8.
   - Masking turns each byte of a masked character into one ASCII space, so offsets stay aligned.
   - When a slice ends mid-character, widen `end` to the next char boundary.
   - Line number = count of `\n` before the match start + 1.
   - Reported text = `collapse_js_space(matched)`.
3. **No retired spelling in a module's own text.** The new modules are under `crates/`, which the
   legacy rules scan as raw text.
   - Split string literals with `concat!`.
   - Reword comments and test names so they contain no retired spelling. `concat!` joins literals only.
   - The forms scanner masks `.rs` literals and comments but reads code. So no identifier or
     signature may take a retired form: no `let cutoff`, no `cutoff: Deadline` parameter, no
     `memory_ceiling` accessor.
   - Do not add `:(exclude)` pathspecs.

   The authority is the test `checks_sources_pass_every_legacy_rule` (T6), which runs all 12
   patterns over every `.rs` file under `H/src/checks/`. A probe at `0e595df3` (every T6/T7 literal as
   Rust raw strings, `git grep --no-index -o` per rule) shows which literals need a split:

   | Rule | Pattern text | Fixture or data text |
   | --- | --- | --- |
   | 1 | `proxy_handle`, `edgezero_core::proxy`, `crate::proxy`, `pub mod proxy` | `Proxy`+`Client` |
   | 2 | `ResponseReturned`, `begin_owned`, `SpinFullResponse`, `EdgeZeroAxumService`, `dispatch_for_test`, `16 MiB downstream conversion fallback` | `Response`+`Returned` |
   | 3 | none | `#[fastly::`+`main]` |
   | 4 | `SendAllSlotIsolation`, `send-all-slot-isolation` | `client.send_`+`all(requests)`; T7 `.send_all(`, `send-all-slot-isolation`, `run_app_with_request_extensions` |
   | 5 | `OutboundBatch::from_stream` | same; T7 also `Result<OutboundBatchResults, EdgeError>` |
   | 6 | `stream_to_client`, `send_to_client`, `send_with_registries` | `stream_to_client`; T7 `request::send_with_registries_and_hooks` and the Fastly caveat self-test text (`mjs:2690`) |
   | 7 | none | `fn configure(app: &mut `+`App) {` |
   | 8 | `ResponseEgressEnvelope[^…` (`ResponseEgress`+`Envelope`) | `fn build_app`+`() -> App` |
   | 9 | none | `ResponseEgress`+`Completion::empty()` |
   | 10 | `DetachedResponseEgressCompletionFactory`, `set_detached_response_egress_completion_factory` | same |
   | 11 | keep the `sh:1208-1213` split | same |
   | 12 | keep the `sh:1221-1227` split | same |
   | tuple | – | every tuple fixture and `MUTATIONS` row 13, split before `::Send` or after `::` |

   The grep rules and the tuple scanner list **tracked** files only. So Step 4 of T6 and T7 runs
   `git add -N <new module paths>` before the real check, which makes the modules visible to
   `git grep` and `git ls-files` without staging content.
4. **Old-to-new evidence.** Each task commits an ignored test that drives the retired script in a
   `git archive HEAD` scratch tree.
   - The test's environment variable names the retired script file. Its grandparent directory is
     the tree root.
   - No module may contain a retired script path, because `retired_scripts_have_no_live_callers`
     scans `H/src/checks/`. That covers comments and messages too.
   - The test panics when the variable is unset, so it never passes without running.
   - The task runs it once before `git rm` and records the output in the PR description.

---

## Task T6: `check legacy-outbound-api`

The old scanner has three parts.
- **12 `git grep -nE` rules** (`sh:1135-1230`). They forbid:
  1. retired proxy types;
  2. adapter-owned response delivery;
  3. `#[fastly::main]`;
  4. `send_all` and the request-extension lifecycle;
  5. stream-EOF batch termination;
  6. direct Fastly transmission;
  7. infallible `configure`;
  8. `build_app`, `Refuse` and the envelope escape;
  9. completion stored in extensions;
  10. the completion factory;
  11. the ambiguous response deadline;
  12. staging command names.
- **A tuple scanner** for the detached `Send(…)` tuple. It reads the raw text of
  `git ls-files -z -- <17 ACTIVE_SURFACES>` (`sh:155`).
- **A forms scanner** with 16 rule families (`sh:499-776`). It masks Rust comments and literals
  and scans Markdown prose plus Rust fences. It lists
  `git ls-files --cached --others --exclude-standard -z -- <ACTIVE_SURFACES>` (`sh:1067-1077`), so
  untracked, non-ignored files count too.

The Node file has 5 cases (`test.mjs:16-65`): four exit-status mappings and one fail-closed run.

**Files:**
- Create `H/src/checks/text.rs` (JavaScript semantics, Markdown views).
- Create `H/src/checks/legacy_outbound_api.rs` (rules, precheck, tuple scanner, `scan`, `run`).
- Create `H/src/checks/legacy_outbound_api/forms.rs`.
- Modify `H/src/checks.rs`:
  - declare `mod text; mod legacy_outbound_api;`;
  - add `Selection::LegacyOutboundApi` (`legacy-outbound-api`) and the next cumulative usage string
    ([Shared context for T2–T7](static-checks-t2-t5b.md#shared-context-for-t2t7-the-check-usage-string-and-shared-rules));
  - add a `run_at` branch **before** `image_optimizer::run`;
  - add the name to `static_checks_have_one_explicit_selection_without_runtime_arguments`.
- Modify `H/src/main.rs`: the string asserted by `static_check_help_runs_without_provider_tools_or_fixture_output`.
- Modify `H/README.md`: add `scripts/test_integration.sh check legacy-outbound-api` to "Static repository checks".
- Modify `.github/workflows/test.yml`:
  - Delete the `host-tests` step `No legacy outbound API` and its two comment lines.
  - Remove `scripts/check_outbound_legacy_api.test.mjs` from the `node --test` line of
    `Bundled demo logging and fallback TCP contracts`, and delete the line if it names no file.

  The `Repository dependency and forwarding checks` step runs the new selector.
- Modify `scripts/run_tests.sh`:
  - Delete `run bash scripts/check_outbound_legacy_api.sh`.
  - Remove the test file from the `node --test` line under `Outbound Contract Tests`, and delete
    the line and section if they become empty.
- Modify `H/src/tooling/workflows.rs`:
  - Drop the token `bash scripts/check_outbound_legacy_api.sh` from
    `rustdoc_and_repository_audits_run_once_in_the_workspace_host`.
  - Append both deleted paths to `RETIRED_SCRIPTS`.
- Modify `H/src/tooling/scripts_inventory.rs`: remove both paths from `PENDING`.
- Delete `scripts/check_outbound_legacy_api.sh` and `scripts/check_outbound_legacy_api.test.mjs`.

**Interfaces:**
- Consumes:
  - `crate::evidence::{Result, require}` and `crate::repository_root()`;
  - T3's normal `regex` dependency;
  - from T1: `sha256_hex`, `fake_tool`, `RETIRED_SCRIPTS`, `PENDING` and
    `rustdoc_and_repository_audits_run_once_in_the_workspace_host`.
- Requires from T1: `retired_scripts_have_no_live_callers` must not count the frozen `"expected"`
  values in `H/acceptance/outbound-cutover-cases.json`. The criteria of `EZ-25/acceptance/05` and
  `05b` name both retired scripts, and the spec forbids editing criterion text. Without that
  exemption, Step 5 fails the guard.
- Produces, in `text.rs`, for T7:
  - `pub(super) const JS_SPACE: &str`
  - `pub(super) fn js_regex(pattern: &str, flags: &str) -> Result<regex::Regex>`
  - `pub(super) fn is_js_space(character: char) -> bool`
  - `pub(super) fn js_trim(text: &str) -> &str`
  - `pub(super) fn collapse_js_space(text: &str) -> String`
  - `pub(super) struct MarkdownViews { pub prose: String, pub rust: String }`
  - `pub(super) fn markdown_views(source: &str) -> MarkdownViews`, ported from `sh:684-746`.
    T7's `markdownViews` differs only in formatting.

  Not shared: the forms masker, `closingDelimiter` and `topLevelArguments` (`sh:191-489`) skip
  literals and closures, and T7's same-named helpers do not.
- Internal to `legacy_outbound_api.rs`:
  - `struct GrepRule { pattern, pathspecs: &'static [&'static str], fixture }` and
    `const GREP_RULES: [GrepRule; 12]` in `sh` order. Rules 11 and 12 use `ACTIVE_SURFACES`.
  - `const ACTIVE_SURFACES: [&str; 17]` (`sh:1093-1111`).
  - `fn grep_result(status: Option<i32>, stdout: &str, stderr: &str) -> Result<Vec<String>>`. Exit 0
    gives the lines, exit 1 gives none, anything else is `Err` carrying stderr.
  - `fn pathspec_gaps(tracked: &[String]) -> Vec<String>`. It names every non-exclude pathspec and
    every active surface that no tracked path equals or lies under, and every `:(exclude)` target
    that is not tracked.
  - `fn detached_send_tuples(source: &str) -> Vec<Match>`, where `Match { start: usize, text: String }`.
  - `fn scan(git: &dyn Fn() -> Command, root: &Path) -> Result<Vec<String>>`. It issues exactly the
    retired 14 git calls (12 greps, then two listings) and returns `path:line:text` violations. An
    empty tuple or forms listing is an error.
  - `pub(super) fn run(root: &Path) -> Result<()>`. It runs `git ls-files -z` and requires
    `pathspec_gaps` to be empty. Then it requires `scan(&|| Command::new("git"), root)` to be
    empty, listing every violation.

  Run `git` with `Command::output()` in `root`. Do not use `checks::output`, which treats exit 1 as failure.
- Internal to `forms.rs`:
  - `ALLOWLIST: [&str; 2]` (`sh:184-187`) and `PROTECTED_TYPES: [&str; 7]` (`sh:595-598`).
  - `struct Forms`, built once by `Forms::new() -> Result<Forms>`.
  - `fn forms(&self, source: &str, rust: bool) -> Vec<Match>`, which is `findLegacyForms` with its
    defaults `original = source` and `outbound = true`.
  - `fn forms_for_path(&self, path: &str, source: &str) -> Vec<Match>`.

  Keep the prepared-producer filter. Skip outbound forms under `docs/superpowers/`. Deduplicate by `(start, text)`.

- [ ] **Step 1: Write the failing tests**

  `text.rs`:
  - `js_regex_keeps_ascii_word_and_digit_classes`:
    - `\bfoo\b` matches `éfoo`;
    - `\w+` finds `_a1` in `é_a1`;
    - `\d` does not match `٣`;
    - `[\w-]+$` matches `a-b`.
  - `js_regex_uses_ecmascript_space_dot_and_flags`:
    - `a\sb` matches `a\u{FEFF}b` but not `a\u{85}b`;
    - `[\s\S]` matches `\u{2028}`, and `a.b` does not match `a\u{2028}b`;
    - `^B` with flags `mu` matches `a\rB`, and `pending` with `iu` matches `PENDING`;
    - `js_trim("\u{FEFF} x \u{A0}") == "x"` and `collapse_js_space("a \n\t b") == "a b"`.

  `legacy_outbound_api.rs`. The five Node cases map one to one:
  - `git_grep_status_zero_reports_its_matches`: `grep_result(Some(0), "fixture.rs:1:match\n", "")`
    returns `["fixture.rs:1:match"]`.
  - `git_grep_status_one_is_clean`: no matches.
  - `git_grep_status_two_fails_closed`: the error contains `bad pattern`.
  - `git_grep_status_128_fails_closed`: the error contains `fatal`, and `grep_result(None, …)` is `Err`.
  - `scan_fails_closed_when_git_grep_fails_but_file_listing_succeeds` (unix). The fake git
    (`fake_tool`) exits 128 for `grep`, printing `fixture git grep failure`, and exits 0 for
    `ls-files`. The error contains that text.

  Guards:
  - `grep_rule_patterns_are_the_retired_scanner_patterns`: 12 rules, and sha256 of the patterns
    joined with `\n` = `5d4a3e02ec36879b1ac4ae9fa691aa5a75bd64079dfbc7b83bc7dbe934f0d913`.
  - `scan_issues_exactly_the_retired_git_invocations` (unix).
    - The fake git records argv joined with U+001F, exits 1 for `grep`, and prints `README.md\0` for
      `ls-files`. The tempdir holds an empty `README.md`.
    - `scan` returns `Ok(vec![])`.
    - The 14 lines, sorted and `\n`-joined, hash to
      `4b9c20b2c3046d78cef320bb49427ab044502313d2666caf98cad34e64d18baa`.
  - `scan_fails_when_a_file_listing_is_empty` (unix): the same fake with empty `ls-files` output
    makes `scan` return `Err`.
  - `every_pathspec_and_active_surface_matches_a_tracked_file`: `pathspec_gaps` over the real
    `git ls-files -z` is empty.
  - `a_renamed_root_or_missing_exclusion_target_is_a_gap`. Start from a synthetic listing with one
    path per pathspec:
    - without the `docs/guide/` path, a gap names `docs/guide`;
    - without `crates/edgezero-cli/src/generator.rs`, a gap names that exclusion;
    - an empty listing gives one gap per distinct pathspec.
  - `every_grep_rule_rejects_its_fixture`. `git grep --no-index -nE <pattern> -- fixture.txt` over
    each rule's fixture exits 0. `ACTIVE_SURFACES` contains `docs/index.md`.
  - `detached_send_tuples_match_trivia_forms_only`: the 8 sources at `sh:104-125` match once each,
    and the 2 at `sh:130-138` never.
  - `checks_sources_pass_every_legacy_rule`.
    - List every `.rs` file under `H/src/checks/`; an empty list is an error.
    - Per pattern, `git grep --no-index -nE <pattern> -- <files>` exits 1.
    - Per file, `detached_send_tuples` and `forms_for_path` are empty.

    It holds whatever the index state, and it covers T7's modules too.
  - `mutations_are_rejected_by_the_matching_scanner`: `MUTATIONS` rows 13–29 each give at least one
    tuple or forms match at the row's path.
  - `retired_scanner_agrees_on_every_mutation`
    (`#[ignore = "needs RETIRED_LEGACY_SCANNER, the retired scanner inside a git-indexed scratch tree"]`).
    - Baseline: `bash <scanner>` exits 0 in the root, and `run` is `Ok`.
    - Per row, append `\n<text>\n` to the path (row 30 creates the untracked file). Run the
      scanner and `scan`, then restore.
    - Bash must exit 1, and its sorted stdout lines must equal the sorted Rust violations.

  `forms.rs`, from the self-tests at `sh:777-1065`:
  - `legacy_forms_reject_every_retired_fixture`: 41 cases (`sh:847-889`), `forms(f, true)` non-empty.
  - `legacy_forms_accept_every_supported_fixture`: 32 cases (`sh:890-923`), empty.
  - `prepared_producer_paths_exempt_only_cutoff_spellings` (`sh:778-791`).
  - `historical_specs_and_plans_skip_outbound_forms` (`sh:792-802`).
  - `dispatch_slack_symbols_are_rejected_only_as_code` (`sh:804-843`).
  - `markdown_prose_and_rust_fences_are_scanned`. Three prose fixtures are non-empty, and six
    fences give exactly 1 match at `fixture.find(expected)` (`sh:937-984`).
  - `markdown_non_rust_and_invalid_fences_follow_fence_rules` (`sh:985-1016`).
  - `active_surfaces_cover_the_plan_and_reject_a_fixture_in_every_root` (`sh:1018-1065`).

  `const MUTATIONS: [(&str, &str, &str); 30]` holds (kind, path, appended text). Row `n` ≤ 12 uses
  `GREP_RULES[n-1].fixture`. Literals are split per rule 3 and shown joined here.
  ```text
   1 README.md               ProxyClient
   2 README.md               ResponseReturned
   3 docs/guide/handlers.md  #[fastly::main]
   4 docs/guide/handlers.md  client.send_all(requests)
   5 docs/guide/handlers.md  OutboundBatch::from_stream
   6 examples/app-demo/crates/app-demo-adapter-fastly/src/main.rs  stream_to_client
   7 docs/guide/handlers.md  fn configure(app: &mut App) {
   8 docs/guide/handlers.md  fn build_app() -> App
   9 docs/guide/handlers.md  response.extensions_mut().insert(ResponseEgressCompletion::empty())
  10 docs/guide/handlers.md  DetachedResponseEgressCompletionFactory
  11 docs/index.md           ResponseEgressDeadline::new(deadline)
  12 docs/index.md           deploy-staged
  13 docs/index.md           DetachedResponseEgressDecision::Send /* legacy */ (completion)
  rows 14-29 append to crates/edgezero-core/src/lib.rs:
  14 fn a() { OutboundBatch::from_futures(slots, work); }
  15 fn b() { BATCH_DISPATCH_SLACK_MAX(); }
  16 fn c() { OutboundBatch::cutoff(3); }
  17 pub struct OutboundBatchItem { pub index: usize, result: Slot }
  18 impl OutboundBatchItem { pub fn new(index: usize) -> Self {} }
  19 impl OutboundHttpClient for Script { async fn send(&self, request: OutboundRequest) {} }
  20 type X = MemoryCeilingSource;
  21 fn d() { Adapter::memory_ceiling(); }
  22 pub const fn memory_ceiling(self) -> Option<MemoryCeiling> {}
  23 fn e() { new_with_monotonic_clock(); }
  24 fn f() -> PlatformMetadata::memory_ceiling() -> Option<MemoryCeiling> {}
  25 fn issue(cutoff: Deadline) {}
  26 fn g() { let batch_cutoff = deadline(); }
  27 fn h() { PlatformMetadata::new(memory); }
  28 fn i() { MemoryCeiling::new(total, scope, stack, source); }
  29 fn j() { client.send_all_until(requests, cutoff); }
  30 crates/legacy-untracked-fixture.rs (new, untracked)  type X = MemoryCeilingSource;
  ```

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml checks::`
  Expected: compile errors for the missing `text`, `legacy_outbound_api` and `forms` items.

- [ ] **Step 3: Implement** the Interfaces items from `sh:20-1078`, following porting rules 1–3.

- [ ] **Step 4: Run tests and the real check to verify they pass**
  - Run the harness test gate. Expected: all pass.
  - Run `git add -N crates/edgezero-test-harness/src/checks/text.rs crates/edgezero-test-harness/src/checks/legacy_outbound_api.rs crates/edgezero-test-harness/src/checks/legacy_outbound_api/forms.rs`,
    then `scripts/test_integration.sh check legacy-outbound-api` and
    `scripts/test_integration.sh check`. Expected: both exit 0.
  - Run the harness clippy and fmt gates. Expected: clean.

- [ ] **Step 5: Record old-to-new evidence, then delete the scripts and their callers**
  1. Extract `git archive HEAD` into a scratch directory and run `git init -q && git add -A` there.
  2. Run `RETIRED_LEGACY_SCANNER=<scratch>/scripts/check_outbound_legacy_api.sh cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml retired_scanner_agrees_on_every_mutation -- --ignored`.
     - Expected: a clean baseline, then 30 of 30 rows exit 1 with equal violation sets.
     - Only the bash half has run so far: at `0e595df3` every row exits 1 with a `path:line:` line
       for its path.
     - If the scanner changed after `0e595df3` (`git diff --quiet 0e595df3 HEAD -- scripts/check_outbound_legacy_api.sh`
       fails), rerun the fake-`git` recording at the execution base. Those digests replace the
       pinned ones, and the PR records the change.
     - Record the output in the PR description.
  3. Run `git rm scripts/check_outbound_legacy_api.sh scripts/check_outbound_legacy_api.test.mjs`
     and apply the edits listed in Files.
  4. Run `git grep -n check_outbound_legacy_api -- ':!docs/superpowers' ':!docs/audits'`.
     Expected hits, and nothing else:
     - the frozen `expected` text of `EZ-25/acceptance/05` and `05b` in the inventory;
     - two `RETIRED_SCRIPTS` entries.
  5. Rerun Step 4.

- [ ] **Step 6: Commit**
  `git add -A crates/edgezero-test-harness scripts .github docs`
  `git commit -m "Port the legacy outbound API scanner into the harness check command"`

---

## Task T7: `check docs-contract`

**What the checker asserts.** The counts below come from a traced run at `0e595df3`, defined in
Step 5, not from a hand tally. After its self-tests, the checker reads **51 files** (sorted path
digest `2ae0597ee3434d924712bd068165d97dc13cd437695c0398278b93fbeda6b579`, unchanged) and evaluates
**521 assertions** in order:
- **480 phrase checks** (`includes`, one per item × file): **292 required** and **188 forbidden**.
  Since `e0bf8402`, required gained `` `BrotliState::new_strict` `` and `` `2^23 = 8,388,608` ``.
- **20 regex checks** at 13 call sites: match, no-match, or exact count.
- **10 table shapes**:
  - platform memory, 5 × 9;
  - the ingress (6), config (2), response-egress (5), after-response (1) and outbound (22, one new)
    matrices;
  - limits (10);
  - the redirect table (6);
  - CHANGELOG against the design table (8);
  - the brotli table against `brotli.json` (7).
- **3 derived values**: Rust default constants against the documented limits.
- **8 code-shape evaluations** of 5 contracts: the live outbound contract, the facade batch entry,
  `dispatch_budget`, the proxy-guide cutoff example, and head normalization for each of 4 adapters.

The checker also has **177 self-test cases**. The self-test code is unchanged since `e0bf8402`. The
redirect self-test still derives 51 cases from 35 + 5 fragments and 6 rows.

`--observation-cutoff-self-test` and `--redirect-self-test` are named only by the checker itself.
Both flags are dropped; Rust tests replace them.

**Structure:**
- `rules.rs` (data): `RULES` holds every phrase and regex check, 500 expanded targets. `TABLES`
  holds the 7 capability-guide tables.
- `docs_contract.rs`: `load`, `check`, the four bespoke checks (redirect table, CHANGELOG table,
  brotli table against JSON, documented defaults) and the code-shape wiring.
- `rust_shape.rs`: the code-shape contracts (`mjs:675-1558`).

`check` evaluates in the JavaScript order and returns the first failure. The error is `fail()`'s
message, without the `outbound docs contract: ` prefix that `run` adds. Where one JavaScript loop
body evaluates several checks per file, its rows are unrolled per file in that order. That applies
to the assembly-error loop, the relay-handlers loop and the adapter loop with head normalization.
`Source::Each` is only for one check repeated over files.

**Files:**
- Create `H/src/checks/docs_contract.rs`, `H/src/checks/docs_contract/rules.rs` and `H/src/checks/docs_contract/rust_shape.rs`.
- Modify `H/src/checks.rs`, `H/src/main.rs` and `H/README.md` as in T6, for selector `docs-contract`.
- Modify `H/acceptance/outbound-cutover-cases.json`. Change five `command` values as text, never
  by re-serializing:
  - In `EZ-25/acceptance/01`, `02`, `03` and `05`, `"command": "node scripts/check_outbound_docs_contract.mjs",`
    becomes `"command": "scripts/test_integration.sh check docs-contract",`.
  - In `EZ-25/acceptance/05b`, `"command": "node --test scripts/check_outbound_docs_contract.test.mjs",`
    becomes `"command": "scripts/run_test_nonzero.sh outbound_docs_checker_rejects_drift cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml outbound_docs_checker_rejects_drift",`.
- Modify `H/src/evidence/cutover/reviewed_tests.rs:103`, the inventory-file sha256 in
  `reviewed_catalog_scenarios_preserve_all_parser_policy_and_selection_outcomes`.
  - It changes from `fc89bb75c4b22b6c4c0304a220f0460a0a16c5f957f4b9661006fb5490e6201d` to
    `63841e293b4062328671d3c0f5f05330ade4f792c6c72e3a11e3750bd05b63c6`, recomputed with the five
    edits applied in memory.
  - This is a reviewed exception listed in the PR. `pre_separation_inventory` needs no mapping.
- Modify `.github/workflows/test.yml`: delete the `host-tests` step `Outbound documentation contract`.
- Modify `scripts/run_tests.sh`: delete `run node scripts/check_outbound_docs_contract.mjs` and the
  now-empty section `Outbound Documentation Contracts`.
- Modify `H/src/tooling/workflows.rs`:
  - Drop the token `node scripts/check_outbound_docs_contract.mjs` from the audits test.
  - Append the path to `RETIRED_SCRIPTS`.
- Modify `H/src/tooling/scripts_inventory.rs`: remove the path from `PENDING`.
- Delete `scripts/check_outbound_docs_contract.mjs`.

**Interfaces:**
- Consumes:
  - from T6: the `text` items and `checks_sources_pass_every_legacy_rule`;
  - T3's `regex`;
  - from T1: `sha256_hex`, `RETIRED_SCRIPTS`, `PENDING` and the guard exemption named in T6.

  T7 adds no dependency.
- Produces (module-internal):
  - `pub(super) fn run(root: &Path) -> Result<()>`, which is `check(&load(root)?)` with the prefix.
  - `type Files = BTreeMap<&'static str, String>`.
  - `fn paths() -> BTreeSet<&'static str>`, the 51 paths.
  - `fn load(root: &Path) -> Result<Files>`. It decodes lossily, and a missing file is `Err` naming it.
  - `fn check(files: &Files) -> Result<()>`, which is `check_with(files, &mut ViewCache::default())`.
  - `fn check_with(files: &Files, cache: &mut ViewCache) -> Result<()>`. `ViewCache` memoizes the
    derived views (collapsed text, production code, sections) by path and content hash, and every
    regex compiles once in a `OnceLock`. The sentinel runs `check` 521 times in the dev profile,
    so each mutation re-derives only the changed file's views.
  - `enum Source { One(&'static str), Each(&'static [&'static str]), Joined(&'static [&'static str]) }`.
    `Joined` joins the per-file views with `\n`.
  - `enum View`:
    - `Raw`
    - `Collapsed`
    - `Section(heading)`: from the line whose `js_trim` equals the heading, to before the next line
      starting with `## `.
    - `RedirectSection`: after the exact line `## Following Redirects` (an optional trailing `\r`),
      to before the next `## ` line or EOF, collapsed. It replaces the `mjs:549` lookahead.
    - `Bullet(provider)`: `responseEgressProviderBullet`.
    - `ScaffoldTree(adapter)`: `scaffoldTree`.
    - `Production`: `rust_shape::production_code`, applied per file before any join.
  - `fn view_range(view, source) -> Range<usize>`: the raw byte range a view is built from. It is
    the whole file for `Raw`, `Collapsed`, `Production` and each `Joined` part.
  - `enum Expect { Contains, Absent, Matches(flags), NotMatches(flags), Count(usize, flags) }`.
  - `struct Rule { source, view, expect, items: &'static [&'static str], message }`. The message
    interpolates `{path}` and `{item}`.
  - `struct Table { path, heading, header, rows, first_cell: Cells, rows_bounded: bool, name }`,
    where `Cells` is `Exact`, `Capability` or `Matrix`.
    - `Matrix` strips backticks from the first cell. From the others it strips a trailing `[^…]`,
      then trailing `¹²³⁴⁵⁶⁷⁸⁹`, then applies `js_trim`.
    - Matrix and limits rows are not section-bounded; memory rows are.
  - Test-only:
    - `struct Target { expect, path, view, item, message: String }` and
      `fn phrase_targets() -> Vec<Target>`, the `Contains`/`Absent` items expanded per target
      (`Each` per file; `One` and `Joined` once, with `Joined` carrying its first path).
    - `fn mutate(files: &Files, target: &Target) -> Result<BTreeMap<&'static str, String>>`, which
      returns the changed files:
      - **Contains**: delete every occurrence of the item inside `view_range`. Matching is exact for
        `Raw`, `Section`, `ScaffoldTree`, `Production` and `Joined` (every part), and
        whitespace-flexible for `Collapsed`, `Bullet` and `RedirectSection` (each space run matches
        one or more `JS_SPACE`). No occurrence is an `Err`.
      - **Absent**: for whole-file views, append `\n{item}\n` (to the first part for `Joined`). For
        a scoped view, insert `\n{item}` at the end of the view's first line.
  - `rust_shape.rs`:
    - `mask_non_code`, `production_code -> Result<String>`;
    - `signature_error(source, name, count, Shape::{Plain, Optional}, unused) -> Result<Option<String>>`.
      The `(?=,|\))` lookaheads become the consuming `(?:,|\))`, which is equivalent under `is_match`.
    - `example_error`, `live_outbound_error`, `header_normalization_error(source, fidelity, head: Option<&str>)`;
    - the unmasked `closing_delimiter` and `top_level_arguments`.

- [ ] **Step 1: Write the failing tests**

  First record the baseline: run the 05b command
  `scripts/run_test_nonzero.sh outbound_docs_checker_rejects_drift cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml outbound_docs_checker_rejects_drift`.
  Expected: `selected test suite contains zero tests`, nonzero.

  `docs_contract.rs`. The inventory sentinel `outbound_docs_checker_rejects_drift` covers the hand
  rows and every generated phrase mutation, so leg 05b exercises every assertion kind.
  - It loads the real tree, and `check_with` must pass on it. One `ViewCache` serves the whole test.
  - For each row of `DRIFT: &[(&str, &str, &str, &str)]` (path, find, replace, expected substring):
    - a non-empty `find` must occur in the file and is replaced everywhere;
    - an empty `find` appends `replace`;
    - then `check_with(&mutated, &mut cache).unwrap_err().to_string().contains(expected)` must hold.
  - For each `phrase_targets()` entry, apply `mutate`. The first line of the error must equal the
    target's own message, or for a target listed in `SHADOWED: &[(&str, &str, &str)]` (path, item,
    earlier message), that earlier message.

  `SHADOWED` lists targets whose mutation also breaks an assertion evaluated earlier, so the first
  error is that earlier message. At `0e595df3` there are 8:
  - proxying `send_all_until(requests, observation_cutoff)`: "outbound guide must document
    completion-order and ordered batch access";
  - six brotli-audit items, `` `brotli-decompressor` ``, `` `6.4.2` ``, `` `compression-codecs` ``,
    `` `0.4.49` ``, `` `alloc-stdlib` `` and `` `0.3.0` ``: "docs/audits/2026-09-27-brotli-decoder-memory-accounting.md
    must contain exactly the pinned dependency graph";
  - capabilities `ResponseDecoding::Original`: "outbound capability matrix mismatch".

  A docs edit that adds a shadow fails the test. Add a row to `SHADOWED` only after confirming
  that the earlier assertion is the cause.

  `DRIFT` has 41 rows for the assertion kinds that generated mutations cannot reach:
  - one row per table (10) and per derived value (3);
  - one per regex call site (13), plus the core-only count and the Axum constructor variant;
  - one per code-shape contract (5), plus the Spin head delegation;
  - one structural failure per helper (7).

  Contract functions that return many branches through one `fail()` (live outbound, head
  normalization, signature and example, redirect, connect) are reached once here. Their other
  branches are covered by the ported self-test cases. Counting `fail(` call sites, the generated
  mutations and `DRIFT` together reach 89 of the old checker's 110. The 21 they do not reach are:
  - five `cannot read` sites, which `load` replaces with one up-front error
    (`missing_guide_file_is_an_error`);
  - four parse failures that need malformed Rust (`cannot find Rust constant`, and an unclosed
    `cfg` or test item in `productionCode`);
  - twelve sibling structural sites of helpers that `DRIFT` already reaches once each (`mjs:2601` is
    unreachable, because the matrix lookup fails first on the same heading).

  The old checker fails all 41 rows at `0e595df3` with a message containing the row's substring.
  ```rust
  // CAP = docs/guide/capabilities.md, PROXY = docs/guide/proxying.md,
  // SPEC = docs/superpowers/specs/2026-05-21-outbound-http-design.md,
  // CORE = crates/edgezero-core/src/outbound.rs, HEAD = crates/edgezero-core/src/outbound/head.rs
  // tables
  (CAP, "| 1000000 bytes (1 MB) |", "| 2000000 bytes (2 MB) |", "platform memory mismatch"),
  (CAP, "| `ingress-admission`                 | Native      |", "| `ingress-admission`                 | Unsupported |", "ingress capability matrix mismatch"),
  (CAP, "| `config-read-allocation-bounds` | Unsupported |", "| `config-read-allocation-bounds` | Native      |", "config capability matrix mismatch"),
  (CAP, "| `buffered-response-content-length` | Native     |", "| `buffered-response-content-length` | BestEffort |", "response egress capability matrix mismatch"),
  (CAP, "| `after-response-tasks` | BoundedCooperative |", "| `after-response-tasks` | Unsupported        |", "after-response task capability matrix mismatch"),
  (CAP, "| `outbound-public-destination`           | Native ", "| `outbound-public-destination`           | BestEffort ", "outbound capability matrix mismatch"),
  (CAP, "| 8 MiB                    |", "| 9 MiB                    |", "outbound limits mismatch"),
  (PROXY, "| 303      | HEAD                    | HEAD                              | empty     |", "| 303      | HEAD                    | GET                               | empty     |", "redirect method/body table disagrees with EZ-9"),
  ("CHANGELOG.md", "| `MemoryCeilingSource`                                       |", "| `MemoryCeilingSourceX`                                      |", "must contain the focused design migration table exactly"),
  ("docs/audits/2026-09-27-brotli-decoder-memory-accounting.md", "`968e28b51837a735d00f25c8d10cca6ab376cec4813a65bb8eab1bbce97502c2`", "`068e28b51837a735d00f25c8d10cca6ab376cec4813a65bb8eab1bbce97502c2`", "has stale version or checksum evidence for brotli-decompressor"),
  // derived values
  (CORE, "pub const DEFAULT_OUTBOUND_REQUEST_BODY_BYTES: u64 = 8 * 1024 * 1024;", "pub const DEFAULT_OUTBOUND_REQUEST_BODY_BYTES: u64 = 9 * 1024 * 1024;", "max_request_body_bytes default mismatch"),
  (CORE, "pub const DEFAULT_MAX_RESPONSE_BYTES: u64 = 1024 * 1024;", "pub const DEFAULT_MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;", "max_response_bytes default mismatch"),
  (CORE, "pub const DEFAULT_MAX_DECODER_BYTES: u64 = 32 * 1024 * 1024;", "pub const DEFAULT_MAX_DECODER_BYTES: u64 = 33 * 1024 * 1024;", "max_decoder_bytes default mismatch"),
  // regex call sites
  (PROXY, "", "\nredirect following remains pending\n", "redirect documentation still marks implementation pending"),
  (CAP, "", "\nbegun/redirect integration remains\n", "redirect documentation still marks implementation pending"),
  ("docs/guide/adapters/fastly.md", "", "\nResult<Option<State>, fastly::Error>\n", "must not retain the retired custom-send return signature"),
  (SPEC, "", "\npub enum BudgetSource {\n", "must define BudgetSource exactly once"),
  (SPEC, "terminal samples follow poll-observation order", "terminal samples follow completion order", "monotonic terminal-observation ordering proof"),
  (SPEC, "", "\ntargets Axum or Cloudflare\n", "recommends Cloudflare for exact deadlines"),
  (CORE, "        monotonic_clock: MonotonicClock,\n        content_type_provenance: ContentTypeProvenance,\n    ) -> Self {", "        monotonic_clock: MonotonicClock,\n    ) -> Self {", "OutboundResponse::new must require the application clock"),
  (HEAD, "", "\nfn duplicate() { OutboundResponse::new(); }\n", "production must construct responses through the single shared head finalizer"),
  (CORE, "client.dispatch_head(settled).await?.finish().await", "client.dispatch_head(settled).await?.finish_head().await", "production must construct responses through the single shared head finalizer"),
  (HEAD, "normalized.content_type_provenance = ContentTypeProvenance::Unknown;", "normalized.content_type_provenance = ContentTypeProvenance::Known;", "must preserve unknown provider Content-Type fidelity"),
  ("crates/edgezero-adapter-cloudflare/src/outbound.rs", "pub fn with_time(time: OutboundTime) -> Self {", "pub fn with_time(time: OutboundTime, extra: u8) -> Self {", "cloudflare/src/outbound.rs must hard-migrate to paired time"),
  ("crates/edgezero-adapter-cloudflare/src/outbound.rs", "", "\nfn with_clock() {}\n", "cloudflare/src/outbound.rs must hard-migrate to paired time"),
  ("docs/.vitepress/config.mts", "{ text: 'Capabilities', link: '/guide/capabilities' },", "{ text: 'Capabilities', link: '/guide/capabilities' },\n          { text: 'Capabilities', link: '/guide/capabilities' },", "expected exactly one /guide/capabilities sidebar link, found 2"),
  // code-shape contracts
  ("crates/edgezero-core/src/outbound/batch.rs", "pub struct OutboundBatchItem {\n    identity: Rc<BatchIdentity>,\n    index: usize,", "pub struct OutboundBatchItem {\n    identity: Rc<BatchIdentity>,\n    pub index: usize,", "OutboundBatchItem must retain private context or identity fields"),
  (CORE, "        requests: Vec<OutboundRequest>,\n        observation_cutoff: Deadline,\n    ) -> OutboundBatch {", "        requests: Vec<OutboundRequest>,\n        deadline: Deadline,\n    ) -> OutboundBatch {", "facade batch entry must retain request-vector"),
  ("crates/edgezero-core/src/time.rs", "observation_cutoff: Option<Deadline>,\n) -> Result<DispatchBudget", "cutoff: Option<Deadline>,\n) -> Result<DispatchBudget", "dispatch_budget must use optional observation_cutoff"),
  (PROXY, "", "\n```rust\nlet cutoff = deadline();\n```\n", "proxying.md contains a stale cutoff binding"),
  ("crates/edgezero-adapter-axum/src/outbound.rs", "", "\nfn extra() { headers.normalize(limiter); }\n", "axum/src/outbound.rs must pass original fields and provider fidelity"),
  ("crates/edgezero-adapter-spin/src/outbound.rs", "super::head::response_head(status, native_headers, encoded, context)", "super::head::response_head(status, native_headers, context)", "must delegate unchanged native fields, source and context to its single head boundary"),
  // regex call sites not isolated above
  (CORE, "", "\nfn duplicate() { OutboundResponse::new(); }\n", "production must construct responses through the single shared head finalizer"),
  ("crates/edgezero-adapter-axum/src/outbound.rs", "pub fn try_with_time(", "pub fn try_with_time_x(", "axum/src/outbound.rs must hard-migrate to paired time"),
  // structural failures, one per helper
  (CAP, "## Platform Memory Ceilings\n", "## Platform Memory\n", "platform memory section is missing"),
  (CAP, "## Ingress Matrix\n", "## Ingress\n", "ingress capability section is missing"),
  (CAP, "| ----------------------------------- | ----------- | ---------------------- | ----------- |", "| ----------------------------------- | ----------- | ---------------------- |             |", "ingress capability matrix is missing its five-column separator row"),
  ("CHANGELOG.md", "### Platform resource metadata\n", "### Platform metadata\n", "missing heading: ### Platform resource metadata"),
  (CAP, "## Limits And Accounting\n", "## Limits\n", "limits and accounting section is missing"),
  (CAP, "- Fastly hands buffered heads", "- Fastly-hosted apps hand buffered heads", "is missing the Fastly response-egress caveat"),
  (CORE, "pub const DEFAULT_MAX_DECODER_BYTES: u64 = 32 * 1024 * 1024;", "pub const DEFAULT_MAX_DECODER_BYTES: u64 = 32 << 20;", "Rust constant DEFAULT_MAX_DECODER_BYTES has an unsupported expression: 32 << 20"),
  ```

  Item-by-item guards:
  - `docs_contract_reads_exactly_the_retired_checker_files`: 51 paths, and the sorted `\n`-join
    hashes to `2ae0597e…6b579`.
  - `docs_contract_rules_are_the_retired_checker_phrases`:
    - A target is one item on one source: `Each` expands to one target per file, while `One` and
      `Joined` are one target each. A `Joined` target carries its first path, which is also the
      `{path}` in its message and its `SHADOWED` key.
    - **Phrase lines** are `Contains\t{item}` or `Absent\t{item}`, one per `phrase_targets()`
      entry, sorted bytewise and `\n`-joined. Expect 292 and 188 lines, hashing to
      `dc0c572c4e7eddaee51d8e771075995b81b491e5835679c7f31089d19e048e96`.
    - **Regex lines** are `{Matches|NotMatches|Count=n}/{flags, characters sorted}\t{pattern}`, one
      per regex target, joined the same way. Expect 20 lines, hashing to
      `c45c3e5b644fd5010156731be9dc72b09e01c3b6e42343dee5be778fd8c48f1e`.
    - Every regex item compiles through `js_regex`, and every `(expect, path, view, item)` is unique.
  - `retired_docs_checker_agrees_on_every_generated_mutation`
    (`#[ignore = "needs node and RETIRED_DOCS_CHECKER, the retired checker inside a scratch tree"]`).
    - `RETIRED_DOCS_CHECKER` names the retired checker file. Its grandparent directory is the
      tree root, so no module holds the retired path.
    - The base `Files` is `load(<retired root>)`, so both halves see the same inputs.
    - Baseline: `node <checker>` run in the root exits 0, and `check` passes.
    - For each of the 480 targets, then each of the 41 `DRIFT` rows, write the mutated files into
      the root, run the checker, and restore the files.
    - Print one TSV record per run: index, expect, path, item, node exit status, node's first
      stderr line minus `outbound docs contract: `, and Rust's first error line.
    - Pass: every node exit is 1, and every pair of first lines is equal.

  Self-test ports. Each builds an in-memory `Files` and asserts `errors.is_empty() == valid` through
  `fn rule_errors(files, filter) -> Vec<String>`, which drives the run's own `Rule`/view code:
  - `connect_timeout_documentation_rejects_each_weakened_boundary`: 7 cases.
  - `redirect_documentation_rejects_each_missing_fragment_row_and_pending_claim`: 51.
  - `migration_guidance_rejects_each_missing_or_stale_phrase`: 21.
  - `fastly_delivery_caveat_requires_close_accounting_wording`: 2 (`mjs:2684-2696`).
  - `outbound_limit_rows_must_match_exactly`: 5.
  - `missing_guide_file_is_an_error`: `load` without `docs/guide/proxying.md` returns `Err` naming it.

  `rust_shape.rs`, with cases copied verbatim; each asserts `(error == None) == valid`:
  - `observation_cutoff_signatures_and_examples_match_the_retired_cases`: 31.
  - `header_normalization_requires_one_shared_head_finalizer`: 18, plus 2 from `mjs:1548-1558`.
  - `live_outbound_contract_rejects_each_retired_shape`: 23 + 7 + 10.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml checks::docs_contract`.
  Expected: compile errors for the missing module items.

- [ ] **Step 3: Implement** the items above.
  - `RULES` follows the evaluation order from `runMigrationGuideContractSelfTests()` (`mjs:1690`)
    to EOF, so the migration-guide rules come first.
  - Copy the `fail()` texts, and the strings returned by the connect, redirect and migration
    contracts.
  - Outside the generic engine:
    - the limits section end, which falls back to `lines.length`;
    - the brotli triples, matched against rows from
      ``^\| `([^`]+)`\s+\| `([^`]+)`\s+\| `([0-9a-f]{64})` \|$`` (flags `gmu`);
    - `readRustU64Constant`, which multiplies the `_`-stripped factors in `u128` (overflow fails)
      and then formats as `formatBinaryBytes` does.
  - Split the T7 literals in the rule 3 table.

- [ ] **Step 4: Run tests and the real checks to verify they pass**
  - Run the harness test gate. Expected: all pass, including the reviewed-tests pin and
    `checks_sources_pass_every_legacy_rule` over the new modules.
  - Run `git add -N crates/edgezero-test-harness/src/checks/docs_contract.rs crates/edgezero-test-harness/src/checks/docs_contract/rules.rs crates/edgezero-test-harness/src/checks/docs_contract/rust_shape.rs`,
    then `scripts/test_integration.sh check docs-contract`,
    `scripts/test_integration.sh check legacy-outbound-api` and `scripts/test_integration.sh check`.
    Expected: all exit 0.
  - Run the 05b command from Step 1. Expected: exit 0 and
    `checks::docs_contract::tests::outbound_docs_checker_rejects_drift ... ok` (the script's
    `::`-suffix match).
  - Inventory edit:
    - `git diff HEAD --numstat -- crates/edgezero-test-harness/acceptance/outbound-cutover-cases.json`.
      Expected: `5	5	crates/edgezero-test-harness/acceptance/outbound-cutover-cases.json`.
    - `git diff HEAD -U0 -- <same path>`. Expected: exactly five `-` and five `+` lines, each a
      `"command":` line from Files.
    - `shasum -a 256 <same path>`. Expected: `63841e29…63c6`.

    Record all three in the PR description beside the pin change.
  - `cargo run --quiet --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml -- acceptance --manifest`.
    Expected: `valid-inventory`, 514 legs, 215 planned (unchanged). Then `… -- acceptance --coverage`.
    Expected: exit 0, `local_bindings_complete: true`.
  - Run the harness clippy and fmt gates.

- [ ] **Step 5: Extract the phrase lists, run the generated differential, then delete the checker**
  1. Extract `git archive HEAD` into a scratch directory, the retired root.
  2. **Extraction.** In the retired root, run `node --import <tracer> scripts/check_outbound_docs_contract.mjs`.
     The tracer is a scratch preload, never committed.
     - It wraps `String.prototype.includes`, `RegExp.prototype.test` and `String.prototype.match`.
     - For each call from the checker file it records the call-site line, the argument (a regex as
       `source` and `flags`) and the result.
     - It drops calls under a `run…SelfTests` frame, and the inline Fastly caveat self-test
       (`mjs:2684-2696`).
     - It drops `process.argv` tests and the four `adapterPath.includes(...)` path tests.
     - It drops the internals of `markdownFenceOpening`, `topLevelArguments` and
       `headerNormalizationContractError`. That function's three code fragments are tested in
       `rust_shape.rs` and by the two head-normalization `DRIFT` rows.

     Each kept `includes` call becomes `Contains\t{argument}` when it returned true, else
     `Absent\t{argument}`. The regex sites are the pending-redirect test in
     `redirectDocumentationContractError` and the top-level `fail()` conditions at `mjs:2157`,
     `2212`, `2278`, `2289`, `2893`, `2904`, `2905`, `2906`, `2915`, `2930`, `2931` and `2983`.

     Expected: 292 + 188 phrase lines hashing to `dc0c572c…8e96`, and 20 regex lines hashing to
     `c45c3e5b…8f1e`, equal to the test constants.
     - If they differ, reconcile `RULES` against the trace. Never edit a constant to fit.
     - The exception is a checker that changed after `0e595df3`
       (`git diff --quiet 0e595df3 HEAD -- scripts/check_outbound_docs_contract.mjs` fails). Then
       the trace at the execution base sets the constants, and the PR records the change.
  3. **Differential.** Run
     `RETIRED_DOCS_CHECKER=<retired root>/scripts/check_outbound_docs_contract.mjs cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml retired_docs_checker_agrees_on_every_generated_mutation -- --ignored --nocapture`.
     - Expected: 521 old-checker runs (480 generated + 41 `DRIFT`). All exit 1, and all first lines
       are equal. 472 targets report their own message, and the 8 `SHADOWED` targets report the
       earlier one.
     - Only the Node half has run so far. At `0e595df3`, under the same mutation rules, it gives
       480/480 exit 1 with that 472/8 split, and 41/41 `DRIFT` rows exit 1 with their substrings.
       First-line equality is proven only when this step runs.
  4. Record the digests and the TSV in the PR description.
  5. Run `git rm scripts/check_outbound_docs_contract.mjs` and apply the edits listed in Files.
  6. Run `git grep -n check_outbound_docs_contract -- ':!docs/superpowers' ':!docs/audits'`.
     Expected hits, and nothing else: the frozen `expected` text of `EZ-25/acceptance/05`/`05b`, and
     the `RETIRED_SCRIPTS` entry. Leave `docs/audits/*` unchanged.
  7. Rerun Step 4.

- [ ] **Step 6: Commit**
  `git add -A crates/edgezero-test-harness scripts .github docs`
  `git commit -m "Port the outbound docs contract into the harness check command"`

**Open points (T6 and T7):**
- **Promoting a leg.** If any of `EZ-25/acceptance/01`–`05` becomes `ready`, the ready-owner test
  panics "unregistered" (`canonical_ci_and_qualification_owners_cover_every_ready_command_without_scope_promotion`).
  `runtime_owner` accepts only the `--adapter/--suite/--output` command form, so promotion needs an
  owner rule.
- **Prose coupling.** `DRIFT` and `SHADOWED` depend on the current docs text. A docs rewrite that
  removes a row's `find` fails with `"{path}: {find}"`, and the row is then re-pointed.
- **Assembly fragments.** The eight application-assembly fragments are checked against the handlers
  guide, as in the JavaScript.
- **Regex residuals.** Two JavaScript/Rust differences remain after `js_regex`: `(?mR)` `^` after
  U+2028/2029, and empty-match advance. Neither is reachable today: only binary fixtures (`*.der`,
  `reviewed_cases.json.gz`) contain `\r`, U+2028/2029, U+FEFF, U+0085 or other non-ASCII spaces.
- **Untracked files.** The forms scanner keeps `--others --exclude-standard`, so an untracked scratch
  file under an active root fails the check locally.

---

## Verified Facts: T6–T7

At `0e595df3`, on `git archive` scratch copies. No cargo ran.
- **Unchanged since `e0bf8402`.** The legacy scanner and its 5-case test file. The docs checker's
  self-test code.
- **Docs checker data changes since `e0bf8402`.** The outbound matrix gained
  `outbound-public-destination`, and `outbound-client-identity` is now Cloudflare `BestEffort`. Two
  redirect fragments were reworded (still 35). The brotli fragments grew from 11 to 13, and the 10
  dependency pins changed.
- **Traced and probe runs.** These produced every digest, count, `SHADOWED` entry and `DRIFT`
  message in T6 and T7: the fake-`git` run, the 30 `MUTATIONS` rows, the docs-checker trace, the
  480-mutation Node half, the 41 `DRIFT` rows and the `fail()`-site coverage count (89 of 110). Each run restored a clean tree. No phrase item
  contains a tab, newline or non-ASCII character.
- **Self-match probe.** Every T6/T7 literal was written as a Rust raw string under `crates/` and run
  through the old scanner and through `git grep --no-index -o` per rule; the result is the rule 3
  table. The forms scanner flagged nothing.
- **HEAD `8e01c4d8`** (spec and plan added): both old checks exit 0.
- **Inventory.** 514 legs, 215 planned. The five edited legs are planned, and 05b binds
  `outbound_docs_checker_rejects_drift`. The frozen `expected` text of 05 and 05b names both
  retired scripts.
- **Harness.** The help assertion is at `src/main.rs:1275`. `checks::output` waits for success. The
  reviewed-leg digest hashes sorted leg keys only (`catalog.rs:388`). `sentinels()` and the
  ready-owner test read ready rows only.
