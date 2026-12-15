#[cfg(any(test, feature = "test-utils"))]
#[doc(hidden)]
#[path = "response_egress_framing_test_support.rs"]
pub mod test_support;

use bytes::Bytes;
use std::mem;

use crate::body::{Body, BodyPayload, BodyStream};
use crate::error::suppress_overflow_retry_after;
use crate::error::{BadGatewayDecodeReason, BadGatewayReason, EdgeError, ResponseLimitReason};
use crate::http::header::{
    CONNECTION, CONTENT_LENGTH, PROXY_AUTHENTICATE, PROXY_AUTHORIZATION, TE, TRAILER,
    TRANSFER_ENCODING, UPGRADE,
};
use crate::http::{
    HeaderMap, HeaderName, HeaderValue, MAX_CONNECTION_EMPTY_MEMBERS, Method, Response, StatusCode,
};
use crate::response_headers::RequiredErrorResponseHeaders;
use futures_util::StreamExt as _;
use futures_util::stream::unfold;

/// Typed streamed-body violation used by adapter coordinators for terminal classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ResponseEgressBodyLengthError {
    #[error("response body exceeded declared content-length")]
    Exceeded,
    #[error("response body ended before declared content-length")]
    Incomplete,
}

/// Category-only response framing failure reported before platform commitment.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ResponseEgressFramingError {
    #[error("response body length does not match content-length")]
    ContentLengthMismatch,
    #[error("invalid connection response header")]
    InvalidConnectionHeader,
    #[error("invalid response content-length")]
    InvalidContentLength,
    #[error("unsupported final response status")]
    UnsupportedStatus,
    #[error("response trailers are unsupported")]
    UnsupportedTrailers,
    #[error("successful connect response requires a tunnel lifecycle")]
    UnsupportedTunnel,
}

/// Selects whether buffered wire framing is explicit or owned by the platform sender.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[doc(hidden)]
pub enum ResponseEgressFramingMode {
    /// Derive an exact length for transmitted buffered bodies after normalization.
    ExplicitBufferedLength,
    /// Preserve source framing and let a known-buffer platform send choose wire framing.
    HostAutomatic,
}

/// Canonical response head and body ready for one adapter-owned writer.
#[doc(hidden)]
pub struct PreparedResponseEgress {
    declared_length: Option<u64>,
    response: Response,
    transmits_body: bool,
}

impl PreparedResponseEgress {
    #[must_use]
    #[inline]
    pub fn declared_length(&self) -> Option<u64> {
        self.declared_length
    }

    #[must_use]
    #[inline]
    pub fn into_response(self) -> Response {
        self.response
    }

    #[must_use]
    #[inline]
    pub fn transmits_body(&self) -> bool {
        self.transmits_body
    }
}

/// Validates and normalizes response framing before an adapter commits the head.
///
/// # Errors
/// Returns a category-only framing error for invalid or conflicting field values and for a
/// buffered body whose length disagrees with an explicit `Content-Length`.
#[doc(hidden)]
#[inline]
pub fn prepare_response_egress(
    framing: ResponseEgressFramingMode,
    request_method: &Method,
    mut response: Response,
) -> Result<PreparedResponseEgress, ResponseEgressFramingError> {
    suppress_overflow_retry_after(&mut response);
    let mut declared_length = parse_content_length(response.headers())?;
    if response.status().is_informational() {
        return Err(ResponseEgressFramingError::UnsupportedStatus);
    }
    if *request_method == Method::CONNECT && response.status().is_success() {
        return Err(ResponseEgressFramingError::UnsupportedTunnel);
    }

    let suppress_body = if response.status() == StatusCode::NO_CONTENT {
        response.headers_mut().remove(CONTENT_LENGTH);
        declared_length = None;
        true
    } else if response.status() == StatusCode::RESET_CONTENT {
        if declared_length.is_some_and(|length| length != 0) {
            return Err(ResponseEgressFramingError::ContentLengthMismatch);
        }
        true
    } else {
        response.status() == StatusCode::NOT_MODIFIED || *request_method == Method::HEAD
    };

    if suppress_body {
        let mut original_body = mem::take(response.body_mut());
        let owner = original_body.take_egress_owner();
        drop(original_body);
        *response.body_mut() = Body::from_parts(BodyPayload::Once(Bytes::new()), owner);
    }

    if response.headers().contains_key(TRAILER) {
        return Err(ResponseEgressFramingError::UnsupportedTrailers);
    }
    let content_length_was_nominated = strip_connection_fields(response.headers_mut())?;
    response.headers_mut().remove(TRANSFER_ENCODING);
    if content_length_was_nominated {
        declared_length = None;
    }

    if framing == ResponseEgressFramingMode::ExplicitBufferedLength
        && !suppress_body
        && declared_length.is_none()
        && let Some(bytes) = response.body().as_bytes()
    {
        declared_length = Some(
            u64::try_from(bytes.len())
                .map_err(|_error| ResponseEgressFramingError::ContentLengthMismatch)?,
        );
    }

    if let Some(length) = declared_length {
        response.headers_mut().remove(CONTENT_LENGTH);
        let canonical = HeaderValue::from_str(&length.to_string())
            .map_err(|_error| ResponseEgressFramingError::InvalidContentLength)?;
        response.headers_mut().insert(CONTENT_LENGTH, canonical);
        if !suppress_body {
            if let Some(bytes) = response.body().as_bytes() {
                let actual = u64::try_from(bytes.len())
                    .map_err(|_error| ResponseEgressFramingError::ContentLengthMismatch)?;
                if actual != length {
                    return Err(ResponseEgressFramingError::ContentLengthMismatch);
                }
            } else {
                let body = mem::take(response.body_mut());
                let (payload, owner) = body.into_parts();
                let limited_payload = match payload {
                    BodyPayload::Stream(stream) => {
                        BodyPayload::Stream(limit_declared_stream(stream, length))
                    }
                    buffered @ BodyPayload::Once(_) => buffered,
                };
                *response.body_mut() = Body::from_parts(limited_payload, owner);
            }
        }
    }

    // Renderer nominations cannot remove metadata owned by the original framework error.
    if let Some(required) = response
        .extensions_mut()
        .remove::<RequiredErrorResponseHeaders>()
    {
        required.apply(response.headers_mut());
    }

    Ok(PreparedResponseEgress {
        declared_length,
        response,
        transmits_body: !suppress_body,
    })
}

fn limit_declared_stream(stream: BodyStream, length: u64) -> BodyStream {
    unfold(
        (Some(stream), length),
        |(optional_source, remaining)| async move {
            let mut source = optional_source?;
            match source.next().await {
                Some(Ok(bytes)) => {
                    let Ok(chunk_length) = u64::try_from(bytes.len()) else {
                        drop(source);
                        return Some((
                            Err(EdgeError::internal(ResponseEgressBodyLengthError::Exceeded)),
                            (None, remaining),
                        ));
                    };
                    let Some(next_remaining) = remaining.checked_sub(chunk_length) else {
                        drop(source);
                        return Some((
                            Err(EdgeError::internal(ResponseEgressBodyLengthError::Exceeded)),
                            (None, remaining),
                        ));
                    };
                    Some((Ok(bytes), (Some(source), next_remaining)))
                }
                Some(Err(error)) => {
                    drop(source);
                    Some((Err(error), (None, remaining)))
                }
                None if remaining == 0 => None,
                None => {
                    drop(source);
                    Some((
                        Err(EdgeError::internal(
                            ResponseEgressBodyLengthError::Incomplete,
                        )),
                        (None, remaining),
                    ))
                }
            }
        },
    )
    .boxed_local()
}

/// Returns the typed streamed-body length violation carried by an internal body error.
#[must_use]
#[doc(hidden)]
#[inline]
pub fn response_egress_body_length_error(
    error: &EdgeError,
) -> Option<ResponseEgressBodyLengthError> {
    let EdgeError::Internal { source, .. } = error else {
        return None;
    };
    source
        .downcast_ref::<ResponseEgressBodyLengthError>()
        .copied()
}

/// Returns a fixed diagnostic category for a post-commit response body source failure.
///
/// The result never includes an application/provider message and is therefore safe for adapter
/// logs after the response head has already been committed.
#[must_use]
#[doc(hidden)]
#[inline]
pub fn response_egress_source_error_category(error: &EdgeError) -> &'static str {
    if let Some(length_error) = response_egress_body_length_error(error) {
        return match length_error {
            ResponseEgressBodyLengthError::Exceeded => "declared_length_exceeded",
            ResponseEgressBodyLengthError::Incomplete => "declared_length_incomplete",
        };
    }
    match error {
        EdgeError::BadGateway { reason, .. } => match reason {
            BadGatewayReason::Decode(decode) => match decode {
                BadGatewayDecodeReason::Brotli => "bad_gateway_decode_brotli",
                BadGatewayDecodeReason::Deflate => "bad_gateway_decode_deflate",
                BadGatewayDecodeReason::Gzip => "bad_gateway_decode_gzip",
                BadGatewayDecodeReason::Json => "bad_gateway_decode_json",
            },
            BadGatewayReason::ImageOptimizerUnavailable => {
                "bad_gateway_image_optimizer_unavailable"
            }
            BadGatewayReason::Protocol => "bad_gateway_protocol",
            BadGatewayReason::Transport => "bad_gateway_transport",
            BadGatewayReason::Unreachable => "bad_gateway_unreachable",
            BadGatewayReason::Unspecified => "bad_gateway_unspecified",
        },
        EdgeError::BadRequest { .. } => "bad_request",
        EdgeError::ClientIdentity { .. } => "client_identity",
        EdgeError::ConfigOutOfDate { .. } => "config_out_of_date",
        EdgeError::GatewayTimeout { .. } => "gateway_timeout",
        EdgeError::Internal { .. } => "internal",
        EdgeError::MethodNotAllowed { .. } => "method_not_allowed",
        EdgeError::NotFound { .. } => "not_found",
        EdgeError::NotImplemented { .. } => "not_implemented",
        EdgeError::OutboundDestinationRefused => "outbound_destination_refused",
        EdgeError::PayloadTooLarge { .. } => "payload_too_large",
        EdgeError::RequestHeaderFieldsTooLarge { .. } => "request_header_fields_too_large",
        EdgeError::RequestTimeout { .. } => "request_timeout",
        EdgeError::ResponseTooLarge { reason, .. } => match reason {
            ResponseLimitReason::BrotliWindow => "response_too_large_brotli_window",
            ResponseLimitReason::BufferedBody => "response_too_large_buffered_body",
            ResponseLimitReason::DecodedBody => "response_too_large_decoded_body",
            ResponseLimitReason::DecoderMemory => "response_too_large_decoder_memory",
            ResponseLimitReason::EncodedBody => "response_too_large_encoded_body",
            ResponseLimitReason::HeaderBytes => "response_too_large_header_bytes",
            ResponseLimitReason::HeaderCount => "response_too_large_header_count",
            ResponseLimitReason::Unspecified => "response_too_large_unspecified",
        },
        EdgeError::ServiceUnavailable { .. } => "service_unavailable",
        EdgeError::StoreExtraction { .. } => "store_extraction",
        EdgeError::UriTooLong { .. } => "uri_too_long",
        EdgeError::Validation { .. } => "validation",
    }
}

fn parse_content_length(headers: &HeaderMap) -> Result<Option<u64>, ResponseEgressFramingError> {
    let mut parsed = None;
    for header_value in headers.get_all(CONTENT_LENGTH) {
        let text = header_value
            .to_str()
            .map_err(|_error| ResponseEgressFramingError::InvalidContentLength)?;
        for member in text.split(',') {
            let candidate = member.trim();
            if candidate.is_empty() || !candidate.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(ResponseEgressFramingError::InvalidContentLength);
            }
            let parsed_value = candidate
                .parse::<u64>()
                .map_err(|_error| ResponseEgressFramingError::InvalidContentLength)?;
            if parsed.is_some_and(|existing| existing != parsed_value) {
                return Err(ResponseEgressFramingError::InvalidContentLength);
            }
            parsed = Some(parsed_value);
        }
    }
    Ok(parsed)
}

fn strip_connection_fields(headers: &mut HeaderMap) -> Result<bool, ResponseEgressFramingError> {
    let mut nominated = Vec::new();
    let mut empty_members = 0_usize;
    for header_value in headers.get_all(CONNECTION) {
        let text = header_value
            .to_str()
            .map_err(|_error| ResponseEgressFramingError::InvalidConnectionHeader)?;
        for raw_token in text.split(',') {
            let token = raw_token.trim_matches([' ', '\t']);
            if token.is_empty() {
                empty_members = empty_members.saturating_add(1);
                if empty_members > MAX_CONNECTION_EMPTY_MEMBERS {
                    return Err(ResponseEgressFramingError::InvalidConnectionHeader);
                }
                continue;
            }
            let name = HeaderName::from_bytes(token.as_bytes())
                .map_err(|_error| ResponseEgressFramingError::InvalidConnectionHeader)?;
            nominated.push(name);
        }
    }
    let content_length_was_nominated = nominated.contains(&CONTENT_LENGTH);
    for name in nominated {
        headers.remove(name);
    }
    for name in [
        CONNECTION,
        PROXY_AUTHENTICATE,
        PROXY_AUTHORIZATION,
        TE,
        TRAILER,
        TRANSFER_ENCODING,
        UPGRADE,
    ] {
        headers.remove(name);
    }
    headers.remove("keep-alive");
    headers.remove("proxy-connection");
    headers.remove("http2-settings");
    Ok(content_length_was_nominated)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::task::Poll;

    use bytes::Bytes;
    use futures::executor::block_on;
    use futures_util::StreamExt as _;
    use futures_util::stream::{self, poll_fn};

    use crate::body::{Body, BodyPayload};
    use crate::error::{BadGatewayDecodeReason, BadGatewayReason, EdgeError};
    use crate::http::header::{CONTENT_LENGTH, TRANSFER_ENCODING};
    use crate::http::{HeaderMap, HeaderValue, Method, Response, StatusCode, response_builder};
    use crate::outbound::OutboundScopeOwner;
    use crate::response::IntoResponse as _;

    use super::{
        ResponseEgressBodyLengthError, ResponseEgressFramingError, ResponseEgressFramingMode,
        prepare_response_egress, response_egress_body_length_error,
        response_egress_source_error_category,
    };

    struct DropSignal(Rc<Cell<usize>>);

    #[expect(
        clippy::missing_trait_methods,
        reason = "`Drop::pin_drop` is unstable (`pin_ergonomics`) and conflicts with `drop`"
    )]
    impl Drop for DropSignal {
        fn drop(&mut self) {
            self.0.set(self.0.get().saturating_add(1));
        }
    }

    #[test]
    fn connection_empty_members_are_ignored_with_a_bounded_total() {
        for (value, valid) in [
            ("close,", true),
            (", close", true),
            ("close, , x-private", true),
            ("bad name", false),
            ("\u{a0}x-private", false),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert("connection", HeaderValue::from_str(value).unwrap());
            headers.insert("x-private", HeaderValue::from_static("removed"));
            assert_eq!(super::strip_connection_fields(&mut headers).is_ok(), valid);
            if valid && value.contains("x-private") {
                assert!(!headers.contains_key("x-private"));
            }
        }
        for empties in [32, 33] {
            let mut headers = HeaderMap::new();
            headers.insert(
                "connection",
                HeaderValue::from_str(&",".repeat(empties - 1)).unwrap(),
            );
            let mut response = Response::new(Body::empty());
            *response.headers_mut() = headers.clone();
            assert_eq!(
                prepare_response_egress(
                    ResponseEgressFramingMode::ExplicitBufferedLength,
                    &Method::GET,
                    response
                )
                .is_ok(),
                empties == 32
            );
            assert_eq!(
                super::strip_connection_fields(&mut headers).is_ok(),
                empties == 32
            );
        }
    }

    #[test]
    fn http2_settings_are_removed_before_response_conversion() {
        let mut headers = HeaderMap::new();
        headers.insert("http2-settings", HeaderValue::from_static("settings"));
        super::strip_connection_fields(&mut headers).unwrap();
        assert!(!headers.contains_key("http2-settings"));
    }

    #[test]
    fn framing_transforms_preserve_exact_egress_owner() {
        for (streamed, suppressed) in [(false, false), (true, false), (true, true)] {
            let owner = OutboundScopeOwner::response_body();
            let scope = owner.scope();
            let bytes = Bytes::from(vec![b'x'; 4]);
            let original_pointer = bytes.as_ptr();
            let body = if streamed {
                Body::from_stream(stream::iter([Ok(bytes)]))
            } else {
                Body::from(bytes)
            };
            let mut response = owner.attach(Response::new(body)).expect("attach");
            response
                .headers_mut()
                .insert(CONTENT_LENGTH, HeaderValue::from_static("4"));
            let method = if suppressed {
                Method::HEAD
            } else {
                Method::GET
            };
            let normalized_response = prepare_response_egress(
                ResponseEgressFramingMode::ExplicitBufferedLength,
                &method,
                response,
            )
            .expect("normalize")
            .into_response();
            assert_eq!(
                normalized_response
                    .headers()
                    .get(CONTENT_LENGTH)
                    .expect("exact length"),
                "4"
            );
            scope
                .check()
                .expect("framing never closes response ownership");
            let (payload, retained_owner) = normalized_response.into_body().into_parts();
            assert!(retained_owner.is_some());
            match payload {
                BodyPayload::Once(retained_bytes) => {
                    assert!(!streamed || suppressed);
                    if suppressed {
                        assert!(retained_bytes.is_empty());
                    } else {
                        assert_eq!(retained_bytes.as_ptr(), original_pointer);
                    }
                }
                BodyPayload::Stream(mut source) => {
                    assert!(streamed && !suppressed);
                    assert_eq!(
                        block_on(source.next())
                            .expect("chunk")
                            .expect("bytes")
                            .len(),
                        4
                    );
                    assert!(block_on(source.next()).is_none());
                }
            }
            scope
                .check()
                .expect("stream EOF does not drop the separate owner");
            drop(retained_owner);
            assert!(scope.check().is_err());
        }
    }

    #[test]
    fn buffered_framing_respects_suppression_and_host_transform() {
        for bytes in [Bytes::from_static(b"abcdef"), Bytes::new()] {
            let length = bytes.len().to_string();
            let response = response_builder()
                .body(Body::from_bytes(bytes))
                .expect("response");
            let prepared = prepare_response_egress(
                ResponseEgressFramingMode::ExplicitBufferedLength,
                &Method::GET,
                response,
            )
            .expect("buffered response");
            assert!(prepared.transmits_body());
            assert_eq!(
                prepared.declared_length().map(|value| value.to_string()),
                Some(length.clone())
            );
            let converted = prepared.into_response();
            assert_eq!(
                converted
                    .headers()
                    .get(CONTENT_LENGTH)
                    .expect("derived length"),
                length.as_str()
            );
            assert!(!converted.headers().contains_key(TRANSFER_ENCODING));
        }

        for (method, status) in [
            (Method::HEAD, StatusCode::OK),
            (Method::GET, StatusCode::NO_CONTENT),
            (Method::GET, StatusCode::RESET_CONTENT),
            (Method::GET, StatusCode::NOT_MODIFIED),
        ] {
            let response = response_builder()
                .status(status)
                .body(Body::from("abcdef"))
                .expect("bodyless response");
            let prepared = prepare_response_egress(
                ResponseEgressFramingMode::ExplicitBufferedLength,
                &method,
                response,
            )
            .expect("suppressed body");
            assert!(!prepared.transmits_body());
            assert!(
                !prepared
                    .into_response()
                    .headers()
                    .contains_key(CONTENT_LENGTH)
            );
        }

        let stream = poll_fn(|_| Poll::Pending::<Option<Result<Bytes, EdgeError>>>);
        let streamed_response = response_builder()
            .body(Body::from_stream(stream))
            .expect("stream response");
        let prepared_stream = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            streamed_response,
        )
        .expect("stream remains lazy");
        assert_eq!(prepared_stream.declared_length(), None);

        let transformed_response = response_builder()
            .header("x-compress-hint", "on")
            .header(CONTENT_LENGTH, "6")
            .body(Body::from("abcdef"))
            .expect("host-transform source");
        let prepared_transform = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            transformed_response,
        )
        .expect("validated source length");
        assert_eq!(prepared_transform.declared_length(), Some(6));
        assert_eq!(
            prepared_transform
                .into_response()
                .headers()
                .get(CONTENT_LENGTH)
                .expect("source length"),
            "6"
        );
    }

    #[test]
    fn overflow_retry_suppression_survives_header_reinsertion_but_not_status_guessing() {
        for origin in [
            crate::RequestBodyOverflowOrigin::Inbound,
            crate::RequestBodyOverflowOrigin::OutboundUpload,
        ] {
            let mut response = EdgeError::payload_too_large(origin)
                .into_response()
                .expect("response");
            response
                .headers_mut()
                .append("retry-after", HeaderValue::from_static("120"));
            response
                .headers_mut()
                .append("retry-after", HeaderValue::from_static("240"));
            let prepared = prepare_response_egress(
                ResponseEgressFramingMode::ExplicitBufferedLength,
                &Method::POST,
                response,
            )
            .expect("prepared")
            .into_response();
            assert_eq!(prepared.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert!(!prepared.headers().contains_key("retry-after"));
        }
        let upstream = response_builder()
            .status(StatusCode::PAYLOAD_TOO_LARGE)
            .header("retry-after", "120")
            .body(Body::empty())
            .expect("upstream response");
        let prepared_upstream = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::POST,
            upstream,
        )
        .expect("prepared")
        .into_response();
        assert_eq!(
            prepared_upstream
                .headers()
                .get("retry-after")
                .expect("upstream retry"),
            "120"
        );
        let config = EdgeError::config_out_of_date("stale", "field")
            .into_response()
            .expect("config response");
        let prepared_config = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::POST,
            config,
        )
        .expect("prepared")
        .into_response();
        assert_eq!(
            prepared_config
                .headers()
                .get("retry-after")
                .expect("config retry"),
            "60"
        );
    }

    fn tracked_body(source_items: Vec<Result<Bytes, EdgeError>>, drops: &Rc<Cell<usize>>) -> Body {
        let signal = DropSignal(Rc::clone(drops));
        let mut pending_items = VecDeque::from(source_items);
        Body::from_stream(poll_fn(move |_context| {
            let _keep_signal_alive = &signal;
            Poll::Ready(pending_items.pop_front())
        }))
    }

    fn prepare_error(
        method: &Method,
        response: Response,
        failure_message: &str,
    ) -> ResponseEgressFramingError {
        let Err(error) = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            method,
            response,
        ) else {
            panic!("{failure_message}");
        };
        error
    }

    #[test]
    fn normalizes_duplicate_content_length_and_strips_connection_fields() {
        let source_response = response_builder()
            .status(StatusCode::OK)
            .header("content-length", "5, 5")
            .header("content-length", "5")
            .header("connection", "x-private, keep-alive")
            .header("x-private", "secret")
            .header("keep-alive", "timeout=5")
            .body(Body::from("hello"))
            .expect("response");

        let prepared = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            source_response,
        )
        .expect("prepared response");
        assert!(prepared.transmits_body());
        assert_eq!(prepared.declared_length(), Some(5));
        let converted_response = prepared.into_response();
        assert_eq!(
            converted_response
                .headers()
                .get("content-length")
                .expect("length"),
            "5"
        );
        assert!(!converted_response.headers().contains_key("connection"));
        assert!(!converted_response.headers().contains_key("x-private"));
        assert!(!converted_response.headers().contains_key("keep-alive"));
    }

    #[test]
    fn connection_nominated_content_length_is_not_reused_for_framing() {
        for framing in [
            ResponseEgressFramingMode::ExplicitBufferedLength,
            ResponseEgressFramingMode::HostAutomatic,
        ] {
            let source_response = response_builder()
                .header("connection", "content-length")
                .header("content-length", "999")
                .body(Body::from("hello"))
                .expect("response");
            let prepared = prepare_response_egress(framing, &Method::GET, source_response)
                .expect("prepared response");
            if framing == ResponseEgressFramingMode::ExplicitBufferedLength {
                assert_eq!(prepared.declared_length(), Some(5));
                assert_eq!(prepared.into_response().headers()[CONTENT_LENGTH], "5");
            } else {
                assert_eq!(prepared.declared_length(), None);
                assert!(
                    !prepared
                        .into_response()
                        .headers()
                        .contains_key(CONTENT_LENGTH)
                );
            }
        }
        let response = response_builder()
            .header("content-length", "999")
            .body(Body::from("hello"))
            .expect("response");
        assert_eq!(
            prepare_response_egress(
                ResponseEgressFramingMode::ExplicitBufferedLength,
                &Method::GET,
                response
            )
            .err(),
            Some(ResponseEgressFramingError::ContentLengthMismatch)
        );
    }

    #[test]
    fn host_automatic_preserves_suppression_and_does_not_derive_wire_length() {
        for status in [
            StatusCode::OK,
            StatusCode::NO_CONTENT,
            StatusCode::RESET_CONTENT,
            StatusCode::NOT_MODIFIED,
        ] {
            let response = response_builder()
                .status(status)
                .body(Body::from("abcdef"))
                .expect("response");
            let prepared = prepare_response_egress(
                ResponseEgressFramingMode::HostAutomatic,
                &Method::HEAD,
                response,
            )
            .expect("prepared");
            assert!(!prepared.transmits_body());
            assert_eq!(prepared.declared_length(), None);
            assert_eq!(
                prepared.into_response().body().as_bytes(),
                Some(b"".as_slice())
            );
        }
        let response = response_builder()
            .header("x-compress-hint", "on")
            .body(Body::from("abcdef"))
            .expect("response");
        let prepared = prepare_response_egress(
            ResponseEgressFramingMode::HostAutomatic,
            &Method::GET,
            response,
        )
        .expect("host-owned framing");
        assert!(prepared.transmits_body());
        assert_eq!(prepared.declared_length(), None);
        assert!(
            !prepared
                .into_response()
                .headers()
                .contains_key(CONTENT_LENGTH)
        );
    }

    #[test]
    fn strips_every_hop_by_hop_field_across_connection_lines() {
        let source_response = response_builder()
            .status(StatusCode::OK)
            .header("connection", "x-first")
            .header("connection", "x-second, upgrade")
            .header("x-first", "private")
            .header("x-second", "private")
            .header("keep-alive", "timeout=5")
            .header("proxy-authenticate", "challenge")
            .header("proxy-authorization", "credential")
            .header("proxy-connection", "keep-alive")
            .header("te", "trailers")
            .header("transfer-encoding", "chunked")
            .header("upgrade", "websocket")
            .body(Body::from("body"))
            .expect("response");

        let converted_response = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            source_response,
        )
        .expect("prepared response")
        .into_response();
        for name in [
            "connection",
            "x-first",
            "x-second",
            "keep-alive",
            "proxy-authenticate",
            "proxy-authorization",
            "proxy-connection",
            "te",
            "transfer-encoding",
            "upgrade",
        ] {
            assert!(
                !converted_response.headers().contains_key(name),
                "retained {name}"
            );
        }
    }

    #[test]
    fn accepts_whitespace_and_rejects_buffered_length_mismatch() {
        let spaced = response_builder()
            .status(StatusCode::OK)
            .header("content-length", " 5 , 5 ")
            .body(Body::from("hello"))
            .expect("response");
        assert_eq!(
            prepare_response_egress(
                ResponseEgressFramingMode::ExplicitBufferedLength,
                &Method::GET,
                spaced
            )
            .expect("whitespace is valid")
            .declared_length(),
            Some(5)
        );

        let mismatch = response_builder()
            .status(StatusCode::OK)
            .header("content-length", "4")
            .body(Body::from("hello"))
            .expect("response");
        let error = prepare_error(
            &Method::GET,
            mismatch,
            "buffered mismatch must fail before commit",
        );
        assert_eq!(error, ResponseEgressFramingError::ContentLengthMismatch);
    }

    #[test]
    fn exact_declared_stream_reaches_clean_eof() {
        let response = response_builder()
            .status(StatusCode::OK)
            .header("content-length", "4")
            .body(Body::from_stream(stream::iter([
                Ok(Bytes::from_static(b"ab")),
                Ok(Bytes::from_static(b"cd")),
            ])))
            .expect("response");
        let mut body = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            response,
        )
        .expect("prepared response")
        .into_response()
        .into_body()
        .into_stream()
        .expect("stream");

        block_on(async {
            assert_eq!(body.next().await.expect("first").expect("chunk"), "ab");
            assert_eq!(body.next().await.expect("second").expect("chunk"), "cd");
            assert!(body.next().await.is_none());
        });
    }

    #[test]
    fn head_suppression_releases_stream_without_polling_and_preserves_length() {
        struct DropSignal(Rc<Cell<usize>>);

        #[expect(
            clippy::missing_trait_methods,
            reason = "`Drop::pin_drop` is unstable (`pin_ergonomics`) and conflicts with `drop`"
        )]
        impl Drop for DropSignal {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }

        let polls = Rc::new(Cell::new(0_usize));
        let drops = Rc::new(Cell::new(0_usize));
        let observed_polls = Rc::clone(&polls);
        let signal = DropSignal(Rc::clone(&drops));
        let body = Body::from_stream(poll_fn(move |_| {
            let _keep_signal_alive = &signal;
            observed_polls.set(observed_polls.get() + 1_usize);
            Poll::Ready(Some(Ok(Bytes::from_static(b"body"))))
        }));
        let response = response_builder()
            .status(StatusCode::OK)
            .header("content-length", "99")
            .body(body)
            .expect("response");

        let prepared = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::HEAD,
            response,
        )
        .expect("prepared response");

        assert!(!prepared.transmits_body());
        assert_eq!(prepared.declared_length(), Some(99));
        assert_eq!(polls.get(), 0_usize);
        assert_eq!(drops.get(), 1_usize);
        assert_eq!(
            prepared
                .into_response()
                .body()
                .as_bytes()
                .expect("suppressed body"),
            b""
        );
    }

    #[test]
    fn declared_stream_length_rejects_overrun_and_early_eof() {
        let overrun = response_builder()
            .status(StatusCode::OK)
            .header("content-length", "3")
            .body(Body::from_stream(stream::iter([
                Ok(Bytes::from_static(b"ab")),
                Ok(Bytes::from_static(b"cd")),
            ])))
            .expect("response");
        let mut overrun_stream = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            overrun,
        )
        .expect("prepared response")
        .into_response()
        .into_body()
        .into_stream()
        .expect("stream body");
        block_on(async {
            assert_eq!(
                overrun_stream
                    .next()
                    .await
                    .expect("first item")
                    .expect("first chunk"),
                Bytes::from_static(b"ab")
            );
            let error = overrun_stream
                .next()
                .await
                .expect("overrun item")
                .expect_err("overrun error");
            assert_eq!(
                response_egress_body_length_error(&error),
                Some(ResponseEgressBodyLengthError::Exceeded)
            );
            assert!(overrun_stream.next().await.is_none());
        });

        let early_eof = response_builder()
            .status(StatusCode::OK)
            .header("content-length", "3")
            .body(Body::from_stream(stream::iter([Ok(Bytes::from_static(
                b"ab",
            ))])))
            .expect("response");
        let mut early_eof_stream = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            early_eof,
        )
        .expect("prepared response")
        .into_response()
        .into_body()
        .into_stream()
        .expect("stream body");
        block_on(async {
            assert_eq!(
                early_eof_stream
                    .next()
                    .await
                    .expect("chunk")
                    .expect("valid first chunk"),
                Bytes::from_static(b"ab")
            );
            let error = early_eof_stream
                .next()
                .await
                .expect("early EOF item")
                .expect_err("early EOF error");
            assert_eq!(
                response_egress_body_length_error(&error),
                Some(ResponseEgressBodyLengthError::Incomplete)
            );
            assert!(early_eof_stream.next().await.is_none());
        });
    }

    #[test]
    fn terminal_stream_error_releases_source_before_yield() {
        let overrun_drops = Rc::new(Cell::new(0_usize));
        let overrun = response_builder()
            .status(StatusCode::OK)
            .header("content-length", "1")
            .body(tracked_body(
                vec![Ok(Bytes::from_static(b"over"))],
                &overrun_drops,
            ))
            .expect("response");
        let mut overrun_stream = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            overrun,
        )
        .expect("prepared response")
        .into_response()
        .into_body()
        .into_stream()
        .expect("stream body");
        block_on(overrun_stream.next())
            .expect("overrun result")
            .expect_err("overrun error");
        assert_eq!(overrun_drops.get(), 1_usize);

        let source_drops = Rc::new(Cell::new(0_usize));
        let source_error = response_builder()
            .status(StatusCode::OK)
            .header("content-length", "1")
            .body(tracked_body(
                vec![Err(EdgeError::bad_gateway("source failed"))],
                &source_drops,
            ))
            .expect("response");
        let mut source_stream = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            source_error,
        )
        .expect("prepared response")
        .into_response()
        .into_body()
        .into_stream()
        .expect("stream body");
        block_on(source_stream.next())
            .expect("source result")
            .expect_err("source error");
        assert_eq!(source_drops.get(), 1_usize);

        let eof_drops = Rc::new(Cell::new(0_usize));
        let early_eof = response_builder()
            .status(StatusCode::OK)
            .header("content-length", "1")
            .body(tracked_body(Vec::new(), &eof_drops))
            .expect("response");
        let mut eof_stream = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            early_eof,
        )
        .expect("prepared response")
        .into_response()
        .into_body()
        .into_stream()
        .expect("stream body");
        block_on(eof_stream.next())
            .expect("early EOF result")
            .expect_err("early EOF error");
        assert_eq!(eof_drops.get(), 1_usize);
    }

    #[test]
    fn rejects_application_trailer_declaration_before_commit() {
        let response = response_builder()
            .status(StatusCode::OK)
            .header("trailer", "x-checksum")
            .body(Body::from("body"))
            .expect("response");

        let error = prepare_error(&Method::GET, response, "trailers must be rejected");
        assert_eq!(
            error,
            super::ResponseEgressFramingError::UnsupportedTrailers
        );
    }

    #[test]
    fn rejects_every_invalid_content_length_shape_before_suppression() {
        for value in ["", "+1", "-1", "1a", "1,,1", "1, 2", "18446744073709551616"] {
            let response = response_builder()
                .status(StatusCode::NO_CONTENT)
                .header("content-length", value)
                .body(Body::empty())
                .expect("response");
            let error = prepare_error(
                &Method::GET,
                response,
                "invalid content-length was accepted",
            );
            assert_eq!(error, ResponseEgressFramingError::InvalidContentLength);
        }
    }

    #[test]
    fn applies_status_suppression_before_method_suppression() {
        let no_content = response_builder()
            .status(StatusCode::NO_CONTENT)
            .header("content-length", "9")
            .body(Body::from("ignored"))
            .expect("response");
        let no_content_prepared = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::HEAD,
            no_content,
        )
        .expect("204 response");
        assert!(!no_content_prepared.transmits_body());
        assert_eq!(no_content_prepared.declared_length(), None);
        assert!(
            !no_content_prepared
                .into_response()
                .headers()
                .contains_key("content-length")
        );

        let reset_content = response_builder()
            .status(StatusCode::RESET_CONTENT)
            .header("content-length", "1")
            .body(Body::empty())
            .expect("response");
        let reset_error = prepare_error(
            &Method::GET,
            reset_content,
            "205 with nonzero length must fail",
        );
        assert_eq!(
            reset_error,
            ResponseEgressFramingError::ContentLengthMismatch
        );

        let not_modified = response_builder()
            .status(StatusCode::NOT_MODIFIED)
            .header("content-length", "9")
            .body(Body::from("ignored"))
            .expect("response");
        let not_modified_prepared = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            not_modified,
        )
        .expect("304 response");
        assert!(!not_modified_prepared.transmits_body());
        assert_eq!(not_modified_prepared.declared_length(), Some(9));

        let zero_reset_content = response_builder()
            .status(StatusCode::RESET_CONTENT)
            .header("content-length", "0")
            .body(Body::empty())
            .expect("response");
        let zero_reset_prepared = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            zero_reset_content,
        )
        .expect("zero-length 205");
        assert!(!zero_reset_prepared.transmits_body());
        assert_eq!(zero_reset_prepared.declared_length(), Some(0));

        let nominated_nonzero = response_builder()
            .status(StatusCode::RESET_CONTENT)
            .header("connection", "content-length")
            .header("content-length", "1")
            .body(Body::empty())
            .expect("response");
        let nominated_error = prepare_error(
            &Method::GET,
            nominated_nonzero,
            "205 validation must precede connection nomination stripping",
        );
        assert_eq!(
            nominated_error,
            ResponseEgressFramingError::ContentLengthMismatch
        );
    }

    #[test]
    fn rejects_tunnel_and_informational_responses_and_removes_transfer_encoding() {
        for status in [StatusCode::CONTINUE, StatusCode::SWITCHING_PROTOCOLS] {
            let informational = response_builder()
                .status(status)
                .body(Body::empty())
                .expect("response");
            let informational_error = prepare_error(
                &Method::GET,
                informational,
                "final informational response must fail",
            );
            assert_eq!(
                informational_error,
                ResponseEgressFramingError::UnsupportedStatus
            );
        }

        let tunnel = response_builder()
            .status(StatusCode::OK)
            .body(Body::empty())
            .expect("response");
        let tunnel_error = prepare_error(&Method::CONNECT, tunnel, "successful CONNECT must fail");
        assert_eq!(tunnel_error, ResponseEgressFramingError::UnsupportedTunnel);

        let transfer_encoded = response_builder()
            .status(StatusCode::OK)
            .header("transfer-encoding", "chunked")
            .body(Body::from("body"))
            .expect("response");
        let transfer_response = prepare_response_egress(
            ResponseEgressFramingMode::ExplicitBufferedLength,
            &Method::GET,
            transfer_encoded,
        )
        .expect("response")
        .into_response();
        assert!(
            !transfer_response
                .headers()
                .contains_key("transfer-encoding")
        );

        let informational_with_bad_connection = response_builder()
            .status(StatusCode::CONTINUE)
            .header("connection", "not a valid field name")
            .header("trailer", "x-checksum")
            .body(Body::empty())
            .expect("response");
        let informational_precedence_error = prepare_error(
            &Method::GET,
            informational_with_bad_connection,
            "status rejection must win",
        );
        assert_eq!(
            informational_precedence_error,
            ResponseEgressFramingError::UnsupportedStatus
        );

        let tunnel_with_trailer = response_builder()
            .status(StatusCode::OK)
            .header("trailer", "x-checksum")
            .body(Body::empty())
            .expect("response");
        let tunnel_precedence_error = prepare_error(
            &Method::CONNECT,
            tunnel_with_trailer,
            "tunnel rejection must win",
        );
        assert_eq!(
            tunnel_precedence_error,
            ResponseEgressFramingError::UnsupportedTunnel
        );
    }

    #[test]
    fn source_error_diagnostics_are_typed_and_never_include_private_messages() {
        let cases = [
            (
                EdgeError::internal(ResponseEgressBodyLengthError::Exceeded),
                "declared_length_exceeded",
            ),
            (
                EdgeError::bad_gateway_with_reason(
                    "private token=secret",
                    BadGatewayReason::Decode(BadGatewayDecodeReason::Brotli),
                ),
                "bad_gateway_decode_brotli",
            ),
            (
                EdgeError::bad_gateway_with_reason(
                    "private token=secret",
                    BadGatewayReason::Decode(BadGatewayDecodeReason::Deflate),
                ),
                "bad_gateway_decode_deflate",
            ),
            (
                EdgeError::internal(anyhow::anyhow!("private token=secret")),
                "internal",
            ),
        ];

        for (error, expected) in cases {
            let category = response_egress_source_error_category(&error);
            assert_eq!(category, expected);
            assert!(!category.contains("private"));
            assert!(!category.contains("secret"));
        }
    }
}
