use super::runtime::{Fixture, Reply, STAGING_KEY, edit_toml, request};
use super::*;

pub(super) struct Checks<'a> {
    records: &'a mut Records,
    adapter: &'a str,
    kind: Kind,
}

impl<'a> Checks<'a> {
    pub(super) fn new(records: &'a mut Records, adapter: &'a str, kind: Kind) -> Self {
        Self {
            records,
            adapter,
            kind,
        }
    }

    fn check(&mut self, label: &str, passed: bool) -> Result<()> {
        self.records.push(json!({"event":"demo-smoke-check","adapter":self.adapter,"kind":self.kind.name(),"label":label,
            "status":if passed {"pass"} else {"fail"},"qualification":false}))?;
        require(
            passed,
            format!("{} demo smoke {}: {label}", self.adapter, self.kind.name()),
        )
    }

    fn status(&mut self, reply: &Reply, expected: u16, description: &str) -> Result<()> {
        if reply.status != expected {
            eprintln!("{description}: HTTP {}, expected {expected}", reply.status);
        }
        self.check(description, reply.status == expected)
    }

    fn greeting(&mut self, port: u16, expected: &str, label: &str) -> Result<()> {
        let reply = get(port, "/config/typed")?;
        self.status(&reply, 200, "GET /config/typed returns 200")?;
        self.check(label, reply.body == expected)
    }
}

fn send(port: u16, method: &str, path: &str, body: &str) -> Result<Reply> {
    request(port, method, path, body, Duration::from_secs(5))
}

fn get(port: u16, path: &str) -> Result<Reply> {
    send(port, "GET", path, "")
}

pub(super) fn run(
    fixture: &Fixture<'_>,
    kind: Kind,
    timeout: Duration,
    checks: &mut Checks<'_>,
) -> Result<()> {
    match kind {
        Kind::Kv => fixture.serve("server", false, None, timeout, |port| kv(port, checks)),
        Kind::Config => {
            fixture.push("push", &[], 0)?;
            fixture.serve("server", false, None, timeout, |port| config(port, checks))
        }
        Kind::Secrets => {
            let value = format!("demo-smoke-secret-{}", token());
            fixture.add_secret_binding()?;
            fixture.serve("server", false, Some(&value), timeout, |port| {
                secrets(port, &value, checks)
            })
        }
        Kind::KeyOverride => key_override(fixture, timeout, checks),
    }
}

fn health(port: u16, checks: &mut Checks<'_>) -> Result<()> {
    let reply = get(port, "/")?;
    checks.check(
        "GET / returns 200 and app-demo app",
        reply.status == 200 && reply.body == "app-demo app",
    )
}

fn kv(port: u16, checks: &mut Checks<'_>) -> Result<()> {
    health(port, checks)?;
    let increment = || send(port, "POST", "/kv/counter", "");
    checks.status(&increment()?, 200, "POST /kv/counter returns 200")?;
    let first = increment()?;
    let second = increment()?;
    let count = |reply: Reply| -> Option<u64> {
        if reply.status != 200 {
            return None;
        }
        serde_json::from_str::<Value>(&reply.body)
            .ok()?
            .get("count")?
            .as_u64()
    };
    checks.check(
        "KV counter increments",
        count(first)
            .and_then(|value| value.checked_add(1))
            .zip(count(second))
            .is_some_and(|(expected, actual)| actual == expected),
    )?;
    let path = "/kv/notes/smoke-test";
    let note = "hello from smoke test";
    checks.status(
        &send(port, "POST", path, note)?,
        201,
        "POST note returns 201",
    )?;
    let reply = get(port, path)?;
    checks.check(
        "GET note returns stored bytes",
        reply.status == 200 && reply.body == note,
    )?;
    checks.status(
        &send(port, "DELETE", path, "")?,
        204,
        "DELETE note returns 204",
    )?;
    checks.status(&get(port, path)?, 404, "deleted note returns 404")?;
    checks.status(
        &get(port, "/kv/notes/does-not-exist")?,
        404,
        "never-written note returns 404",
    )
}

fn config(port: u16, checks: &mut Checks<'_>) -> Result<()> {
    health(port, checks)?;
    checks.greeting(
        port,
        "hello from app-demo",
        "typed greeting matches app-demo.toml",
    )?;
    checks.status(
        &get(port, "/config/does.not.exist")?,
        404,
        "missing raw key returns 404",
    )?;
    checks.status(
        &get(port, "/config/GREETING")?,
        404,
        "uppercase raw key returns 404",
    )?;
    let reply = get(port, "/_app-demo/config")?;
    checks.status(&reply, 200, "effective config endpoint returns 200")?;
    let config: Value = serde_json::from_str(&reply.body)?;
    checks.check(
        "effective config preserves boolean",
        config["feature"]["new_checkout"] == false,
    )?;
    checks.check(
        "effective config preserves integer",
        config["service"]["timeout_ms"] == 1500,
    )?;
    checks.check(
        "effective config exposes the secret reference, not its value",
        config["api_token"] == "demo_api_token",
    )
}

fn secrets(port: u16, value: &str, checks: &mut Checks<'_>) -> Result<()> {
    health(port, checks)?;
    let reply = get(port, "/secrets/echo?name=SMOKE_SECRET")?;
    checks.status(&reply, 200, "allowed test secret returns 200")?;
    checks.check(
        "allowed test secret returns seeded value",
        reply.body == value,
    )?;
    let reply = get(port, "/secrets/echo?name=SMOKE_SECRET_MISSING")?;
    checks.status(&reply, 500, "missing allowed secret returns 500")?;
    checks.check(
        "missing secret is sanitized",
        reply.body.contains("internal server error")
            && !reply.body.contains("required secret is not configured"),
    )?;
    checks.check(
        "missing secret response does not disclose names or values",
        !["SMOKE_SECRET_MISSING", value]
            .iter()
            .any(|s| reply.body.contains(s)),
    )?;
    let reply = get(port, "/secrets/echo?name=API_KEY")?;
    checks.status(&reply, 400, "disallowed secret returns 400")?;
    checks.check(
        "disallowed secret returns policy error",
        reply
            .body
            .contains("only smoke-test secret names are allowed"),
    )?;
    checks.check(
        "disallowed secret response does not disclose names or values",
        !["API_KEY", value].iter().any(|s| reply.body.contains(s)),
    )
}

fn write_config(root: &Path, name: &str, greeting: &str) -> Result<()> {
    let source = fs::read_to_string(root.join("app-demo.toml"))?;
    let mut config: toml::Table = toml::from_str(&source)?;
    config.insert("greeting".into(), greeting.into());
    fs::write(root.join(name), toml::to_string(&config)?)?;
    Ok(())
}

fn key_override(fixture: &Fixture<'_>, timeout: Duration, checks: &mut Checks<'_>) -> Result<()> {
    write_config(&fixture.root, "default.toml", "default-blob")?;
    write_config(&fixture.root, "staging.toml", "staging-blob")?;
    fixture.push("push-default", &["--app-config", "default.toml"], 0)?;
    let extras = ["--app-config", "staging.toml", "--key", STAGING_KEY];
    if fixture.adapter == "fastly" {
        let log = fixture.push("reject-staging-key", &extras, 2)?;
        checks.check(
            "Fastly refuses a nondefault logical key",
            log_excerpt(&log)?.contains("Fastly uses logical config key `app_config`"),
        )?;
    } else {
        fixture.push("push-staging", &extras, 0)?;
        if fixture.adapter == "spin" {
            let config: toml::Value = toml::from_str(&fs::read_to_string(
                fixture.package.join("runtime-config.toml"),
            )?)?;
            checks.check(
                "Spin's provisioned config store uses the local SQLite file",
                config
                    .get("key_value_store")
                    .and_then(|stores| stores.get("app_config"))
                    .and_then(|store| store.get("path"))
                    .and_then(toml::Value::as_str)
                    == Some(".spin/sqlite_key_value.db")
                    && fixture.package.join(".spin/sqlite_key_value.db").is_file(),
            )?;
        }
        fixture.serve("server-staging", true, None, timeout, |port| {
            checks.greeting(port, "staging-blob", "key override returns staging value")
        })?;
    }
    fixture.serve("server-default", false, None, timeout, |port| {
        checks.greeting(port, "default-blob", "default key returns default value")
    })?;
    match fixture.adapter {
        "fastly" => fastly_chunks(fixture, timeout, checks),
        "spin" => spin_cloud(fixture, checks),
        _ => Ok(()),
    }
}

fn fastly_chunks(fixture: &Fixture<'_>, timeout: Duration, checks: &mut Checks<'_>) -> Result<()> {
    let greeting = "large-fastly-blob-".repeat(550);
    write_config(&fixture.root, "large.toml", &greeting)?;
    fixture.push("push-large", &["--app-config", "large.toml"], 0)?;
    let manifest: toml::Value =
        toml::from_str(&fs::read_to_string(fixture.package.join("fastly.toml"))?)?;
    let store = manifest
        .get("local_server")
        .and_then(|server| server.get("config_stores"))
        .and_then(|stores| stores.get("app_config"))
        .and_then(|store| store.get("contents"))
        .and_then(toml::Value::as_table)
        .ok_or("missing provisioned Fastly config store")?;
    let pointer: Value = serde_json::from_str(
        store
            .get("app_config")
            .and_then(toml::Value::as_str)
            .ok_or("missing Fastly root pointer")?,
    )?;
    checks.check(
        "Fastly emits a chunk pointer",
        pointer["edgezero_kind"] == "fastly_config_chunks",
    )?;
    checks.check(
        "Fastly emits literal dotted chunk keys",
        store
            .iter()
            .any(|(key, value)| key.contains("__edgezero_chunks.") && value.is_str()),
    )?;
    fixture.serve("server-chunks", false, None, timeout, |port| {
        checks.greeting(
            port,
            &greeting,
            "Fastly reconstructs the complete large greeting",
        )
    })
}

#[cfg(unix)]
fn spin_cloud(fixture: &Fixture<'_>, checks: &mut Checks<'_>) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    // Copy only the two manifests needed to provision an explicitly Cloud
    // target. The command PATH contains only the recording fake, even if the
    // test machine has a logged-in real Spin installation.
    let root = fixture.root.join("spin-cloud");
    let package = root.join("adapter");
    let tools = root.join("bin");
    fs::create_dir_all(&package)?;
    fs::create_dir(&tools)?;
    fs::copy(
        fixture.package.join("Cargo.toml"),
        package.join("Cargo.toml"),
    )?;
    fs::copy(
        fixture.root.join("default.toml"),
        root.join("app-demo.toml"),
    )?;
    fs::write(
        root.join("edgezero.toml"),
        r#"[app]
name = "app-demo"
[adapters.spin.adapter]
crate = "adapter"
manifest = "adapter/spin.toml"
cloud = true
[stores.config]
ids = ["app_config"]
[stores.secrets]
ids = ["default"]
"#,
    )?;
    let fake = tools.join("spin");
    let record = fixture.logs.join("cloud-spin-argv.log");
    fs::write(
        &fake,
        "#!/bin/sh\nprintf '%s\\0' \"$@\" >> \"$DEMO_SPIN_RECORD\"\n",
    )?;
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700))?;
    let cli = || -> Result<Command> {
        let mut command = fixture.cli()?;
        command
            .current_dir(&root)
            .env("PATH", &tools)
            .env("DEMO_SPIN_RECORD", &record);
        Ok(command)
    };
    command_log(
        cli()?.args(["provision", "--adapter", "spin", "--local"]),
        &fixture.logs.join("cloud-provision.log"),
        0,
        CLI_TIMEOUT,
    )?;
    let provisioned = package.join("spin.toml");
    // Give this explicitly selected cloud project a stable, distinguishable app
    // identity. No generated runtime config or SQLite settings are patched.
    edit_toml(&provisioned, |manifest| {
        manifest
            .get_mut("application")
            .and_then(toml::Value::as_table_mut)
            .ok_or("missing provisioned Spin application")?
            .insert("name".into(), "app-demo-smoke-cloud".into());
        Ok(())
    })?;
    let diff = fixture.logs.join("cloud-diff.log");
    command_log(
        cli()?.args([
            "config",
            "diff",
            "--adapter",
            "spin",
            "--format",
            "unified",
            "--no-env",
        ]),
        &diff,
        2,
        CLI_TIMEOUT,
    )?;
    checks.check(
        "Spin Cloud diff reports unsupported reads",
        log_excerpt(&diff)?.contains("Spin Cloud key-value CLI exposes no `get`"),
    )?;
    checks.check(
        "Spin Cloud diff never shells out",
        matches!(fs::symlink_metadata(&record), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
    )?;
    command_log(
        cli()?.args([
            "config",
            "push",
            "--adapter",
            "spin",
            "--key",
            STAGING_KEY,
            "--no-env",
            "--yes",
        ]),
        &fixture.logs.join("cloud-push.log"),
        0,
        CLI_TIMEOUT,
    )?;
    let argv = fs::read_to_string(record)?;
    let args = argv.split_terminator('\0').collect::<Vec<_>>();
    let expected = [
        "cloud",
        "key-value",
        "set",
        "--app",
        "app-demo-smoke-cloud",
        "--label",
        "app_config",
    ];
    let correct = args.len() == expected.len() + 1
        && args.starts_with(&expected)
        && args[expected.len()]
            .strip_prefix("app_config_staging=")
            .and_then(|blob| serde_json::from_str::<Value>(blob).ok())
            .is_some_and(|blob| {
                blob["version"] == 1
                    && blob["data"]["greeting"] == "default-blob"
                    && blob["data"]["api_token"] == "demo_api_token"
            });
    checks.check(
        "Spin Cloud write-only push records exactly one set with the expected envelope",
        correct,
    )
}

#[cfg(not(unix))]
fn spin_cloud(_fixture: &Fixture<'_>, _checks: &mut Checks<'_>) -> Result<()> {
    Err("Spin Cloud smoke recorder requires a Unix host".into())
}
