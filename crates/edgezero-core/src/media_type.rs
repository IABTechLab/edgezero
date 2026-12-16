//! RFC 9110 media-type classification for request bodies.

use std::iter::Peekable;
use std::str;

use crate::http::{HeaderMap, header::CONTENT_TYPE};

/// Whether the first `Content-Type` header names `application/json` or an
/// `application/*+json` type, with well-formed RFC 9110 parameters.
#[must_use]
#[inline]
pub fn has_json_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .is_some_and(|value| is_json_media_type(value.as_bytes()))
}

/// Whether `raw` is `application/json` or an `application/*+json` type, with
/// well-formed RFC 9110 parameters.
#[must_use]
#[inline]
pub fn is_json_media_type(raw: &[u8]) -> bool {
    let separator = raw
        .iter()
        .position(|&byte| byte == b';')
        .unwrap_or(raw.len());
    let (essence_bytes, parameters) = raw.split_at(separator);
    let Ok(essence) = str::from_utf8(essence_bytes) else {
        return false;
    };
    let Ok(media) = essence.trim_matches([' ', '\t']).parse::<mime::Mime>() else {
        return false;
    };
    (media == mime::APPLICATION_JSON
        || (media.type_() == mime::APPLICATION && media.suffix() == Some(mime::JSON)))
        && valid_media_type_parameters(parameters)
}

// RFC 9110 §§5.6.2–5.6.6. `mime` parses the type/subtype but its parameter
// parser does not follow HTTP's OWS, empty entries, or quoted-pair rules.
fn valid_media_type_parameters(parameters: &[u8]) -> bool {
    let mut bytes = parameters.iter().copied().peekable();
    while let Some(separator) = bytes.by_ref().find(|&byte| !is_ows(byte)) {
        if separator != b';' {
            return false;
        }
        while bytes.next_if(|&byte| is_ows(byte)).is_some() {}
        if matches!(bytes.peek(), None | Some(b';')) {
            continue;
        }
        if !consume_token(&mut bytes) || bytes.next() != Some(b'=') {
            return false;
        }
        let valid_value = if bytes.next_if_eq(&b'"').is_some() {
            consume_quoted_parameter(&mut bytes)
        } else {
            consume_token(&mut bytes)
        };
        if !valid_value {
            return false;
        }
    }
    true
}

fn is_ows(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

fn consume_token(bytes: &mut Peekable<impl Iterator<Item = u8>>) -> bool {
    if bytes.next_if(|&byte| is_token_byte(byte)).is_none() {
        return false;
    }
    while bytes.next_if(|&byte| is_token_byte(byte)).is_some() {}
    true
}

fn consume_quoted_parameter(bytes: &mut impl Iterator<Item = u8>) -> bool {
    loop {
        match bytes.next() {
            Some(b'"') => return true,
            Some(b'\\') => {
                if !matches!(bytes.next(), Some(b'\t' | b' '..=b'~' | 0x80..=0xff)) {
                    return false;
                }
            }
            Some(b'\t' | b' '..=b'~' | 0x80..=0xff) => {}
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::HeaderValue;

    #[test]
    fn json_content_type_uses_only_the_first_header() {
        for (first, second, json) in [
            ("application/json", "text/plain", true),
            ("text/plain", "application/json", false),
            ("application/json; broken", "application/json", false),
        ] {
            let mut headers = HeaderMap::new();
            headers.append(CONTENT_TYPE, HeaderValue::from_static(first));
            headers.append(CONTENT_TYPE, HeaderValue::from_static(second));
            assert_eq!(has_json_content_type(&headers), json);
        }
    }

    #[test]
    fn json_media_type_validates_syntax() {
        for raw in [
            "application/json",
            "APPLICATION/JSON; charset=utf-8",
            "application/problem+json",
            "application/vnd.fixture+json; profile=\"a;b\"",
            "\tapplication/json \t;\tcharset=utf-8 \t; profile=\"\" \t",
            "application/json; ; charset=utf-8;",
            "application/problem+JSON; profile=\"a;b\\\"c\\\\d\te\"; version=1",
        ] {
            assert!(is_json_media_type(raw.as_bytes()), "{raw:?}");
        }
        assert!(is_json_media_type(b"application/json; profile=\"\xff\""));
        for raw in [
            "text/json",
            "application/jsonp",
            "application/json+xml",
            "application/json+",
            "application/json; broken",
            "application/json; charset=",
            "application/json; charset =utf-8",
            "application/json; charset= utf-8",
            "application/json; profile=\"unterminated",
            "application/json; profile=\"trailing escape\\\"",
            "application/json; profile=\"value\"extra",
            "application/json, text/plain",
            "application /json",
            "application/json extra",
            "application/",
            "",
        ] {
            assert!(!is_json_media_type(raw.as_bytes()), "{raw:?}");
        }
    }
}
