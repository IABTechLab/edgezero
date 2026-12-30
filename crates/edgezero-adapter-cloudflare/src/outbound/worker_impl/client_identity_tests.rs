use std::convert::Infallible;
use std::sync::Arc;

use edgezero_core::http::StatusCode;
use edgezero_core::manifest::ManifestLoader;
use edgezero_core::{
    ClientIdentityError, ClientIdentityMaterial, ClientIdentityName, ClientIdentityPolicy,
    HttpClient, OutboundFollowFailure, OutboundRedirectAction, OutboundRedirectLimit,
    OutboundRequest,
};
use wasm_bindgen_test::wasm_bindgen_test;
use worker::js_sys::{Array, Function, Object, Reflect};
use worker::wasm_bindgen::{JsCast as _, JsValue};

use super::clock_tests::RestoreGlobal;
use crate::request::into_core_request;
use crate::test_runtime::NumericTimeoutGuard;

const MANIFEST: &str = r#"
[capabilities.outbound]
hosts = ["https://*:*"]
[capabilities.outbound.client-identities.prebid-server]
[capabilities.outbound.client-identities.billing]
"#;

struct Fixture {
    calls: Array,
    env: worker::Env,
    _restore: RestoreGlobal,
}

impl Fixture {
    fn new() -> Self {
        let fixture = Function::new_no_args(
            r#"
            const calls = [];
            const original = globalThis.fetch;
            function record(label, request, init) {
                calls.push(label + " " + request.url);
                if (request.redirect !== "manual" || init.encodeResponseBody !== "manual" ||
                    !(init.signal instanceof AbortSignal) ||
                    request.cache !== (label === "global" ? "default" : "no-store")) {
                    throw new Error("fetch policy changed");
                }
                const path = new URL(request.url).pathname;
                if (path.startsWith("/redirect-")) {
                    const target = path === "/redirect-allowed" ? "second.example" : "denied.example";
                    return Promise.resolve(Response.redirect("https://" + target + "/end", 302));
                }
                return Promise.resolve(new Response(label));
            }
            class Fetcher {
                constructor(label) { this.label = label; }
                fetch(request, init) { return record(this.label, request, init); }
            }
            globalThis.fetch = (request, init) => record("global", request, init);
            return {
                env: {
                    EDGEZERO_MTLS_CERT_PREBID_SERVER: new Fetcher("prebid-server"),
                    EDGEZERO_MTLS_HOSTS_PREBID_SERVER: "https://first.example\nhttps://second.example",
                    EDGEZERO_MTLS_CERT_BILLING: new Fetcher("billing"),
                    EDGEZERO_MTLS_HOSTS_BILLING: "https://first.example"
                },
                calls,
                restore: () => { globalThis.fetch = original; }
            };
            "#,
        )
        .call0(&JsValue::UNDEFINED)
        .expect("install fetch bindings");
        let property = |key: &str| Reflect::get(&fixture, &key.into()).expect("fixture property");
        Self {
            calls: property("calls").unchecked_into(),
            env: property("env").unchecked_into(),
            _restore: RestoreGlobal::new(property("restore").unchecked_into()),
        }
    }

    async fn client(&self) -> HttpClient {
        let loader = ManifestLoader::load_from_str(MANIFEST);
        let incoming = worker::Request::new("https://worker.example/", worker::Method::Get)
            .expect("inbound Worker request");
        let context = worker::Context::new(Object::new().unchecked_into());
        let mut request = into_core_request(incoming, self.env.clone(), context)
            .await
            .expect("converted request");
        request
            .extensions_mut()
            .remove::<HttpClient>()
            .expect("ingress outbound client")
            .with_client_identity_policy(Arc::new(ClientIdentityPolicy::from_manifest(
                loader.manifest(),
            )))
    }

    fn calls(&self) -> Vec<String> {
        self.calls
            .iter()
            .map(|value| value.as_string().expect("fetch observation"))
            .collect()
    }
}

fn request(url: &str, identity: &str) -> OutboundRequest {
    OutboundRequest::get(url)
        .expect("valid request")
        .client_identity(ClientIdentityName::new(identity).expect("valid identity name"))
}

#[wasm_bindgen_test]
async fn selected_binding_and_global_fetch_have_distinct_results_on_the_same_origin() {
    let _timers = NumericTimeoutGuard::install();
    let fixture = Fixture::new();
    let client = fixture.client().await;
    let url = "https://first.example/send";
    for (outbound, expected) in [
        (request(url, "prebid-server"), "prebid-server"),
        (request(url, "billing"), "billing"),
        (OutboundRequest::get(url).expect("valid request"), "global"),
    ] {
        let response = client.send(outbound).await.expect("fetch response");
        let body = response.into_bytes_bounded(64).await.expect("body");
        assert_eq!(body.as_ref(), expected.as_bytes());
    }
    assert_eq!(
        fixture.calls(),
        [
            "prebid-server https://first.example/send",
            "billing https://first.example/send",
            "global https://first.example/send",
        ]
    );
}

#[wasm_bindgen_test]
async fn missing_or_invalid_material_and_unlisted_origins_never_fetch() {
    let _timers = NumericTimeoutGuard::install();
    for (key, value, reason) in [
        (
            "EDGEZERO_MTLS_CERT_BILLING",
            JsValue::UNDEFINED,
            ClientIdentityError::MaterialMissing {
                which: ClientIdentityMaterial::Certificate,
            },
        ),
        (
            "EDGEZERO_MTLS_CERT_BILLING",
            JsValue::from_str("not a certificate fetcher"),
            ClientIdentityError::MaterialInvalid {
                which: ClientIdentityMaterial::Certificate,
            },
        ),
        (
            "EDGEZERO_MTLS_HOSTS_BILLING",
            JsValue::UNDEFINED,
            ClientIdentityError::MaterialMissing {
                which: ClientIdentityMaterial::Hosts,
            },
        ),
        (
            "EDGEZERO_MTLS_HOSTS_BILLING",
            JsValue::from_str("https://*.example"),
            ClientIdentityError::MaterialInvalid {
                which: ClientIdentityMaterial::Hosts,
            },
        ),
        (
            "EDGEZERO_MTLS_HOSTS_BILLING",
            JsValue::from_str("https://first.example:8443"),
            ClientIdentityError::HostNotAllowed {
                origin: "https://first.example:443".to_owned(),
                redirect: false,
            },
        ),
    ] {
        let fixture = Fixture::new();
        Reflect::set(fixture.env.as_ref(), &key.into(), &value).expect("update operator binding");
        let error = fixture
            .client()
            .await
            .send(request("https://first.example/send", "billing"))
            .await
            .expect_err("configuration should prevent dispatch");
        assert_eq!(error.client_identity_error(), Some(&reason));
        assert!(fixture.calls().is_empty(), "{reason:?}");
    }
}

#[wasm_bindgen_test]
async fn redirects_keep_the_selected_binding_and_recheck_the_destination() {
    let _timers = NumericTimeoutGuard::install();
    let fixture = Fixture::new();
    let client = fixture.client().await;
    let limit = OutboundRedirectLimit::new(2).expect("redirect limit");
    let allowed = client
        .follow(
            request("https://first.example/redirect-allowed", "prebid-server"),
            limit,
            |_| Ok::<_, Infallible>(OutboundRedirectAction::FollowPrepared),
        )
        .await
        .expect("listed redirect");
    assert_eq!(allowed.redirects_followed(), 1);
    let denied = client
        .follow(
            request("https://first.example/redirect-denied", "prebid-server"),
            limit,
            |_| Ok::<_, Infallible>(OutboundRedirectAction::FollowPrepared),
        )
        .await
        .expect_err("unlisted redirect destination");
    let OutboundFollowFailure::Hop { index, error } = denied;
    assert_eq!(index, 1);
    assert_eq!(
        error.client_identity_error(),
        Some(&ClientIdentityError::HostNotAllowed {
            origin: "https://denied.example:443".to_owned(),
            redirect: true,
        }),
    );
    assert_eq!(
        fixture.calls(),
        [
            "prebid-server https://first.example/redirect-allowed",
            "prebid-server https://second.example/end",
            "prebid-server https://first.example/redirect-denied",
        ]
    );
}

#[wasm_bindgen_test]
async fn each_inbound_request_resolves_an_identity_once_and_rechecks_its_hosts() {
    let _timers = NumericTimeoutGuard::install();
    let fixture = Fixture::new();
    let reads: Array = Function::new_with_args(
        "env",
        r#"
        const reads = [];
        for (const kind of ["CERT", "HOSTS"]) {
            const key = "EDGEZERO_MTLS_" + kind + "_PREBID_SERVER";
            let value = env[key];
            Object.defineProperty(env, key, {
                get() { reads.push(kind); return value; },
                set(next) { value = next; }
            });
        }
        return reads;
        "#,
    )
    .call1(&JsValue::UNDEFINED, fixture.env.as_ref())
    .expect("track binding reads")
    .unchecked_into();
    let original = fixture.client().await;
    let followed = original
        .follow(
            request("https://first.example/redirect-allowed", "prebid-server"),
            OutboundRedirectLimit::new(1).expect("redirect limit"),
            |_| Ok::<_, Infallible>(OutboundRedirectAction::FollowPrepared),
        )
        .await
        .expect("redirect to second allowed host");
    assert_eq!(followed.redirects_followed(), 1);
    assert_eq!(reads.length(), 2, "one hosts read and one certificate read");
    let replacement = Reflect::get(fixture.env.as_ref(), &"EDGEZERO_MTLS_CERT_BILLING".into())
        .expect("replacement fetcher");
    for (key, value) in [
        ("EDGEZERO_MTLS_CERT_PREBID_SERVER", replacement),
        (
            "EDGEZERO_MTLS_HOSTS_PREBID_SERVER",
            JsValue::from_str("https://replacement.example"),
        ),
    ] {
        Reflect::set(fixture.env.as_ref(), &key.into(), &value).expect("rotate binding");
    }
    let denied = original
        .send(request("https://replacement.example/new", "prebid-server"))
        .await
        .expect_err("inbound request still enforces original hosts");
    assert_eq!(
        denied.client_identity_error(),
        Some(&ClientIdentityError::HostNotAllowed {
            origin: "https://replacement.example:443".to_owned(),
            redirect: false,
        }),
    );
    assert_eq!(reads.length(), 2);
    let fresh = fixture.client().await;
    let response = fresh
        .send(request("https://replacement.example/new", "prebid-server"))
        .await
        .expect("new inbound request uses updated bindings");
    assert_eq!(
        response
            .into_bytes_bounded(64)
            .await
            .expect("body")
            .as_ref(),
        b"billing",
    );
    assert_eq!(reads.length(), 4);
    assert_eq!(
        fixture.calls(),
        [
            "prebid-server https://first.example/redirect-allowed",
            "prebid-server https://second.example/end",
            "billing https://replacement.example/new",
        ]
    );
}

#[wasm_bindgen_test]
async fn a_client_without_worker_bindings_rejects_identities_as_unsupported() {
    let _timers = NumericTimeoutGuard::install();
    let fixture = Fixture::new();
    let loader = ManifestLoader::load_from_str(MANIFEST);
    // A client an application builds in `configure` has no Worker `Env`.
    let client = HttpClient::with_client(super::CloudflareOutboundClient::new())
        .with_client_identity_policy(Arc::new(ClientIdentityPolicy::from_manifest(
            loader.manifest(),
        )));
    let error = client
        .send(request("https://first.example/send", "prebid-server"))
        .await
        .expect_err("identity needs Worker bindings");
    assert_eq!(
        error.client_identity_error(),
        Some(&ClientIdentityError::Unsupported {
            adapter: "cloudflare"
        }),
    );
    assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(fixture.calls(), Vec::<String>::new());
    let response = client
        .send(OutboundRequest::get("https://first.example/send").expect("valid request"))
        .await
        .expect("ordinary request uses global fetch");
    assert_eq!(
        response
            .into_bytes_bounded(64)
            .await
            .expect("body")
            .as_ref(),
        b"global",
    );
    assert_eq!(fixture.calls(), ["global https://first.example/send"]);
}
