use serde_json::json;
use std::{collections::BTreeSet, fs, process::Command};

const COLLECTOR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../scripts/qualify_response_egress.mjs"
);

fn target() -> serde_json::Value {
    json!({
        "origin": "https://isolated.example.com",
        "allowed_origin": "https://isolated.example.com",
        "isolated_nonproduction": true,
        "max_probe_ms": 2000,
        "run": "run-1",
        "revision": "a".repeat(40),
        "artifact": "b".repeat(64),
        "binary_sha256": "c".repeat(64),
        "adapter": "cloudflare",
        "sdk": "worker 0.8.5",
        "runtime": {"unknown": "provider-unpublished"},
        "compatibility": {"date": "2026-10-07", "flags": []},
        "deployment": "isolated-test-deployment",
    })
}

#[test]
fn hosted_targets_require_allowlisting_bounded_budgets_and_public_metadata() {
    let target = target();
    let mut cases = vec![target.clone()];
    for (field, value) in [
        ("origin", json!("http://isolated.example.com")),
        ("origin", json!("https://token@isolated.example.com")),
        ("allowed_origin", json!("https://another.example.com")),
        ("isolated_nonproduction", json!(false)),
        ("max_probe_ms", json!(0)),
        ("max_probe_ms", json!(10_001)),
        ("max_probe_ms", json!(1000.5)),
        ("private_token", json!("do-not-persist")),
        ("adapter", json!("fastly")), // No independently enforced execution ceiling.
    ] {
        let mut changed = target.clone();
        changed[field] = value;
        cases.push(changed);
    }
    // Import only: the collector's main would make HTTPS requests on a valid target.
    let output = Command::new("node")
        .args([
            "--input-type=module",
            "-e",
            r#"
            import { pathToFileURL } from 'node:url';
            const { validateTarget } = await import(pathToFileURL(process.env.COLLECTOR));
            const cases = JSON.parse(process.env.TARGETS);
            const results = cases.map((target) => {
                try { return validateTarget(target).origin; }
                catch { return null; }
            });
            process.stdout.write(JSON.stringify(results));
        "#,
        ])
        .env("COLLECTOR", COLLECTOR)
        .env("TARGETS", serde_json::to_string(&cases).unwrap())
        .output()
        .expect("Node is required for hosted collector tests");
    assert!(output.status.success(), "{output:?}");
    let results: Vec<Option<String>> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(results.len(), cases.len());
    assert_eq!(results[0].as_deref(), target["origin"].as_str());
    for (case, result) in cases[1..].iter().zip(&results[1..]) {
        assert!(
            result.is_none(),
            "accepted invalid target {case}: {result:?}"
        );
    }
}

#[test]
fn collector_uses_the_canonical_schedule_without_claiming_qualification() {
    let schedule: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../acceptance/response-egress-schedule.json")).unwrap();
    assert_eq!(schedule.len(), 26);
    let probes: BTreeSet<_> = schedule
        .iter()
        .map(|probe| probe["probe"].as_str().unwrap())
        .collect();
    assert_eq!(probes.len(), schedule.len());

    // Exercise the real CLI and its schedule with an in-process HTTPS stand-in.
    // No socket is opened, and the synthetic observations never leave this fixture.
    let temp = tempfile::tempdir().unwrap();
    let preload = temp.path().join("fake-https.mjs");
    let target_file = temp.path().join("target.json");
    let clients = temp.path().join("clients.json");
    fs::write(&preload, r#"
        import https from 'node:https';
        import { EventEmitter } from 'node:events';
        import { syncBuiltinESMExports } from 'node:module';
        https.request = (url, options, onResponse) => {
            if (url.origin !== 'https://isolated.example.invalid') throw new Error('unexpected origin');
            const request = new EventEmitter();
            request.destroy = () => {};
            request.end = () => {
                const response = new EventEmitter();
                response.statusCode = 204;
                response.pause = () => {};
                onResponse(response);
                response.emit('end');
            };
            return request;
        };
        syncBuiltinESMExports();
    "#).unwrap();
    let mut target = target();
    target["origin"] = json!("https://isolated.example.invalid");
    target["allowed_origin"] = target["origin"].clone();
    fs::write(&target_file, serde_json::to_vec(&target).unwrap()).unwrap();
    let output = Command::new("node")
        .arg("--import")
        .arg(preload)
        .args([COLLECTOR, "--execute-hosted"])
        .args([target_file, clients.clone()])
        .output()
        .expect("Node is required for hosted collector tests");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let observations: serde_json::Value =
        serde_json::from_slice(&fs::read(clients).unwrap()).unwrap();
    assert_eq!(observations["manifest"]["expected"], json!(schedule));
    assert_eq!(observations["manifest"]["telemetry_complete"], false);
    let clients = observations["clients"].as_array().unwrap();
    assert_eq!(clients.len(), schedule.len());
    for (client, probe) in clients.iter().zip(&schedule) {
        assert_eq!(client["probe"], probe["probe"]);
        assert_eq!(client["status"], 204);
    }
}

#[test]
fn collector_refuses_to_validate_evidence() {
    let output = Command::new("node")
        .args([
            COLLECTOR,
            "--validate",
            "unused-clients.json",
            "unused-events.json",
        ])
        .output()
        .expect("Node is required for hosted collector tests");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Hosted lifecycle qualification failed"),
        "{output:?}"
    );
}
