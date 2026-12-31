use crate::{evidence::*, net::Backend, *};
use std::collections::{BTreeSet, HashMap, HashSet};
mod assembly;
pub(crate) mod ci;
mod client_identity;
mod framing;
mod lifetimes;
mod overflow;
mod progress;
mod readiness;
mod record_contract;
mod response_headers;
mod reuse;
mod wire;

const CLOUDFLARE_MODULE_ENTRIES: usize = 128;
const CLOUDFLARE_MODULE_BYTES: u64 = 64 * 1024 * 1024;
const CLOUDFLARE_MODULE_DEPTH: usize = 8;

fn cloudflare_module_files(root: &Path) -> Result<Vec<String>> {
    let metadata = fs::symlink_metadata(root)?;
    require(
        metadata.is_dir() && !metadata.is_symlink(),
        "invalid module root",
    )?;
    let canonical = fs::canonicalize(root)?;
    let mut directories = vec![(canonical, 0_usize)];
    let mut files = Vec::new();
    let mut entries = 0_usize;
    let mut bytes = 0_u64;
    while let Some((directory, depth)) = directories.pop() {
        require(depth <= CLOUDFLARE_MODULE_DEPTH, "module tree is too deep")?;
        for entry in fs::read_dir(directory)? {
            entries += 1;
            require(
                entries <= CLOUDFLARE_MODULE_ENTRIES,
                "module inventory is too large",
            )?;
            let path = entry?.path();
            let metadata = fs::symlink_metadata(&path)?;
            require(
                !metadata.is_symlink(),
                "module inventory contains a symlink",
            )?;
            if metadata.is_dir() {
                directories.push((path, depth + 1));
            } else {
                require(metadata.is_file(), "module inventory contains a non-file")?;
                bytes = bytes
                    .checked_add(metadata.len())
                    .ok_or("module byte overflow")?;
                require(
                    bytes <= CLOUDFLARE_MODULE_BYTES,
                    "module bytes exceed fixture bound",
                )?;
                files.push(path.to_str().ok_or("module path is not UTF-8")?.to_owned());
            }
        }
    }
    require(!files.is_empty(), "module inventory is empty")?;
    files.sort_unstable();
    Ok(files)
}

fn cargo_build() -> Result<Command> {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command
        .current_dir(fixture_root())
        .env("EDGEZERO_FIXTURE_BUILD_ID", startup::build_id()?)
        .env("CARGO_TARGET_DIR", fixture_root().join("target"));
    Ok(command)
}

fn built_executable(output: &[u8], name: &str) -> Result<PathBuf> {
    String::from_utf8_lossy(output)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|record| {
            (record["reason"] == "compiler-artifact" && record["target"]["name"] == name)
                .then(|| record["executable"].as_str().map(PathBuf::from))
                .flatten()
        })
        .ok_or_else(|| format!("Cargo did not report an executable for {name}").into())
}
fn validate_admission_refusal(reply: &Value) -> Result<()> {
    require(
        reply["status"] == 403
            && reply["body"] == ""
            && reply["headers"].as_array().is_some_and(|fields| {
                !fields.iter().any(|field| {
                    field[0].as_str().is_some_and(|name| {
                        name.eq_ignore_ascii_case("x-fixture-finalized")
                            || name.eq_ignore_ascii_case("x-fixture-attempts")
                    })
                })
            }),
        "admission refusal wire response differs",
    )
}
/// Copies a built artifact (file or directory) into the run directory, so a
/// concurrent build into the shared target cannot swap it under a running
/// server; the copy is what gets served and fingerprinted.
fn stage(from: &Path, run: &Path) -> Result<PathBuf> {
    let to = run
        .join("artifacts")
        .join(from.file_name().ok_or("artifact has no file name")?);
    copy_tree(from, &to)?;
    Ok(to)
}
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(from)?;
    require(!metadata.is_symlink(), "staged artifact contains a symlink")?;
    if metadata.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        fs::create_dir_all(to.parent().ok_or("artifact has no parent")?)?;
        fs::copy(from, to)?;
    }
    Ok(())
}
/// Teardown shared by every runtime run. The runtime lives inside `outcome`'s
/// computation, so it has stopped by now: record client completions and guest
/// logs, then a failure carrying `fields` and `failure` context.
fn settle<T>(
    records: &mut Records,
    log: &Path,
    fields: Value,
    failure: Value,
    outcome: Result<T>,
) -> Result<T> {
    settle_events(records, log, fields, failure, outcome, Ok(logs(log)))
}

fn settle_events<T>(
    records: &mut Records,
    log: &Path,
    mut fields: Value,
    failure: Value,
    mut outcome: Result<T>,
    events: Result<Vec<Value>>,
) -> Result<T> {
    if let Some(identity) = startup::settle(log) {
        if identity["status"] != "pass" {
            fields["startup_identity"] = json!("unverified/no-credit");
            fields["qualification"] = json!(false);
            outcome = outcome.and(Err(
                "startup identity unverified/open; no case evidence is credited".into(),
            ));
        }
        records.push(annotate(identity, fields.clone()))?;
    }
    records.collect_clients(fields.clone())?;
    match events {
        Ok(values) => {
            for event in values {
                records.push(annotate(event, fields.clone()))?;
            }
        }
        Err(error) => outcome = outcome.and(Err(error)),
    }
    if let Err(error) = &outcome {
        records.push(annotate(
            annotate(json!({"status":"fail","error":error.to_string()}), fields),
            failure,
        ))?;
    }
    outcome
}
fn wrangler_runtime_config(package: &Path, main: &Path) -> Result<String> {
    let config = fs::read_to_string(package.join("wrangler.fixture.toml"))?;
    let mut skip = false;
    let mut lines = Vec::new();
    for line in config.lines() {
        if line.trim().starts_with('[') {
            skip = line.trim() == "[build]";
        }
        if skip {
            continue;
        }
        lines.push(if line.starts_with("main =") {
            format!("main = {main:?}")
        } else {
            line.to_owned()
        });
    }
    Ok(lines.join("\n") + "\n")
}

fn wasm(run: &Path, variant: &str) -> PathBuf {
    run.join("artifacts").join(wasm_name(variant))
}
fn wasm_name(variant: &str) -> String {
    let name = match variant {
        "a" => "single-request",
        "b" => "rebuild-per-request",
        "c" => "retained-app",
        "custom-a" => "custom-single-request",
        "custom-b" => "custom-rebuild-per-request",
        "custom-c" => "custom-retained-app",
        other => other,
    };
    format!("fixture-fastly-{name}.wasm")
}
fn stage_fastly_artifacts(run: &Path) -> Result<()> {
    let release = fixture_root().join("target/wasm32-wasip1/release");
    for variant in [
        "a",
        "b",
        "c",
        "custom-a",
        "custom-b",
        "custom-c",
        "logger-negative",
        "limit-requests",
        "limit-lifetime",
        "limit-memory",
        "faults",
    ] {
        stage(&release.join(wasm_name(variant)), run)?;
    }
    Ok(())
}
fn fastly_command(
    exe: &Path,
    config: &Path,
    run: &Path,
    variant: &str,
    port: u16,
) -> Result<Command> {
    let mut cmd = Command::new(exe);
    let mode = wasm_name(variant).trim_end_matches(".wasm").to_owned();
    let nonce = startup::command(&mut cmd, &mode, &startup::build_id()?);
    let launch_config = run.join(format!("launch-{nonce}.toml"));
    let mut contents = fs::read_to_string(config)?;
    contents.push_str(&format!("\n[local_server.config_stores.fixture_launch]\nformat = \"inline-toml\"\n[local_server.config_stores.fixture_launch.contents]\nnonce = {nonce:?}\n"));
    fs::write(&launch_config, contents)?;
    cmd.args(["serve", "--addr", &format!("127.0.0.1:{port}"), "--config"])
        .arg(launch_config)
        .arg(wasm(run, variant));
    Ok(cmd)
}

fn custom_initialization_contract(
    exe: &Path,
    config: &Path,
    run: &Path,
    records: &mut Records,
) -> Result<()> {
    let log = run.join("custom-initialization.log");
    let outcome = (|| -> Result<()> {
        let port = net::port()?;
        let mut command = fastly_command(exe, config, run, "custom-c", port)?;
        command
            .env("RUST_LOG", "warn,viceroy_lib::execute=info,viceroy_lib::wiggle_abi::fastly_http_downstream=trace")
            .env("RUST_LOG_PRETTY", "false");
        let _process = Process::start(&mut command, &log, port)?;
        let mut instances = Vec::new();
        let mut cursor = lifetimes::protocol::LogCursor::default();
        let mut guest = None;
        let mut dispatch_before = None;
        for (index, (path, status, attempts, initialized)) in [
            ("/health", 200, 0, false),
            ("/initialization-error", 503, 1, false),
            ("/health", 200, 1, false),
            ("/probe/recovered", 200, 2, true),
            ("/probe/retained", 200, 2, true),
        ]
        .into_iter()
        .enumerate()
        {
            reuse::before_dispatch(dispatch_before)?;
            let sent_at = Instant::now();
            let reply = req(port, path)?;
            require(
                reply["status"] == status,
                "custom initialization status mismatch",
            )?;
            let parsed: Value =
                serde_json::from_str(reply["body"].as_str().ok_or("missing body")?)?;
            if status == 503 {
                require(
                    parsed
                        == json!({"error":{"kind":"service_unavailable","message":"state unavailable","status":503}}),
                    "initialization did not use the canonical error body",
                )?;
            }
            let ordinal = index + 1;
            let deadline = sent_at
                + if ordinal < reuse::CALLBACKS {
                    reuse::WINDOW
                } else {
                    Duration::from_secs(5)
                };
            let witness = reuse::wait(
                &log,
                &mut cursor,
                guest.as_ref(),
                reply["token"]
                    .as_str()
                    .ok_or("missing initialization request token")?,
                ordinal,
                deadline,
                Instant::now,
            )?;
            records.push(
                json!({"event":"initialization-native-reuse", "ordinal":ordinal,
                "registration_handle":witness.handle, "offset":cursor.offset,
                "qualification":false}),
            )?;
            guest = Some(witness.guest);
            let value = if status == 503 {
                witness
                    .rejection
                    .ok_or("missing correlated assembly failure")?
            } else {
                parsed
            };
            instances.push(value["instance"].clone());
            let same_instance = instances.iter().all(|id| id == &instances[0]);
            if same_instance {
                require(
                    value["ordinal"] == instances.len(),
                    "recovery ordinal mismatch",
                )?;
                if initialized {
                    require(value["builds"] == 1, "recovered application was rebuilt")?;
                } else {
                    require(
                        value["retained"] == false,
                        "health or failure retained an app",
                    )?;
                }
                if status == 503 {
                    require(
                        value["attempts"] == attempts,
                        "failed assembly attempt count mismatch",
                    )?;
                    require(
                        !reply["headers"].as_array().unwrap().iter().any(|h| {
                            h[0].as_str()
                                .is_some_and(|name| name.eq_ignore_ascii_case("x-fixture-attempts"))
                        }),
                        "failed assembly used application headers",
                    )?;
                } else {
                    require(
                        reply["headers"].as_array().unwrap().iter().any(|h| {
                            h[0].as_str()
                                .is_some_and(|name| name.eq_ignore_ascii_case("x-fixture-attempts"))
                                && h[1].as_str().and_then(|v| v.parse::<u64>().ok())
                                    == Some(attempts)
                        }),
                        "lazy build attempt count mismatch",
                    )?;
                }
            }
            records.push(annotate(
                reply,
                json!({"variant":"custom-initialization", "guest":value}),
            ))?;
            dispatch_before = (ordinal < reuse::CALLBACKS).then_some(deadline);
        }
        records.push(json!({"assertion":"custom_lazy_initialization_recovery", "status":if instances.iter().all(|id| id == &instances[0]) {"pass"} else {"unverified"}, "reason":"recovery requires all five callbacks in the same guest"}))
    })();
    settle(
        records,
        &log,
        json!({"variant":"custom-initialization","repetition":0}),
        json!({"adapter":"fastly"}),
        outcome,
    )
}

pub fn fastly(args: &Args, run: &Path, records: &mut Records) -> Result<()> {
    let Some(exe) = executable("VICEROY_BIN", "viceroy") else {
        return records.push(json!({"status":"unsupported","reason":"Viceroy unavailable"}));
    };
    let version = capture_command(Command::new(&exe).arg("--version"), run, "viceroy-version")?;
    let version = String::from_utf8(version)?.trim().to_owned();
    let pins = fs::read_to_string(repository_root().join(".tool-versions"))?;
    let pin = pins
        .lines()
        .find_map(|line| line.strip_prefix("viceroy "))
        .map(str::trim)
        .ok_or("missing Viceroy pin")?;
    records.push(json!({"event":"runtime","adapter":"fastly","executable":exe,"version":version,"expected":pin}))?;
    if version.split_whitespace().nth(1) != Some(pin) {
        // Keep going: an unpinned Viceroy still gets signal, and a failure still exits 1.
        records.push(json!({"status":"unverified","adapter":"fastly","reason":format!("Viceroy version {version} does not match pinned {pin}")}))?;
    }
    if args.suite == "record-contract" {
        return record_contract::run(&exe, run, records);
    }
    if args.suite == "client-identity" {
        return client_identity::run(&exe, run, records);
    }
    if args.suite == "outbound-lifetimes" {
        return lifetimes::run("fastly", run, records);
    }
    if args.suite == "outbound-wire" {
        return wire::run("fastly", run, records);
    }
    if args.suite == "response-framing" {
        return framing::run("fastly", run, records);
    }
    if args.suite == "synthesized-headers" {
        return response_headers::run("fastly", run, records);
    }
    if args.suite == "outbound-overflow" {
        return overflow::run("fastly", run, records);
    }
    if args.suite == "assembly" {
        return assembly::fastly(&exe, run, records);
    }
    if args.suite == "outbound-progress" {
        return progress::run("fastly", run, records);
    }
    if let Some(suite) = readiness::ReadinessSuite::parse(&args.suite) {
        require(
            version.split_whitespace().nth(1) == Some(pin),
            "readiness proof requires the pinned runtime",
        )?;
        return readiness::run(&exe, run, records, suite);
    }
    checked(
        cargo_build()?
            .args([
                "build",
                "--locked",
                "--release",
                "-p",
                "fixture-fastly",
                "--bins",
                "--target",
                "wasm32-wasip1",
            ])
            .env("FIXTURE_BUILD_ROUNDS", args.construction_rounds.to_string())
            .env("FIXTURE_MAX_REQUESTS", args.max_requests.to_string()),
    )?;
    stage_fastly_artifacts(run)?;
    let config_snapshot = run.join("fastly.toml");
    fs::copy(
        fixture_root().join("crates/fixture-fastly/fastly.fixture.toml"),
        &config_snapshot,
    )?;
    if args.suite == "smoke" {
        custom_initialization_contract(&exe, &config_snapshot, run, records)?;
    }
    let mut variants = vec!["a", "b", "c", "custom-a", "custom-b", "custom-c"];
    if args.suite == "smoke" {
        variants.extend(["limit-requests", "limit-lifetime", "limit-memory"]);
    }
    let mut rng = args.seed;
    for repetition in 0..if args.suite == "benchmark" {
        args.repetitions
    } else {
        1
    } {
        // A recorded deterministic Fisher-Yates order; independent of language RNG versions.
        for i in (1..variants.len()).rev() {
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            variants.swap(i, (rng as usize) % (i + 1));
        }
        records
            .push(json!({"event":"variant_order","repetition":repetition,"variants":variants}))?;
        for variant in &variants {
            fastly_variant(
                args,
                &exe,
                &config_snapshot,
                run,
                variant,
                repetition,
                records,
            )?;
        }
    }
    if args.suite == "smoke" {
        logging(&exe, run, records)?;
        faults(&exe, run, records)?;
        progress::run("fastly", run, records)?;
    }
    if records
        .values
        .iter()
        .any(|e| e["event"] == "heap_preflight" && e["heap_mib"].is_null())
    {
        records.push(json!({"status":"unsupported","reason":"heap snapshot unavailable; memory limit unverified"}))?;
    }
    Ok(())
}

fn fastly_variant(
    args: &Args,
    exe: &Path,
    config: &Path,
    run: &Path,
    variant: &str,
    repetition: usize,
    records: &mut Records,
) -> Result<()> {
    records.push(json!({"event":"build","variant":variant,"repetition":repetition,"target":"wasm32-wasip1","artifact":artifact(&wasm(run, variant))?,"config":artifact(config)?}))?;
    let log = run.join(format!("{variant}-{repetition}.log"));
    let mut declared = DeclaredKvChecks::default();
    let outcome = (|| -> Result<()> {
        let backend = Backend::start()?;
        let port = net::port()?;
        let _process = Process::start(
            &mut fastly_command(exe, config, run, variant, port)?,
            &log,
            port,
        )?;
        let seen = fastly_probes(args, port, variant, repetition, records)?;
        if args.suite == "smoke" && variant.starts_with("custom-") {
            custom_delivery_checks(port, &backend, &log, variant, repetition, records)?;
        }
        if ["c", "custom-c"].contains(&variant) {
            thread::sleep(Duration::from_secs(2));
            let reply = req(port, "/probe/after-idle")?;
            require(
                !seen.contains_key(
                    guest(&reply)?["instance"]
                        .as_str()
                        .ok_or("missing instance")?,
                ),
                "idle guest was reused",
            )?;
            records.push(annotate(
                reply,
                json!({"variant":variant,"repetition":repetition,"assertion":"idle_fresh_initialization"}),
            ))?;
        }
        if args.suite == "smoke" && variant == "c" {
            declared_kv_checks("fastly", port, &log, records, &mut declared)?;
        }
        let bindings = req(port, "/bindings")?;
        require(
            guest(&bindings)? == json!({"config":true,"kv":true,"secrets":true,"unknown":false}),
            "binding mismatch",
        )?;
        records.push(annotate(
            bindings,
            json!({"variant":variant,"repetition":repetition,"assertion":"binding_reads"}),
        ))?;
        require(
            cookie_values(&req(port, "/cookies")?["headers"])
                == vec!["first=1; Path=/", "second=2; Path=/"],
            "duplicate cookies lost",
        )?;
        require(
            req(port, "/rendered-error")?["status"] == 400,
            "rendered error mismatch",
        )?;
        require(
            req(port, "/probe/after")?["status"] == 200,
            "request after error failed",
        )?;
        if variant.starts_with("custom-") {
            custom_stream_checks(port, &backend, &log, variant, repetition, records)?;
        }
        if args.suite == "smoke" {
            for kind in ["buffered", "stream"] {
                let reply = req(port, &format!("/delivery-compression/{kind}"))?;
                let fields = reply["headers"]
                    .as_array()
                    .ok_or("missing delivery headers")?;
                let values = |name: &str| {
                    fields
                        .iter()
                        .filter(|field| {
                            field[0]
                                .as_str()
                                .is_some_and(|key| key.eq_ignore_ascii_case(name))
                        })
                        .filter_map(|field| field[1].as_str())
                        .collect::<Vec<_>>()
                };
                require(
                    reply["status"] == 200
                        && reply["body"] == "firstsecond"
                        && values("x-compress-hint") == ["on"]
                        && values("etag") == ["W/\"fixture\""]
                        && values("vary") == ["Origin", "Accept-Encoding"]
                        && values("content-encoding").is_empty(),
                    format!("{variant} {kind} delivery compression: {reply}"),
                )?;
                records.push(annotate(
                    reply,
                    json!({"variant":variant,"repetition":repetition,
                    "assertion":"delivery_compression","kind":kind}),
                ))?;
            }
            smoke_origin_checks(port, &backend, &log, variant, repetition, records)?;
        }
        if variant.starts_with("limit-") {
            await_evidence(|| validate_limit_summaries(&logs(&log)))?;
        }
        records.push(json!({"status":"pass","variant":variant,"repetition":repetition,"assertions":["initialization","isolation","cookies","rendered_error"]}))
    })();
    let teardown = if args.suite == "smoke" && variant == "c" {
        finish_declared_kv_checks("fastly", &log, records, &declared)
    } else {
        Ok(())
    };
    settle(
        records,
        &log,
        json!({"variant":variant,"repetition":repetition}),
        json!({"adapter":"fastly"}),
        outcome.and(teardown),
    )
}

fn custom_delivery_checks(
    port: u16,
    backend: &Backend,
    log: &Path,
    variant: &str,
    repetition: usize,
    records: &mut Records,
) -> Result<()> {
    for case in ["refuse", "admission-abort", "detached-abort"] {
        let token = token();
        let response = net::request(
            port,
            &format!("/delivery/{case}"),
            &token,
            Some(&backend.url(&format!("/chunks?token={token}"))),
            None,
        );
        let wire = match response {
            Ok(reply) if case == "refuse" => {
                validate_admission_refusal(&reply)?;
                reply
            }
            Ok(reply) => {
                // Viceroy execute.rs closes an unused sender with Response::default(). Its hyper
                // 1.x server adds `connection: close` because the request disabled keep-alive.
                require(
                    reply["status"] == 200
                        && reply["body"] == ""
                        && reply["headers"].as_array().is_some_and(|fields| {
                            fields.iter().all(|field| {
                                field[0] == "date"
                                    || (field[0] == "content-length" && field[1] == "0")
                                    || (field[0] == "connection" && field[1] == "close")
                            })
                        }),
                    "abort differs from Viceroy's empty default response",
                )?;
                json!({"host_default_after_no_send":reply,"not_edgezero_egress":true})
            }
            Err(error) if case != "refuse" => {
                require(
                    error.downcast_ref::<net::ResponseHeadAborted>().is_some(),
                    "abort must not time out or fail after a partial head",
                )?;
                json!({"closed_before_head":true})
            }
            Err(error) => return Err(error),
        };
        await_evidence(|| {
            require(
                logs(log)
                    .iter()
                    .any(|event| event["event"] == "guest_completed" && event["token"] == token),
                "missing policy delivery callback completion",
            )
        })?;
        let events = logs(log);
        let expected = if case == "refuse" {
            json!({"disposition":"detached","commitment":"Committed","body_kind":"Application","outcome":"Completed","fallback":null,"may_send_native":false})
        } else {
            json!({"disposition":"aborted","commitment":null,"body_kind":null,"outcome":null,"fallback":null,"may_send_native":false})
        };
        validate_fastly_delivery_report(&token, &events, &expected)?;
        for (name, count) in [
            ("prepare_called", 1),
            ("finalize_called", 0),
            ("admission_entered", usize::from(case != "detached-abort")),
            ("guest_completed", 1),
        ] {
            require(
                events
                    .iter()
                    .filter(|event| event["event"] == name && event["token"] == token)
                    .count()
                    == count,
                format!("policy delivery {name} count differs"),
            )?;
        }
        let report = events
            .iter()
            .find(|event| event["event"] == "delivery_report" && event["token"] == token)
            .ok_or("missing delivery report")?;
        let position = |name: &str| {
            events
                .iter()
                .position(|event| event["event"] == name && event["token"] == token)
                .ok_or("missing policy lifecycle witness")
        };
        require(
            position("request_start")? < position("prepare_called")?
                && position("prepare_called")? < position("delivery_report")?
                && position("delivery_report")? < position("guest_completed")?,
            "policy delivery lifecycle ordering differs",
        )?;
        require(
            events
                .iter()
                .filter(|event| event["token"] == token && event.get("instance").is_some())
                .all(|event| {
                    event["instance"] == report["instance"]
                        && event
                            .get("ordinal")
                            .is_none_or(|ordinal| Some(ordinal) == report.get("ordinal"))
                }),
            "policy delivery crossed a request instance or ordinal",
        )?;
        require(
            report.get("bytes_written")
                == Some(&if case == "refuse" {
                    json!(0)
                } else {
                    Value::Null
                })
                && report.get("no_attempt_reason") == Some(&Value::Null),
            "policy delivery report invented bytes or a no-attempt cause",
        )?;
        if case == "detached-abort" {
            let start = events
                .iter()
                .position(|event| event["event"] == "request_start" && event["token"] == token)
                .ok_or("missing request start")?;
            let end = events
                .iter()
                .position(|event| event["event"] == "guest_completed" && event["token"] == token)
                .ok_or("missing request end")?;
            require(
                start < end
                    && events[start..end]
                        .iter()
                        .filter(|event| {
                            event["event"] == "detached_abort_factory"
                                && event["instance"] == report["instance"]
                                && event["error_kind"] == "uri_too_long"
                                && event["status"] == 414
                        })
                        .count()
                        == 1,
                "missing normalized-error abort factory witness",
            )?;
        }
        require(
            !backend
                .receipts
                .lock()
                .unwrap()
                .contains(&format!("/post-send?token={token}")),
            "detached or aborted delivery scheduled post-send work",
        )?;
        require(
            !backend
                .receipts
                .lock()
                .unwrap()
                .contains(&format!("/chunks?token={token}")),
            "policy refusal or abort contacted the unused backend",
        )?;
        records.push(json!({"event":"admission-delivery","variant":variant,"repetition":repetition,"case":case,"token":token,"status":"pass","client":wire,"qualification":false}))?;
    }
    Ok(())
}

const DECLARED_KV_FAILURE_CASES: [(&str, u16, usize); 7] = [
    ("/declared-kv/free", 200, 0),
    ("/declared-kv/missing/read", 500, 1),
    ("/declared-kv/missing/read", 500, 1),
    ("/declared-kv/free", 200, 1),
    ("/declared-kv/missing/write", 500, 1),
    ("/declared-kv/missing/delete", 500, 1),
    ("/declared-kv/missing/list", 500, 1),
];
const DECLARED_KV_LINKED_OPERATIONS: [&str; 7] =
    ["write", "read", "list", "delete", "read", "list", "delete"];

struct DeclaredKvRequest {
    token: String,
    path: String,
    instance: Option<String>,
}

#[derive(Default)]
struct DeclaredKvChecks {
    instance: Option<String>,
    requests: Vec<DeclaredKvRequest>,
}

impl DeclaredKvChecks {
    fn failed_instances(&self) -> BTreeSet<&str> {
        self.requests
            .iter()
            .filter(|request| request.path.starts_with("/declared-kv/missing/"))
            .filter_map(|request| request.instance.as_deref())
            .collect()
    }

    fn warning_count(&self, text: &str, adapter: &str) -> Result<usize> {
        let failed = self.failed_instances();
        let count = if adapter == "fastly" {
            declared_kv_warning_count(text)
        } else {
            let instances: BTreeSet<_> = self
                .requests
                .iter()
                .filter_map(|request| request.instance.as_deref())
                .collect();
            let mut count = 0;
            for instance in instances {
                let observed = provider_kv_warning_count(text, adapter, instance);
                require(
                    observed == usize::from(failed.contains(instance)),
                    "declared KV warning count mismatch within an instance",
                )?;
                count += observed;
            }
            count
        };
        require(count == failed.len(), "declared KV warning count mismatch")?;
        Ok(count)
    }

    fn validate(&self, events: &[Value], adapter: &str) -> Result<()> {
        require(
            self.requests.len()
                == DECLARED_KV_FAILURE_CASES.len() + DECLARED_KV_LINKED_OPERATIONS.len(),
            "declared KV matrix did not execute every request",
        )?;
        let prefix_instance = self
            .instance
            .as_deref()
            .ok_or("missing declared KV instance")?;
        let mut tokens = HashSet::new();
        for (index, request) in self.requests.iter().enumerate() {
            require(
                tokens.insert(request.token.as_str()),
                "declared KV request token reused",
            )?;
            let expected = request
                .instance
                .as_deref()
                .ok_or("missing declared KV request instance")?;
            if let Some((path, _, _)) = DECLARED_KV_FAILURE_CASES.get(index) {
                require(
                    request.path == *path && (index >= 4 || expected == prefix_instance),
                    "declared KV failure prefix changed or turned over",
                )?;
            } else {
                let operation =
                    DECLARED_KV_LINKED_OPERATIONS[index - DECLARED_KV_FAILURE_CASES.len()];
                require(
                    request.path == format!("/declared-kv/linked/{operation}"),
                    "declared KV linked sequence changed",
                )?;
            }
            validate_declared_kv_lifecycle(
                events,
                &request.token,
                Some(expected),
                if adapter == "fastly" {
                    "Completed"
                } else {
                    "HostHandoff"
                },
            )?;
            validate_declared_kv_operation(
                events,
                &request.token,
                expected,
                adapter,
                &request.path,
            )?;
        }
        Ok(())
    }
}

fn validate_declared_kv_operation(
    events: &[Value],
    token: &str,
    instance: &str,
    adapter: &str,
    path: &str,
) -> Result<()> {
    let matching: Vec<_> = events
        .iter()
        .filter(|event| {
            event["token"] == token
                && matches!(
                    event["event"].as_str(),
                    Some(
                        "request_start"
                            | "declared_kv_enter"
                            | "declared_kv_result"
                            | "egress_terminal"
                    )
                )
        })
        .collect();
    if path == "/declared-kv/free" {
        return require(
            matching.len() == 2
                && matching[0]["event"] == "request_start"
                && matching[1]["event"] == "egress_terminal",
            "KV-free route invoked an operation handler or reordered its lifecycle",
        );
    }
    let (store, operation) = path
        .strip_prefix("/declared-kv/")
        .and_then(|path| path.split_once('/'))
        .ok_or("invalid declared KV fixture path")?;
    require(
        matching.len() == 4
            && matching[0]["event"] == "request_start"
            && matching[1]["event"] == "declared_kv_enter"
            && matching[2]["event"] == "declared_kv_result"
            && matching[3]["event"] == "egress_terminal",
        "declared KV handler/result receipt missing, repeated or reordered",
    )?;
    require(
        matching.iter().all(|event| event["instance"] == instance)
            && matching[1..3]
                .iter()
                .all(|event| event["store"] == store && event["operation"] == operation),
        "declared KV operation receipt mismatched its request",
    )?;
    let (outcome, reason) = if store == "missing" {
        (
            "open-failed",
            json!(if adapter == "spin" {
                "InvalidConfiguration"
            } else {
                "MissingBinding"
            }),
        )
    } else {
        ("success", json!(null))
    };
    require(
        matching[2]["outcome"] == outcome && matching[2]["reason"] == reason,
        "declared KV operation lost its typed outcome",
    )
}

fn finish_declared_kv_checks(
    adapter: &str,
    log: &Path,
    records: &mut Records,
    checks: &DeclaredKvChecks,
) -> Result<()> {
    let text = fs::read_to_string(log)?;
    let warnings = checks.warning_count(&text, adapter);
    let count = warnings.as_ref().ok().copied();
    let result = checks
        .validate(&logs(log), adapter)
        .and(warnings.map(|_count| ()));
    records.push(json!({"event":"declared-kv-after-shutdown","adapter":adapter,"instance":checks.instance,"failed_instances":checks.failed_instances(),"requests":checks.requests.len(),"warnings":count,"status":if result.is_ok() {"pass"} else {"fail"},"error":result.as_ref().err().map(ToString::to_string),"qualification":false}))?;
    result
}

fn declared_kv_warning_count(text: &str) -> usize {
    text.lines()
        .filter(|line| {
            line.starts_with("fixture-logs :: ")
                && line.contains(
                    "declared Fastly KV store 'missing_fixture_kv' failed to open: missing binding",
                )
        })
        .count()
}

fn validate_declared_kv_lifecycle(
    events: &[Value],
    token: &str,
    expected_instance: Option<&str>,
    expected_outcome: &str,
) -> Result<String> {
    let starts: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "request_start" && event["token"] == token)
        .collect();
    let ends: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "egress_terminal" && event["token"] == token)
        .collect();
    require(
        starts.len() == 1 && ends.len() == 1,
        "declared KV request lost exactly-once lifecycle evidence",
    )?;
    let current = starts[0]["instance"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or("missing declared KV instance")?;
    require(
        expected_instance.is_none_or(|expected| expected == current),
        "declared KV sandbox turnover: deduplication unverified",
    )?;
    require(
        ends[0]["instance"] == starts[0]["instance"]
            && ends[0]["outcome"] == expected_outcome
            && ends[0]["body_kind"] == "Application"
            && ends[0].get("fallback") == Some(&Value::Null),
        "declared KV terminal disposition mismatch",
    )?;
    Ok(current.to_owned())
}

fn provider_kv_warning_count(text: &str, adapter: &str, instance: &str) -> usize {
    let (platform, reason) = if adapter == "spin" {
        ("Spin", "invalid binding configuration")
    } else {
        ("Cloudflare", "missing binding")
    };
    let message =
        format!("declared {platform} KV store 'missing_fixture_kv' failed to open: {reason}");
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| {
            event["event"] == "fixture_log"
                && event["instance"] == instance
                && event["level"] == "WARN"
                && event["target"] == "edgezero::boot"
                && event["message"] == message
        })
        .count()
}

fn validate_declared_kv_linked_response(response: &Value, expected: &Value) -> Result<()> {
    require(
        guest(response)?.get("kv_outcome") == Some(expected),
        "linked KV operation failed after declared failure",
    )
}

fn validate_declared_kv_guest(response: &Value, token: &str, instance: &str) -> Result<()> {
    let body = guest(response)?;
    require(
        body.get("token").and_then(Value::as_str) == Some(token)
            && body.get("instance").and_then(Value::as_str) == Some(instance),
        "declared KV success body does not match its request lifecycle",
    )
}

fn declared_kv_checks(
    adapter: &str,
    port: u16,
    log: &Path,
    records: &mut Records,
    checks: &mut DeclaredKvChecks,
) -> Result<()> {
    for (index, (path, status, warnings)) in DECLARED_KV_FAILURE_CASES.into_iter().enumerate() {
        let token = token();
        checks.requests.push(DeclaredKvRequest {
            token: token.clone(),
            path: path.to_owned(),
            instance: None,
        });
        let response = net::request(port, path, &token, None, None)?;
        require(response["status"] == status, "declared KV status mismatch")?;
        if status == 200 {
            let value = guest(&response)?;
            require(
                value["declared_kv"] == true
                    && value["default_kv"] == true
                    && value["unknown_kv"] == false
                    && value["builds"] == 1,
                "declared KV registry or retained application mismatch",
            )?;
        } else {
            let body = response["body"]
                .as_str()
                .ok_or("missing declared KV error body")?;
            let public: Value = serde_json::from_str(body)?;
            require(
                public
                    == json!({"error":{"kind":"internal","message":"internal server error","status":500}}),
                "declared KV error gained provider diagnostics",
            )?;
        }
        let mut current = None;
        await_evidence(|| {
            current = Some(validate_declared_kv_lifecycle(
                &logs(log),
                &token,
                if index < 4 {
                    checks.instance.as_deref()
                } else {
                    None
                },
                if adapter == "fastly" {
                    "Completed"
                } else {
                    "HostHandoff"
                },
            )?);
            validate_declared_kv_operation(
                &logs(log),
                &token,
                current.as_deref().ok_or("missing declared KV instance")?,
                adapter,
                path,
            )?;
            Ok(())
        })?;
        checks
            .requests
            .last_mut()
            .ok_or("missing declared KV request")?
            .instance = current.clone();
        if index < 4 {
            checks.instance = current.clone();
        }
        if status == 200 {
            validate_declared_kv_guest(
                &response,
                &token,
                current.as_deref().ok_or("missing declared KV instance")?,
            )?;
        }
        let text = fs::read_to_string(log)?;
        let count = checks.warning_count(&text, adapter)?;
        require(
            index >= 4 || count == warnings,
            "declared KV prefix warning count mismatch",
        )?;
        records.push(json!({"event":"declared-kv-case","adapter":adapter,"path":path,"token":token,"instance":current,
            "client":response,"warnings":count,"status":"pass","qualification":false}))?;
    }
    for (operation, expected) in [
        ("write", json!("written")),
        ("read", json!("f8-value")),
        ("list", json!(["f8-key"])),
        ("delete", json!("deleted")),
        ("read", json!(null)),
        ("list", json!([])),
        // The read and list above prove the key is gone: deleting a missing key must succeed on every adapter.
        ("delete", json!("deleted")),
    ] {
        let path = format!("/declared-kv/linked/{operation}");
        let token = token();
        checks.requests.push(DeclaredKvRequest {
            token: token.clone(),
            path: path.clone(),
            instance: None,
        });
        let response = net::request(port, &path, &token, None, None)?;
        validate_declared_kv_linked_response(&response, &expected)?;
        let mut linked_instance = None;
        await_evidence(|| {
            linked_instance = Some(validate_declared_kv_lifecycle(
                &logs(log),
                &token,
                None,
                if adapter == "fastly" {
                    "Completed"
                } else {
                    "HostHandoff"
                },
            )?);
            validate_declared_kv_operation(
                &logs(log),
                &token,
                linked_instance
                    .as_deref()
                    .ok_or("missing linked KV instance")?,
                adapter,
                &path,
            )?;
            Ok(())
        })?;
        checks
            .requests
            .last_mut()
            .ok_or("missing linked KV request")?
            .instance = linked_instance.clone();
        validate_declared_kv_guest(
            &response,
            &token,
            linked_instance
                .as_deref()
                .ok_or("missing linked KV instance")?,
        )?;
        records.push(json!({"event":"declared-kv-linked","adapter":adapter,"operation":operation,"instance":linked_instance,"client":response,"status":"pass","qualification":false}))?;
    }
    checks.warning_count(&fs::read_to_string(log)?, adapter)?;
    checks.validate(&logs(log), adapter)
}
fn fastly_probes(
    args: &Args,
    port: u16,
    variant: &str,
    repetition: usize,
    records: &mut Records,
) -> Result<HashMap<String, Value>> {
    let mut seen: HashMap<String, Value> = HashMap::new();
    let mut reused = false;
    for _ in 0..if args.suite == "benchmark" {
        args.requests
    } else {
        5
    } {
        let token = token();
        let reply = net::request(port, &format!("/probe/{token}"), &token, None, None)?;
        let value = guest(&reply)?;
        require(
            value["token"] == token && value["path"] == token && value["body"] == token,
            format!("request isolation: {value}"),
        )?;
        if let Some(previous) = seen.get(value["instance"].as_str().ok_or("missing instance")?) {
            reused = true;
            require(
                value["ordinal"].as_u64() > previous["ordinal"].as_u64()
                    && value["correlation"] != previous["correlation"],
                "reuse ordinal/correlation mismatch",
            )?;
        }
        require(
            value["mutated"] == variant.starts_with("custom-"),
            "raw request mutation mismatch",
        )?;
        if variant.starts_with("custom-") {
            require(
                reply["headers"].as_array().unwrap().iter().any(|h| {
                    h[0].as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case("x-fixture-finalized"))
                        && h[1] == token
                }),
                "request-specific response extension was lost or leaked",
            )?;
        }
        match variant {
            "c" | "custom-c" => require(
                value["ordinal"]
                    .as_u64()
                    .is_some_and(|n| n <= args.max_requests as u64)
                    && value["builds"] == 1,
                "retained app initialization mismatch",
            )?,
            "b" | "custom-b" => require(
                value["builds"] == value["ordinal"],
                "per-request initialization mismatch",
            )?,
            _ => require(
                value["ordinal"] == 1 && value["builds"] == 1,
                "single-request initialization mismatch",
            )?,
        }
        validate_shared_state(&value, ["c", "custom-c"].contains(&variant))?;
        seen.insert(value["instance"].as_str().unwrap().into(), value.clone());
        records.push(annotate(
            reply,
            json!({"variant":variant,"repetition":repetition,"guest":value,"workload":"probe"}),
        ))?;
    }
    if ["b", "c", "custom-b", "custom-c"].contains(&variant) && !reused {
        records.push(json!({"status":"unverified","variant":variant,"repetition":repetition,"reason":"no actual guest reuse observed"}))?;
    }
    Ok(seen)
}
fn custom_stream_checks(
    port: u16,
    backend: &Backend,
    log: &Path,
    variant: &str,
    repetition: usize,
    records: &mut Records,
) -> Result<()> {
    let token = token();
    let stream = net::request(
        port,
        "/stream",
        &token,
        Some(&backend.url(&format!("/chunks?token={token}"))),
        Some(&backend.release),
    )?;
    require(
        stream["body"] == "firstsecond",
        "progressive stream mismatch",
    )?;
    require(
        stream["headers"].as_array().unwrap().iter().any(|h| {
            h[0].as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("x-fixture-finalized"))
                && h[1] == token
        }),
        "response not finalized",
    )?;
    await_evidence(|| validate_post_send(&token, &backend.receipts.lock().unwrap(), &logs(log)))?;
    records.push(annotate(
        stream,
        json!({"variant":variant,"repetition":repetition,"assertion":"progressive_stream_and_post_send"}),
    ))?;
    *backend.release.0.lock().unwrap() = false;
    let large_token = crate::token();
    let large = net::request(
        port,
        "/stream",
        &large_token,
        Some(&backend.url("/chunks?large=1")),
        Some(&backend.release),
    )?;
    let large_body = large["body"].as_str().ok_or("missing large body")?;
    require(
        large_body.starts_with("first") && large_body.len() == 5 + 256 * 1024,
        "large stream truncated",
    )?;
    records.push(annotate(
        large,
        json!({"variant":variant,"repetition":repetition,"assertion":"large_progressive_stream"}),
    ))?;
    // Trigger truncation only after the downstream client has observed the partial body.
    *backend.release.0.lock().unwrap() = false;
    let failure_token = crate::token();
    let failure = net::request(
        port,
        "/stream-error",
        &failure_token,
        Some(&backend.url(&format!("/abort?gated=1&token={failure_token}"))),
        Some(&backend.release),
    );
    let failure = match failure {
        Ok(reply) => {
            return Err(format!("interrupted stream unexpectedly completed: {reply}").into());
        }
        Err(error) => error,
    };
    let partial = failure
        .downcast_ref::<net::InterruptedResponse>()
        .ok_or("stream failure occurred before response body: not post-commit evidence")?;
    require(
        partial.status == 200 && partial.body == b"partial",
        "missing partial committed response",
    )?;
    await_evidence(|| {
        require(
            logs(log)
                .iter()
                .any(|e| e["event"] == "post_commit_error" && e["token"] == failure_token),
            "missing correlated post-commit error",
        )
    })?;
    await_evidence(|| {
        validate_post_send(
            &failure_token,
            &backend.receipts.lock().unwrap(),
            &logs(log),
        )
    })?;
    validate_fastly_delivery_report(
        &failure_token,
        &logs(log),
        &json!({"disposition":"routed",
        "commitment":"Committed","body_kind":"Application","outcome":"SourceError",
        "fallback":null,"may_send_native":false}),
    )?;
    records.push(json!({"event":"expected_stream_error","variant":variant,"repetition":repetition,"token":failure_token,"status_code":partial.status,"partial_body":String::from_utf8_lossy(&partial.body),"source":"controlled_backend_abort"}))?;
    let fallback_token = crate::token();
    let fallback = net::request(
        port,
        "/probe/framing-fallback",
        &fallback_token,
        Some(&backend.url(&format!("/chunks?token={fallback_token}"))),
        None,
    )?;
    require(
        fallback["status"] == 500 && fallback["body"] == "internal server error",
        "framing fallback wire mismatch",
    )?;
    await_evidence(|| {
        require(
            logs(log).iter().any(|event| {
                event["event"] == "guest_completed" && event["token"] == fallback_token
            }),
            "missing fallback callback completion",
        )
    })?;
    validate_fastly_delivery_report(
        &fallback_token,
        &logs(log),
        &json!({"disposition":"routed",
        "commitment":"Committed","body_kind":"Fallback","outcome":"ConversionError",
        "fallback":"Completed","may_send_native":false}),
    )?;
    require(
        !backend
            .receipts
            .lock()
            .unwrap()
            .contains(&format!("/post-send?token={fallback_token}")),
        "fallback incorrectly scheduled post-send work",
    )?;
    records.push(annotate(fallback, json!({"variant":variant,"repetition":repetition,"token":fallback_token,"assertion":"reported_fallback_skips_post_send"})))
}
fn smoke_origin_checks(
    port: u16,
    backend: &Backend,
    log: &Path,
    variant: &str,
    repetition: usize,
    records: &mut Records,
) -> Result<()> {
    for repeat in 0..3 {
        let reply = net::request(
            port,
            "/origin/repeated",
            &token(),
            Some(&backend.url("/ok")),
            None,
        )?;
        require(
            reply["status"] == 200 && reply["body"] == "ok",
            "repeated origin failed",
        )?;
        records.push(annotate(reply, json!({"variant":variant,"repetition":repetition,"origin_repeat":repeat,"assertion":"bounded_repeated_origin"})))?;
    }
    for origin in 0..3 {
        let distinct = Backend::start()?;
        let reply = net::request(
            port,
            &format!("/origin/{origin}"),
            &token(),
            Some(&distinct.url("/ok")),
            None,
        )?;
        require(
            reply["status"] == 200 && reply["body"] == "ok",
            "distinct origin failed",
        )?;
        records.push(annotate(
            reply,
            json!({"variant":variant,"repetition":repetition,"assertion":"bounded_distinct_origin"}),
        ))?;
    }
    if ["custom-b", "custom-c"].contains(&variant) {
        let token = token();
        if let Ok(failed) = net::request(port, "/panic", &token, None, None) {
            require(
                failed["status"].as_u64().is_some_and(|s| s >= 500),
                "panic did not fail",
            )?;
        }
        let fresh = req(port, "/probe/fresh")?;
        let value = guest(&fresh)?;
        let mut failed_guest = Value::Null;
        await_evidence(|| {
            failed_guest = logs(log)
                .iter()
                .find(|e| e["event"] == "request_start" && e["token"] == token)
                .map(|e| e["instance"].clone())
                .ok_or("missing panic attempt")?;
            Ok(())
        })?;
        require(value["instance"] != failed_guest, "terminated guest reused")?;
        records.push(annotate(fresh,json!({"variant":variant,"repetition":repetition,"assertion":"terminated_guest_not_reused","failed_guest":failed_guest})))?;
    }
    Ok(())
}
fn logging(exe: &Path, run: &Path, records: &mut Records) -> Result<()> {
    let base =
        fs::read_to_string(fixture_root().join("crates/fixture-fastly/fastly.fixture.toml"))?;
    let config = run.join("logging.toml");
    fs::write(&config, base)?;
    for variant in ["b", "c", "custom-c", "logger-negative"] {
        let log = run.join(format!("logging-{variant}.log"));
        let outcome = (|| -> Result<()> {
            let port = net::port()?;
            let process = Process::start(
                &mut fastly_command(exe, &config, run, variant, port)?,
                &log,
                port,
            )?;
            let mut replies = Vec::new();
            for _ in 0..if variant == "logger-negative" { 2 } else { 3 } {
                replies.push(req(port, "/probe/log")?);
            }
            drop(process);
            records.push(json!({"event":"logging_check","variant":variant,"statuses":replies.iter().map(|r|r["status"].clone()).collect::<Vec<_>>(),"log_file":log.file_name().map(|n| n.to_string_lossy())}))?;
            if variant == "logger-negative" {
                let starts = logs(&log)
                    .into_iter()
                    .filter(|e| e["event"] == "request_start")
                    .collect::<Vec<_>>();
                let status = validate_negative_logging(&replies, &starts)?;
                records.push(json!({"status":status,"assertion":"repeated_logger_installation","variant":variant}))?;
            } else {
                let guests = replies.iter().map(guest).collect::<Result<Vec<_>>>()?;
                let text = fs::read_to_string(&log)?;
                let delivered = text
                    .lines()
                    .filter(|l| l.starts_with("fixture-logs :: "))
                    .filter_map(|l| {
                        l.rsplit_once("fixture request ")
                            .map(|(_, v)| v.trim().to_owned())
                    })
                    .collect::<Vec<_>>();
                let status = validate_logging(&guests, &delivered)?;
                records.push(json!({"status":status,"assertion":"named_endpoint_receipt","variant":variant,"received":delivered.len()}))?;
            }
            Ok(())
        })();
        settle(
            records,
            &log,
            json!({"variant":format!("logging-{variant}"),"repetition":0}),
            json!({"adapter":"fastly"}),
            outcome,
        )?;
    }
    Ok(())
}
pub fn provider(name: &str, args: &Args, run: &Path, records: &mut Records) -> Result<()> {
    if args.suite == "outbound-lifetimes" {
        return lifetimes::run(name, run, records);
    }
    if args.suite == "outbound-wire" {
        return wire::run(name, run, records);
    }
    if args.suite == "synthesized-headers" {
        return response_headers::run(name, run, records);
    }
    if args.suite == "response-framing" {
        return framing::run(name, run, records);
    }
    if args.suite == "assembly" {
        return assembly::provider(name, run, records);
    }
    if args.suite == "outbound-overflow" {
        return overflow::run(name, run, records);
    }
    if args.suite == "outbound-progress" {
        return progress::run(name, run, records);
    }
    let package = fixture_root()
        .join("crates")
        .join(format!("fixture-{name}"));
    let Some((exe, staged)) = provider_build(name, &package, run, records)? else {
        return Ok(());
    };
    let modes = if name == "axum" {
        vec!["retained"]
    } else {
        vec!["per-request", "retained"]
    };
    for mode in modes {
        let port = net::port()?;
        let mut command = provider_command(name, mode, &exe, &staged, &package, run, port)?;
        let log = run.join(format!("{name}-{mode}.log"));
        let mut failure = json!({"phase":"startup"});
        let mut declared = DeclaredKvChecks::default();
        let outcome = Process::start(&mut command, &log, port).and_then(|_process| {
            // Establish single-instance dedup before overlap creates additional instances.
            if args.suite == "smoke" && mode == "retained" && name != "axum" {
                failure = json!({"phase":"declared_kv"});
                declared_kv_checks(name, port, &log, records, &mut declared)?;
            }
            provider_checks(name, mode, port, args, records, &mut failure)?;
            Ok(())
        });
        let teardown = if args.suite == "smoke" && mode == "retained" && name != "axum" {
            finish_declared_kv_checks(name, &log, records, &declared)
        } else {
            Ok(())
        };
        settle(
            records,
            &log,
            json!({"adapter":name,"mode":mode}),
            failure,
            outcome.and(teardown),
        )?;
    }
    if args.suite == "smoke" {
        progress::run(name, run, records)?;
    }
    Ok(())
}
/// Captures stdout separately from retained diagnostics under the existing process owner.
fn capture_command(command: &mut Command, run: &Path, name: &str) -> Result<Vec<u8>> {
    let stdout = run.join(format!("{name}.stdout"));
    let diagnostics = run.join(format!("{name}.stderr"));
    Process::spawn_with_stdout(command, &diagnostics, &stdout)?.wait_success()?;
    Ok(fs::read(stdout)?)
}

/// Builds the provider fixture and stages its artifact in the run directory.
/// Returns the runtime executable and the staged artifact, or `None` when a
/// required tool is unavailable.
fn provider_build(
    name: &str,
    package: &Path,
    run: &Path,
    records: &mut Records,
) -> Result<Option<(PathBuf, PathBuf)>> {
    if name == "axum" {
        let output = capture_command(
            cargo_build()?.args([
                "build",
                "--locked",
                "-p",
                "fixture-axum",
                "--message-format=json-render-diagnostics",
            ]),
            run,
            "axum-fixture-build",
        )?;
        let staged = stage(&built_executable(&output, "fixture-axum")?, run)?;
        records.push(json!({"event":"build","adapter":name,"artifact":artifact(&staged)?}))?;
        return Ok(Some((staged.clone(), staged)));
    }
    let (variable, tool) = if name == "cloudflare" {
        ("WRANGLER_BIN", "wrangler")
    } else {
        ("SPIN_BIN", "spin")
    };
    let Some(exe) = executable(variable, tool) else {
        records.push(
            json!({"status":"unsupported","adapter":name,"reason":format!("{tool} unavailable")}),
        )?;
        return Ok(None);
    };
    let version = capture_command(
        Command::new(&exe).arg("--version"),
        run,
        &format!("{name}-version"),
    )?;
    records.push(json!({"event":"runtime","adapter":name,"executable":exe,"version":String::from_utf8_lossy(&version).trim()}))?;
    let (staged, wasm) = if name == "spin" {
        let help = capture_command(
            Command::new(&exe).args(["up", "--help"]),
            run,
            "spin-up-help",
        )?;
        fs::write(run.join("spin-up-help.txt"), &help)?;
        records.push(json!({"event":"runtime_controls","adapter":"spin","selected":"host defaults","source":"spin-up-help.txt"}))?;
        checked(cargo_build()?.args([
            "build",
            "--locked",
            "--release",
            "-p",
            "fixture-spin",
            "--target",
            "wasm32-wasip2",
        ]))?;
        let staged = stage(
            &fixture_root().join("target/wasm32-wasip2/release/fixture_spin.wasm"),
            run,
        )?;
        (staged.clone(), staged)
    } else {
        let Some(builder) = executable("WORKER_BUILD_BIN", "worker-build") else {
            records.push(json!({"status":"unsupported","reason":"worker-build unavailable"}))?;
            return Ok(None);
        };
        if !progress::check_bindgen(records)? {
            return Ok(None);
        }
        checked(
            Command::new(builder)
                .env("EDGEZERO_FIXTURE_BUILD_ID", startup::build_id()?)
                .args(["--release", ".", "--", "--locked"])
                .env("CARGO_TARGET_DIR", fixture_root().join("target"))
                .current_dir(package),
        )?;
        let staged = stage(&package.join("build"), run)?;
        // Only the explicit builder runs before artifact fingerprinting.
        fs::write(
            run.join("wrangler.toml"),
            wrangler_runtime_config(package, &staged.join("worker/shim.mjs"))?,
        )?;
        let wasm = staged.join("index_bg.wasm");
        (staged, wasm)
    };
    records.push(json!({"event":"build","adapter":name,"artifact":artifact(&wasm)?}))?;
    Ok(Some((exe, staged)))
}
fn provider_command(
    name: &str,
    mode: &str,
    exe: &Path,
    staged: &Path,
    package: &Path,
    run: &Path,
    port: u16,
) -> Result<Command> {
    let mut command = if name == "cloudflare" {
        let node = executable("NODE_BIN", "node").ok_or("Node.js is required for Wrangler")?;
        let mut command = Command::new(node);
        command.arg(package.join("serve.cjs")).arg(exe);
        command
    } else {
        Command::new(exe)
    };
    let identity_mode = if name == "axum" {
        exe.file_name()
            .and_then(|name| name.to_str())
            .ok_or("missing native fixture binary name")?
            .to_owned()
    } else {
        format!("fixture-{name}-{mode}")
    };
    let nonce = startup::command(&mut command, &identity_mode, &startup::build_id()?);
    command
        .env("CARGO_TARGET_DIR", fixture_root().join("target"))
        .current_dir(package)
        .env("EDGEZERO__ADAPTER__HOST", "127.0.0.1")
        .env("EDGEZERO__ADAPTER__PORT", port.to_string());
    if name == "axum" {
        let state = run.join("axum-state");
        fs::create_dir_all(state.join(".edgezero"))?;
        fs::write(
            state.join(".edgezero/local-config-fixture_config.json"),
            "{\"marker\":\"local-fixture\"}",
        )?;
        command
            .current_dir(state)
            .env("EDGEZERO__SECRETS__FIXTURE_MARKER", "fixture-only-value");
    } else if name == "cloudflare" {
        let state = run.join(mode).join("worker-state");
        checked(
            Command::new(exe)
                .args([
                    "kv",
                    "key",
                    "put",
                    "marker",
                    "local-fixture",
                    "--binding",
                    "fixture_config",
                    "--local",
                    "--persist-to",
                ])
                .arg(&state)
                .arg("--config")
                .arg(package.join("wrangler.fixture.toml"))
                .current_dir(package),
        )?;
        command.arg(serde_json::to_string(&json!({
            "config":run.join("wrangler.toml"),
            "modulesRoot":staged,
            "moduleFiles":cloudflare_module_files(staged)?,
            "bindings":{
                "FIXTURE_MODE":mode,
                startup::NONCE:nonce,
            },
            "host":"127.0.0.1","port":port,"persist":state,
        }))?);
    } else {
        let manifest = spin_manifest(
            &fs::read_to_string(package.join("spin.fixture.toml"))?,
            staged,
            mode,
        )?;
        let config = run.join(format!("spin-{mode}.toml"));
        fs::write(&config, manifest)?;
        command
            .args(["up", "--listen", &format!("127.0.0.1:{port}"), "--from"])
            .arg(config)
            .arg("--runtime-config-file")
            .arg(package.join("runtime-config.fixture.toml"));
        command.args(["--env", &format!("{}={nonce}", startup::NONCE)]);
    }
    Ok(command)
}
fn spin_manifest(source: &str, staged: &Path, mode: &str) -> Result<String> {
    let mut manifest = source.to_owned();
    for (needle, replacement) in [
        (
            "../../target/wasm32-wasip2/release/fixture_spin.wasm".to_owned(),
            staged.display().to_string(),
        ),
        (
            "FIXTURE_MODE = \"retained\"".to_owned(),
            format!("FIXTURE_MODE = \"{mode}\""),
        ),
    ] {
        require(
            manifest.matches(&needle).count() == 1,
            format!("Spin fixture manifest must contain `{needle}` exactly once"),
        )?;
        manifest = manifest.replace(&needle, &replacement);
    }
    Ok(manifest)
}
/// Runs the provider assertions against a listening runtime, keeping
/// `failure` pointed at the current phase so a failure record names its step.
fn provider_checks(
    name: &str,
    mode: &str,
    port: u16,
    args: &Args,
    records: &mut Records,
    failure: &mut Value,
) -> Result<()> {
    let mut seen: HashMap<String, Value> = HashMap::new();
    let mut reused = false;
    let repetitions = if args.suite == "benchmark" {
        args.repetitions
    } else {
        1
    };
    let requests = if args.suite == "benchmark" {
        args.requests
    } else {
        5
    };
    for repetition in 0..repetitions {
        *failure = json!({"phase":"probe","repetition":repetition});
        for _ in 0..requests {
            let token = token();
            let reply = net::request(port, &format!("/probe/{token}"), &token, None, None)?;
            let value = guest(&reply)?;
            require(
                value["token"] == token && value["path"] == token && value["body"] == token,
                "probe request isolation mismatch",
            )?;
            if mode == "retained" {
                require(value["builds"] == 1, "retained initialization mismatch")?;
            }
            validate_shared_state(&value, mode == "retained")?;
            let instance = value["instance"].as_str().ok_or("missing instance")?;
            if let Some(previous) = seen.get(instance) {
                reused = true;
                require(
                    value["ordinal"].as_u64() > previous["ordinal"].as_u64(),
                    "ordinal did not increase",
                )?;
                if mode == "per-request" {
                    require(
                        value["builds"].as_u64() > previous["builds"].as_u64(),
                        "per-request app was not rebuilt",
                    )?;
                }
            }
            seen.insert(instance.into(), value.clone());
            records.push(annotate(
                reply,
                json!({"guest":value,"adapter":name,"mode":mode,"repetition":repetition,"workload":"probe"}),
            ))?;
        }
    }
    if !reused {
        records.push(json!({"status":"unverified","adapter":name,"mode":mode,"reason":"no same-guest sequential reuse"}))?;
    }
    if mode == "retained" && name != "axum" {
        *failure = json!({"phase":"binding_failure"});
        let failed = req(port, "/binding-failure")?;
        require(
            failed["status"] == 503,
            "injected required binding did not fail",
        )?;
        let failed_guest: Value = serde_json::from_str(failed["body"].as_str().unwrap())?;
        require(
            failed_guest["error"].as_str().is_some_and(|error| {
                error.starts_with("kv store open failed:") && !error.contains("missing_fixture_kv")
            }),
            "binding failure lost its sanitized open category",
        )?;
        let recovered = guest(&req(port, "/probe/after-binding-failure")?)?;
        require(
            recovered["builds"] == 1,
            "app rebuilt after binding failure",
        )?;
        records.push(json!({"adapter":name,"mode":mode,"status":if failed_guest["instance"] == recovered["instance"] {"pass"} else {"unverified"},"assertion":"same_guest_binding_recovery","source":"injected_required_binding"}))?;
    }
    *failure = json!({"phase":"bindings"});
    let bindings = req(port, "/bindings")?;
    require(
        guest(&bindings)? == json!({"config":true,"kv":true,"secrets":true,"unknown":false}),
        "binding mismatch",
    )?;
    records.push(annotate(
        bindings,
        json!({"adapter":name,"mode":mode,"assertion":"binding_reads"}),
    ))?;
    *failure = json!({"phase":"cookies"});
    let cookies = req(port, "/cookies")?;
    if cookie_values(&cookies["headers"]) != vec!["first=1; Path=/", "second=2; Path=/"] {
        records.push(annotate(cookies,json!({"status":"fail","adapter":name,"mode":mode,"phase":"cookies","reason":"duplicate Set-Cookie values were not preserved"})))?;
    }
    *failure = json!({"phase":"rendered_error"});
    require(
        req(port, "/rendered-error")?["status"] == 400,
        "rendered error mismatch",
    )?;
    if name != "axum" {
        *failure = json!({"phase":"alternate_app"});
        require(
            req(port, "/other")?["body"] == "other-app",
            "alternate app mismatch",
        )?;
    }
    *failure = json!({"phase":"overlap"});
    overlap_check(name, mode, port, records)
}
fn overlap_check(name: &str, mode: &str, port: u16, records: &mut Records) -> Result<()> {
    let mut observed_overlap = false;
    for attempt in 0..3 {
        let backend = Backend::start()?;
        let tokens = [token(), token()];
        let replies = thread::scope(|scope| {
            let jobs = tokens
                .iter()
                .map(|token| {
                    let url = backend.url("/barrier");
                    scope.spawn(move || {
                        net::request(port, &format!("/overlap/{token}"), token, Some(&url), None)
                    })
                })
                .collect::<Vec<_>>();
            jobs.into_iter()
                .map(|job| {
                    job.join()
                        .map_err(|_| "overlap request thread panicked".into())
                        .and_then(|v| v)
                })
                .collect::<Result<Vec<_>>>()
        })?;
        let values = replies.iter().map(guest).collect::<Result<Vec<_>>>()?;
        for (value, token) in values.iter().zip(&tokens) {
            require(
                value["token"] == *token
                    && value["before"]["token"] == *token
                    && value["path"] == *token
                    && value["before"]["path"] == *token,
                "overlap request-local values changed",
            )?;
        }
        if let Err(error) = validate_overlap(&values[0], &values[1]) {
            records.push(json!({"event":"overlap_observation","adapter":name,"mode":mode,"attempt":attempt,"reason":error.to_string(),"observations":values}))?;
            continue;
        }
        observed_overlap = true;
        break;
    }
    records.push(json!({"status":if observed_overlap {"pass"} else {"unverified"},"adapter":name,"mode":mode,"assertion":"same_guest_overlap","attempt_limit":3}))
}

fn faults(exe: &Path, run: &Path, records: &mut Records) -> Result<()> {
    let backend = Backend::start()?;
    let config = run.join("faults.toml");
    fs::write(
        &config,
        format!(
            "{}\n[local_server.backends.fault-origin]\nurl = {:?}\n",
            fs::read_to_string(fixture_root().join("crates/fixture-fastly/fastly.fixture.toml"))?,
            backend.url("/")
        ),
    )?;
    for (index, path) in [
        "/constructor-panic",
        "/collect-error",
        "/inbound-error",
        "/terminal-store-error",
        "/recoverable-store-error",
    ]
    .iter()
    .enumerate()
    {
        let log = run.join(format!("fault-{index}.log"));
        let outcome = (|| -> Result<()> {
            let port = net::port()?;
            let _process = Process::start(
                &mut fastly_command(exe, &config, run, "faults", port)?,
                &log,
                port,
            )?;
            let malformed_token = token();
            let rejected = net::malformed_request(port, &malformed_token)?;
            require(
                rejected.contains(" 400 "),
                format!("malformed request was not rejected: {rejected}"),
            )?;
            require(
                !logs(&log).iter().any(|e| e["token"] == malformed_token),
                "malformed request reached callback unexpectedly",
            )?;
            records.push(json!({"status":"pass","assertion":"malformed_rejected_before_dispatch","token":malformed_token,"status_line":rejected}))?;
            let failed_token = token();
            let mut reply = if *path == "/collect-error" {
                let failure = net::request(port, path, &failed_token, None, None)
                    .err()
                    .ok_or("owned egress must abandon the failed response stream")?;
                if let Some(partial) = failure.downcast_ref::<net::InterruptedResponse>() {
                    require(
                        partial.status == 200 && partial.body.is_empty(),
                        "egress source failure sent a replacement response",
                    )?;
                    json!({"status":partial.status,"body":"","interrupted":true})
                } else {
                    // An immediate source error can reset delivery before the head is observed.
                    require(
                        failure.downcast_ref::<net::ResponseHeadAborted>().is_some(),
                        format!("unexpected response-head failure: {failure}"),
                    )?;
                    json!({"no_response_head":true,"interrupted":true,"error":failure.to_string()})
                }
            } else {
                net::request(port, path, &failed_token, None, None)?
            };
            startup::annotate(&mut reply);
            let recoverable = *path == "/recoverable-store-error";
            let rendered_ingress = *path == "/inbound-error";
            require(
                (*path == "/collect-error" && reply["no_response_head"] == true)
                    || reply["status"]
                        == if *path == "/collect-error" {
                            200
                        } else if recoverable {
                            503
                        } else {
                            500
                        },
                format!("fault not observed: {path}: {reply}"),
            )?;
            // Client EOF can precede callback completion; observe delivery work before recovery.
            let mut failed_guest = Value::Null;
            await_evidence(|| {
                let events = logs(&log);
                failed_guest = events
                    .iter()
                    .find(|e| e["event"] == "request_start" && e["token"] == failed_token)
                    .map(|e| e["instance"].clone())
                    .ok_or("missing fault attempt")?;
                let event = if *path == "/constructor-panic" {
                    "constructor_panic"
                } else if rendered_ingress {
                    "ingress_error_response"
                } else if *path == "/collect-error" {
                    "post_commit_error"
                } else {
                    "adapter_error"
                };
                require(
                    events.iter().any(|e| {
                        e["event"] == event
                            && e["instance"] == failed_guest
                            && (event == "constructor_panic" || e["token"] == failed_token)
                    }),
                    "missing actual failure boundary",
                )?;
                require(
                    !rendered_ingress
                        || events.iter().any(|e| {
                            e["event"] == "delivery_completed"
                                && e["instance"] == failed_guest
                                && e["token"] == failed_token
                        }),
                    "rendered ingress callback has not completed its delivery work",
                )
            })?;
            let following = req(port, "/probe/recovered")?;
            require(
                following["response_identity"] == "matched-launch",
                "prescribed recovery response did not attest the launch",
            )?;
            let value = guest(&following)?;
            if *path == "/collect-error" {
                validate_fastly_delivery_report(
                    &failed_token,
                    &logs(&log),
                    &json!({"disposition":"routed",
                    "commitment":"Committed","body_kind":"Application","outcome":"SourceError",
                    "fallback":null,"may_send_native":false}),
                )?;
                let terminal = logs(&log)
                    .into_iter()
                    .filter(|event| {
                        event["event"] == "egress_terminal" && event["token"] == failed_token
                    })
                    .collect::<Vec<_>>();
                require(
                    terminal.len() == 1
                        && terminal[0]["outcome"] == "SourceError"
                        && terminal[0]["body_kind"] == "Application"
                        && terminal[0]["bytes_written"] == 0
                        && terminal[0]["fallback"].is_null(),
                    "immediate source failure must terminate once without fallback delivery",
                )?;
            }
            if matches!(*path, "/recoverable-store-error" | "/terminal-store-error") {
                validate_fastly_delivery_report(
                    &failed_token,
                    &logs(&log),
                    &json!({"disposition":"no-attempt",
                    "commitment":null,"body_kind":null,"outcome":null,"fallback":null,"may_send_native":true,
                    "no_attempt_reason":"required-store"}),
                )?;
            }
            if recoverable || rendered_ingress {
                let status = if value["instance"] == failed_guest {
                    "pass"
                } else {
                    "unverified"
                };
                require(
                    value["builds"] == 1,
                    "retained app rebuilt after handled failure",
                )?;
                require(
                    guest(&req(port, "/bindings")?)?
                        == json!({"config":true,"kv":true,"secrets":true,"unknown":false}),
                    "bindings failed to recover",
                )?;
                if rendered_ingress {
                    records.push(json!({"status":status,"assertion":"admitted_body_failure_rendered","instance":failed_guest,"source":"canonical_admitted_request_dispatch"}))?;
                } else {
                    records.push(json!({"status":status,"assertion":"injected_selector_failure_recovery","instance":failed_guest,"source":"custom_callback_handles_real_registry_error"}))?;
                }
            } else {
                require(
                    value["instance"] != failed_guest,
                    "terminal failure guest reused",
                )?;
                if *path != "/constructor-panic" {
                    await_evidence(|| {
                        require(
                            logs(&log).iter().any(|e| {
                                e["event"] == "sdk_summary"
                                    && e["instance"] == failed_guest
                                    && e["attempted"] == 1
                            }),
                            "missing terminal attempt summary",
                        )
                    })?;
                }
                records.push(json!({"status":"pass","assertion":"terminal_fault","path":path,"failed_guest":failed_guest,"source":"controlled_fixture_input"}))?;
            }
            records.push(annotate(
                reply,
                json!({"variant":"faults","repetition":index,"assertion":path}),
            ))?;
            Ok(())
        })();
        settle(
            records,
            &log,
            json!({"variant":"faults","repetition":index}),
            json!({"adapter":"fastly","path":path}),
            outcome,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn staging_rejects_symlinks_instead_of_copying_their_targets() {
        use std::os::unix::fs::symlink;
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("private.js"), b"private-fixture-token").unwrap();
        for link in ["escape.js", "loop"] {
            let build = tempfile::tempdir().unwrap();
            let root = build.path().join("build");
            fs::create_dir(&root).unwrap();
            fs::write(root.join("worker.js"), b"export default {};").unwrap();
            if link == "loop" {
                symlink(".", root.join(link)).unwrap();
            } else {
                symlink(outside.path().join("private.js"), root.join(link)).unwrap();
            }
            let run = tempfile::tempdir().unwrap();
            assert!(stage(&root, run.path()).is_err(), "{link}");
            assert!(!run.path().join("artifacts/build").join(link).exists());
        }
        let build = tempfile::tempdir().unwrap();
        symlink(
            outside.path().join("private.js"),
            build.path().join("app.wasm"),
        )
        .unwrap();
        let run = tempfile::tempdir().unwrap();
        assert!(stage(&build.path().join("app.wasm"), run.path()).is_err());
    }

    #[test]
    fn admission_refusal_rejects_application_headers_in_any_case() {
        let refusal = |headers: Value| json!({"status":403,"body":"","headers":headers});
        validate_admission_refusal(&refusal(json!([["content-length", "0"]]))).unwrap();
        for name in [
            "x-fixture-finalized",
            "X-Fixture-Finalized",
            "X-FIXTURE-ATTEMPTS",
        ] {
            assert!(validate_admission_refusal(&refusal(json!([[name, "t"]]))).is_err());
        }
        assert!(validate_admission_refusal(&json!({"status":403,"body":""})).is_err());
    }

    #[test]
    fn spin_manifest_rewrites_exactly_the_staged_source_and_mode() {
        let shipped =
            fs::read_to_string(fixture_root().join("crates/fixture-spin/spin.fixture.toml"))
                .unwrap();
        let staged = Path::new("/run/artifacts/fixture_spin.wasm");
        let manifest = spin_manifest(&shipped, staged, "per-request").unwrap();
        assert!(manifest.contains("source = \"/run/artifacts/fixture_spin.wasm\""));
        assert!(manifest.contains("FIXTURE_MODE = \"per-request\""));
        assert!(!manifest.contains("../../target") && !manifest.contains("\"retained\""));
        for changed in [
            shipped.replace("../../target/", "../target/"),
            shipped.replace("FIXTURE_MODE = \"retained\"", "FIXTURE_MODE = 'retained'"),
            format!("{shipped}\n# FIXTURE_MODE = \"retained\"\n"),
        ] {
            assert!(spin_manifest(&changed, staged, "per-request").is_err());
        }
    }

    #[test]
    fn runtime_probes_run_under_process_supervision() {
        assert!(!include_str!("runners.rs").contains(&[".output", "()"].concat()));
    }

    #[test]
    fn fastly_lifetimes_dispatch_follows_the_viceroy_pin_check() {
        let source = include_str!("runners.rs");
        let fastly = &source[source.find("pub fn fastly(").unwrap()..];
        let fastly = &fastly[..fastly.find("\n}\n").unwrap()];
        let pin = fastly.find("does not match pinned").unwrap();
        let lifetimes = fastly.find("lifetimes::run(\"fastly\"").unwrap();
        assert!(pin < lifetimes);
    }

    #[cfg(unix)]
    #[test]
    fn supervised_capture_keeps_cargo_stdout_separate_and_retains_failed_diagnostics() {
        let run = tempfile::tempdir().unwrap();
        let record = json!({"reason":"compiler-artifact","target":{"name":"fixture-axum"},"executable":"/selected/fixture-axum"}).to_string();
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "printf '%s\\n' \"$1\"; printf 'diagnostic-only\\n' >&2",
            "capture",
            &record,
        ]);
        let output = capture_command(&mut command, run.path(), "capture").unwrap();
        assert_eq!(
            built_executable(&output, "fixture-axum").unwrap(),
            PathBuf::from("/selected/fixture-axum")
        );
        assert!(!String::from_utf8_lossy(&output).contains("diagnostic-only"));
        assert_eq!(
            fs::read_to_string(run.path().join("capture.stderr")).unwrap(),
            "diagnostic-only\n"
        );
        let mut failed = Command::new("/bin/sh");
        failed.args([
            "-c",
            "printf 'failure-stdout'; printf 'failure-stderr' >&2; exit 7",
        ]);
        assert!(capture_command(&mut failed, run.path(), "failed").is_err());
        assert_eq!(
            fs::read(run.path().join("failed.stdout")).unwrap(),
            b"failure-stdout"
        );
        assert_eq!(
            fs::read(run.path().join("failed.stderr")).unwrap(),
            b"failure-stderr"
        );
        assert!(!run.path().join("artifacts").exists());
    }

    #[test]
    fn declared_kv_success_body_requires_request_and_instance_correlation() {
        let response = |body: Value| json!({"status":200,"body":body.to_string()});
        let valid = json!({"token":"request","instance":"one"});
        validate_declared_kv_guest(&response(valid.clone()), "request", "one").unwrap();
        for body in [
            json!({}),
            json!({"token":"request"}),
            json!({"instance":"one"}),
            json!({"token":"other","instance":"one"}),
            json!({"token":"request","instance":"other"}),
        ] {
            assert!(validate_declared_kv_guest(&response(body), "request", "one").is_err());
        }
        assert!(
            validate_declared_kv_guest(
                &json!({"status":500,"body":valid.to_string()}),
                "request",
                "one"
            )
            .is_err()
        );
    }

    #[test]
    fn declared_kv_linked_result_requires_a_present_field_even_when_null() {
        let response = |body: Value| json!({"status":200,"body":body.to_string()});
        validate_declared_kv_linked_response(&response(json!({"kv_outcome":null})), &json!(null))
            .unwrap();
        assert!(validate_declared_kv_linked_response(&response(json!({})), &json!(null)).is_err());
        assert!(
            validate_declared_kv_linked_response(
                &response(json!({"kv_outcome":"stale"})),
                &json!(null)
            )
            .is_err()
        );
        validate_declared_kv_linked_response(&response(json!({"kv_outcome":[]})), &json!([]))
            .unwrap();
        assert!(
            validate_declared_kv_linked_response(
                &response(json!({"kv_outcome":["stale"]})),
                &json!([])
            )
            .is_err()
        );
        assert!(
            validate_declared_kv_linked_response(&json!({"status":500,"body":"{}"}), &json!(null))
                .is_err()
        );
    }

    #[test]
    fn declared_kv_operation_receipts_require_the_actual_typed_result() {
        let start = json!({"event":"request_start","token":"case","instance":"one"});
        let terminal = json!({"event":"egress_terminal","token":"case","instance":"one"});
        let entry = json!({"event":"declared_kv_enter","token":"case","instance":"one","store":"missing","operation":"write"});
        let result = json!({"event":"declared_kv_result","token":"case","instance":"one","store":"missing","operation":"write","outcome":"open-failed","reason":"MissingBinding"});
        let valid = vec![
            start.clone(),
            entry.clone(),
            result.clone(),
            terminal.clone(),
        ];
        validate_declared_kv_operation(
            &valid,
            "case",
            "one",
            "fastly",
            "/declared-kv/missing/write",
        )
        .unwrap();
        assert!(
            validate_declared_kv_operation(
                &valid,
                "case",
                "one",
                "spin",
                "/declared-kv/missing/write"
            )
            .is_err()
        );
        assert!(
            validate_declared_kv_operation(&valid, "case", "one", "fastly", "/declared-kv/free")
                .is_err()
        );
        validate_declared_kv_operation(
            &[start.clone(), terminal.clone()],
            "case",
            "one",
            "fastly",
            "/declared-kv/free",
        )
        .unwrap();
        for invalid in [
            vec![],
            vec![entry.clone()],
            vec![result.clone()],
            vec![entry.clone(), entry.clone(), result.clone()],
            vec![entry.clone(), result.clone(), result.clone()],
            vec![
                terminal.clone(),
                start.clone(),
                entry.clone(),
                result.clone(),
            ],
            vec![
                start.clone(),
                terminal.clone(),
                entry.clone(),
                result.clone(),
            ],
            vec![
                start.clone(),
                result.clone(),
                entry.clone(),
                terminal.clone(),
            ],
        ] {
            assert!(
                validate_declared_kv_operation(
                    &invalid,
                    "case",
                    "one",
                    "fastly",
                    "/declared-kv/missing/write"
                )
                .is_err()
            );
        }
        for (field, value) in [
            ("token", json!("other")),
            ("instance", json!("other")),
            ("store", json!("linked")),
            ("operation", json!("read")),
            ("outcome", json!("operation-failed")),
            ("reason", json!("Unavailable")),
            ("reason", json!(null)),
        ] {
            let mut changed = result.clone();
            changed[field] = value;
            assert!(
                validate_declared_kv_operation(
                    &[start.clone(), entry.clone(), changed, terminal.clone()],
                    "case",
                    "one",
                    "fastly",
                    "/declared-kv/missing/write"
                )
                .is_err()
            );
        }
        let mut linked_entry = entry.clone();
        linked_entry["store"] = json!("linked");
        let mut linked_result = result;
        linked_result["store"] = json!("linked");
        linked_result["outcome"] = json!("success");
        linked_result["reason"] = json!(null);
        validate_declared_kv_operation(
            &[start, linked_entry, linked_result, terminal],
            "case",
            "one",
            "spin",
            "/declared-kv/linked/write",
        )
        .unwrap();
    }

    #[test]
    fn declared_kv_final_validation_rejects_late_duplicates_and_missing_cases() {
        let mut checks = DeclaredKvChecks::default();
        let mut events = Vec::new();
        for (index, path) in [
            "/declared-kv/free",
            "/declared-kv/missing/read",
            "/declared-kv/missing/read",
            "/declared-kv/free",
            "/declared-kv/missing/write",
            "/declared-kv/missing/delete",
            "/declared-kv/missing/list",
            "/declared-kv/linked/write",
            "/declared-kv/linked/read",
            "/declared-kv/linked/list",
            "/declared-kv/linked/delete",
            "/declared-kv/linked/read",
            "/declared-kv/linked/list",
            "/declared-kv/linked/delete",
        ]
        .into_iter()
        .enumerate()
        {
            let token = index.to_string();
            let instance = if index < 7 { "one" } else { "healthy-turnover" };
            checks.requests.push(DeclaredKvRequest {
                token: token.clone(),
                path: path.to_owned(),
                instance: Some(instance.to_owned()),
            });
            events.push(json!({"event":"request_start","token":token,"instance":instance}));
            if path != "/declared-kv/free" {
                let (store, operation) = path
                    .strip_prefix("/declared-kv/")
                    .unwrap()
                    .split_once('/')
                    .unwrap();
                events.push(json!({"event":"declared_kv_enter","token":token,"instance":instance,"store":store,"operation":operation}));
                events.push(json!({"event":"declared_kv_result","token":token,"instance":instance,"store":store,"operation":operation,"outcome":if store == "missing" {"open-failed"} else {"success"},"reason":if store == "missing" {json!("MissingBinding")} else {json!(null)}}));
            }
            events.push(json!({"event":"egress_terminal","token":token,"instance":instance,"outcome":"Completed","body_kind":"Application","fallback":null}));
        }
        checks.instance = Some("one".to_owned());
        checks.validate(&events, "fastly").unwrap();
        let mut premature = events.clone();
        let result = premature
            .iter()
            .position(|event| event["token"] == "1" && event["event"] == "declared_kv_result")
            .unwrap();
        let terminal = premature
            .iter()
            .position(|event| event["token"] == "1" && event["event"] == "egress_terminal")
            .unwrap();
        premature.swap(result, terminal);
        assert!(checks.validate(&premature, "fastly").is_err());
        let mut late = events.clone();
        late.push(events[1].clone());
        assert!(checks.validate(&late, "fastly").is_err());
        let mut changed = events.clone();
        for event in &mut changed {
            if event["token"] == "2" {
                event["instance"] = json!("turned-over");
            }
        }
        assert!(checks.validate(&changed, "fastly").is_err());
        let mut natural_turnover = events.clone();
        for event in &mut natural_turnover {
            if event["token"] == "4" {
                event["instance"] = json!("next-missing-instance");
            }
        }
        checks.requests[4].instance = Some("next-missing-instance".to_owned());
        checks.validate(&natural_turnover, "fastly").unwrap();
        assert_eq!(checks.failed_instances().len(), 2);
        let warning = "fixture-logs :: WARN declared Fastly KV store 'missing_fixture_kv' failed to open: missing binding\n";
        assert!(checks.warning_count(warning, "fastly").is_err());
        assert_eq!(
            checks.warning_count(&warning.repeat(2), "fastly").unwrap(),
            2
        );
        assert!(checks.warning_count(&warning.repeat(3), "fastly").is_err());
        checks.requests.pop();
        assert!(checks.validate(&events, "fastly").is_err());
        checks.requests.clear();
        assert!(checks.validate(&events, "fastly").is_err());
    }

    #[test]
    fn declared_kv_provider_warnings_cannot_offset_between_instances() {
        let checks = DeclaredKvChecks {
            instance: Some("one".to_owned()),
            requests: [
                ("one", "/declared-kv/missing/read"),
                ("two", "/declared-kv/missing/write"),
                ("healthy", "/declared-kv/linked/read"),
            ]
            .into_iter()
            .enumerate()
            .map(|(index, (instance, path))| DeclaredKvRequest {
                token: index.to_string(),
                instance: Some(instance.to_owned()),
                path: path.to_owned(),
            })
            .collect(),
        };
        for (adapter, platform, reason) in [
            ("spin", "Spin", "invalid binding configuration"),
            ("cloudflare", "Cloudflare", "missing binding"),
        ] {
            let warning = |instance: &str| {
                json!({"event":"fixture_log","instance":instance,"level":"WARN","target":"edgezero::boot","message":format!("declared {platform} KV store 'missing_fixture_kv' failed to open: {reason}")}).to_string()
            };
            let valid = format!("{}\n{}\n", warning("one"), warning("two"));
            assert_eq!(checks.warning_count(&valid, adapter).unwrap(), 2);
            assert!(checks.warning_count(&warning("one"), adapter).is_err());
            assert!(
                checks
                    .warning_count(
                        &format!("{}\n{}\n", warning("one"), warning("one")),
                        adapter
                    )
                    .is_err()
            );
            assert!(
                checks
                    .warning_count(&format!("{valid}{}\n", warning("healthy")), adapter)
                    .is_err()
            );
            assert!(
                checks
                    .warning_count(&format!("{valid}{}\n", warning("two")), adapter)
                    .is_err()
            );
        }
    }

    #[test]
    fn declared_kv_lifecycle_rejects_missing_duplicate_failed_and_cross_instance() {
        let start = json!({"event":"request_start","token":"case","instance":"one"});
        let end = json!({"event":"egress_terminal","token":"case","instance":"one","outcome":"Completed","body_kind":"Application","fallback":null});
        let valid = vec![start.clone(), end.clone()];
        assert_eq!(
            validate_declared_kv_lifecycle(&valid, "case", Some("one"), "Completed").unwrap(),
            "one"
        );
        assert!(
            validate_declared_kv_lifecycle(&valid, "case", Some("other"), "Completed").is_err()
        );
        for invalid in [
            vec![],
            vec![start.clone()],
            vec![end.clone()],
            vec![start.clone(), start.clone(), end.clone()],
            vec![start.clone(), end.clone(), end.clone()],
        ] {
            assert!(validate_declared_kv_lifecycle(&invalid, "case", None, "Completed").is_err());
        }
        for (field, value) in [
            ("instance", json!("other")),
            ("token", json!("other")),
            ("outcome", json!("TransportError")),
            ("outcome", json!("HostHandoff")),
            ("body_kind", json!("Fallback")),
            ("fallback", json!("Completed")),
        ] {
            let mut changed = end.clone();
            changed[field] = value;
            assert!(
                validate_declared_kv_lifecycle(
                    &[start.clone(), changed],
                    "case",
                    None,
                    "Completed"
                )
                .is_err()
            );
        }
    }

    #[test]
    fn declared_kv_warning_counter_ignores_echoes_but_not_duplicates() {
        let warning =
            "declared Fastly KV store 'missing_fixture_kv' failed to open: missing binding";
        assert_eq!(
            declared_kv_warning_count(&format!("fixture-logs :: WARN {warning}\nWARN {warning}\n")),
            1
        );
        assert_eq!(
            declared_kv_warning_count(&format!(
                "fixture-logs :: WARN {warning}\nfixture-logs :: WARN {warning}\n"
            )),
            2
        );
        assert_eq!(
            declared_kv_warning_count("fixture-logs :: ordinary warning\n"),
            0
        );
    }
    #[test]
    fn provider_warning_receipts_require_instance_target_and_exact_category() {
        let valid = json!({"event":"fixture_log","instance":"one","level":"WARN","target":"edgezero::boot",
            "message":"declared Spin KV store 'missing_fixture_kv' failed to open: invalid binding configuration"});
        assert_eq!(
            provider_kv_warning_count(&valid.to_string(), "spin", "one"),
            1
        );
        assert_eq!(
            provider_kv_warning_count(&valid.to_string(), "spin", "other"),
            0
        );
        assert_eq!(
            provider_kv_warning_count(&format!("{valid}\n{valid}\n"), "spin", "one"),
            2
        );
        for (field, value) in [
            ("target", "other"),
            ("event", "other"),
            ("level", "INFO"),
            ("message", "provider-token"),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = json!(value);
            assert_eq!(
                provider_kv_warning_count(&invalid.to_string(), "spin", "one"),
                0
            );
        }
    }
    #[test]
    fn cargo_artifacts_select_the_fresh_executable_in_a_configured_target() {
        let output = concat!(
            "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"dependency\"},\"executable\":null}\n",
            "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"fixture-axum\"},\"executable\":\"/tmp/target/host-triple/debug/fixture-axum\"}\n",
            "{\"reason\":\"build-finished\",\"success\":true}\n",
        );
        assert_eq!(
            built_executable(output.as_bytes(), "fixture-axum").unwrap(),
            PathBuf::from("/tmp/target/host-triple/debug/fixture-axum")
        );
        assert!(built_executable(b"", "fixture-axum").is_err());
    }
    #[test]
    fn wrangler_runtime_configuration_does_not_rebuild_fingerprinted_artifacts() {
        let package = fixture_root().join("crates/fixture-cloudflare");
        let staged = Path::new("/run/artifacts/build/worker/shim.mjs");
        let config = wrangler_runtime_config(&package, staged).unwrap();
        assert!(!config.contains("[build]") && !config.contains("worker-build"));
        assert!(config.contains(&format!("main = {staged:?}")));
        assert!(config.contains("name = \"EDGEZERO_RECORD_SHARDS\""));
        assert!(!config.contains("binding = \"fixture_kv\""));
        let document: toml::Value = toml::from_str(&config).unwrap();
        assert_eq!(document["compatibility_date"].as_str(), Some("2026-04-22"));
        assert_eq!(
            document["compatibility_flags"].as_array().unwrap(),
            &[toml::Value::String("enable_request_signal".to_owned())]
        );
    }

    #[test]
    fn cloudflare_module_inventory_is_complete_confined_and_deterministic() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("worker")).unwrap();
        fs::write(
            root.path().join("worker/shim.mjs"),
            b"export * from '../index.js';",
        )
        .unwrap();
        fs::write(root.path().join("index.js"), b"export default {};").unwrap();
        fs::write(root.path().join("index_bg.wasm"), b"\0asm").unwrap();
        let canonical = fs::canonicalize(root.path()).unwrap();
        let expected = ["index.js", "index_bg.wasm", "worker/shim.mjs"]
            .map(|name| canonical.join(name).to_str().unwrap().to_owned());
        assert_eq!(cloudflare_module_files(root.path()).unwrap(), expected);
        assert_eq!(cloudflare_module_files(root.path()).unwrap(), expected);
    }

    #[test]
    fn cloudflare_module_inventory_enforces_exact_byte_and_entry_bounds() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("module.wasm");
        let file = fs::File::create(&path).unwrap();
        file.set_len(CLOUDFLARE_MODULE_BYTES).unwrap();
        assert_eq!(cloudflare_module_files(root.path()).unwrap().len(), 1);
        file.set_len(CLOUDFLARE_MODULE_BYTES + 1).unwrap();
        assert!(cloudflare_module_files(root.path()).is_err());
        file.set_len(CLOUDFLARE_MODULE_BYTES).unwrap();
        fs::write(root.path().join("extra.js"), b"x").unwrap();
        assert!(cloudflare_module_files(root.path()).is_err());
        fs::remove_file(path).unwrap();
        fs::remove_file(root.path().join("extra.js")).unwrap();
        for index in 0..CLOUDFLARE_MODULE_ENTRIES {
            fs::write(root.path().join(format!("{index}.js")), []).unwrap();
        }
        assert_eq!(
            cloudflare_module_files(root.path()).unwrap().len(),
            CLOUDFLARE_MODULE_ENTRIES
        );
        fs::write(root.path().join("overflow.js"), []).unwrap();
        assert!(cloudflare_module_files(root.path()).is_err());
    }

    #[test]
    fn cloudflare_module_inventory_rejects_empty_missing_and_deep_trees() {
        let root = tempfile::tempdir().unwrap();
        assert!(cloudflare_module_files(root.path()).is_err());
        assert!(cloudflare_module_files(&root.path().join("absent")).is_err());
        let mut directory = root.path().to_path_buf();
        for _ in 0..=CLOUDFLARE_MODULE_DEPTH {
            directory.push("nested");
            fs::create_dir(&directory).unwrap();
        }
        fs::write(directory.join("module.js"), b"x").unwrap();
        assert!(cloudflare_module_files(root.path()).is_err());
        fs::remove_file(directory.join("module.js")).unwrap();
        fs::remove_dir(&directory).unwrap();
        fs::write(directory.parent().unwrap().join("module.js"), b"x").unwrap();
        assert_eq!(cloudflare_module_files(root.path()).unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn cloudflare_module_inventory_rejects_source_and_root_symlinks() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("private.js"), b"private-fixture-token").unwrap();
        symlink(
            outside.path().join("private.js"),
            root.path().join("escape.js"),
        )
        .unwrap();
        assert!(cloudflare_module_files(root.path()).is_err());
        fs::remove_file(root.path().join("escape.js")).unwrap();
        symlink(outside.path(), root.path().join("escape")).unwrap();
        assert!(cloudflare_module_files(root.path()).is_err());
        assert!(cloudflare_module_files(&root.path().join("escape")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn cloudflare_runtime_command_preserves_native_listener_and_bindings() {
        use std::os::unix::fs::PermissionsExt as _;
        let run = tempfile::tempdir().unwrap();
        let staged = run.path().join("build");
        fs::create_dir_all(staged.join("worker")).unwrap();
        fs::write(staged.join("worker/shim.mjs"), b"export default {};").unwrap();
        let package = fixture_root().join("crates/fixture-cloudflare");
        let seed_log = run.path().join("seed-argv");
        let cli_path = run.path().join("record-wrangler");
        fs::write(
            &cli_path,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
                seed_log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&cli_path, fs::Permissions::from_mode(0o755)).unwrap();
        let cli = cli_path.as_path();
        let command = provider_command(
            "cloudflare",
            "retained",
            cli,
            &staged,
            &package,
            run.path(),
            1234,
        )
        .unwrap();
        let seeded = fs::read_to_string(seed_log).unwrap();
        let state = run.path().join("retained/worker-state");
        let selected = package.join("wrangler.fixture.toml");
        assert_eq!(
            seeded.lines().collect::<Vec<_>>(),
            [
                "kv",
                "key",
                "put",
                "marker",
                "local-fixture",
                "--binding",
                "fixture_config",
                "--local",
                "--persist-to",
                state.to_str().unwrap(),
                "--config",
                selected.to_str().unwrap()
            ]
        );
        let arguments = command.get_args().collect::<Vec<_>>();
        assert_eq!(arguments.len(), 3);
        assert_eq!(arguments[0], package.join("serve.cjs"));
        assert_eq!(arguments[1], cli);
        let options: Value = serde_json::from_str(arguments[2].to_str().unwrap()).unwrap();
        assert_eq!(options["config"], json!(run.path().join("wrangler.toml")));
        assert_eq!(options["modulesRoot"], json!(staged));
        assert_eq!(
            options["moduleFiles"],
            json!(cloudflare_module_files(&staged).unwrap())
        );
        assert_eq!(options["host"], "127.0.0.1");
        assert_eq!(options["port"], 1234);
        assert_eq!(
            options["persist"],
            json!(run.path().join("retained/worker-state"))
        );
        assert!(options.get("dev").is_none());
        let nonce = command
            .get_envs()
            .find_map(|(key, value)| (key == startup::NONCE).then_some(value).flatten())
            .unwrap();
        assert_eq!(
            options["bindings"],
            json!({"FIXTURE_MODE":"retained",startup::NONCE:nonce.to_str().unwrap()})
        );
        startup::require_configured(&command).unwrap();
    }

    #[test]
    fn native_workerd_bootstrap_preserves_options_and_owned_shutdown() {
        let root = tempfile::tempdir().unwrap();
        let staged = root.path().join("staged");
        let modules = staged.join("build");
        fs::create_dir_all(modules.join("worker")).unwrap();
        fs::write(
            modules.join("worker/shim.mjs"),
            b"export * from '../index.js';",
        )
        .unwrap();
        fs::write(modules.join("index.js"), b"export default {};").unwrap();
        fs::write(modules.join("index_bg.wasm"), b"\0asm").unwrap();
        let staged = fs::canonicalize(staged).unwrap();
        let modules = staged.join("build");
        let module_files = cloudflare_module_files(&modules).unwrap();
        fs::write(staged.join("outside.js"), b"private-fixture-token").unwrap();
        let package = root.path().join("node_modules/wrangler");
        fs::create_dir_all(package.join("bin")).unwrap();
        fs::write(
            package.join("package.json"),
            serde_json::to_vec(&json!({"name":"wrangler","main":"index.cjs"})).unwrap(),
        )
        .unwrap();
        fs::write(package.join("bin/wrangler.js"), "// fixture CLI").unwrap();
        fs::write(package.join("index.cjs"), r#"
exports.unstable_getMiniflareWorkerOptions = (config) => {
  const root = require('node:path').dirname(config);
  const failure = process.env.EDGEZERO_FIXTURE_LAUNCH_FAILURE;
  if (failure === 'api') throw new Error('private-fixture-token');
  return { main:failure === 'outside-main' ? '/outside/index.js' : root + '/build/worker/shim.mjs',
    workerOptions:{compatibilityDate:'2026-04-22',compatibilityFlags:['enable_request_signal'],
      rootPath:failure === 'omit-root' ? undefined : failure === 'foreign-root' ? '/outside/private-fixture-token' : failure === 'relative-root' ? 'fixture/staged' : root,
      modulesRules:[{type:'CompiledWasm',include:['**/*.wasm']}],
      bindings:{fixture_marker:'fixture-only-value',FIXTURE_MODE:'old',EDGEZERO_FIXTURE_LAUNCH_NONCE:'old'},
      kvNamespaces:{fixture_config:failure === 'remote-kv' ? {id:'config-id',remoteProxyConnectionString:'private-fixture-token'} : {id:'config-id'}},
      durableObjects:{EDGEZERO_RECORD_SHARDS:{className:'EdgeZeroRecordShard',useSQLite:true}},
      email:{send_email:failure === 'email' ? ['private-fixture-token'] : []},
      ...(failure === 'service' ? {serviceBindings:{outside:'private-fixture-token'}} : {})},
    define:failure === 'define' ? {UNSUPPORTED:'true'} : {}, externalWorkers:failure === 'external' ? [{}] : [] };
};
"#).unwrap();
        let miniflare = package.join("node_modules/miniflare");
        fs::create_dir_all(&miniflare).unwrap();
        fs::write(
            miniflare.join("package.json"),
            serde_json::to_vec(&json!({"name":"miniflare","main":"index.cjs"})).unwrap(),
        )
        .unwrap();
        fs::write(miniflare.join("index.cjs"), r#"
class Log {}
class MiniflareCoreError extends Error { constructor(code,message) { super(message); this.code=code; } }
exports.MiniflareCoreError = MiniflareCoreError;
exports.Log = Log;
exports.LogLevel = {WARN:2};
const converted = new WeakMap();
exports.compileModuleRules = (rules) => {
  require('node:assert/strict').deepEqual(rules, [
    {type:'ESModule',include:['**/*.js','**/*.mjs']},
    {type:'CompiledWasm',include:['**/*.wasm']},
  ]);
  return [{type:'ESModule',include:/\.(?:js|mjs)$/},{type:process.env.EDGEZERO_FIXTURE_LAUNCH_FAILURE === 'unknown-type' ? 'Unknown' : 'CompiledWasm',include:/\.wasm$/}];
};
exports.testRegExps = (matcher, name) => matcher.test(name);
exports.convertV4MiniflareOptions = (options) => {
  if (process.env.EDGEZERO_FIXTURE_LAUNCH_FAILURE === 'convert') throw new Error('private-fixture-token');
  if (options.modulesRules !== undefined || options.scriptPath !== undefined || options.defaultPersistRoot !== undefined || !Array.isArray(options.modules)) throw new Error('legacy source options');
  if (options.modules.some(module => module.type === 'Unknown')) throw new Error('private-fixture-token');
  const native = {workers:[{config:{type:'worker',name:''}}],log:options.log,handleStructuredLogs:options.handleStructuredLogs};
  converted.set(native, options);
  return native;
};
if (process.env.EDGEZERO_FIXTURE_LAUNCH_FAILURE === 'missing-converter') delete exports.convertV4MiniflareOptions;
exports.Miniflare = class {
  constructor(options) {
    if (!converted.has(options) || options.workers.length !== 1) throw new Error('legacy constructor');
    if (!(options.log instanceof Log) || typeof options.handleStructuredLogs !== 'function') throw new Error('missing logger');
    const {log,...serialized} = converted.get(options);
    console.log(JSON.stringify(serialized));
    const failure = process.env.EDGEZERO_FIXTURE_LAUNCH_FAILURE;
    const live = setInterval(() => {}, 60000);
    this.ready = failure === 'ready' ? Promise.reject(new Error('private-fixture-token')) : Promise.resolve(new URL('http://' + (failure === 'wrong-entry-host' ? '0.0.0.0' : '127.0.0.1') + ':' + (failure === 'entry-collision' ? '1234' : '4321')));
    this.unsafeGetDirectURL = async (worker, entrypoint) => {
      require('node:assert/strict').equal(worker, undefined);
      require('node:assert/strict').equal(entrypoint, 'default');
      await this.ready;
      if (failure === 'direct-reject') throw new Error('private-fixture-token');
      if (failure === 'entry-as-direct') return this.ready;
      return new URL((failure === 'wrong-protocol' ? 'https:' : 'http:') + '//' + (failure === 'wrong-host' ? '127.0.0.2' : '127.0.0.1') + ':' + (failure === 'wrong-port' ? '1235' : '1234'));
    };
    if (failure === 'missing-direct') delete this.unsafeGetDirectURL;
    let rejectReady;
    this.dispose = async () => { clearInterval(live); console.log('disposed'); if (failure.startsWith('waiting')) rejectReady(failure === 'waiting-failure' ? new Error('private-fixture-token') : new MiniflareCoreError('ERR_DISPOSED','private-fixture-token')); if (failure === 'stop-event') options.log.error(new MiniflareCoreError('ERR_DISPOSED','private-fixture-token')); if (failure === 'stop-runtime') options.log.error(new Error('private-fixture-token')); await new Promise(resolve => setTimeout(resolve,10)); if (['dispose','waiting-dispose'].includes(failure)) throw new Error('private-fixture-token'); };
    const stop = () => { process.kill(process.pid, 'SIGTERM'); setImmediate(() => process.kill(process.pid, 'SIGINT')); };
    if (failure === 'starting') stop();
    else if (failure.startsWith('waiting')) { this.ready = new Promise((_resolve,reject) => { rejectReady=reject; }); setImmediate(stop); }
    else if (failure === 'runtime') setImmediate(() => options.log.error(new Error('private-fixture-token')));
    else if (!['ready','wrong-port'].includes(failure)) setImmediate(stop);
  }
};
"#).unwrap();
        let node = executable("NODE_BIN", "node").expect("Node.js test prerequisite");
        let bootstrap = fixture_root().join("crates/fixture-cloudflare/serve.cjs");
        let capture = |command: &mut Command, name: &str, expected: i32| {
            let stdout = root.path().join(format!("{name}.stdout"));
            let log = root.path().join(format!("{name}.log"));
            let mut process = Process::spawn_with_stdout(command, &log, &stdout).unwrap();
            let status = process
                .0
                .wait_until(Instant::now() + Duration::from_secs(5))
                .unwrap();
            if status.is_none() {
                let cleanup = process.finish();
                panic!("bootstrap did not exit within its deadline: {name}; {cleanup:?}");
            }
            let text = fs::read_to_string(&stdout).unwrap();
            let diagnostic = fs::read_to_string(&log).unwrap();
            assert_eq!(
                status.unwrap().code(),
                Some(expected),
                "{name}: {diagnostic}"
            );
            process.wait_exit_code(expected).unwrap();
            (text, diagnostic)
        };
        for failure in [
            "none",
            "starting",
            "waiting",
            "waiting-failure",
            "waiting-dispose",
            "ready",
            "dispose",
            "runtime",
            "api",
            "stop-event",
            "stop-runtime",
            "define",
            "external",
            "wrong-port",
            "wrong-host",
            "wrong-protocol",
            "missing-direct",
            "direct-reject",
            "entry-as-direct",
            "wrong-entry-host",
            "entry-collision",
            "outside-main",
            "remote-kv",
            "service",
            "email",
            "foreign-root",
            "relative-root",
            "omit-root",
            "missing-converter",
            "convert",
            "missing-inventory",
            "missing-main",
            "duplicate-module",
            "foreign-module",
            "empty-inventory",
            "oversized-inventory",
            "noncanonical-module",
            "unknown-type",
            "directory-module",
        ] {
            let mut options = json!({"config":staged.join("wrangler.toml"),"modulesRoot":modules,"moduleFiles":module_files,
                "bindings":{"FIXTURE_MODE":"retained",startup::NONCE:"owned-launch"},
                "host":"127.0.0.1","port":1234,"persist":"/fixture/persist"});
            match failure {
                "missing-inventory" => {
                    options.as_object_mut().unwrap().remove("moduleFiles");
                }
                "missing-main" => {
                    options["moduleFiles"].as_array_mut().unwrap().pop();
                }
                "duplicate-module" => {
                    options["moduleFiles"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!(module_files[0]));
                }
                "foreign-module" => {
                    options["moduleFiles"][0] = json!(staged.join("outside.js"));
                }
                "empty-inventory" => {
                    options["moduleFiles"] = json!([]);
                }
                "oversized-inventory" => {
                    options["moduleFiles"] =
                        json!(vec![&module_files[0]; CLOUDFLARE_MODULE_ENTRIES + 1]);
                }
                "noncanonical-module" => {
                    options["moduleFiles"][0] = json!(modules.join("worker/../index.js"));
                }
                "directory-module" => {
                    options["moduleFiles"][0] = json!(modules.join("worker"));
                }
                _ => {}
            }
            let expected = i32::from(!matches!(
                failure,
                "none" | "starting" | "waiting" | "stop-event" | "omit-root"
            ));
            let (text, diagnostic) = capture(
                Command::new(&node)
                    .env("EDGEZERO_FIXTURE_LAUNCH_FAILURE", failure)
                    .arg(&bootstrap)
                    .arg(package.join("bin/wrangler.js"))
                    .arg(serde_json::to_string(&options).unwrap()),
                failure,
                expected,
            );
            let mut lines = text.lines();
            if matches!(
                failure,
                "api"
                    | "define"
                    | "external"
                    | "outside-main"
                    | "remote-kv"
                    | "service"
                    | "email"
                    | "foreign-root"
                    | "relative-root"
                    | "missing-converter"
                    | "convert"
                    | "missing-inventory"
                    | "missing-main"
                    | "duplicate-module"
                    | "foreign-module"
                    | "empty-inventory"
                    | "oversized-inventory"
                    | "noncanonical-module"
                    | "unknown-type"
                    | "directory-module"
            ) {
                assert!(text.is_empty(), "{failure}");
                assert!(!diagnostic.contains("private-fixture-token"));
                continue;
            }
            let mut expected_options = json!({"compatibilityDate":"2026-04-22","compatibilityFlags":["enable_request_signal"],"rootPath":staged,
                    "modules":[{"type":"ESModule","path":modules.join("worker/shim.mjs")},{"type":"ESModule","path":modules.join("index.js")},{"type":"CompiledWasm","path":modules.join("index_bg.wasm")}],
                    "bindings":{"fixture_marker":"fixture-only-value","FIXTURE_MODE":"retained",startup::NONCE:"owned-launch"},
                    "kvNamespaces":{"fixture_config":{"id":"config-id"}},
                    "durableObjects":{"EDGEZERO_RECORD_SHARDS":{"className":"EdgeZeroRecordShard","useSQLite":true}},
                    "email":{"send_email":[]},
                    "modulesRoot":modules,
                    "host":"127.0.0.1","port":0,"resourcePersistencePath":"/fixture/persist/v3",
                    "unsafeDirectSockets":[{"host":"127.0.0.1","port":1234,"entrypoint":"default","proxy":false}],
                    "cf":false,"telemetry":{"enabled":false}});
            if failure == "omit-root" {
                expected_options.as_object_mut().unwrap().remove("rootPath");
            }
            assert_eq!(
                serde_json::from_str::<Value>(lines.next().unwrap()).unwrap(),
                expected_options,
            );
            assert_eq!(lines.collect::<Vec<_>>(), vec!["disposed"], "{failure}");
            assert!(!diagnostic.contains("private-fixture-token"));
        }
        let wrong = root.path().join("bin/wrangler");
        fs::create_dir_all(wrong.parent().unwrap()).unwrap();
        fs::write(&wrong, "// not the selected package").unwrap();
        let (text, _) = capture(
            Command::new(node).arg(bootstrap).arg(wrong).arg("{}"),
            "wrong-package",
            1,
        );
        assert!(text.is_empty());
    }
    #[test]
    fn builds_share_a_fixed_target_directory() {
        let command = cargo_build().unwrap();
        let target = fixture_root().join("target");
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "CARGO_TARGET_DIR" && value == Some(target.as_os_str()))
        );
        assert_eq!(command.get_current_dir(), Some(fixture_root().as_path()));
    }
    #[test]
    fn served_artifacts_are_copies_inside_the_run_directory() {
        let run = std::env::temp_dir().join(format!("edgezero-test-harness-stage-{}", token()));
        let source = run.join("source/fixture-fastly-retained-app.wasm");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, b"first").unwrap();
        let staged = stage(&source, &run).unwrap();
        assert_eq!(staged, wasm(&run, "c"));
        fs::write(&source, b"second").unwrap();
        assert_eq!(fs::read(&staged).unwrap(), b"first");
        fs::remove_dir_all(&run).unwrap();
    }
}
