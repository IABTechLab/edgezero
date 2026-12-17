//! Fixed local ingress probes; no unrestricted request echo endpoint.

#[cfg(test)]
mod tests {
    use super::{Probe, RouterService};
    use edgezero_core::body::Body;
    use edgezero_core::http::{StatusCode, request_builder};
    use serde_json::json;
    use std::future::Future as _;
    use std::pin::pin;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::task::{Context, Poll, Waker};

    #[test]
    fn framing_probes_reject_any_nonempty_body_before_reading_metadata() {
        for case in ["te-cl", "chunked"] {
            let request = request_builder()
                .header("x-fixture", case)
                .body(Body::from("x"))
                .expect("fixed request");
            let probe = Probe {
                ordinary_calls: Arc::new(AtomicUsize::new(0)),
            };
            let router = RouterService::builder().pre_dispatch_hook(probe).build();
            let mut future = pin!(router.oneshot(request));
            let Poll::Ready(Ok(response)) = future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
            else {
                panic!("framing probe must reject the buffered body immediately");
            };
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
            let payload: serde_json::Value = serde_json::from_slice(
                response.body().as_bytes().expect("buffered error response"),
            )
            .expect("error response JSON");
            assert_eq!(
                payload,
                json!({
                    "error": {
                        "status": 413,
                        "kind": "payload_too_large",
                        "message": "request body too large",
                    },
                })
            );
        }
    }
}

#[cfg(feature = "cloudflare")]
mod cloudflare;
#[cfg(feature = "spin")]
mod spin;

use async_trait::async_trait;
use edgezero_core::app::Hooks;
use edgezero_core::body::Body;
use edgezero_core::client_info::{Capture, UnavailableReason};
use edgezero_core::context::RequestContext;
use edgezero_core::error::EdgeError;
use edgezero_core::geo::{GeoOutcome, GeoStatus, GeoUnavailableReason, SubdivisionCode};
use edgezero_core::http::{Response, response_builder};
use edgezero_core::ingress::{CapturedTarget, Preservation, RequestIngress};
use edgezero_core::ja4::{CapturedJa4, Ja4Unavailable};
use edgezero_core::manifest::{BakedManifest, Manifest};
use edgezero_core::middleware::{Middleware, Next};
use edgezero_core::router::{PreDispatchHook, RouterService};
use edgezero_core::{PreDispatchRequest, action};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Store-free fixture entry hooks.
pub struct Fixture;

/// The original native client fact carried through conversion.
#[cfg(feature = "fastly")]
#[derive(Clone)]
pub struct NativeClient(pub Option<std::net::IpAddr>);

impl Hooks for Fixture {
    /// Spin declares direct ingress so its `spoof` case proves the last-field rule.
    fn manifest() -> BakedManifest {
        Manifest::from_baked_json(
            r#"{"adapters":{"spin":{"client_info":{"direct_ingress":true}}}}"#,
        )
    }

    fn owns_logging() -> bool {
        true
    }
    fn routes() -> Result<RouterService, EdgeError> {
        let ordinary_calls = Arc::new(AtomicUsize::new(0));
        Ok(RouterService::builder()
            .pre_dispatch_hook_arc(Arc::new(Probe {
                ordinary_calls: Arc::clone(&ordinary_calls),
            }))
            .middleware(CountOrdinary(ordinary_calls))
            .get("/ordinary", ordinary)
            .get("/geo", geo)
            .build())
    }
}

struct CountOrdinary(Arc<AtomicUsize>);
struct Probe {
    ordinary_calls: Arc<AtomicUsize>,
}

#[async_trait(?Send)]
impl Middleware for CountOrdinary {
    async fn handle(&self, ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        next.run(ctx).await
    }
}

#[action]
async fn ordinary() -> &'static str {
    r#"{"ordinary":true}"#
}

/// The framework geo outcome as fixed labels and validated ISO codes, never request values.
async fn geo(ctx: RequestContext) -> Result<Response, EdgeError> {
    let verdict = match ctx.geo() {
        GeoOutcome::NoSelection => json!({"status": "no_selection"}),
        GeoOutcome::Selected { provider, status } => {
            let (label, location) = match status {
                GeoStatus::Located { location, .. } => ("located", Some(location)),
                GeoStatus::Unavailable(GeoUnavailableReason::MissingMetadata) => ("missing", None),
                GeoStatus::Unavailable(_) => ("unavailable", None),
                GeoStatus::Error(_) => ("error", None),
            };
            json!({
                "provider": provider.as_str(),
                "status": label,
                "country": location.map(|location| location.country().as_str()),
                "subdivision": location
                    .and_then(|location| location.subdivision())
                    .map(SubdivisionCode::as_str),
            })
        }
    };
    response_builder()
        .header("content-type", "application/json")
        .body(Body::text(verdict.to_string()))
        .map_err(EdgeError::internal)
}

#[async_trait(?Send)]
impl PreDispatchHook for Probe {
    async fn handle(
        &self,
        request: &mut PreDispatchRequest,
    ) -> Result<Option<Response>, EdgeError> {
        // These fixed framing probes carry only the empty chunk terminator. Finish that
        // body explicitly so Wrangler's proxy does not reuse a cancelled upstream read.
        if request
            .headers()
            .get("x-fixture")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|case| matches!(case, "te-cl" | "chunked"))
        {
            request.body_bytes(0).await?;
        }
        let case = request
            .headers()
            .get("x-fixture")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("ready");
        if matches!(case, "continue" | "geo") {
            return Ok(None);
        }
        let expected_target = match case {
            "dot" => "/reserved/../ordinary",
            "encoded-dot" => "/reserved/%2e%2e/ordinary",
            "slashes" => "/reserved//%2F?q=a%2Fb",
            "absolute" => "/reserved?fixed=1",
            _ => "/reserved",
        };
        let ingress = request
            .extensions()
            .get::<RequestIngress>()
            .ok_or_else(|| EdgeError::bad_request("missing ingress fixture metadata"))?;
        let (available, matches_original, matches_runtime) = match ingress.target() {
            CapturedTarget::Complete(target) => {
                let original = target.value() == expected_target
                    || target.value() == format!("http://example.com{expected_target}");
                (true, original, target.value() == *request.uri())
            }
            CapturedTarget::Unavailable(_) => (false, false, false),
        };
        let cookies: Vec<_> = request
            .headers()
            .get_all("cookie")
            .iter()
            .map(|value| value.as_bytes())
            .collect();
        let cookie_octets = cookies == [b"a=\xff".as_slice()];
        let same_name_order = cookies == [b"a=1".as_slice(), b"b=2".as_slice()];
        let cookie_name = "cookie".parse().map_err(EdgeError::internal)?;
        let fidelity = ingress.header_fidelity(&cookie_name);
        // A fixed state label only; the fingerprint itself is never echoed.
        let ja4_state = match ingress.ja4() {
            None => "none",
            Some(CapturedJa4::Captured { .. }) => "captured",
            Some(CapturedJa4::Unavailable(Ja4Unavailable::Missing)) => "missing",
            Some(CapturedJa4::Unavailable(Ja4Unavailable::Malformed)) => "malformed",
            Some(CapturedJa4::Unavailable(Ja4Unavailable::NotExposed)) => "not_exposed",
            Some(CapturedJa4::Unavailable(_)) => "other",
        };
        #[cfg(feature = "fastly")]
        let native_client_preserved =
            request
                .extensions()
                .get::<NativeClient>()
                .is_some_and(|native| {
                    native.0.is_some()
                        && request
                            .extensions()
                            .get::<edgezero_adapter_fastly::context::FastlyRequestContext>()
                            .is_some_and(|context| context.client_ip == native.0)
                });
        #[cfg(not(feature = "fastly"))]
        let native_client_preserved = None::<bool>;
        let verdict = json!({
            "hook": true,
            "native_client_preserved": native_client_preserved,
            "ordinary": self.ordinary_calls.load(Ordering::SeqCst) != 0,
            "extension_method": request.method().as_str() == "EXAMPLE-METHOD",
            "cookie_octets": cookie_octets,
            "cookie_utf8": cookies == [b"a=\xc3\xa9".as_slice()],
            "cookie_latin1": cookies == [b"a=\xe9".as_slice()],
            "cookie_unicode": cookies == [b"a=\xc4\x80".as_slice()],
            "cookie_replacement": cookies == [b"a=\xef\xbf\xbd".as_slice()],
            "cookie_repeat_comma_joined": cookies == [b"a=1, b=2".as_slice()],
            "cookie_repeat_semicolon_joined": cookies == [b"a=1; b=2".as_slice()],
            "cookie_compound_original": cookies == [b"diagnostics=1".as_slice(), b"a=\xff".as_slice()],
            "cookie_compound_runtime_utf8": cookies == [b"diagnostics=1".as_slice(), b"a=\xef\xbf\xbd".as_slice()],
            "cookie_compound_comma_joined": cookies == [b"diagnostics=1, a=\xef\xbf\xbd".as_slice()],
            "cookie_count": cookies.len(),
            "same_name_order": same_name_order,
            "origin_count": request.headers().get_all("origin").iter().count(),
            "control_count": request.headers().get_all("x-control").iter().count(),
            "content_length_count": request.headers().get_all("content-length").iter().count(),
            "transfer_encoding_count": request.headers().get_all("transfer-encoding").iter().count(),
            "transfer_encoding_chunked": request.headers().get("transfer-encoding").is_some_and(|value| value.as_bytes() == b"chunked"),
            "target_available": available,
            "target_matches_original": matches_original,
            "target_matches_runtime": matches_runtime,
            "origin_available": ingress.origin().is_some(),
            "origin_matches_expected": ingress.origin().is_some_and(|origin| origin.scheme() == "http" && origin.authority() == "example.com"),
            "spoofed_origin_ignored": ingress.origin().is_none_or(|origin| !origin.authority().contains("spoof")),
            "global_order_unavailable": fidelity.global_field_order() == Preservation::Unavailable,
            "ja4_state": ja4_state,
            "client_state": client_state(request),
        });
        Ok(Some(
            response_builder()
                .header("content-type", "application/json")
                .body(Body::text(verdict.to_string()))
                .map_err(EdgeError::internal)?,
        ))
    }
}

/// A fixed client-address label. The address itself is never echoed: loopback is the
/// local runtime's own peer, `192.0.2.1` is the `spoof` case's forged value.
fn client_state(request: &PreDispatchRequest) -> &'static str {
    let Some(info) = request.client_info() else {
        return "none";
    };
    match info.effective_client() {
        Capture::Captured(address) if address.ip().is_loopback() => "runtime",
        Capture::Captured(address) if address.ip().to_string() == "192.0.2.1" => "spoofed",
        Capture::Captured(_) => "captured",
        Capture::Unavailable(UnavailableReason::NotExposed) => "not_exposed",
        Capture::Unavailable(UnavailableReason::Missing) => "missing",
        Capture::Unavailable(UnavailableReason::Rejected) => "rejected",
        Capture::Unavailable(_) | _ => "other",
    }
}
