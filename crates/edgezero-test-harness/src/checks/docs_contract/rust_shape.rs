//! The intentionally narrow lexical checks from the outbound contract. These
//! preserve the checker's existing declaration and example boundaries rather
//! than treating incidental text in comments, literals, or tests as live code.

use super::{Files, js_regex, js_trim, require, rules::*};
use crate::Result;
use regex::Regex;
use std::sync::LazyLock;

pub(super) fn mask_non_code(source: &str) -> String {
    static RAW: LazyLock<Regex> = LazyLock::new(|| js_regex(r#"^(?:b|c)?r(#{0,255})""#, "u"));
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
        js_regex(
            r#"^(?:(?:b|c)?"(?:\\[\s\S]|[^"\\])*"|b?'(?:\\(?:u\{[0-9A-Fa-f_]+\}|x[0-9A-Fa-f]{2}|[^\r\n\x{2028}\x{2029}])|[^'\\\r\n])')"#,
            "u",
        )
    });
    let bytes = source.as_bytes();
    let mut masked = bytes.to_vec();
    let mut index = 0;
    while index < source.len() {
        let end = match &bytes[index..] {
            [b'/', b'/', ..] => Some(
                source[index..]
                    .find('\n')
                    .map_or(source.len(), |n| index + n),
            ),
            [b'/', b'*', ..] => {
                let mut depth = 1;
                let mut end = index + 2;
                while end + 1 < source.len() && depth > 0 {
                    match &bytes[end..end + 2] {
                        b"/*" => {
                            depth += 1;
                            end += 2;
                        }
                        b"*/" => {
                            depth -= 1;
                            end += 2;
                        }
                        _ => end += 1,
                    }
                }
                Some(if depth == 0 { end } else { source.len() })
            }
            [b'b' | b'c' | b'r' | b'\'' | b'"', ..] => {
                let rest = &source[index..];
                if let Some(raw) = RAW.captures(rest) {
                    let open = raw.get(0).expect("complete raw opener").end();
                    let delimiter = format!("\"{}", &raw[1]);
                    Some(
                        rest[open..]
                            .find(&delimiter)
                            .map_or(source.len(), |offset| {
                                index + open + offset + delimiter.len()
                            }),
                    )
                } else {
                    QUOTED.find(rest).map(|hit| index + hit.end())
                }
            }
            _ => None,
        };
        if let Some(end) = end {
            for byte in &mut masked[index..end] {
                if !matches!(byte, b'\r' | b'\n') {
                    *byte = b' ';
                }
            }
            index = end;
        } else {
            index += 1;
        }
    }
    String::from_utf8(masked).expect("byte masking preserves UTF-8 and source offsets")
}

fn markdown_views(source: &str) -> (String, String) {
    static OPEN: LazyLock<Regex> =
        LazyLock::new(|| js_regex(r"^ {0,3}(`{3,}|~{3,})[ \t]*([^\r\n]*)$", "u"));
    let blank: Vec<_> = source
        .bytes()
        .map(|b| if matches!(b, b'\r' | b'\n') { b } else { b' ' })
        .collect();
    let mut prose = blank.clone();
    let mut rust = blank;
    let mut fence: Option<(u8, usize, bool, usize)> = None;
    let mut start = 0;
    for line in source.split_inclusive('\n') {
        let end = start + line.len();
        let line = line.strip_suffix('\n').unwrap_or(line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some((marker, minimum, rust_fence, content_start)) = fence {
            let indent = line
                .bytes()
                .take(3)
                .take_while(|&byte| byte == b' ')
                .count();
            let count = line[indent..]
                .bytes()
                .take_while(|&byte| byte == marker)
                .count();
            if count >= minimum && js_trim(&line[indent + count..]).is_empty() {
                if rust_fence {
                    rust[content_start..start]
                        .copy_from_slice(&source.as_bytes()[content_start..start]);
                }
                fence = None;
            }
        } else if let Some(open) = OPEN
            .captures(line)
            .filter(|open| !open[1].starts_with('`') || !open[2].contains('`'))
        {
            let language = js_trim(&open[2])
                .split(|c| matches!(c, ':' | ',') || super::is_js_space(c))
                .next()
                .unwrap_or_default();
            let rust_fence =
                language.eq_ignore_ascii_case("rust") || language.eq_ignore_ascii_case("rs");
            fence = Some((open[1].as_bytes()[0], open[1].len(), rust_fence, end));
        } else {
            prose[start..end].copy_from_slice(&source.as_bytes()[start..end]);
        }
        start = end;
    }
    if let Some((_, _, true, content_start)) = fence {
        rust[content_start..].copy_from_slice(&source.as_bytes()[content_start..]);
    }
    (
        String::from_utf8(prose).expect("valid Markdown prose view"),
        String::from_utf8(rust).expect("valid Markdown Rust view"),
    )
}

fn closing_delimiter(source: &str, open: usize) -> Option<usize> {
    fn close(byte: u8) -> Option<u8> {
        match byte {
            b'(' => Some(b')'),
            b'[' => Some(b']'),
            b'{' => Some(b'}'),
            _ => None,
        }
    }
    let bytes = source.as_bytes();
    let mut stack = vec![close(*bytes.get(open)?)?];
    for (index, &byte) in bytes.iter().enumerate().skip(open + 1) {
        if let Some(close) = close(byte) {
            stack.push(close);
        } else if stack.last() == Some(&byte) {
            stack.pop();
            if stack.is_empty() {
                return Some(index);
            }
        }
    }
    None
}

fn top_level_arguments(source: &str, open: usize, close: usize) -> Vec<&str> {
    let mut arguments = Vec::new();
    let mut start = open + 1;
    let mut index = start;
    while index <= close {
        let byte = source.as_bytes()[index];
        if index == close || byte == b',' {
            let argument = js_trim(&source[start..index]);
            if !argument.is_empty() {
                arguments.push(argument);
            }
            start = index + 1;
        } else if matches!(byte, b'(' | b'[' | b'{') {
            let Some(end) = closing_delimiter(source, index) else {
                return Vec::new();
            };
            index = end;
        }
        index += 1;
    }
    arguments
}

fn test_only_condition(condition: &str) -> bool {
    static OPERATION: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^(all|any)\s*\(", "u"));
    let condition = js_trim(condition);
    if condition == "test" {
        return true;
    }
    let Some(operation) = OPERATION.captures(condition) else {
        return false;
    };
    let open = operation.get(0).expect("cfg operation").end() - 1;
    let Some(close) = closing_delimiter(condition, open) else {
        return false;
    };
    if !js_trim(&condition[close + 1..]).is_empty() {
        return false;
    }
    let arguments = top_level_arguments(condition, open, close);
    if &operation[1] == "all" {
        arguments.into_iter().any(test_only_condition)
    } else {
        !arguments.is_empty() && arguments.into_iter().all(test_only_condition)
    }
}

pub(super) fn production_code(source: &str) -> Result<String> {
    static CFG: LazyLock<Regex> = LazyLock::new(|| js_regex(r"#\s*\[\s*cfg\s*\(", "u"));
    let code = mask_non_code(source);
    let bytes = code.as_bytes();
    let mut view = bytes.to_vec();
    for attribute in CFG.find_iter(&code) {
        let open = attribute.end() - 1;
        let close = closing_delimiter(&code, open).ok_or("unclosed cfg condition")?;
        if !test_only_condition(&code[open + 1..close]) {
            continue;
        }
        let mut index = code[close..].find(']').map_or(0, |end| close + end + 1);
        let end = loop {
            match bytes.get(index) {
                Some(b'(' | b'[') => {
                    index = closing_delimiter(&code, index).ok_or("unclosed test item")?
                }
                Some(b'{') => break closing_delimiter(&code, index).ok_or("unclosed test item")?,
                Some(b';') => break index,
                Some(_) => (),
                None => return Err("unclosed test item".into()),
            }
            index += 1;
        };
        for byte in &mut view[attribute.start()..=end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    Ok(String::from_utf8(view).expect("production view preserves UTF-8"))
}

#[derive(Clone, Copy)]
pub(super) enum Shape {
    #[cfg(test)]
    Plain,
    Optional,
}

pub(super) fn signature_error(
    source: &str,
    name: &str,
    count: usize,
    shape: Shape,
    unused: usize,
) -> Option<String> {
    const DEADLINE: &str = r"(?:[A-Za-z_][A-Za-z0-9_]*\s*::\s*)*Deadline";
    let optional = format!(r"Option\s*<\s*{DEADLINE}\s*>");
    let stale_type = format!("(?:{DEADLINE}|{optional})");
    let (expected, shape) = match shape {
        #[cfg(test)]
        Shape::Plain => (DEADLINE, "plain"),
        Shape::Optional => (optional.as_str(), "optional"),
    };
    let match_parameter =
        |name, ty| js_regex(&format!(r"(?:^|,)\s*{name}\s*:\s*{ty}\s*(?:,|\))"), "u");
    let plain = match_parameter("observation_cutoff", expected);
    let unused_parameter = match_parameter("_observation_cutoff", expected);
    let stale = match_parameter("(?:cutoff|_cutoff|batch_cutoff)", &stale_type);
    let pattern = js_regex(&format!(r"\bfn\s+{name}\s*\([^)]*\)"), "u");
    let code = mask_non_code(source);
    let signatures: Vec<_> = pattern.find_iter(&code).map(|hit| hit.as_str()).collect();
    let parameters = |pattern: &Regex| {
        signatures
            .iter()
            .filter(|signature| {
                pattern.is_match(
                    signature
                        .split_once('(')
                        .expect("signature has arguments")
                        .1,
                )
            })
            .count()
    };
    (signatures.iter().any(|signature| stale.is_match(signature))
        || signatures.len() != count
        || parameters(&plain) != count - unused
        || parameters(&unused_parameter) != unused)
        .then(|| {
            format!("{name} must use {shape} observation_cutoff: Deadline in {count} signature(s)")
        })
}

fn example_code_error(code: &str) -> Option<&'static str> {
    static BINDING: LazyLock<Regex> = LazyLock::new(|| {
        js_regex(
            r"(?:^|[\r\n\x{2028}\x{2029}])\s*let\s+(?:mut\s+)?(?:cutoff|_cutoff|batch_cutoff)\b",
            "u",
        )
    });
    static CALL: LazyLock<Regex> =
        LazyLock::new(|| js_regex(r"\b(?:start_batch_until|send_all_until)\s*\(", "u"));
    if BINDING.is_match(code) {
        return Some("a stale cutoff binding");
    }
    for call in CALL.find_iter(code) {
        let open = call.end() - 1;
        if let Some(close) = closing_delimiter(code, open) {
            let arguments = top_level_arguments(code, open, close);
            if matches!(
                arguments.last(),
                Some(&("cutoff" | "_cutoff" | "batch_cutoff"))
            ) {
                return Some("a stale batch cutoff argument");
            }
        }
    }
    None
}

pub(super) fn example_error(path: &str, source: &str) -> Option<&'static str> {
    if !path.ends_with(".md") && !path.ends_with(".mdx") {
        return example_code_error(&mask_non_code(source));
    }
    let (prose, rust) = markdown_views(source);
    example_code_error(&prose).or_else(|| example_code_error(&mask_non_code(&rust)))
}

fn declaration_body<'a>(source: &'a str, declaration: &Regex) -> Option<&'a str> {
    let matched = declaration.find(source)?;
    let open = matched.start() + matched.as_str().rfind('{')?;
    let close = closing_delimiter(source, open)?;
    Some(&source[open + 1..close])
}

// Each shape pattern below is constant. Reuse the compiled expression when
// the checker evaluates more than one adapter or more than one fixture.
macro_rules! pattern {
    ($pattern:literal) => {{
        static VALUE: LazyLock<Regex> = LazyLock::new(|| js_regex($pattern, "u"));
        &*VALUE
    }};
}

pub(super) fn live_outbound_error(
    core: &str,
    batch: &str,
    runtime: &str,
    body: &str,
) -> Option<String> {
    let Some(outbound_trait) = declaration_body(
        core,
        pattern!(r"\bpub\s+trait\s+OutboundHttpClient\s*:\s*Send\s*\+\s*Sync\s*\{"),
    ) else {
        return Some("missing object-safe Send + Sync outbound trait".into());
    };
    let hooks = [
        pattern!(
            r"\bfn\s+progress\s*\(\s*&self\s*\)\s*->\s*(?:std\s*::\s*rc\s*::\s*)?Rc\s*<\s*dyn\s+OutboundProgressRuntime\s*>\s*;"
        ),
        pattern!(r"\bfn\s+time\s*\(\s*&self\s*\)\s*->\s*OutboundTime\s*;"),
        pattern!(
            r"\bfn\s+validate_supported_options\s*\(\s*&self\s*,\s*request\s*:\s*&OutboundRequest\s*,\s*mode\s*:\s*OutboundSendMode\s*,?\s*\)\s*->\s*Result\s*<\s*\(\s*\)\s*,\s*EdgeError\s*>\s*;"
        ),
        pattern!(
            r"\bfn\s+dispatch_head\s*\(\s*&self\s*,\s*request\s*:\s*OutboundDispatchRequest\s*,?\s*\)\s*->\s*OutboundFuture\s*<\s*OutboundHead\s*>\s*;"
        ),
        pattern!(
            r"\bfn\s+begin\s*\(\s*&self\s*,\s*request\s*:\s*OutboundDispatchRequest\s*,?\s*\)\s*->\s*Result\s*<\s*OutboundPending\s*,\s*EdgeError\s*>\s*;"
        ),
        pattern!(
            r"\bfn\s+start_batch_until\s*\(\s*&self\s*,\s*batch\s*:\s*OutboundPreparedBatch\s*,?\s*\)\s*->\s*OutboundBatch\s*;"
        ),
    ];
    if !hooks.into_iter().all(|hook| hook.is_match(outbound_trait))
        || pattern!(r"\bfn\s+(?:send|capture_scope)\s*\(").is_match(outbound_trait)
    {
        return Some("outbound trait must require all six hooks including explicit progress runtime, without defaults or retired hooks".into());
    }
    if !pattern!(r"\bpub\s+trait\s+OutboundProgressRuntime\b").is_match(runtime)
        || !pattern!(r"\bpub\s+struct\s+IndependentOutboundProgress\s*;").is_match(runtime)
        || !pattern!(r"\bimpl\s+OutboundProgressRuntime\s+for\s+IndependentOutboundProgress\b")
            .is_match(runtime)
    {
        return Some("outbound progress must expose its runtime trait and one concrete independent implementation, not aliases or test fixtures".into());
    }
    let public_field = pattern!(r"\bpub\s*(?:\([^)]*\))?\s*\w+\s*:");
    if declaration_body(
        runtime,
        pattern!(r"\bpub\s+struct\s+OutboundScopeOwner\s*\{"),
    )
    .is_none_or(|fields| public_field.is_match(fields))
    {
        return Some("core scope ownership must retain opaque fields".into());
    }
    if declaration_body(body, pattern!(r"\bpub\s+struct\s+Body\s*\{"))
        .is_none_or(|fields| public_field.is_match(fields))
    {
        return Some("Body must be an opaque carrier, not the retired public pattern enum".into());
    }
    let payload = declaration_body(body, pattern!(r"\bpub\s+enum\s+BodyPayload\s*\{"));
    if payload.is_none_or(|source| !pattern!(r"\bOnce\s*\(\s*Bytes\s*\)").is_match(source) || !pattern!(r"\bStream\s*\(\s*BodyStream\s*\)").is_match(source))
        || !pattern!(r"\bpub\s+fn\s+into_parts\s*\(\s*(?:mut\s+)?self\s*\)\s*->\s*\(\s*BodyPayload\s*,\s*Option\s*<\s*OutboundScopeOwner\s*>\s*\)").is_match(body)
    {
        return Some("owned Body inspection must expose canonical BodyPayload variants and transfer its optional owner through into_parts".into());
    }
    const OPAQUE: &[&str] = &[
        "OutboundPreparedBatch",
        "OutboundBatchContext",
        "OutboundBatchItem",
        "OutboundBatchResults",
        "OutboundBatchFailure",
    ];
    static BATCH_TYPES: LazyLock<Vec<(&str, Regex, Regex)>> = LazyLock::new(|| {
        OPAQUE
            .iter()
            .map(|&name| {
                (
                    name,
                    js_regex(&format!(r"\bpub\s+struct\s+{name}\s*\{{"), "u"),
                    js_regex(&format!(r"\bimpl\s+{name}\s*\{{"), "u"),
                )
            })
            .collect()
    });
    for (name, fields, methods) in BATCH_TYPES.iter() {
        if declaration_body(batch, fields).is_none_or(|fields| public_field.is_match(fields)) {
            return Some(format!(
                "{name} must retain private context or identity fields"
            ));
        }
        if declaration_body(batch, methods)
            .is_some_and(|methods| pattern!(r"\bpub\s+fn\s+(?:new|from_parts)\b").is_match(methods))
        {
            return Some(format!(
                "{name} must not have a public reconstruction constructor"
            ));
        }
    }
    if declaration_body(batch, pattern!(r"\bpub\s+enum\s+OutboundBatchDriverEvent\s*\{")).is_none_or(|driver| !pattern!(r"\bItem\s*\{\s*index\s*:\s*usize\s*,\s*completed_at\s*:\s*MonotonicInstant\s*,\s*outcome\s*:\s*Result\s*<\s*OutboundResponse\s*,\s*EdgeError\s*>\s*,?\s*\}").is_match(driver)) {
        return Some("drivers must emit raw index, terminal timestamp and outcome, not consumer receipts".into());
    }
    if !pattern!(r"\bpub\s+fn\s+cutoff\s*\(\s*context\s*:\s*OutboundBatchContext\s*\)\s*->\s*Self").is_match(batch)
        || !pattern!(r"\bpub\s+fn\s+from_driver\s*<\s*S\s*>\s*\(\s*context\s*:\s*OutboundBatchContext\s*,\s*events\s*:\s*S\s*,\s*owner\s*:\s*OutboundExchangeOwner\s*,?\s*\)").is_match(batch)
    {
        return Some("batch constructors must consume opaque context and the driver cancellation owner".into());
    }
    for (state, pattern) in [
        ("AlreadyDelivered", pattern!(r"\bAlreadyDelivered\b")),
        ("Resolved", pattern!(r"\bResolved\b")),
        ("Unresolved", pattern!(r"\bUnresolved\b")),
    ] {
        if !pattern.is_match(batch) {
            return Some(format!("missing collected ownership state {state}"));
        }
    }
    let removed = pattern!(r"\b(?:from_futures|finish_batch_item)\b");
    if removed.is_match(core) || removed.is_match(batch) {
        return Some(
            "removed future factories and receipt helpers must not remain in production".into(),
        );
    }
    None
}

pub(super) fn check_live(files: &Files) -> Result<()> {
    let production: Result<Vec<_>> = CORE_PRODUCTION_PATHS
        .iter()
        .map(|path| production_code(&files[path]))
        .collect();
    let core = production?.join("\n");
    let batch = production_code(&files[BATCH_PATH])?;
    let runtime = production_code(&files[RUNTIME_PATH])?;
    let body = production_code(&files[BODY_PATH])?;
    if let Some(error) = live_outbound_error(&core, &batch, &runtime, &body) {
        return Err(error.into());
    }
    let facade = declaration_body(&core, pattern!(r"\bimpl\s+HttpClient\s*\{"));
    require(facade.is_some_and(|facade| pattern!(r"\bpub\s+fn\s+start_batch_until\s*\(\s*&self\s*,\s*requests\s*:\s*Vec\s*<\s*OutboundRequest\s*>\s*,\s*(?:observation_cutoff|cutoff)\s*:\s*Deadline\s*,?\s*\)").is_match(facade)), || "facade batch entry must retain request-vector and absolute observation cutoff".into())?;
    if let Some(error) =
        signature_error(&files[TIME_PATH], "dispatch_budget", 1, Shape::Optional, 0)
    {
        return Err(error.into());
    }
    if let Some(error) = example_error(PROXY_GUIDE_PATH, &files[PROXY_GUIDE_PATH]) {
        return Err(format!("{PROXY_GUIDE_PATH} contains {error}").into());
    }
    Ok(())
}

pub(super) fn header_normalization_error(
    source: &str,
    fidelity: &str,
    head_source: Option<&str>,
) -> Result<Option<&'static str>> {
    let mut code = production_code(source)?;
    if let Some(head) = head_source {
        if !code.contains("mod head;")
            || !code
                .contains("super::head::response_head(status, native_headers, encoded, context)")
            || pattern!(r"super::head::response_head\s*\(")
                .find_iter(&code)
                .count()
                != 1
        {
            return Ok(Some(
                "must delegate unchanged native fields, source and context to its single head boundary",
            ));
        }
        code.push('\n');
        code.push_str(&production_code(head)?);
    }
    if pattern!(r"OutboundHeaderInput::new\(")
        .find_iter(&code)
        .count()
        != 1
        || pattern!(r"OutboundHead::new\(").find_iter(&code).count() != 1
        || pattern!(r"\.normalize\s*\(").is_match(&code)
        || pattern!(r"\bOutboundResponse\s*::\s*new\s*\(").is_match(&code)
        || !code.contains(&format!("OutboundHeaderFidelity::{fidelity}"))
        || pattern!(
            r"\b(?:normalize_response_headers|insert_proxy_header|apply_response_body_policy)\s*\("
        )
        .is_match(&code)
    {
        return Ok(Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ));
    }
    Ok(None)
}

pub(super) fn check_adapters(files: &Files) -> Result<()> {
    for path in ADAPTER_PATHS {
        let source = &files[path];
        let code = production_code(source)?;
        let paired = if path.contains("axum") {
            pattern!(
                r"pub fn try_with_time\(\s*executor: AxumOutboundExecutorHandle,\s*time: OutboundTime,\s*\)"
            )
        } else {
            pattern!(r"pub fn with_time\(time: OutboundTime\)")
        };
        require(
            paired.is_match(&code)
                && !pattern!(r"\bfn\s+(?:try_)?with_clock\s*\(").is_match(&code)
                && code.contains("time.wait_until("),
            || format!("{path} must hard-migrate to paired time and use its deadline wakeup"),
        )?;
        let fidelity = if path.contains("cloudflare") {
            "ProviderFieldBoundariesUnknown"
        } else {
            "AdapterVisibleFields"
        };
        let head = path
            .contains("spin")
            .then(|| files[SPIN_HEAD_PATH].as_str());
        if let Some(error) = header_normalization_error(source, fidelity, head)? {
            return Err(format!("{path} {error}").into());
        }
        let clock_tests = if path.contains("spin") {
            &files[SPIN_CLOCK_TEST_PATH]
        } else {
            source
        };
        require(
            clock_tests.contains("converted_response_retains_injected_clock"),
            || format!("{path} must behaviorally test the returned response clock"),
        )?;
    }
    Ok(())
}
