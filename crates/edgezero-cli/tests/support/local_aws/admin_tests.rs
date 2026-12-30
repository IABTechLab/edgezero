use std::panic::catch_unwind;
use std::sync::{Arc, Mutex};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::{admin_result, fixture_action};
use crate::local_aws::{FixtureClient, Service, fake::FakeEmulator};

fn action(fake: &FakeEmulator, action: &str, input: &Value) -> Result<Value, String> {
    let dynamo = FixtureClient::new(fake.endpoint(), Service::DynamoDb)?;
    let secrets = FixtureClient::new(fake.endpoint(), Service::SecretsManager)?;
    fixture_action(action, input, &dynamo, &secrets)
}

#[test]
fn seed_preserves_schemas_expiry_rows_secret_bytes_and_version_ids() {
    let fake = FakeEmulator::start(|call| {
        let payload = &call.payload;
        (
            200,
            json!({
                "ARN": payload.get("Name").unwrap_or(&payload["SecretId"]),
                "VersionId": payload["ClientRequestToken"],
            })
            .to_string(),
        )
    });
    let result = action(&fake, "seed", &json!({})).unwrap();
    let calls = fake.calls();
    let payloads = |operation: &str| {
        calls
            .iter()
            .filter(|call| call.target.ends_with(operation))
            .map(|call| &call.payload)
            .collect::<Vec<_>>()
    };
    let tables = payloads(".CreateTable");
    let lengths = tables
        .iter()
        .map(|table| table["KeySchema"].as_array().unwrap().len())
        .collect::<Vec<_>>();
    assert_eq!(lengths, [2, 1, 2]);
    assert_eq!(
        tables[2]["GlobalSecondaryIndexes"][0]["IndexName"],
        "unsupported-index"
    );
    for (field, schema) in ["table", "wrong_table", "indexed_table"].iter().zip(tables) {
        assert_eq!(result[*field], schema["TableName"]);
    }
    let rows = payloads(".PutItem");
    assert_eq!(rows.len(), 3);
    for (row, (bytes, expiry)) in rows.iter().zip([
        ("expired", json!("1")),
        ("live", Value::Null),
        ("old", json!("1")),
    ]) {
        let item = &row["Item"];
        assert_eq!(
            STANDARD.decode(item["v"]["B"].as_str().unwrap()).unwrap(),
            bytes.as_bytes()
        );
        assert_eq!(item["expires_at_ms"]["N"], expiry);
        assert_eq!(item["ttl_epoch_s"]["N"], expiry);
    }
    let secrets = payloads(".CreateSecret");
    assert_eq!(secrets[1]["SecretString"], " { \"answer\": 42 }\n");
    assert_eq!(
        STANDARD
            .decode(secrets[2]["SecretBinary"].as_str().unwrap())
            .unwrap(),
        [0, 255, 10, 34]
    );
    assert!(
        secrets
            .iter()
            .all(|secret| secret["ClientRequestToken"].as_str().unwrap().len() >= 32)
    );
    assert_eq!(result["secrets"]["text"]["version_a"], "a".repeat(32));
    assert_eq!(result["secrets"]["text"]["version_b"], "b".repeat(32));
}

#[test]
fn rotation_moves_pinned_before_adoption_and_checks_selectors() {
    let fake = FakeEmulator::start(|call| {
        (200, json!({
            "VersionId": call.payload["ClientRequestToken"],
            "SecretString": if call.payload.get("VersionId").is_some() { "secret-A" } else { "secret-B" },
        }).to_string())
    });
    assert_eq!(
        action(&fake, "rotate", &json!({})),
        Ok(json!({"version_current": "c".repeat(32)}))
    );
    let calls = fake.calls();
    assert_eq!(
        calls
            .iter()
            .map(|call| call.target.as_str())
            .collect::<Vec<_>>(),
        [
            "secretsmanager.UpdateSecretVersionStage",
            "secretsmanager.PutSecretValue",
            "secretsmanager.GetSecretValue",
            "secretsmanager.GetSecretValue",
            "secretsmanager.GetSecretValue",
        ]
    );
    assert_eq!(calls[0].payload["MoveToVersionId"], "b".repeat(32));
    assert_eq!(calls[0].payload["RemoveFromVersionId"], "a".repeat(32));
    assert_eq!(
        calls[2].payload,
        json!({ "SecretId": "edgezero-emulator-text" })
    );
    assert_eq!(calls[3].payload["VersionStage"], "PINNED");
    assert_eq!(calls[4].payload["VersionId"], "a".repeat(32));
}

#[test]
fn rotation_fails_when_independent_reads_do_not_confirm_adoption() {
    let fake = FakeEmulator::start(|_| (200, json!({"SecretString": "secret-A"}).to_string()));
    let error = action(&fake, "rotate", &json!({})).unwrap_err();
    assert!(
        error.contains("secret-A") && error.contains("secret-B"),
        "{error}"
    );
}

#[test]
fn item_readback_decodes_binary_values_and_preserves_ttl_and_absence() {
    let row = Arc::new(Mutex::new(json!({})));
    let response = Arc::clone(&row);
    let fake = FakeEmulator::start(move |_| (200, response.lock().unwrap().to_string()));
    let read = || {
        action(
            &fake,
            "item",
            &json!({ "namespace": "primary", "key": "key" }),
        )
        .unwrap()
    };
    assert_eq!(read(), json!({ "present": false }));
    *row.lock().unwrap() = json!({"Item": {
        "v": { "B": STANDARD.encode([0,255,10,34]) },
        "expires_at_ms": { "N": "1234" }, "ttl_epoch_s": { "N": "2" },
    }});
    assert_eq!(
        read(),
        json!({ "present": true, "value": [0_u8,255_u8,10_u8,34_u8], "expires_at_ms": 1234_u64, "ttl_epoch_s": 2_u64 })
    );
    *row.lock().unwrap() = json!({"Item": { "v": { "B": STANDARD.encode([0,255,10,34]) } }});
    assert_eq!(
        read(),
        json!({ "present": true, "value": [0_u8,255_u8,10_u8,34_u8], "expires_at_ms": null, "ttl_epoch_s": null })
    );
    let calls = fake.calls();
    assert_eq!(
        calls[0].payload["Key"],
        json!({ "pk": { "S": "primary" }, "sk": { "S": "key" } })
    );
    assert_eq!(calls[0].payload["ConsistentRead"], true);
}

#[test]
fn unknown_actions_and_invalid_item_payloads_fail_before_request_and_delete_is_exact() {
    let fake = FakeEmulator::start(|_| (200, "{}".to_owned()));
    assert_eq!(
        action(&fake, "unknown", &json!({})),
        Err("unknown fixture action: unknown".to_owned())
    );
    assert!(
        action(&fake, "item", &json!({"namespace": "primary"}))
            .is_err_and(|error| error.contains("key"))
    );
    assert!(fake.calls().is_empty());
    assert_eq!(action(&fake, "delete_secret", &json!({})), Ok(json!({})));
    assert_eq!(
        fake.calls()[0].payload,
        json!({ "SecretId": "edgezero-emulator-text", "ForceDeleteWithoutRecovery": true })
    );
}

#[test]
fn fixture_administration_failure_does_not_echo_endpoint_or_response() {
    let fake = FakeEmulator::start(|_| (500, "fixture-private-value".to_owned()));
    for result in [
        action(&fake, "delete_secret", &json!({})),
        FixtureClient::new(
            "http://user:fixture-private-value@origin.example.com",
            Service::SecretsManager,
        )
        .map(|_| Value::Null),
    ] {
        let panic = catch_unwind(|| admin_result(result)).unwrap_err();
        assert_eq!(
            panic.downcast_ref::<&str>(),
            Some(&"native AWS fixture administration failed")
        );
    }
}
