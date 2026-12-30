use std::time::{Duration, UNIX_EPOCH};

use serde_json::json;

use super::{
    DYNAMODB_LOCAL_IMAGE, FixtureClient, Service, amz_date, fake::FakeEmulator, published_endpoint,
};

#[test]
fn published_service_ports_must_be_one_literal_ipv4_loopback_address() {
    assert_eq!(
        published_endpoint("127.0.0.1:8000\n").as_deref(),
        Ok("http://127.0.0.1:8000")
    );
    for address in [
        "0.0.0.0:8000",
        "localhost:8000",
        "[::1]:8000",
        "127.0.0.1:0",
        "127.0.0.1:65536",
        "127.0.0.1:+8000",
        "127.0.0.1:8000\n0.0.0.0:8000",
        "127.0.0.1:8000/path",
        "",
    ] {
        assert!(
            published_endpoint(address).is_err_and(|error| error.contains("exclusively loopback")),
            "{address:?}"
        );
    }
}

#[test]
fn fixture_client_requires_a_literal_loopback_endpoint() {
    for endpoint in [
        "",
        "https://127.0.0.1:8000",
        "http://localhost:8000",
        "http://127.0.0.1:0",
        "http://127.0.0.1:65536",
        "http://127.0.0.1:+8000",
        "http://127.0.0.1:8000/",
        "http://127.0.0.1:8000@aws.example",
        "https://dynamodb.us-east-1.amazonaws.com",
    ] {
        for service in [Service::DynamoDb, Service::SecretsManager] {
            assert!(
                FixtureClient::new(endpoint, service).is_err_and(|error| error.contains("literal")),
                "{endpoint}"
            );
        }
    }
}

#[test]
fn fixture_client_fails_on_status_redirect_and_malformed_json_without_retry() {
    for (status, body) in [(500, "{}"), (302, "{}"), (200, "not JSON")] {
        let fake = FakeEmulator::start(move |_| (status, body.to_owned()));
        let client = FixtureClient::new(fake.endpoint(), Service::DynamoDb).unwrap();
        client
            .call("ListTables", &json!({}))
            .expect_err("fixture errors must fail the request");
        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        let call = calls.first().unwrap();
        assert_eq!(call.method, "POST");
        assert_eq!(call.path, "/");
        assert_eq!(call.target, "DynamoDB_20120810.ListTables");
        assert_eq!(call.payload, json!({}));
        assert!(
            call.authorization
                .starts_with("AWS4-HMAC-SHA256 Credential=DUMMYLOCAL/")
        );
    }
}

#[test]
fn amz_date_is_utc_seconds() {
    assert_eq!(
        amz_date(
            UNIX_EPOCH
                .checked_add(Duration::from_hours(490_896))
                .unwrap()
        )
        .unwrap(),
        "20260101T000000Z"
    );
}

#[test]
fn dynamodb_image_is_digest_pinned() {
    let (_, digest) = DYNAMODB_LOCAL_IMAGE.split_once("@sha256:").unwrap();
    assert_eq!(digest.len(), 64);
    assert!(
        digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    );
}
