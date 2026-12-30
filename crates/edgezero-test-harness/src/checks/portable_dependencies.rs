use crate::{Result, evidence::require};
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    path::Path,
    process::Command,
};

const CORE: &str = "edgezero-core";
const AXUM: &str = "edgezero-adapter-axum";
const CLI: &str = "edgezero-cli";
const AWS: &str = "edgezero-store-aws";
const CELLD: &str = "edgezero-store-celld";
const WASM: &[(&str, &str, &str, &str)] = &[
    (
        "edgezero-adapter-cloudflare",
        "cloudflare",
        "wasm32-unknown-unknown",
        "worker",
    ),
    (
        "edgezero-adapter-fastly",
        "fastly",
        "wasm32-wasip1",
        "fastly",
    ),
    ("edgezero-adapter-spin", "spin", "wasm32-wasip2", "spin-sdk"),
];
const TOKIO_NATIVE: &[&str] = &[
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
];
const TREE_ARGS: &[&str] = &[
    "tree",
    "--offline",
    "--locked",
    "--edges",
    "normal",
    "--prefix",
    "none",
    "--format",
    "{p}|{f}",
];

type ReadTree<'a> = dyn FnMut(&[&str]) -> Result<String> + 'a;

struct Package {
    identity: String,
    name_len: usize,
    features: String,
}

impl Package {
    fn name(&self) -> &str {
        &self.identity[..self.name_len]
    }
}

struct Graph(Vec<Package>);

impl Graph {
    fn parse(text: &str) -> Result<Self> {
        let mut packages = Vec::new();
        for line in text.lines() {
            let malformed =
                || format!("missing or malformed cargo tree package/feature data: {line:?}");
            let (identity, features) = line.split_once('|').ok_or_else(malformed)?;
            let (name, version) = identity.split_once(" v").ok_or_else(malformed)?;
            require(
                !name.is_empty()
                    && !name.contains(char::is_whitespace)
                    && version.as_bytes().first().is_some_and(u8::is_ascii_digit)
                    && !features.contains('|'),
                malformed(),
            )?;
            packages.push(Package {
                identity: identity.into(),
                name_len: name.len(),
                features: features.strip_suffix(" (*)").unwrap_or(features).into(),
            });
        }
        Ok(Self(packages))
    }

    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|package| package.name() == name)
    }

    fn features(&self, name: &str) -> &str {
        self.0
            .iter()
            .find(|package| package.name() == name)
            .map_or("", |package| &package.features)
    }

    fn identities(&self) -> BTreeSet<&str> {
        self.0
            .iter()
            .map(|package| package.identity.as_str())
            .collect()
    }

    fn reject(&self, predicate: impl Fn(&str) -> bool, message: impl AsRef<str>) -> Result<()> {
        if let Some(package) = self.0.iter().find(|package| predicate(package.name())) {
            return Err(format!("{}: {}", message.as_ref(), package.identity).into());
        }
        Ok(())
    }

    fn portable_tokio(&self, scope: &str) -> Result<()> {
        for package in self.0.iter().filter(|package| package.name() == "tokio") {
            for feature in package.features.split(',') {
                require(
                    !TOKIO_NATIVE.contains(&feature),
                    format!(
                        "Tokio runtime/native-I/O features leaked into {scope}: {}: {feature}",
                        package.identity
                    ),
                )?;
            }
        }
        Ok(())
    }
}

fn has_feature(features: &str, feature: &str) -> bool {
    features.split(',').any(|selected| selected == feature)
}

fn name_family(name: &str, base: &str) -> bool {
    name == base
        || name
            .strip_prefix(base)
            .is_some_and(|suffix| suffix.starts_with('-') && suffix.len() > 1)
}

fn aws_sdk(name: &str) -> bool {
    name == "aws-config"
        || name
            .strip_prefix("aws-sdk-")
            .is_some_and(|suffix| !suffix.is_empty())
}

fn graph(read: &mut ReadTree<'_>, package: &str, args: &[&str], scope: &str) -> Result<Graph> {
    let query: Vec<_> = ["-p", package]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let context = |error: Box<dyn std::error::Error + Send + Sync>| {
        format!("{scope} ({}): {error}", query.join(" "))
    };
    let text = read(&query).map_err(context)?;
    let graph = Graph::parse(&text).map_err(context)?;
    require(
        graph.0.first().is_some_and(|root| root.name() == package),
        format!(
            "missing expected root package in {scope}: {}",
            query.join(" ")
        ),
    )?;
    Ok(graph)
}

fn cargo_program() -> OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

fn cargo_tree(root: &Path, cargo: &OsStr, args: &[&str]) -> Result<String> {
    super::output(
        Command::new(cargo)
            .args(TREE_ARGS)
            .args(args)
            .env("LC_ALL", "C")
            .current_dir(root),
        16 * 1024 * 1024,
    )
}

fn geo_graph(read: &mut ReadTree<'_>, package: &str, args: &[&str], scope: &str) -> Result<Graph> {
    let graph = graph(read, package, args, scope)?;
    require(graph.has(CORE), format!("missing portable core in {scope}"))?;
    Ok(graph)
}

fn geo_with(read: &mut ReadTree<'_>) -> Result<()> {
    let default = geo_graph(read, AXUM, &[], "native-default")?;
    let off = geo_graph(
        read,
        AXUM,
        &["--no-default-features", "--features", "axum"],
        "native-off",
    )?;
    let on = geo_graph(
        read,
        AXUM,
        &["--no-default-features", "--features", "geo-cloudfront"],
        "native-on",
    )?;
    for (scope, graph, geo) in [
        ("native-default", &default, false),
        ("native-off", &off, false),
        ("native-on", &on, true),
    ] {
        let selected = graph.features(AXUM);
        require(
            has_feature(selected, "axum"),
            format!("axum missing in {scope}"),
        )?;
        graph.reject(aws_sdk, format!("AWS SDK leaked into {scope}"))?;
        require(
            has_feature(selected, "geo-cloudfront") == geo,
            format!(
                "geo-cloudfront {} in {scope}",
                if geo {
                    "missing"
                } else {
                    "unexpectedly selected"
                },
            ),
        )?;
    }
    let off = off.identities();
    let on = on.identities();
    require(
        off == on,
        format!(
            "geo-cloudfront changed the isolated normal dependency set: added {:?}; removed {:?}",
            on.difference(&off).collect::<Vec<_>>(),
            off.difference(&on).collect::<Vec<_>>()
        ),
    )?;

    fn portable(graph: &Graph, scope: &str) -> Result<()> {
        graph.reject(
            |name| {
                matches!(
                    name,
                    AXUM | AWS | CELLD | "reqwest" | "mio" | "socket2" | "ipnet"
                ) || name_family(name, "axum")
                    || name_family(name, "hyper")
                    || aws_sdk(name)
            },
            format!("native runtime/store/SDK leaked into {scope}"),
        )?;
        if scope == "core" {
            graph.reject(
                |name| name_family(name, "tokio"),
                "Tokio dependency leaked into portable core",
            )?;
        }
        graph.portable_tokio(scope)
    }

    portable(
        &geo_graph(read, CORE, &["--no-default-features"], "core")?,
        "core",
    )?;
    for &(package, feature, target, sdk) in WASM {
        let graph = geo_graph(
            read,
            package,
            &[
                "--no-default-features",
                "--features",
                feature,
                "--target",
                target,
            ],
            feature,
        )?;
        portable(&graph, feature)?;
        require(
            graph.has(sdk),
            format!("missing selected platform SDK in {feature}: {sdk}"),
        )?;
    }
    Ok(())
}

fn native_store_with(read: &mut ReadTree<'_>) -> Result<()> {
    fn portable(graph: &Graph, scope: &str, core: bool) -> Result<()> {
        graph.reject(
            |name| {
                aws_sdk(name)
                    || matches!(name, "reqwest" | "v8")
                    || name_family(name, "celld")
                    || (core && name_family(name, "tokio"))
            },
            format!("Native runtime/client dependency leaked into core or WASM: {scope}"),
        )?;
        graph.portable_tokio(&format!("WASM: {scope}"))
    }
    portable(
        &graph(read, CORE, &["--all-features"], "core all-features")?,
        CORE,
        true,
    )?;
    for &(package, feature, target, _) in WASM {
        portable(
            &graph(
                read,
                package,
                &["--target", target, "--features", feature],
                feature,
            )?,
            package,
            false,
        )?;
    }
    for (package, feature) in [(AWS, "dynamodb-records"), (CELLD, "records")] {
        portable(
            &graph(
                read,
                package,
                &[
                    "--target",
                    "wasm32-wasip1",
                    "--no-default-features",
                    "--features",
                    feature,
                ],
                feature,
            )?,
            package,
            false,
        )?;
    }

    fn no_defaults(read: &mut ReadTree<'_>, package: &str, feature: &str) -> Result<Graph> {
        graph(
            read,
            package,
            &["--no-default-features", "--features", feature],
            feature,
        )
    }
    fn no_sdk(graph: &Graph, scope: &str) -> Result<()> {
        graph.reject(
            aws_sdk,
            format!("AWS SDK leaked into isolated graph: {scope}"),
        )
    }
    let cli = no_defaults(read, CLI, "cli,edgezero-adapter-axum")?;
    no_sdk(&cli, CLI)?;
    no_sdk(
        &graph(read, AWS, &["--no-default-features"], "AWS bindings only")?,
        AWS,
    )?;
    no_sdk(
        &no_defaults(read, AWS, "appconfig-agent")?,
        "appconfig-agent",
    )?;
    let axum = no_defaults(read, AXUM, "axum")?;
    no_sdk(&axum, AXUM)?;

    const DYNAMODB: &str = "aws-sdk-dynamodb";
    const SECRETS: &str = "aws-sdk-secretsmanager";
    for (feature, selected, forbidden) in [
        ("dynamodb-kv", DYNAMODB, SECRETS),
        ("dynamodb-records", DYNAMODB, SECRETS),
        ("secrets-manager", SECRETS, DYNAMODB),
    ] {
        let graph = no_defaults(read, AWS, feature)?;
        require(
            graph.has(selected),
            format!("Selected AWS service SDK is missing: {selected} in {feature}"),
        )?;
        graph.reject(
            |name| name == forbidden,
            format!("AWS service SDK leaked into an independently selected provider: {feature}"),
        )?;
    }
    no_defaults(read, AXUM, "aws-stores")?.reject(
        |name| name == DYNAMODB,
        "AWS service SDK leaked into an independently selected provider: aws-stores",
    )?;

    fn celld_off(graph: &Graph, scope: &str) -> Result<()> {
        let selected = graph.features(CELLD);
        require(
            selected.is_empty(),
            format!("Live celld features leaked into isolated graph: {scope}: {selected}"),
        )
    }
    celld_off(&cli, CLI)?;
    celld_off(&axum, AXUM)?;
    celld_off(
        &no_defaults(read, AXUM, "aws-stores,aws-dynamodb")?,
        "aws-stores,aws-dynamodb",
    )?;
    let aws_records = no_defaults(read, AXUM, "aws-dynamodb-records")?;
    celld_off(&aws_records, "aws-dynamodb-records")?;
    let celld_records = no_defaults(read, AXUM, "celld-records")?;
    no_sdk(&celld_records, "celld-records")?;

    let aws_raw = no_defaults(read, AXUM, "aws-dynamodb")?;
    let celld_raw = no_defaults(read, AXUM, "celld-kv")?;
    for (package, feature, raw, records, label) in [
        (AWS, "dynamodb-records", aws_raw, aws_records, "DynamoDB"),
        (CELLD, "records", celld_raw, celld_records, "celld"),
    ] {
        require(
            !has_feature(raw.features(package), feature)
                && has_feature(records.features(package), feature),
            format!("Explicit {label} record feature forwarding failed"),
        )?;
    }

    graph(
        read,
        CELLD,
        &["--no-default-features"],
        "settings-only celld",
    )?
    .reject(
        |name| matches!(name, "reqwest" | "tokio" | CORE) || aws_sdk(name),
        "Runtime/client dependency leaked into settings-only celld",
    )?;
    for feature in ["kv", "records"] {
        let graph = no_defaults(read, CELLD, feature)?;
        no_sdk(&graph, feature)?;
        graph.reject(
            |name| {
                name_family(name, "celld")
                    || matches!(name, "v8" | "worker" | "worker-build")
                    || name
                        .strip_prefix("edgezero-adapter-")
                        .is_some_and(|suffix| !suffix.is_empty())
            },
            format!("Server/Worker/adapter dependency leaked into celld provider: {feature}"),
        )?;
        let selected = graph.features(CELLD);
        require(
            has_feature(selected, feature)
                && !has_feature(selected, "config")
                && !has_feature(selected, "records-v2"),
            format!("Celld service feature isolation failed: {feature}: {selected}"),
        )?;
    }
    Ok(())
}

pub(super) fn geo(root: &Path) -> Result<()> {
    let cargo = cargo_program();
    geo_with(&mut |args| cargo_tree(root, &cargo, args))?;
    println!("Geo default-off, native dependency equality, and portable isolation graphs passed.");
    Ok(())
}

pub(super) fn native_store(root: &Path) -> Result<()> {
    let cargo = cargo_program();
    native_store_with(&mut |args| cargo_tree(root, &cargo, args))?;
    println!("Native store SDK, WASM runtime features and celld feature isolation graphs passed.");
    Ok(())
}

#[cfg(test)]
mod tests;
