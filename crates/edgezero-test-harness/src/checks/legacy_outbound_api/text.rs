use regex::Regex;

// The original expressions use ECMAScript's ASCII word classes and its exact
// whitespace set. Regex's default Unicode classes do not mean the same thing.
const JS_SPACE: &str = r"[\x09-\x0D\x20\x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";

pub(super) fn regex(pattern: &str) -> Regex {
    // These forms patterns only use these escapes outside character classes.
    Regex::new(
        &pattern
            .replace(r"\b", r"(?-u:\b)")
            .replace(r"\w", r"(?-u:\w)")
            .replace(r"\s", JS_SPACE),
    )
    .expect("valid legacy outbound API pattern")
}

pub(super) fn is_space(c: char) -> bool {
    matches!(c, '\u{0009}'..='\u{000D}' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}')
}

pub(super) fn collapse_space(source: &str) -> String {
    let mut collapsed = String::new();
    let mut in_space = false;
    for c in source.chars() {
        if is_space(c) {
            if !in_space {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            collapsed.push(c);
            in_space = false;
        }
    }
    collapsed
}

pub(super) fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn block_comment_end(source: &str, start: usize) -> Option<usize> {
    let mut depth = 1;
    let mut cursor = start + 2;
    let bytes = source.as_bytes();
    while let Some(pair) = bytes.get(cursor..cursor + 2) {
        match pair {
            b"/*" => depth += 1,
            b"*/" => {
                depth -= 1;
                if depth == 0 {
                    return Some(cursor + 2);
                }
            }
            _ => {
                cursor += 1;
                continue;
            }
        }
        cursor += 2;
    }
    None
}

pub(super) fn skip_trivia(mut source: &str) -> Option<&str> {
    loop {
        source = source.trim_start_matches(is_space);
        if source.starts_with("//") {
            source = &source[source.find('\n').unwrap_or(source.len())..];
        } else if source.starts_with("/*") {
            source = &source[block_comment_end(source, 0)?..];
        } else {
            return Some(source);
        }
    }
}

fn raw_string_end(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if start > 0 && is_word_byte(bytes[start - 1]) {
        return None;
    }
    let prefix = match bytes.get(start..)? {
        [b'b' | b'c', b'r', ..] => start + 2,
        [b'r', ..] => start + 1,
        _ => return None,
    };
    let quote = prefix
        + bytes[prefix..]
            .iter()
            .take_while(|byte| **byte == b'#')
            .count();
    if bytes.get(quote) != Some(&b'"') {
        return None;
    }
    let hashes = &bytes[prefix..quote];
    for (offset, _) in source[quote + 1..].match_indices('"') {
        let after_quote = quote + offset + 2;
        if bytes[after_quote..].starts_with(hashes) {
            return Some(after_quote + hashes.len());
        }
    }
    Some(source.len())
}

fn character_end(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut cursor = start + 1;
    match *bytes.get(cursor)? {
        b'\\' => {
            cursor += 1;
            if bytes.get(cursor..)?.starts_with(b"u{") {
                cursor += source[cursor..].find('}')? + 1;
            } else {
                cursor += source[cursor..].chars().next()?.len_utf8();
            }
        }
        b'\n' | b'\r' => return None,
        _ => cursor += source[cursor..].chars().next()?.len_utf8(),
    }
    (bytes.get(cursor) == Some(&b'\'')).then_some(cursor + 1)
}

// Return the end of the comment or literal at this offset, not of any prefix
// code. Unclosed strings and block comments mask through EOF as before.
pub(super) fn comment_or_literal_end(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    match bytes.get(start..)? {
        [b'/', b'/', ..] => Some(
            source[start..]
                .find('\n')
                .map_or(source.len(), |end| start + end),
        ),
        [b'/', b'*', ..] => Some(block_comment_end(source, start).unwrap_or(source.len())),
        [b'b' | b'c' | b'r', ..] => raw_string_end(source, start),
        [b'\'', ..] => character_end(source, start),
        [b'"', ..] => {
            let mut cursor = start + 1;
            while cursor < bytes.len() {
                match bytes[cursor] {
                    b'\\' => cursor += 2,
                    b'"' => return Some(cursor + 1),
                    _ => cursor += 1,
                }
            }
            Some(bytes.len())
        }
        _ => None,
    }
}

fn blank(bytes: &mut [u8]) {
    for byte in bytes {
        if !matches!(byte, b'\r' | b'\n') {
            *byte = b' ';
        }
    }
}

pub(super) fn mask_rust(source: &str) -> String {
    let mut masked = source.as_bytes().to_vec();
    let mut index = 0;
    while index < masked.len() {
        if let Some(end) = comment_or_literal_end(source, index) {
            blank(&mut masked[index..end]);
            index = end;
        } else {
            index += 1;
        }
    }
    String::from_utf8(masked).expect("masking preserves UTF-8 and source offsets")
}

struct Fence {
    marker: u8,
    len: usize,
    rust: bool,
    content_start: usize,
}

fn strip_indent(line: &str) -> &str {
    let indent = line
        .bytes()
        .take(3)
        .take_while(|byte| *byte == b' ')
        .count();
    &line[indent..]
}

impl Fence {
    fn opening(line: &str, content_start: usize) -> Option<Self> {
        let line = strip_indent(line);
        let marker = *line.as_bytes().first()?;
        if !matches!(marker, b'`' | b'~') {
            return None;
        }
        let len = line.bytes().take_while(|byte| *byte == marker).count();
        let info = &line[len..];
        if len < 3 || info.contains('\r') || marker == b'`' && info.contains('`') {
            return None;
        }
        let language = info
            .trim_matches(is_space)
            .split(|c| matches!(c, ':' | ',') || is_space(c))
            .next()
            .unwrap_or_default();
        Some(Self {
            marker,
            len,
            rust: language.eq_ignore_ascii_case("rust") || language.eq_ignore_ascii_case("rs"),
            content_start,
        })
    }

    fn closes(&self, line: &str) -> bool {
        let line = strip_indent(line);
        let len = line.bytes().take_while(|byte| *byte == self.marker).count();
        len >= self.len && line[len..].trim_matches(is_space).is_empty()
    }
}

/// Separate Markdown prose and Rust fences while retaining byte offsets into the original.
pub(super) fn markdown_views(source: &str) -> (String, String) {
    let bytes = source.as_bytes();
    let mut prose = bytes.to_vec();
    blank(&mut prose);
    let mut rust = prose.clone();
    let mut fence: Option<Fence> = None;
    let mut start = 0;
    for line in source.split_inclusive('\n') {
        let end = start + line.len();
        let line = line.strip_suffix('\n').unwrap_or(line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(active) = &fence {
            if active.closes(line) {
                if active.rust {
                    rust[active.content_start..start]
                        .copy_from_slice(&bytes[active.content_start..start]);
                }
                fence = None;
            }
        } else {
            fence = Fence::opening(line, end);
            if fence.is_none() {
                prose[start..end].copy_from_slice(&bytes[start..end]);
            }
        }
        start = end;
    }
    if let Some(active) = fence.filter(|fence| fence.rust) {
        rust[active.content_start..].copy_from_slice(&bytes[active.content_start..]);
    }
    (
        String::from_utf8(prose).expect("view preserves UTF-8"),
        String::from_utf8(rust).expect("view preserves UTF-8"),
    )
}
