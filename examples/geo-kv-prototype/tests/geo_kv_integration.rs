#![cfg(unix)]

#[path = "../../../crates/edgezero-cli/tests/support/celld_tls_proxy.rs"]
mod celld_tls_proxy;
#[path = "../../../crates/edgezero-cli/tests/support/local_aws.rs"]
mod local_aws;

#[path = "geo/artifacts.rs"]
mod artifacts;
#[path = "geo/backends.rs"]
mod backends;
#[path = "geo/http.rs"]
mod http;
#[path = "geo/lifecycle.rs"]
mod lifecycle;
#[path = "geo/process.rs"]
mod process;

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde_json::json;
use tokio::runtime::Runtime;

use artifacts::{Artifact, Licensed, hash_file, synthetic_csv};
use backends::{Backend, Celld, Dynamo};
use lifecycle::Proof;
use local_aws::DYNAMODB_LOCAL_IMAGE;
use process::{
    COMMAND_TIMEOUT, LICENSED_TIMEOUT, check_interrupt, child_environment, run, selected_binary,
    watch_interrupts,
};

#[test]
#[ignore = "explicit Linux proof: requires CELLD_BIN, GEO_KV_TOOL_BIN, GEO_KV_HOST_BIN, OpenSSL and cached pinned DynamoDB Local Docker image"]
fn geo_kv_local_backends_publish_verify_and_serve() -> Result<()> {
    let licensed_source = env::var_os("GEO_KV_CSV_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    if let Some(path) = &licensed_source {
        ensure!(path.is_absolute(), "GEO_KV_CSV_DIR must be absolute");
    }
    let celld_binary = selected_binary("celld", env::var_os("CELLD_BIN"))?;
    let tool = selected_binary("tool", env::var_os("GEO_KV_TOOL_BIN"))?;
    let host = selected_binary("host", env::var_os("GEO_KV_HOST_BIN"))?;
    ensure!(
        cfg!(target_os = "linux"),
        "celld Geo proof requires Linux for isolated SSL_CERT_FILE trust"
    );
    let rt = Runtime::new()?;
    watch_interrupts(&rt)?;
    let binaries = [("celld", &celld_binary), ("tool", &tool), ("host", &host)];
    let fingerprints = binaries
        .iter()
        .map(|(name, path)| Ok((*name, hash_file(path)?)))
        .collect::<Result<std::collections::BTreeMap<_, _>>>()?;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let work = tempfile::Builder::new()
        .prefix("edgezero-geo-kv-")
        .tempdir()?;
    let base = child_environment(env::var_os("PATH"), work.path());
    fs::create_dir(&base["HOME"])?;
    let work = work.path();
    assert_eq!(
        run(&celld_binary, ["--version"], work, &base, COMMAND_TIMEOUT)?.trim(),
        "celld 0.6.3"
    );
    let help = run(&celld_binary, ["--help"], work, &base, COMMAND_TIMEOUT)?;
    ensure!(
        !help.contains("--store-api-config"),
        "modified celld is not stock proof"
    );

    let mut dynamo = Dynamo::launch(&rt, work)?;
    let celld = Celld::launch(&rt, &root, work, &base, &celld_binary)?;
    let mut artifacts = Vec::new();
    for (name, country, subdivision) in [("a", "US", "CA"), ("b", "DE", "BE")] {
        let source = work.join(format!("csv-{name}"));
        fs::create_dir(&source)?;
        for (file, csv) in synthetic_csv(country, subdivision) {
            fs::write(source.join(file), csv)?;
        }
        artifacts.push(Artifact::build(
            &tool,
            work,
            &base,
            source,
            work.join(format!("artifact-{name}")),
            1024,
            COMMAND_TIMEOUT,
        )?);
    }
    let licensed = if let Some(source) = &licensed_source {
        [16 * 1024, 64 * 1024]
            .into_iter()
            .map(|budget| {
                Licensed::open(Artifact::build(
                    &tool,
                    work,
                    &base,
                    source.clone(),
                    work.join(format!("licensed-{budget}")),
                    budget,
                    LICENSED_TIMEOUT,
                )?)
            })
            .collect::<Result<Vec<_>>>()?
    } else {
        Vec::new()
    };
    let mut results = Vec::new();
    let mut licensed_results = Vec::new();
    for backend in [Backend::Celld(&celld), Backend::Dynamo(&dynamo)] {
        let proof = Proof::new(&rt, backend, work, &base, &tool, &host)?;
        let result = proof
            .synthetic([&artifacts[0], &artifacts[1]])
            .with_context(|| format!("{} synthetic proof", backend.name()))?;
        println!(
            "{}: synthetic publication, remote verification, managed requests and lifecycle passed",
            backend.name()
        );
        for artifact in &licensed {
            licensed_results.push(
                proof
                    .licensed(artifact)
                    .with_context(|| format!("{} licensed proof", backend.name()))?,
            );
        }
        results.push(result);
    }
    for (name, binary) in binaries {
        assert_eq!(
            hash_file(binary)?,
            fingerprints[name],
            "{name} executable changed during proof"
        );
    }
    check_interrupt()?;
    drop(celld);
    dynamo.docker.cleanup()?;
    check_interrupt()?;
    let report = json!({
        "status": "passed",
        "scope": if licensed_source.is_some() {
            "loopback synthetic and licensed City local proof; no hosted qualification"
        } else {
            "loopback synthetic local proof only; no licensed data or hosted IAM qualification"
        },
        "binaries": {"celld": celld_binary, "tool": tool, "host": host},
        "sha256": fingerprints,
        "dynamodb_image": DYNAMODB_LOCAL_IMAGE,
        "generations": artifacts.iter().map(Artifact::summary).collect::<Result<Vec<_>>>()?,
        "results": results,
        "licensed_results": licensed_results,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[test]
fn local_proof_rejects_external_ambiguous_and_credential_bearing_endpoints() {
    use http::{Scheme, local_endpoint};
    assert_eq!(
        local_endpoint("http://127.0.0.1:1234", Scheme::Http)
            .unwrap()
            .to_string(),
        "127.0.0.1:1234"
    );
    assert_eq!(
        local_endpoint("https://127.0.0.1:1234", Scheme::Https)
            .unwrap()
            .to_string(),
        "127.0.0.1:1234"
    );
    for endpoint in [
        "http://aws.example:8000",
        "http://localhost:8000",
        "http://127.1:8000",
        "http://2130706433:8000",
        "http://127.0.0.1:0",
        "http://127.0.0.1:08000",
        "http://127.0.0.1:65536",
        "http://127.0.0.1:80",
        "http://127.0.0.1:8000/",
        "http://user:secret@127.0.0.1:8000",
        "https://127.0.0.1:8000",
        "http://127.0.0.1:8000?redirect=remote",
    ] {
        assert!(
            local_endpoint(endpoint, Scheme::Http).is_err(),
            "{endpoint}"
        );
    }
}

#[test]
fn child_environment_cannot_inherit_production_credentials_endpoints_proxy_or_artifact_overrides() {
    let env = child_environment(Some("/bin".into()), Path::new("/tmp/local-proof"));
    assert_eq!(env["HOME"], "/tmp/local-proof/home");
    assert_eq!(env["AWS_ACCESS_KEY_ID"], "DUMMYLOCAL");
    assert_eq!(env["AWS_SECRET_ACCESS_KEY"], "DUMMYLOCAL");
    assert_eq!(env["AWS_EC2_METADATA_DISABLED"], "true");
    for key in [
        "AWS_PROFILE",
        "AWS_ENDPOINT_URL_DYNAMODB",
        "HTTP_PROXY",
        "SSL_CERT_FILE",
        "FIXTURE_GEO_ARTIFACT",
        "EDGEZERO__STORE_BINDINGS_FILE",
        "EDGEZERO__ADAPTER__GEO__PROVIDER",
    ] {
        assert!(!env.contains_key(key), "{key}");
    }
    assert_eq!(env.len(), 12);
}

#[test]
fn missing_binaries_fail_prerequisites_never_a_passing_skip() {
    let expected = "celld requires an explicitly selected absolute executable";
    for value in [None, Some("relative-celld".into())] {
        assert_eq!(
            selected_binary("celld", value).unwrap_err().to_string(),
            expected
        );
    }
    let absent = tempfile::tempdir().unwrap().path().join("missing");
    assert!(selected_binary("celld", Some(absent.into())).is_err());
}

#[test]
fn dynamodb_admin_requires_local_endpoint_and_a_digest_pinned_image() {
    use local_aws::{FixtureClient, Service};
    let invalid = FixtureClient::new(
        "https://dynamodb.us-east-1.amazonaws.com",
        Service::DynamoDb,
    );
    assert!(matches!(invalid, Err(error) if error.contains("literal")));
    let digest = DYNAMODB_LOCAL_IMAGE
        .strip_prefix("amazon/dynamodb-local@sha256:")
        .unwrap();
    assert_eq!(digest.len(), 64);
    assert!(
        digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
}
