//! The outbound documentation contract checks exact Markdown tables, vocabulary,
//! and the public Rust shapes those docs describe.

use crate::Result;
use regex::{Regex, RegexBuilder};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[cfg(test)]
mod drift;
mod rules;
mod rust_shape;
#[cfg(test)]
mod tests;

use rules::*;

type Files = BTreeMap<&'static str, String>;

#[derive(Clone, Copy)]
enum Source {
    One(&'static str),
    Each(&'static [&'static str]),
    Joined(&'static [&'static str]),
}

impl Source {
    fn paths(&self) -> &[&'static str] {
        match self {
            Self::One(path) => std::slice::from_ref(path),
            Self::Each(paths) | Self::Joined(paths) => paths,
        }
    }
}

#[derive(Clone, Copy)]
enum View {
    Raw,
    Collapsed,
    Section(&'static str),
    RedirectSection,
    Bullet(&'static str),
    ScaffoldTree(&'static str),
    Production,
}

#[derive(Clone, Copy)]
enum Expect {
    Contains,
    Absent,
    Matches(&'static str),
    NotMatches(&'static str),
    Count(usize, &'static str),
}

struct Rule {
    source: Source,
    view: View,
    expect: Expect,
    items: &'static [&'static str],
    message: &'static str,
}

const fn rule(
    source: Source,
    view: View,
    expect: Expect,
    items: &'static [&'static str],
    message: &'static str,
) -> Rule {
    Rule {
        source,
        view,
        expect,
        items,
        message,
    }
}

#[derive(Clone, Copy)]
enum Action {
    MigrationGuides,
    Memory,
    MigrationTables,
    Matrices,
    ConnectTimeout,
    Redirect,
    Brotli,
    EgressSection,
    EgressBullets,
    Limits,
    LiveCode,
    Adapters,
    Defaults,
}

enum Step {
    Action(Action),
    Rule(Rule),
}

fn all_rules() -> impl Iterator<Item = &'static Rule> {
    [MIGRATION, CONNECT, REDIRECT, EGRESS_BULLETS]
        .into_iter()
        .flatten()
        .chain(STEPS.iter().filter_map(|step| match step {
            Step::Rule(rule) => Some(rule),
            _ => None,
        }))
}

fn paths() -> BTreeSet<&'static str> {
    all_rules()
        .flat_map(|rule| rule.source.paths().iter().copied())
        .chain(CORE_PRODUCTION_PATHS.iter().copied())
        .chain(ADAPTER_PATHS.iter().copied())
        .chain([
            CHANGELOG_PATH,
            PLATFORM_METADATA_DESIGN_PATH,
            BROTLI_GRAPH_PATH,
            BATCH_PATH,
            RUNTIME_PATH,
            BODY_PATH,
            TIME_PATH,
            SPIN_HEAD_PATH,
            SPIN_CLOCK_TEST_PATH,
        ])
        .collect()
}

fn load(root: &Path) -> Result<Files> {
    paths()
        .into_iter()
        .map(|path| {
            let bytes = fs::read(root.join(path))
                .map_err(|error| format!("cannot read {path}: {error}"))?;
            Ok((path, String::from_utf8_lossy(&bytes).into_owned()))
        })
        .collect()
}

pub(super) fn run(root: &Path) -> Result<()> {
    load(root)
        .and_then(|files| check(&files))
        .map_err(|error| format!("outbound docs contract: {error}").into())
}

fn require(condition: bool, message: impl FnOnce() -> String) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(message().into())
    }
}

// Text rules retain ECMAScript whitespace and ASCII word boundaries. Translate
// the all-character idiom before replacing the whitespace escape itself.
const JS_SPACE: &str = r"[\x09-\x0D\x20\x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";

fn js_regex(pattern: &str, flags: &str) -> Regex {
    let pattern = pattern
        .replace(r"[\s\S]", "(?s:.)")
        .replace(r"\s", JS_SPACE)
        .replace(r"\w", r"(?-u:\w)")
        .replace(r"\b", r"(?-u:\b)");
    RegexBuilder::new(&pattern)
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .build()
        .unwrap_or_else(|error| {
            panic!("invalid outbound docs contract pattern {pattern:?}: {error}")
        })
}

fn is_js_space(c: char) -> bool {
    matches!(c, '\u{0009}'..='\u{000D}' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}')
}

fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

fn collapse_js_space(source: &str) -> String {
    let mut result = String::with_capacity(source.len());
    let mut previous_space = false;
    for c in source.chars() {
        let space = is_js_space(c);
        if !space {
            result.push(c);
        } else if !previous_space {
            result.push(' ');
        }
        previous_space = space;
    }
    result
}

fn lines(source: &str) -> impl Iterator<Item = &str> {
    source.split_inclusive('\n').map(|line| {
        line.strip_suffix('\n')
            .map_or(line, |line| line.strip_suffix('\r').unwrap_or(line))
    })
}

fn section<'a>(source: &'a str, heading: &str) -> Option<Vec<&'a str>> {
    let mut source = lines(source).skip_while(|line| js_trim(line) != heading);
    let title = source.next()?;
    Some(
        std::iter::once(title)
            .chain(source.take_while(|line| !line.starts_with("## ")))
            .collect(),
    )
}

fn is_js_line_break(c: char) -> bool {
    matches!(c, '\r' | '\n' | '\u{2028}' | '\u{2029}')
}

fn redirect_section(source: &str) -> Result<&str> {
    let starts_line = |offset| {
        source[..offset]
            .chars()
            .next_back()
            .is_none_or(is_js_line_break)
    };
    let section = source
        .match_indices("## Following Redirects")
        .find_map(|(index, heading)| {
            if !starts_line(index) {
                return None;
            }
            let section = &source[index + heading.len()..];
            section
                .strip_prefix("\r\n")
                .or_else(|| section.strip_prefix('\n'))
        })
        .ok_or("outbound guide is missing Following Redirects")?;
    let end = section
        .match_indices("## ")
        .find(|(index, _)| {
            section[..*index]
                .chars()
                .next_back()
                .is_none_or(is_js_line_break)
        })
        .map_or(section.len(), |(index, _)| index);
    Ok(&section[..end])
}

fn egress_section(source: &str) -> Result<Vec<&str>> {
    section(source, "## Response Egress Matrix")
        .ok_or_else(|| format!("{CAPABILITY_PATH} is missing the response-egress section").into())
}

fn scaffold_tree<'a>(source: &'a str, adapter: &str) -> &'a str {
    let marker = format!("my-app-adapter-{adapter}/");
    let Some(start) = source.find(&marker) else {
        return "";
    };
    let tree = &source[start..];
    let following = tree[marker.len()..]
        .find("my-app-adapter-")
        .map(|pos| pos + marker.len());
    // The original slice with a missing fence used -1, i.e. one UTF-16 code unit before EOF.
    let fence = tree.find("```").unwrap_or_else(|| {
        tree.char_indices()
            .next_back()
            .map_or(0, |(index, _)| index)
    });
    &tree[..following.map_or(fence, |pos| pos.min(fence))]
}

fn view(source: &str, view: View) -> Result<Cow<'_, str>> {
    match view {
        View::Raw => Ok(Cow::Borrowed(source)),
        View::Collapsed => Ok(Cow::Owned(collapse_js_space(source))),
        View::Section(heading) => Ok(Cow::Owned(
            section(source, heading).unwrap_or_default().join("\n"),
        )),
        View::RedirectSection => Ok(Cow::Owned(collapse_js_space(redirect_section(source)?))),
        View::ScaffoldTree(adapter) => Ok(Cow::Borrowed(scaffold_tree(source, adapter))),
        View::Production => Ok(Cow::Owned(rust_shape::production_code(source)?)),
        View::Bullet(provider) => {
            let marker = format!("- {provider} ");
            let section = egress_section(source)?;
            let mut lines = section
                .into_iter()
                .skip(1)
                .skip_while(|line| !line.starts_with(&marker));
            let first = lines.next().ok_or_else(|| {
                format!("{CAPABILITY_PATH} is missing the {provider} response-egress caveat")
            })?;
            Ok(Cow::Owned(
                std::iter::once(first)
                    .chain(lines.take_while(|line| line.starts_with("  ")).map(js_trim))
                    .collect::<Vec<_>>()
                    .join(" "),
            ))
        }
    }
}

impl Rule {
    fn check(&self, files: &Files) -> Result<()> {
        match self.source {
            Source::One(path) => self.check_text(path, &view(&files[path], self.view)?),
            Source::Each(paths) => {
                for path in paths {
                    self.check_text(path, &view(&files[path], self.view)?)?;
                }
                Ok(())
            }
            Source::Joined(paths) => {
                let content: Result<Vec<_>> = paths
                    .iter()
                    .map(|path| view(&files[path], self.view))
                    .collect();
                self.check_text(paths[0], &content?.join("\n"))
            }
        }
    }

    fn check_text(&self, path: &str, source: &str) -> Result<()> {
        for item in self.items {
            let (matches, count) = match self.expect {
                Expect::Contains => (source.contains(item), 0),
                Expect::Absent => (!source.contains(item), 0),
                Expect::Matches(flags) => (js_regex(item, flags).is_match(source), 0),
                Expect::NotMatches(flags) => (!js_regex(item, flags).is_match(source), 0),
                Expect::Count(expected, flags) => {
                    let count = js_regex(item, flags).find_iter(source).count();
                    (count == expected, count)
                }
            };
            require(matches, || {
                self.message
                    .replace("{path}", path)
                    .replace("{item}", item)
                    .replace("{count}", &count.to_string())
            })?;
        }
        Ok(())
    }
}

fn check_rules(files: &Files, rules: &[Rule]) -> Result<()> {
    rules.iter().try_for_each(|rule| rule.check(files))
}

fn cells(line: &str) -> Option<Vec<&str>> {
    let line = js_trim(line);
    if !line.starts_with('|') || !line.ends_with('|') {
        return None;
    }
    // JS slice(1, -1) on a standalone pipe returns the empty string.
    Some(
        line.get(1..line.len() - 1)
            .unwrap_or("")
            .split('|')
            .map(js_trim)
            .collect(),
    )
}

fn separator(cell: &str) -> bool {
    let text = cell.strip_prefix(':').unwrap_or(cell);
    let text = text.strip_suffix(':').unwrap_or(text);
    text.len() >= 3 && text.bytes().all(|byte| byte == b'-')
}

fn normalize_capability(cell: &str) -> &str {
    cell.strip_prefix('`')
        .and_then(|cell| cell.strip_suffix('`'))
        .unwrap_or(if cell == "`" { "" } else { cell })
}

fn normalize_support(cell: &str) -> &str {
    let cell = cell
        .strip_suffix(']')
        .and_then(|end| {
            let start = end.rfind(']').map_or(0, |index| index + 1);
            let (prefix, footnote) = end[start..].split_once("[^")?;
            (!footnote.is_empty()).then_some(&end[..start + prefix.len()])
        })
        .unwrap_or(cell);
    js_trim(cell.trim_end_matches(['¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹']))
}

#[derive(Clone, Copy)]
enum Cells {
    Exact,
    Capability,
    Matrix,
}

struct Table {
    heading: &'static str,
    name: &'static str,
    header: &'static [&'static str],
    rows: &'static [&'static [&'static str]],
    cells: Cells,
    bounded_rows: bool,
}

fn heading(line: &str) -> bool {
    let line = js_trim(line);
    let hashes = line.bytes().take_while(|byte| *byte == b'#').count();
    (1..=6).contains(&hashes) && line[hashes..].starts_with(is_js_space)
}

fn read_table<'a>(
    source: &'a str,
    title: &str,
    header: &[&str],
    format: Option<Cells>,
    bounded_rows: bool,
    name: &str,
) -> Result<Vec<Vec<&'a str>>> {
    let source: Vec<_> = lines(source).collect();
    let any_heading = format.is_none();
    let table_name = match format {
        Some(Cells::Matrix) => format!("{name} capability matrix"),
        Some(_) => format!("{name} table"),
        None => format!("table under {title}"),
    };
    let begin = source
        .iter()
        .position(|line| js_trim(line) == title)
        .ok_or_else(|| match format {
            None => format!("missing heading: {title}"),
            Some(Cells::Matrix) => format!("{name} capability section is missing"),
            Some(Cells::Capability) => "limits and accounting section is missing".into(),
            Some(Cells::Exact) => format!("{name} section is missing"),
        })?;
    let end = begin
        + 1
        + source[begin + 1..]
            .iter()
            .position(|line| {
                if any_heading {
                    heading(line)
                } else {
                    line.starts_with("## ")
                }
            })
            .unwrap_or(source.len() - begin - 1);
    let position = (begin + 1..end)
        .find(|&index| cells(source[index]).is_some_and(|row| row == header))
        .ok_or_else(|| {
            if any_heading {
                format!("missing {table_name}")
            } else {
                format!("{table_name} is missing")
            }
        })?;
    require(
        source
            .get(position + 1)
            .and_then(|line| cells(line))
            .is_some_and(|row| row.len() == header.len() && row.into_iter().all(separator)),
        || match format {
            None => format!("invalid table separator under {title}"),
            Some(Cells::Matrix) => format!("{table_name} is missing its five-column separator row"),
            Some(Cells::Capability) => {
                format!("{table_name} is missing its three-column separator row")
            }
            Some(Cells::Exact) => format!("{table_name} has an invalid separator row"),
        },
    )?;
    let end = if bounded_rows { end } else { source.len() };
    let mut rows = Vec::new();
    for (index, line) in source.iter().enumerate().take(end).skip(position + 2) {
        let Some(row) = cells(line) else {
            break;
        };
        let row_name = if matches!(format, Some(Cells::Matrix)) {
            table_name.as_str()
        } else {
            name
        };
        require(row.len() == header.len(), || {
            if any_heading {
                format!("invalid table row width under {title}")
            } else {
                format!(
                    "{row_name} row {} has {} cells, expected {}",
                    index + 1,
                    row.len(),
                    header.len()
                )
            }
        })?;
        rows.push(row);
    }
    Ok(rows)
}

impl Table {
    fn read<'a>(&self, source: &'a str) -> Result<Vec<Vec<&'a str>>> {
        let mut rows = read_table(
            source,
            self.heading,
            self.header,
            Some(self.cells),
            self.bounded_rows,
            self.name,
        )?;
        for row in &mut rows {
            match self.cells {
                Cells::Exact => (),
                Cells::Capability | Cells::Matrix => row[0] = normalize_capability(row[0]),
            }
            if matches!(self.cells, Cells::Matrix) {
                for cell in &mut row[1..] {
                    *cell = normalize_support(cell);
                }
            }
        }
        Ok(rows)
    }

    fn compare(&self, rows: &[Vec<&str>]) -> Result<()> {
        let kind = if matches!(self.cells, Cells::Matrix) {
            " capability matrix"
        } else {
            ""
        };
        require(rows == self.rows, || {
            format!(
                "{}{kind} mismatch\nexpected={}\nactual={}",
                self.name,
                serde_json::to_string(self.rows).expect("serialize expected table"),
                serde_json::to_string(rows).expect("serialize actual table")
            )
        })
    }
}

fn check_migration_tables(files: &Files) -> Result<()> {
    let header = ["Removed or changed API", "Replacement"];
    let design = read_table(
        &files[PLATFORM_METADATA_DESIGN_PATH],
        "## Migration record",
        &header,
        None,
        true,
        "",
    )?;
    let changelog = read_table(
        &files[CHANGELOG_PATH],
        "### Platform resource metadata",
        &header,
        None,
        true,
        "",
    )?;
    require(design.len() == 8 && design == changelog, || {
        "Unreleased changelog must contain the focused design migration table exactly".into()
    })
}

fn check_redirect(files: &Files) -> Result<()> {
    let mut rows: Vec<_> = lines(redirect_section(&files[PROXY_GUIDE_PATH])?)
        .filter_map(cells)
        .collect();
    for (index, row) in rows.iter_mut().enumerate() {
        for cell in row {
            *cell = if index == 1 && separator(cell) {
                "---"
            } else {
                normalize_capability(cell)
            };
        }
    }
    require(rows == REDIRECT_ROWS, || {
        "redirect method/body table disagrees with EZ-9".into()
    })?;
    check_rules(files, REDIRECT)
}

fn check_brotli(files: &Files) -> Result<()> {
    let expected: Vec<[String; 3]> = serde_json::from_str(&files[BROTLI_GRAPH_PATH])
        .map_err(|error| format!("cannot parse {BROTLI_GRAPH_PATH}: {error}"))?;
    let pattern = js_regex(r"\| `([^`]+)`\s+\| `([^`]+)`\s+\| `([0-9a-f]{64})` \|", "u");
    let source = &files[BROTLI_AUDIT_PATH];
    let mut audited = BTreeMap::new();
    let mut offset = 0;
    while let Some(captures) = pattern.captures_at(source, offset) {
        let row = captures.get(0).expect("whole Brotli audit row");
        if source[..row.start()]
            .chars()
            .next_back()
            .is_none_or(is_js_line_break)
            && source[row.end()..]
                .chars()
                .next()
                .is_none_or(is_js_line_break)
        {
            let (_, [name, version, checksum]) = captures.extract();
            audited.insert(name, (version, checksum));
            offset = row.end();
        } else {
            // A failed line anchor does not consume the candidate row.
            offset = row.start() + 1;
        }
    }
    require(audited.len() == expected.len(), || {
        format!("{BROTLI_AUDIT_PATH} must contain exactly the pinned dependency graph")
    })?;
    for [name, version, checksum] in &expected {
        require(
            audited.get(name.as_str()) == Some(&(version.as_str(), checksum.as_str())),
            || format!("{BROTLI_AUDIT_PATH} has stale version or checksum evidence for {name}"),
        )?;
    }
    Ok(())
}

fn rust_default(source: &str, name: &str) -> Result<String> {
    let pattern = js_regex(&format!(r"pub const {name}: u64 = ([^;]+);"), "u");
    let found = pattern
        .captures(source)
        .ok_or_else(|| format!("cannot find Rust constant {name}"))?;
    let expression = &found[1];
    let mut bytes = 1u128;
    for factor in expression.split('*').map(js_trim) {
        require(
            factor.starts_with(|c: char| c.is_ascii_digit())
                && factor
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'_'),
            || format!("Rust constant {name} has an unsupported expression: {expression}"),
        )?;
        bytes = bytes
            .checked_mul(factor.replace('_', "").parse()?)
            .ok_or_else(|| format!("Rust constant {name} overflows"))?;
    }
    const MEBIBYTE: u128 = 1024 * 1024;
    Ok(if bytes.is_multiple_of(MEBIBYTE) {
        format!("{} MiB", bytes / MEBIBYTE)
    } else {
        format!("{bytes} bytes")
    })
}

fn check_defaults(files: &Files, rows: &[Vec<&str>]) -> Result<()> {
    let documented: BTreeMap<_, _> = rows.iter().map(|row| (row[0], row[2])).collect();
    let source = CORE_ALL_PATHS
        .iter()
        .map(|p| files[p].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for (control, constant) in [
        (
            "max_request_body_bytes",
            "DEFAULT_OUTBOUND_REQUEST_BODY_BYTES",
        ),
        ("max_response_bytes", "DEFAULT_MAX_RESPONSE_BYTES"),
        ("max_decoder_bytes", "DEFAULT_MAX_DECODER_BYTES"),
    ] {
        let actual = rust_default(&source, constant)?;
        let expected = documented.get(control).copied().unwrap_or("undefined");
        require(actual == expected, || {
            format!(
                "{control} default mismatch: Rust {constant} is {actual}, documentation says {expected}"
            )
        })?;
    }
    Ok(())
}

fn check(files: &Files) -> Result<()> {
    let [memory, matrices @ .., limits] = TABLES else {
        unreachable!("capability tables")
    };
    let capability = &files[CAPABILITY_PATH];
    let mut limit_rows = Vec::new();
    for step in STEPS {
        match step {
            Step::Rule(rule) => rule.check(files)?,
            Step::Action(action) => match action {
                Action::MigrationGuides => check_rules(files, MIGRATION)?,
                Action::Memory => memory.compare(&memory.read(capability)?)?,
                Action::MigrationTables => check_migration_tables(files)?,
                Action::Matrices => {
                    // Parse every matrix before comparing row values, as the former checker did.
                    let rows: Result<Vec<_>> = matrices
                        .iter()
                        .map(|table| table.read(capability))
                        .collect();
                    for (table, rows) in matrices.iter().zip(rows?) {
                        table.compare(&rows)?;
                    }
                }
                Action::ConnectTimeout => check_rules(files, CONNECT)?,
                Action::Redirect => check_redirect(files)?,
                Action::Brotli => check_brotli(files)?,
                Action::EgressSection => {
                    egress_section(capability)?;
                }
                Action::EgressBullets => check_rules(files, EGRESS_BULLETS)?,
                Action::Limits => {
                    limit_rows = limits.read(capability)?;
                    limits.compare(&limit_rows)?;
                }
                Action::LiveCode => rust_shape::check_live(files)?,
                Action::Adapters => rust_shape::check_adapters(files)?,
                Action::Defaults => check_defaults(files, &limit_rows)?,
            },
        }
    }
    Ok(())
}
