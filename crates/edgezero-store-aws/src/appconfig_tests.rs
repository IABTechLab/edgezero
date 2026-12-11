//! Literal-loopback HTTP tests for startup-only `AppConfig` snapshots.

use std::collections::BTreeMap;
use std::env;
use std::io::ErrorKind;
use std::net::TcpListener as StdTcpListener;
use std::process::Command;
use std::time::Duration;

use edgezero_core::time::MonotonicClock;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::settings::{
    AgentAccessToken, AgentDocument, AppConfigAgentSettings, AwsPreparationLimits,
};
use crate::{AwsPreparation, PreparationError};

async fn fixture(headers: &str, body: Vec<u8>) -> (AppConfigAgentSettings, JoinHandle<String>) {
    fixture_with_status("200 OK", headers, body).await
}

async fn fixture_with_status(
    status: &str,
    headers: &str,
    body: Vec<u8>,
) -> (AppConfigAgentSettings, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("literal loopback");
    let endpoint = format!("http://{}", listener.local_addr().expect("address"));
    let response_headers = headers.to_owned();
    let response_status = status.to_owned();
    let server = tokio::spawn(async move {
        let (mut socket, _) = timeout(Duration::from_secs(2), listener.accept())
            .await
            .expect("finite accept")
            .expect("accept");
        let mut request = Vec::new();
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let mut chunk = [0_u8; 1024];
            let count = socket.read(&mut chunk).await.expect("request");
            assert_ne!(count, 0, "request did not close before its headers");
            request.extend_from_slice(chunk.get(..count).expect("read buffer bound"));
        }
        socket
            .write_all(
                format!(
                    "HTTP/1.1 {response_status}\r\nContent-Length: {}\r\nConnection: close\r\n{response_headers}\r\n",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .expect("response head");
        let _written = socket.write_all(&body).await;
        String::from_utf8(request).expect("HTTP request")
    });
    let settings = AppConfigAgentSettings {
        endpoint,
        access_token_env: None,
        default_key: "main".to_owned(),
        documents: BTreeMap::from([(
            "main".to_owned(),
            AgentDocument {
                application: "app".to_owned(),
                environment: "test".to_owned(),
                profile: "freeform".to_owned(),
            },
        )]),
    };
    (settings, server)
}

#[tokio::test]
async fn raw_empty_and_quoted_utf8_are_preserved_and_successes_are_deduplicated() {
    for (case, body, headers) in [
        ("empty", "", ""),
        ("free-form", "raw free-form\n", ""),
        ("quoted", "\"quoted\"", ""),
        (
            "UTF-8 with trailing spaces",
            "{\"x\":\"\u{fc}\"}  ",
            "Content-Type: application/json\r\n",
        ),
    ] {
        let (mut settings, server) = fixture(headers, body.as_bytes().to_vec()).await;
        settings
            .documents
            .insert("alias".to_owned(), settings.documents["main"].clone());
        let mut session =
            AwsPreparation::new(MonotonicClock::default(), AwsPreparationLimits::default())
                .expect("session");
        let handle = session
            .prepare_appconfig(&settings, None)
            .await
            .expect("snapshot");
        let request = server.await.expect(case);
        assert_eq!(
            request.lines().next(),
            Some("GET /applications/app/environments/test/configurations/freeform HTTP/1.1"),
            "{case}: wire request target"
        );
        assert!(
            request
                .to_ascii_lowercase()
                .contains("accept-encoding: identity\r\n"),
            "{case}: identity encoding"
        );
        for key in ["main", "alias"] {
            let value = handle
                .get(key)
                .await
                .expect("lookup")
                .expect("mapped value");
            assert_eq!(value.as_ref(), body, "{case}: value for {key}");
        }
        // The listener is gone. A second store preparation must reuse the successful target.
        let cached = session
            .prepare_appconfig(&settings, None)
            .await
            .expect("cached snapshot");
        assert_eq!(
            cached
                .get("main")
                .await
                .expect("read")
                .expect("value")
                .as_ref(),
            body,
            "{case}: cached body",
        );
        assert_eq!(session.stats().mappings, 4_u64, "{case}: mappings");
        assert_eq!(
            session.stats().unique_retained_payload_bytes,
            u64::try_from(body.len()).expect(case),
            "{case}: retained bytes",
        );
        assert!(
            session.stats().metadata_bytes > 0,
            "{case}: metadata charged"
        );
    }
}

#[tokio::test]
async fn bearer_header_and_identity_encoding_are_explicit() {
    let (mut settings, server) = fixture("", b"opaque".to_vec()).await;
    settings.access_token_env = Some("DUMMY_AGENT_TOKEN".to_owned());
    let token = AgentAccessToken::new("dummy-bearer-token".to_owned()).expect("token");
    let mut session =
        AwsPreparation::new(MonotonicClock::default(), AwsPreparationLimits::default())
            .expect("session");
    let _handle = session
        .prepare_appconfig(&settings, Some(&token))
        .await
        .expect("snapshot");
    let request = server.await.expect("server").to_ascii_lowercase();
    assert!(request.contains("authorization: bearer dummy-bearer-token\r\n"));
    assert!(request.contains("accept-encoding: identity\r\n"));
    let url = settings
        .document_url(&settings.documents["main"])
        .expect("document URL");
    let public_metadata_bytes = ["main", url.as_str(), "DUMMY_AGENT_TOKEN"]
        .iter()
        .map(|field| u64::try_from(field.len()).expect("metadata field length"))
        .sum::<u64>();
    assert_eq!(session.stats().metadata_bytes, public_metadata_bytes);
}

#[tokio::test]
async fn nonidentity_encoding_invalid_utf8_and_payload_caps_fail_closed() {
    for (headers, body, cap, expected) in [
        (
            "Content-Encoding: gzip\r\n",
            b"raw".to_vec(),
            4_u64,
            PreparationError::Malformed,
        ),
        (
            "Content-Encoding: identity\r\nContent-Encoding: identity\r\n",
            b"raw".to_vec(),
            4_u64,
            PreparationError::Malformed,
        ),
        (
            "Content-Encoding: identity, identity\r\n",
            b"raw".to_vec(),
            4_u64,
            PreparationError::Malformed,
        ),
        ("", vec![0xff_u8], 4_u64, PreparationError::Malformed),
        ("", b"five!".to_vec(), 4_u64, PreparationError::SizeLimit),
    ] {
        let (settings, server) = fixture(headers, body).await;
        let limits = AwsPreparationLimits {
            max_config_document_bytes: cap,
            ..AwsPreparationLimits::default()
        };
        let mut session = AwsPreparation::new(MonotonicClock::default(), limits).expect("session");
        let error = session
            .prepare_appconfig(&settings, None)
            .await
            .map(|_handle| ())
            .expect_err("closed failure");
        assert_eq!(error, expected);
        assert_eq!(session.stats().unique_retained_payload_bytes, 0);
        let _request = server.await.expect("server");
    }
}

#[tokio::test]
async fn agent_error_statuses_map_to_closed_categories() {
    for (status, expected) in [
        ("401 Unauthorized", PreparationError::AccessDenied),
        ("403 Forbidden", PreparationError::AccessDenied),
        ("404 Not Found", PreparationError::Missing),
        ("429 Too Many Requests", PreparationError::Throttled),
        ("500 Internal Server Error", PreparationError::Unavailable),
    ] {
        let (settings, server) = fixture_with_status(status, "", b"body".to_vec()).await;
        let mut session =
            AwsPreparation::new(MonotonicClock::default(), AwsPreparationLimits::default())
                .expect("session");
        let error = session
            .prepare_appconfig(&settings, None)
            .await
            .map(|_handle| ())
            .expect_err("non-success status fails closed");
        assert_eq!(error, expected, "{status}");
        assert_eq!(session.stats().unique_retained_payload_bytes, 0);
        let _request = server.await.expect("server");
    }
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let elsewhere = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("literal loopback");
    let location = format!(
        "Location: http://{}/document\r\n",
        elsewhere.local_addr().expect("address")
    );
    let (settings, server) = fixture_with_status("302 Found", &location, Vec::new()).await;
    let mut session =
        AwsPreparation::new(MonotonicClock::default(), AwsPreparationLimits::default())
            .expect("session");
    let error = session
        .prepare_appconfig(&settings, None)
        .await
        .map(|_handle| ())
        .expect_err("redirect fails closed");
    assert_eq!(error, PreparationError::Unavailable);
    let _request = server.await.expect("server");
    assert!(
        timeout(Duration::from_millis(100), elsewhere.accept())
            .await
            .is_err(),
        "redirect target must not be contacted"
    );
}

/// Environment proxies are process-wide, so the client runs in an env-cleared child.
#[test]
fn agent_requests_ignore_environment_proxies() {
    let recorder = StdTcpListener::bind("127.0.0.1:0").expect("proxy recorder");
    recorder
        .set_nonblocking(true)
        .expect("nonblocking recorder");
    let proxy = format!("http://{}", recorder.local_addr().expect("address"));
    let output = Command::new(env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "appconfig_tests::proxy_child_entry",
            "--nocapture",
        ])
        .env_clear()
        .env("EDGEZERO_APPCONFIG_PROXY_CHILD", "1")
        .env("HTTP_PROXY", &proxy)
        .env("http_proxy", &proxy)
        .env("ALL_PROXY", &proxy)
        .output()
        .expect("run proxy child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("1 passed"), "child must run: {stdout}");
    assert_eq!(
        recorder
            .accept()
            .map(|_connection| ())
            .map_err(|error| error.kind()),
        Err(ErrorKind::WouldBlock),
        "proxy must not be contacted"
    );
}

/// Invoked only by `agent_requests_ignore_environment_proxies`.
#[tokio::test]
async fn proxy_child_entry() {
    if env::var_os("EDGEZERO_APPCONFIG_PROXY_CHILD").is_none() {
        return;
    }
    assert!(env::var_os("HTTP_PROXY").is_some(), "proxy is configured");
    let (settings, server) = fixture("", b"direct".to_vec()).await;
    let mut session =
        AwsPreparation::new(MonotonicClock::default(), AwsPreparationLimits::default())
            .expect("session");
    let handle = session
        .prepare_appconfig(&settings, None)
        .await
        .expect("agent request goes direct");
    let _request = server.await.expect("server");
    assert_eq!(
        handle
            .get("main")
            .await
            .expect("lookup")
            .expect("value")
            .as_ref(),
        "direct"
    );
}
