//! Fixture mutations and readback used by the generated consumer proof.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::local_aws::FixtureClient;

const TABLE: &str = "edgezero-emulator-kv";
const TEXT_SECRET: &str = "edgezero-emulator-text";
const VERSION_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const VERSION_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;

pub(super) fn fixture_action(
    action: &str,
    payload: &Value,
    dynamo: &FixtureClient,
    secrets: &FixtureClient,
) -> Result<Value, String> {
    match action {
        "seed" => seed(dynamo, secrets),
        "rotate" => rotate(secrets),
        "delete_secret" => {
            secrets.call(
                "DeleteSecret",
                &json!({
                    "SecretId": TEXT_SECRET,
                    "ForceDeleteWithoutRecovery": true,
                }),
            )?;
            Ok(json!({}))
        }
        "item" => item(dynamo, field(payload, "namespace")?, field(payload, "key")?),
        _ => Err(format!("unknown fixture action: {action}")),
    }
}

pub(super) fn admin_result(result: Result<Value, String>) -> Value {
    result.unwrap_or_else(|_| panic!("native AWS fixture administration failed"))
}

fn field<'value>(value: &'value Value, key: &str) -> Result<&'value str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing fixture response or payload field: {key}"))
}

fn seed(dynamo: &FixtureClient, secrets: &FixtureClient) -> Result<Value, String> {
    let wrong = "edgezero-emulator-wrong";
    let indexed = "edgezero-emulator-indexed";
    let pk_key = json!({ "AttributeName": "pk", "KeyType": "HASH" });
    let pk_attribute = json!({ "AttributeName": "pk", "AttributeType": "S" });
    let sk_attribute = json!({ "AttributeName": "sk", "AttributeType": "S" });
    let keys = json!([pk_key, { "AttributeName": "sk", "KeyType": "RANGE" }]);
    let attributes = json!([pk_attribute, sk_attribute]);
    dynamo.call(
        "CreateTable",
        &json!({
            "TableName": TABLE, "KeySchema": keys, "AttributeDefinitions": attributes,
            "BillingMode": "PAY_PER_REQUEST",
        }),
    )?;
    dynamo.call(
        "CreateTable",
        &json!({
            "TableName": wrong, "KeySchema": [pk_key], "AttributeDefinitions": [pk_attribute],
            "BillingMode": "PAY_PER_REQUEST",
        }),
    )?;
    dynamo.call(
        "CreateTable",
        &json!({
            "TableName": indexed, "KeySchema": keys, "AttributeDefinitions": attributes,
            "BillingMode": "PAY_PER_REQUEST",
            "GlobalSecondaryIndexes": [{
                "IndexName": "unsupported-index",
                "KeySchema": [{ "AttributeName": "sk", "KeyType": "HASH" }],
                "Projection": { "ProjectionType": "KEYS_ONLY" },
            }],
        }),
    )?;
    for (key, value, expired) in [
        ("expired/0", "expired", true),
        ("expired/1", "live", false),
        ("renew/item", "old", true),
    ] {
        let mut item = json!({ "pk": { "S": "primary" }, "sk": { "S": key }, "v": { "B": STANDARD.encode(value) } });
        if expired {
            item["expires_at_ms"] = json!({ "N": "1" });
            item["ttl_epoch_s"] = json!({ "N": "1" });
        }
        dynamo.call("PutItem", &json!({ "TableName": TABLE, "Item": item }))?;
    }
    let text = secrets.call(
        "CreateSecret",
        &json!({
            "Name": TEXT_SECRET, "SecretString": "secret-A", "ClientRequestToken": VERSION_A,
        }),
    )?;
    let arn = field(&text, "ARN")?;
    let version_a = field(&text, "VersionId")?;
    let version_b = secrets.call(
        "PutSecretValue",
        &json!({
            "SecretId": arn, "SecretString": "secret-B", "ClientRequestToken": VERSION_B,
            "VersionStages": ["CANDIDATE"],
        }),
    )?;
    secrets.call(
        "UpdateSecretVersionStage",
        &json!({
            "SecretId": arn, "VersionStage": "PINNED", "MoveToVersionId": version_a,
        }),
    )?;
    let whole_json = secrets.call(
        "CreateSecret",
        &json!({
            "Name": "edgezero-emulator-json", "SecretString": " { \"answer\": 42 }\n",
            "ClientRequestToken": "d".repeat(32),
        }),
    )?;
    let binary = secrets.call(
        "CreateSecret",
        &json!({
            "Name": "edgezero-emulator-binary", "SecretBinary": STANDARD.encode([0, 255, 10, 34]),
            "ClientRequestToken": "e".repeat(32),
        }),
    )?;
    Ok(json!({
        "table": TABLE, "wrong_table": wrong, "indexed_table": indexed,
        "missing_table": "edgezero-emulator-missing",
        "secrets": {
            "text": { "arn": arn, "version_a": version_a, "version_b": field(&version_b, "VersionId")? },
            "json": { "arn": field(&whole_json, "ARN")? },
            "binary": { "arn": field(&binary, "ARN")? },
        }
    }))
}

fn rotate(secrets: &FixtureClient) -> Result<Value, String> {
    // Moto 5.2.2 does not update no-selector reads after a manual AWSCURRENT move.
    // Move PINNED first: PutSecretValue also resets the old current version's stages.
    secrets.call(
        "UpdateSecretVersionStage",
        &json!({
            "SecretId": TEXT_SECRET, "VersionStage": "PINNED", "MoveToVersionId": VERSION_B,
            "RemoveFromVersionId": VERSION_A,
        }),
    )?;
    let current = secrets.call("PutSecretValue", &json!({
        "SecretId": TEXT_SECRET, "SecretString": "secret-B", "ClientRequestToken": "c".repeat(32),
    }))?;
    for (payload, expected) in [
        (json!({ "SecretId": TEXT_SECRET }), "secret-B"),
        (
            json!({ "SecretId": TEXT_SECRET, "VersionStage": "PINNED" }),
            "secret-B",
        ),
        (
            json!({ "SecretId": TEXT_SECRET, "VersionId": VERSION_A }),
            "secret-A",
        ),
    ] {
        let actual = secrets.call("GetSecretValue", &payload)?;
        let value = field(&actual, "SecretString")?;
        if value != expected {
            return Err(format!(
                "fixture rotation read {value:?}; expected {expected:?}"
            ));
        }
    }
    Ok(json!({ "version_current": field(&current, "VersionId")? }))
}

fn item(dynamo: &FixtureClient, namespace: &str, key: &str) -> Result<Value, String> {
    let response = dynamo.call(
        "GetItem",
        &json!({
            "TableName": TABLE,
            "Key": { "pk": { "S": namespace }, "sk": { "S": key } },
            "ConsistentRead": true,
        }),
    )?;
    let Some(item) = response.get("Item") else {
        return Ok(json!({ "present": false }));
    };
    let value = STANDARD
        .decode(field(&item["v"], "B")?)
        .map_err(|error| error.to_string())?;
    let timestamp = |name| -> Result<Option<u64>, String> {
        item.get(name)
            .map(|attribute| {
                field(attribute, "N")?
                    .parse::<u64>()
                    .map_err(|error| error.to_string())
            })
            .transpose()
    };
    Ok(json!({
        "present": true, "value": value,
        "expires_at_ms": timestamp("expires_at_ms")?, "ttl_epoch_s": timestamp("ttl_epoch_s")?,
    }))
}
