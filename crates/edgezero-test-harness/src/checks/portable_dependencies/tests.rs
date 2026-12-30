use super::*;

// The script's isolated graph selectors, in first-use order. The Rust port
// reuses a graph when more than one assertion asks for the same selector.
const GEO: &str = "\
-p edgezero-adapter-axum
-p edgezero-adapter-axum --no-default-features --features axum
-p edgezero-adapter-axum --no-default-features --features geo-cloudfront
-p edgezero-core --no-default-features
-p edgezero-adapter-cloudflare --no-default-features --features cloudflare --target wasm32-unknown-unknown
-p edgezero-adapter-fastly --no-default-features --features fastly --target wasm32-wasip1
-p edgezero-adapter-spin --no-default-features --features spin --target wasm32-wasip2";
const NATIVE_STORE: &str = "\
-p edgezero-core --all-features
-p edgezero-adapter-cloudflare --target wasm32-unknown-unknown --features cloudflare
-p edgezero-adapter-fastly --target wasm32-wasip1 --features fastly
-p edgezero-adapter-spin --target wasm32-wasip2 --features spin
-p edgezero-store-aws --target wasm32-wasip1 --no-default-features --features dynamodb-records
-p edgezero-store-celld --target wasm32-wasip1 --no-default-features --features records
-p edgezero-cli --no-default-features --features cli,edgezero-adapter-axum
-p edgezero-store-aws --no-default-features
-p edgezero-store-aws --no-default-features --features appconfig-agent
-p edgezero-adapter-axum --no-default-features --features axum
-p edgezero-store-aws --no-default-features --features dynamodb-kv
-p edgezero-store-aws --no-default-features --features dynamodb-records
-p edgezero-store-aws --no-default-features --features secrets-manager
-p edgezero-adapter-axum --no-default-features --features aws-stores
-p edgezero-adapter-axum --no-default-features --features aws-stores,aws-dynamodb
-p edgezero-adapter-axum --no-default-features --features aws-dynamodb-records
-p edgezero-adapter-axum --no-default-features --features celld-records
-p edgezero-adapter-axum --no-default-features --features aws-dynamodb
-p edgezero-adapter-axum --no-default-features --features celld-kv
-p edgezero-store-celld --no-default-features
-p edgezero-store-celld --no-default-features --features kv
-p edgezero-store-celld --no-default-features --features records";
const AWS_ONLY: &str =
    "-p edgezero-adapter-axum --no-default-features --features aws-stores,aws-dynamodb";

fn healthy(queries: &str, query: &str) -> String {
    assert!(
        queries.lines().any(|expected| expected == query),
        "unexpected Cargo tree query: {query}"
    );
    let mut args = query.split_ascii_whitespace();
    assert_eq!(args.next(), Some("-p"));
    let root = args.next().unwrap();
    let feature = args
        .find(|arg| *arg == "--features")
        .and_then(|_| args.next())
        .unwrap_or("");
    if queries == GEO {
        let (selected, extra) = match (root, feature) {
            (AXUM, "") => ("axum,default", ""),
            (AXUM, "geo-cloudfront") => ("axum,geo-cloudfront", ""),
            ("edgezero-adapter-cloudflare", _) => (feature, "worker v0.8.5|http\ntokio v1.53.1|\n"),
            ("edgezero-adapter-fastly", _) => (feature, "fastly v0.13.2|\n"),
            ("edgezero-adapter-spin", _) => (feature, "spin-sdk v5.0.0|\n"),
            _ => (feature, ""),
        };
        let core = if root == CORE {
            ""
        } else {
            "edgezero-core v0.1.0|\n"
        };
        return format!("{root} v0.1.0|{selected}\n{core}{extra}");
    }
    let extras = match (root, feature) {
        (AWS, "dynamodb-kv" | "dynamodb-records") if !query.contains("--target") => {
            "aws-sdk-dynamodb v1.0.0|\n"
        }
        (AWS, "secrets-manager") => "aws-sdk-secretsmanager v1.0.0|\n",
        (AXUM, "aws-dynamodb") => "edgezero-store-aws v0.1.0|dynamodb-kv\n",
        (AXUM, "aws-dynamodb-records") => {
            "edgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records\n"
        }
        (AXUM, "celld-kv") => "edgezero-store-celld v0.1.0|kv\n",
        (AXUM, "celld-records") => "edgezero-store-celld v0.1.0|kv,records\n",
        _ => "",
    };
    format!("{root} v0.1.0|{feature}\n{extras}")
}

#[test]
fn replays_all_historical_graph_mutations_and_checks_query_order() {
    let mut counts = [0, 0];
    for line in include_str!("mutations.txt")
        .lines()
        .filter(|line| !line.starts_with('#'))
    {
        let row: Vec<_> = line.splitn(5, ';').collect();
        let &[check, replaced, old_exit, old_diagnostic, replacement] = row.as_slice() else {
            panic!("bad row: {line}");
        };
        let (queries, index) = match check {
            "geo" => (GEO, 0),
            "native-store" => (NATIVE_STORE, 1),
            _ => panic!("unknown check: {check}"),
        };
        counts[index] += 1;
        assert!(
            replaced == "-" || queries.lines().any(|query| query == replaced),
            "unknown mutation: {replaced}"
        );
        let mut calls = Vec::new();
        let mut read = |args: &[&str]| -> Result<String> {
            let query = args.join(" ");
            let good = healthy(queries, &query);
            calls.push(query.clone());
            if query != replaced {
                return Ok(good);
            }
            match replacement {
                "FAIL" => Err("injected graph failure".into()),
                "-" => Ok(String::new()),
                text => Ok(text.replace("\\n", "\n")),
            }
        };
        let result = if check == "geo" {
            geo_with(&mut read)
        } else {
            native_store_with(&mut read)
        };
        if replaced != "-" {
            assert!(
                calls.iter().any(|query| query == replaced),
                "not exercised: {line}"
            );
        }
        let expected_error = match (old_exit, replacement) {
            // The old AWS exclusion accepted an empty graph as proof; require its root now.
            ("0", "-") if replaced != "-" => Some("missing expected root package"),
            ("0", _) => None,
            // Invalid shape is diagnosed before the corresponding root check.
            (_, _) if replacement.contains("(/p)\\n") => {
                Some("missing or malformed cargo tree package/feature data")
            }
            _ => Some(
                old_diagnostic
                    .trim_start_matches("Geo dependency contract: ")
                    .split(':')
                    .next()
                    .unwrap()
                    .trim_end_matches('.'),
            ),
        };
        if let Some(diagnostic) = expected_error {
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains(diagnostic),
                "{line}: expected {diagnostic:?}; got {error:?}"
            );
            if replacement == "FAIL" {
                assert_eq!(calls.last().map(String::as_str), Some(replaced));
            }
        } else {
            result.unwrap_or_else(|error| panic!("{line}: {error}"));
            assert_eq!(calls, queries.lines().collect::<Vec<_>>());
        }
    }
    assert_eq!(counts, [33, 58]);
}

#[test]
fn allows_tokio_traits_and_checks_every_tokio_version_and_feature() {
    for data in [
        "edgezero-core v0.1.0|\n",
        "worker v0.8.5|\ntokio v1.52.3|\n",
        "worker v0.9.0|\ntokio v1.53.0|\n",
        "tokio v1.52.3|io-util,macros,sync\n",
        "tokio v1.52.3| (*)\ntokio v1.53.0|sync (*)\n",
        "tokio-util v0.7.16|rt\n",
    ] {
        Graph::parse(data)
            .unwrap()
            .portable_tokio("fixture")
            .unwrap();
    }
    for feature in [
        "fs",
        "full",
        "io-std",
        "io-uring",
        "net",
        "process",
        "rt",
        "rt-multi-thread",
        "signal",
        "time",
    ] {
        let graph = Graph::parse(&format!(
            "tokio v1.52.3|\ntokio v1.53.0|io-util,{feature},sync (*)\n"
        ))
        .unwrap();
        let error = graph.portable_tokio("fixture").unwrap_err().to_string();
        assert!(
            error.contains("Tokio runtime/native-I/O feature"),
            "{error}"
        );
        assert!(
            error.contains(&format!("tokio v1.53.0: {feature}")),
            "{error}"
        );
    }
}

#[test]
fn malformed_graphs_cannot_hide_tokio_or_an_aws_sdk() {
    for data in [
        "tokio v1.52.3\n",
        "tokio v1.52.3|rt|extra\n",
        "aws-sdk-s3 bad|\n",
    ] {
        for queries in [GEO, NATIVE_STORE] {
            let base = healthy(queries, queries.lines().next().unwrap());
            let mut read = |_: &[&str]| Ok(format!("{base}{data}"));
            let result = if queries == GEO {
                geo_with(&mut read)
            } else {
                native_store_with(&mut read)
            };
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains("missing or malformed cargo tree package/feature data"),
                "{error}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn recording_cargo_pins_exact_commands_and_fails_closed_on_aws_only_graph_exit_42() {
    use std::{fs, os::unix::fs::PermissionsExt};

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let cargo = root.join("cargo");
    let log = root.join("calls");
    fs::write(&cargo, r#"#!/bin/sh
printf '%s\n' "$*" >> calls
for expected in tree --offline --locked --edges normal --prefix none --format '{p}|{f}'; do
    if [ "$1" != "$expected" ]; then
        printf 'expected %s, got %s\n' "$expected" "$1" >&2
        exit 50
    fi
    shift
done
if [ -f fail-aws ] && [ "$*" = '-p edgezero-adapter-axum --no-default-features --features aws-stores,aws-dynamodb' ]; then
    printf 'injected AWS-only graph failure\n' >&2
    exit 42
fi
exec cat "graphs/$*"
"#).unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(root.join("graphs")).unwrap();
    let args = "tree --offline --locked --edges normal --prefix none --format {p}|{f}";
    for queries in [GEO, NATIVE_STORE] {
        for query in queries.lines() {
            fs::write(root.join("graphs").join(query), healthy(queries, query)).unwrap();
        }
        fs::write(&log, "").unwrap();
        let mut read = |query: &[&str]| cargo_tree(root, cargo.as_os_str(), query);
        if queries == GEO {
            geo_with(&mut read)
        } else {
            native_store_with(&mut read)
        }
        .unwrap();
        let expected = queries
            .lines()
            .map(|query| format!("{args} {query}\n"))
            .collect::<String>();
        assert_eq!(fs::read_to_string(&log).unwrap(), expected);
    }
    fs::write(&log, "").unwrap();
    fs::write(root.join("fail-aws"), "").unwrap();
    let error = native_store_with(&mut |query| cargo_tree(root, cargo.as_os_str(), query))
        .unwrap_err()
        .to_string();
    assert!(error.contains("injected AWS-only graph failure"), "{error}");
    let calls = fs::read_to_string(&log).unwrap();
    assert_eq!(
        calls.lines().last(),
        Some(format!("{args} {AWS_ONLY}").as_str())
    );
}
