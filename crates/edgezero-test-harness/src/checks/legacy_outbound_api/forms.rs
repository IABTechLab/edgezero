use super::text::{comment_or_literal_end, is_space, markdown_views, mask_rust};
use std::ops::Range;

macro_rules! pattern {
    ($source:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| super::text::regex($source));
        &*PATTERN
    }};
}

pub(super) const ALLOWLIST: &[&str] = &[
    "CHANGELOG.md",
    "docs/superpowers/specs/2026-09-28-platform-resource-metadata-design.md",
];

pub(super) fn is_allowlisted(path: &str) -> bool {
    ALLOWLIST.contains(&path)
}

fn closer(byte: u8) -> Option<u8> {
    match byte {
        b'(' => Some(b')'),
        b'[' => Some(b']'),
        b'{' => Some(b'}'),
        _ => None,
    }
}

fn closing_delimiter(source: &str, open: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut stack = vec![closer(bytes[open]).expect("opening delimiter")];
    let mut index = open + 1;
    while index < bytes.len() {
        if let Some(end) = comment_or_literal_end(source, index) {
            index = end;
            continue;
        }
        let byte = bytes[index];
        if let Some(close) = closer(byte) {
            stack.push(close);
        } else if stack.last() == Some(&byte) {
            stack.pop();
            if stack.is_empty() {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

fn closing_generic_list(source: &str, open: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut depth = 1;
    let mut delimiters = Vec::new();
    for (index, &byte) in bytes.iter().enumerate().skip(open + 1) {
        if let Some(close) = closer(byte) {
            delimiters.push(close);
        } else if delimiters.last() == Some(&byte) {
            delimiters.pop();
        } else if delimiters.is_empty() {
            if byte == b'<' {
                depth += 1;
            } else if byte == b'>' && bytes[index - 1] != b'-' {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
        }
    }
    None
}

fn arguments(source: &str, open: usize, close: usize) -> Vec<&str> {
    let bytes = source.as_bytes();
    let mut arguments = Vec::new();
    let mut delimiters = Vec::new();
    let mut angle_depth = 0;
    let mut in_closure_parameters = false;
    let mut start = open + 1;
    let mut index = start;
    while index <= close {
        if let Some(end) = comment_or_literal_end(source, index) {
            index = end;
            continue;
        }
        let byte = bytes[index];
        if in_closure_parameters {
            if byte == b'|' {
                in_closure_parameters = false;
            }
        } else if byte == b'|'
            && delimiters.is_empty()
            && angle_depth == 0
            && pattern!(r"^(?:(?:&(?:\s*mut)?|[*!-])\s*)*(?:async\s+)?(?:move\s+)?$")
                .is_match(source[start..index].trim_matches(is_space))
        {
            if bytes.get(index + 1) == Some(&b'|') {
                index += 1;
            } else {
                in_closure_parameters = true;
            }
        } else if byte == b'<' && (angle_depth > 0 || has_turbofish_prefix(&source[..index])) {
            angle_depth += 1;
        } else if byte == b'>' && angle_depth > 0 {
            angle_depth -= 1;
        } else if angle_depth == 0 {
            if let Some(end) = closer(byte) {
                delimiters.push(end);
            } else if delimiters.last() == Some(&byte) {
                delimiters.pop();
            } else if index == close || byte == b',' && delimiters.is_empty() {
                let argument = source[start..index].trim_matches(is_space);
                if !argument.is_empty() {
                    arguments.push(argument);
                }
                start = index + 1;
            }
        }
        index += 1;
    }
    arguments
}

fn has_turbofish_prefix(prefix: &str) -> bool {
    prefix
        .trim_end_matches(is_space)
        .strip_suffix(':')
        .is_some_and(|prefix| prefix.trim_end_matches(is_space).ends_with(':'))
}

fn memory_accessor_declarations(source: &str) -> impl Iterator<Item = Range<usize>> {
    pattern!(r"\bfn\s+memory_ceiling\b").find_iter(source).filter_map(|declaration| {
        let following = source[declaration.end()..].trim_start_matches(is_space);
        let mut open = source.len() - following.len();
        if following.starts_with('<') {
            let generic_end = closing_generic_list(source, open)?;
            open = source.len() - source[generic_end + 1..].trim_start_matches(is_space).len();
        }
        if !source[open..].starts_with('(') {
            return None;
        }
        let close = closing_delimiter(source, open)?;
        let args = arguments(source, open, close);
        let [receiver] = args.as_slice() else { return None; };
        if !pattern!(r"^(?:mut\s+)?self(?:\s*:|$)|^&\s*(?:'[A-Za-z_][A-Za-z0-9_]*\s+)?(?:mut\s+)?self(?:\s*:|$)").is_match(receiver) {
            return None;
        }
        let option_return = pattern!(r"^\s*->\s*(?:(?:std|core)\s*::\s*option\s*::\s*)?Option\b").find(&source[close + 1..])?;
        Some(declaration.start()..close + 1 + option_return.end())
    })
}

fn calls<'a>(
    source: &'a str,
    expression: &'static regex::Regex,
) -> impl Iterator<Item = (regex::Match<'a>, usize, usize)> {
    expression.find_iter(source).filter_map(|call| {
        let open = call.end() - 1;
        Some((call, open, closing_delimiter(source, open)?))
    })
}

const PROTECTED_TYPES: &str = "(?:OutboundDispatchRequest|OutboundResponseContext|OutboundPreparedBatch|OutboundBatchContext|OutboundBatchItem|OutboundBatchResults|OutboundBatchFailure)";

fn outbound(source: &str, matches: &mut Vec<Range<usize>>) {
    for expression in [
        pattern!(
            r"\b(?:finish_batch_item|from_futures)\b|\bOutboundBatchItem\s*::\s*new\s*\(|\bBody\s*::\s*(?:Once|Stream)\b"
        ),
        pattern!(
            r"\b(?:BATCH_DISPATCH_SLACK_MAX|inject_dispatch_slack_for_test|DISPATCH_SLACK_INJECTION|DispatchSlackInjection|DISPATCH_SLACK_MESSAGE)\b"
        ),
    ] {
        matches.extend(expression.find_iter(source).map(|found| found.range()));
    }
    for (call, open, close) in calls(
        source,
        pattern!(r"\bOutboundBatch\s*::\s*(?:from_driver|cutoff)\s*\("),
    ) {
        let args = arguments(source, open, close);
        let method = source[..open].trim_end_matches(is_space);
        let retired = if method.ends_with("from_driver") {
            args.len() != 3
        } else {
            args.len() != 1
                || pattern!(r"^(?:[0-9]|slot_count\b|requests\s*\.\s*len\s*\()").is_match(args[0])
        };
        if retired {
            matches.push(call.start()..close + 1);
        }
    }
    for (head, member) in [
        (
            pattern!(&format!(r"\bpub\s+struct\s+{PROTECTED_TYPES}\s*\{{")),
            pattern!(r"\bpub\s*(?:\([^)]*\))?\s*\w+\s*:"),
        ),
        (
            pattern!(&format!(r"\bimpl\s+{PROTECTED_TYPES}\s*\{{")),
            pattern!(r"\bpub\s+fn\s+(?:new|from_parts)\b"),
        ),
        (
            pattern!(
                r"\bimpl(?:\s*<[^>]*>)?\s+(?:[A-Za-z_]\w*\s*::\s*)*OutboundHttpClient\s+for\b[^{]*\{"
            ),
            pattern!(
                r"\bfn\s+send\s*\(|\bfn\s+start_batch_until\s*\([^)]*\bVec\s*<\s*(?:[A-Za-z_]\w*\s*::\s*)*OutboundRequest\s*>"
            ),
        ),
    ] {
        for (item, open, close) in calls(source, head) {
            if member.is_match(&source[open + 1..close]) {
                matches.push(item.start()..close + 1);
            }
        }
    }
}

fn forms(source: &str, rust: bool, check_outbound: bool) -> Vec<Range<usize>> {
    let masked;
    let source = if rust {
        masked = mask_rust(source);
        masked.as_str()
    } else {
        source
    };
    let mut matches = Vec::new();
    if rust && check_outbound {
        outbound(source, &mut matches);
    }
    for expression in [
        pattern!(r"\bMemoryCeilingSource\b"),
        pattern!(r"\bAdapter\s*::\s*memory_ceiling\b"),
        pattern!(r"\bnew_with_monotonic_clock\b"),
        pattern!(r"(?:PlatformMetadata\s*::\s*|\.)memory_ceiling\s*\(\s*\)\s*->\s*Option\b"),
        pattern!(
            r"\b(?:cutoff|_cutoff|batch_cutoff)\s*:\s*(?:Option\s*<\s*)?(?:[A-Za-z_][A-Za-z0-9_]*\s*::\s*)*Deadline\s*>?"
        ),
        pattern!(r"\blet\s+(?:mut\s+)?(?:cutoff|_cutoff|batch_cutoff)\b"),
    ] {
        matches.extend(expression.find_iter(source).map(|found| found.range()));
    }
    matches.extend(memory_accessor_declarations(source));
    for (constructor, retired_arity) in [
        (pattern!(r"\bPlatformMetadata\b\s*::\s*new\s*\("), 1),
        (pattern!(r"\bMemoryCeiling\b\s*::\s*new\s*\("), 4),
    ] {
        for (found, open, close) in calls(source, constructor) {
            if arguments(source, open, close).len() == retired_arity {
                matches.push(found.start()..close + 1);
            }
        }
    }
    for (found, open, close) in calls(
        source,
        pattern!(r"\b(?:start_batch_until|send_all_until)\s*\("),
    ) {
        if matches!(
            arguments(source, open, close).last(),
            Some(&("cutoff" | "_cutoff" | "batch_cutoff"))
        ) {
            matches.push(found.start()..close + 1);
        }
    }
    matches
}

pub(super) fn for_path(path: &str, source: &str) -> Vec<Range<usize>> {
    let check_outbound = !path.starts_with("docs/superpowers/");
    let markdown = path.ends_with(".md") || path.ends_with(".mdx");
    let mut matches = if path.ends_with(".rs") || path.ends_with(".rs.hbs") {
        let mut matches = forms(source, true, check_outbound);
        // Opaque producer contexts replace raw cutoff parameters. These paths
        // retain producer spelling exemptions, but not retired APIs.
        if pattern!(r"^crates/edgezero-core/(?:src/outbound(?:\.rs|/)|tests/)|^crates/edgezero-adapter-[^/]+/src/(?:outbound(?:\.rs|/)|scheduling\.rs)").is_match(path) {
            matches.retain(|span| !pattern!(r"^(?:let\s+(?:mut\s+)?(?:cutoff|_cutoff|batch_cutoff)\b|(?:cutoff|_cutoff|batch_cutoff)\s*:|(?:start_batch_until|send_all_until)\s*\()").is_match(&source[span.clone()]));
        }
        matches
    } else if markdown {
        let (prose, rust) = markdown_views(source);
        let mut matches = forms(&prose, false, check_outbound);
        matches.extend(forms(&rust, true, check_outbound));
        matches
    } else {
        forms(source, false, true)
    };
    matches.sort_unstable_by_key(|span| (span.start, span.end));
    if markdown {
        matches.dedup();
    }
    matches
}

#[cfg(test)]
mod tests;
