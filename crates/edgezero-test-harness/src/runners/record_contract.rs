//! Target-matched public-handle Fastly record conformance, without native SDK stubs.

use super::*;
use std::sync::{Arc, Barrier};

const BIN: &str = "fixture-fastly-record-contract";
/// Independent writer pairs per conditional mode. Each round races on its own key.
const RACE_ROUNDS: usize = 50;
/// Lead time for both writers to arrive before their shared insert start.
const RACE_START_DELAY: Duration = Duration::from_millis(50);

fn validate_receipt(receipt: &Value) -> Result<()> {
    require(
        receipt["record_contract"] == "passed"
            && receipt["provider"] == "fastly-native"
            && receipt["executed_suites"] == 1,
        "missing or invalid native record contract receipt",
    )
}

fn validate_reply(reply: &Value) -> Result<Value> {
    let receipt = guest(reply)?;
    validate_receipt(&receipt)?;
    Ok(receipt)
}

fn validate_ready(reply: &Value) -> Result<()> {
    let ready = guest(reply)?;
    require(
        ready["record_ready"] == true
            && ready["provider"] == "fastly-native"
            && ready.get("record_contract").is_none()
            && ready.get("executed_suites").is_none(),
        "invalid read-only record readiness response",
    )
}

pub(super) fn validate_events(events: &[Value]) -> Result<()> {
    require(
        !events.iter().any(|event| event["status"] == "fail"),
        "failed record contract evidence",
    )?;
    let suites = events
        .iter()
        .filter(|event| event["event"] == "fastly-record-contract")
        .collect::<Vec<_>>();
    require(
        suites.len() == 1 && suites[0]["status"] == "pass" && suites[0]["executed_suites"] == 1,
        "missing or duplicate record contract suite",
    )?;
    validate_receipt(&suites[0]["receipt"])?;
    for mode in ["add", "cas"] {
        let races = events
            .iter()
            .filter(|event| event["event"] == "fastly-record-race" && event["mode"] == mode)
            .collect::<Vec<_>>();
        let rounds = races.first().and_then(|race| race["rounds"].as_u64());
        require(
            races.len() == 1
                && races[0]["status"] == "pass"
                && races[0]["independent_writers"] == 2
                && rounds.is_some_and(|rounds| rounds >= RACE_ROUNDS as u64)
                && races[0]["written"].as_u64() == rounds
                && races[0]["precondition_failed"].as_u64() == rounds
                && races[0]["overlapping_rounds"]
                    .as_u64()
                    .is_some_and(|overlapping| overlapping >= 1 && Some(overlapping) <= rounds),
            "missing native record race evidence",
        )?;
    }
    let pages = events
        .iter()
        .filter(|event| event["event"] == "fastly-record-existence")
        .collect::<Vec<_>>();
    require(
        pages.len() == 1
            && pages[0]["status"] == "pass"
            && pages[0]["receipt"]["descendants"] == 1001
            && pages[0]["receipt"]["native_pages"]
                .as_u64()
                .is_some_and(|count| count >= 2)
            && pages[0]["receipt"]["exact_absent_before"] == true
            && pages[0]["receipt"]["exact_present"] == true
            && pages[0]["receipt"]["exact_absent_after"] == true,
        "missing native exact-existence continuation evidence",
    )?;
    let cleanup = events
        .iter()
        .filter(|event| event["event"] == "fastly-record-cleanup")
        .collect::<Vec<_>>();
    require(
        cleanup.len() == 1
            && cleanup[0]["status"] == "pass"
            && cleanup[0]["receipt"]["remaining_keys"] == 0,
        "missing native record cleanup evidence",
    )
}

fn race_clients(port: u16, paths: [String; 2]) -> Result<Vec<Value>> {
    let barrier = Arc::new(Barrier::new(3));
    thread::scope(|scope| {
        let clients = paths
            .into_iter()
            .map(|path| {
                let barrier = barrier.clone();
                scope.spawn(move || {
                    barrier.wait();
                    guest(&req(port, &path)?)
                })
            })
            .collect::<Vec<_>>();
        barrier.wait();
        clients
            .into_iter()
            .map(|client| {
                client
                    .join()
                    .map_err(|_| "native record race client panicked")?
            })
            .collect()
    })
}

/// Wall-clock instant, in nanoseconds, at which both writers of one round start inserting.
fn race_start_ns() -> Result<u64> {
    let start = SystemTime::now().duration_since(UNIX_EPOCH)? + RACE_START_DELAY;
    Ok(u64::try_from(start.as_nanos())?)
}

/// Whether the two writers' insert intervals, measured by the guests, overlap in time.
fn inserts_overlap(replies: &[Value]) -> Result<bool> {
    let instant = |reply: &Value, field: &str| {
        reply[field]
            .as_u64()
            .ok_or_else(|| format!("missing native race {field}"))
    };
    let [first, second] = replies else {
        return Err("native record race needs two writers".into());
    };
    let latest_start = instant(first, "before_ns")?.max(instant(second, "before_ns")?);
    let earliest_end = instant(first, "after_ns")?.min(instant(second, "after_ns")?);
    Ok(latest_start < earliest_end)
}

fn run_native_cases(port: u16, records: &mut Records) -> Result<()> {
    let prepared = guest(&req(port, &format!("/record-race/prepare/{RACE_ROUNDS}"))?)?;
    require(
        prepared["record_race"] == "prepared",
        "native race preparation failed",
    )?;
    let generations = prepared["generations"]
        .as_array()
        .map(|values| values.iter().filter_map(Value::as_u64).collect::<Vec<_>>())
        .filter(|generations| generations.len() == RACE_ROUNDS)
        .ok_or("missing native race generations")?;
    for mode in ["add", "cas"] {
        let mut clients = Vec::new();
        let mut winners = Vec::new();
        let mut overlapping_rounds = 0_u64;
        for (round, generation) in generations.iter().enumerate() {
            let start = race_start_ns()?;
            let path = |writer| {
                if mode == "add" {
                    format!("/record-race/add/{writer}/{round}/{start}")
                } else {
                    format!("/record-race/cas/{writer}/{round}/{start}/{generation}")
                }
            };
            let replies = race_clients(port, [path("a"), path("b")])?;
            let outcomes = |outcome| {
                replies
                    .iter()
                    .filter(|reply| reply["outcome"] == outcome)
                    .count()
            };
            require(
                replies
                    .iter()
                    .all(|reply| reply["record_race"] == mode && reply["round"] == round)
                    && outcomes("written") == 1
                    && outcomes("precondition-failed") == 1,
                "native record race did not have exactly one winner",
            )?;
            let winner = replies
                .iter()
                .find(|reply| reply["outcome"] == "written")
                .unwrap();
            winners.push(winner["writer"].clone());
            overlapping_rounds += u64::from(inserts_overlap(&replies)?);
            clients.extend(replies);
        }
        let stored = guest(&req(
            port,
            &format!("/record-race/result/{mode}/{RACE_ROUNDS}"),
        )?)?;
        require(
            stored["bodies"].as_array() == Some(&winners),
            "native race stored the losing value",
        )?;
        require(
            overlapping_rounds >= 1,
            "native record race inserts never overlapped",
        )?;
        let outcomes = |outcome| {
            clients
                .iter()
                .filter(|reply| reply["outcome"] == outcome)
                .count()
        };
        records.push(
            json!({"event":"fastly-record-race","status":"pass","mode":mode,
            "independent_writers":2,"rounds":winners.len(),
            "overlapping_rounds":overlapping_rounds,"written":outcomes("written"),
            "precondition_failed":outcomes("precondition-failed"),"clients":clients,
            "stored":stored,"qualification":false}),
        )?;
    }
    let cleaned = guest(&req(port, &format!("/record-race/cleanup/{RACE_ROUNDS}"))?)?;
    require(
        cleaned["record_race"] == "cleaned",
        "native race cleanup failed",
    )?;

    // Batch test-fixture setup and cleanup across requests. This is not a
    // provider operation-budget claim or a production mutation retry policy.
    for operation in ["seed", "cleanup"] {
        for start in (0..1001).step_by(100) {
            let end = (start + 100).min(1001);
            let reply = guest(&req(
                port,
                &format!("/record-existence/{operation}/{start}/{end}"),
            )?)?;
            require(
                reply["record_existence"] == operation && reply["count"] == end - start,
                "native existence batch incomplete",
            )?;
        }
        if operation == "seed" {
            let receipt = guest(&req(port, "/record-existence/check")?)?;
            require(
                receipt["record_existence"] == "passed",
                "native exact existence failed",
            )?;
            records.push(json!({"event":"fastly-record-existence","status":"pass","receipt":receipt,"qualification":false}))?;
        }
    }
    let receipt = guest(&req(port, "/record-cases/clean")?)?;
    require(
        receipt["record_cases"] == "clean" && receipt["remaining_keys"] == 0,
        "native fixture cleanup failed",
    )?;
    records.push(json!({"event":"fastly-record-cleanup","status":"pass","receipt":receipt,"qualification":false}))
}

pub(super) fn run(exe: &Path, parent: &Path, records: &mut Records) -> Result<()> {
    let run = parent.join("record-contract");
    fs::create_dir_all(&run)?;

    let output = Command::new(exe).arg("--version").output()?;
    require(output.status.success(), "Viceroy version command failed")?;
    let version = String::from_utf8(output.stdout)?.trim().to_owned();
    let pins = fs::read_to_string(repository_root().join(".tool-versions"))?;
    let pin = pins
        .lines()
        .find_map(|line| line.strip_prefix("viceroy "))
        .map(str::trim)
        .ok_or("missing Viceroy pin")?;
    require(
        version.split_whitespace().nth(1) == Some(pin),
        "record contract requires the pinned Viceroy runtime",
    )?;

    let mut build = cargo_build()?;
    // Keep explicit caller target ownership instead of silently using the
    // fixture workspace's historical target directory.
    if let Some(target) = std::env::var_os("CARGO_TARGET_DIR") {
        build.env("CARGO_TARGET_DIR", target);
    }
    build.args([
        "build",
        "--locked",
        "--offline",
        "--release",
        "-p",
        "fixture-fastly",
        "--features",
        "records",
        "--bin",
        BIN,
        "--target",
        "wasm32-wasip1",
        "--message-format=json-render-diagnostics",
    ]);
    let stdout = run.join("build.jsonl");
    Process::spawn_with_stdout(&mut build, &run.join("build.log"), &stdout)?.wait_success()?;
    let wasm = stage(&built_executable(&fs::read(stdout)?, BIN)?, &run)?;
    let config = run.join("fastly.toml");
    fs::copy(
        fixture_root().join("crates/fixture-fastly/fastly.fixture.toml"),
        &config,
    )?;
    records.push(json!({
        "event":"build", "adapter":"fastly", "suite":"record-contract",
        "variant":"fastly-record-contract",
        "target":"wasm32-wasip1", "artifact":artifact(&wasm)?,
        "config":artifact(&config)?, "runtime":artifact(exe)?, "runtime_version":version,
    }))?;

    let log = run.join("runtime.log");
    let outcome = (|| -> Result<()> {
        let port = net::port()?;
        let mut process = Process::start(
            &mut fastly_command(exe, &config, &run, "record-contract", port)?,
            &log,
            port,
        )?;
        // Attest the launch through a route that never opens KV. The mutating
        // contract is dispatched once only after startup identity is verified.
        let ready = req(port, "/record-ready")?;
        validate_ready(&ready)?;
        records.push(json!({
            "event":"fastly-record-ready", "status":"pass", "client":ready,
            "qualification":false,
        }))?;
        let reply = req(port, "/record-contract")?;
        let receipt = validate_reply(&reply)?;
        run_native_cases(port, records)?;
        process.finish()?;
        records.push(json!({
            "event":"fastly-record-contract", "adapter":"fastly", "status":"pass",
            "executed_suites":1, "receipt":receipt, "client":reply,
            "qualification":false,
        }))?;
        Ok(())
    })();
    settle(
        records,
        &log,
        json!({"adapter":"fastly","suite":"record-contract","qualification":false}),
        json!({"phase":"record-contract"}),
        outcome,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, receipt: Value) -> Value {
        json!({"status":status,"body":receipt.to_string()})
    }

    #[test]
    fn readiness_is_distinct_from_mutating_contract_execution() {
        let ready = reply(200, json!({"record_ready":true,"provider":"fastly-native"}));
        assert!(validate_ready(&ready).is_ok());
        assert!(validate_reply(&ready).is_err());
        assert!(
            validate_ready(&reply(
                200,
                json!({
                    "record_ready":true,"provider":"fastly-native","executed_suites":1,
                })
            ))
            .is_err()
        );
        assert!(
            validate_ready(&reply(
                500,
                json!({"record_ready":true,"provider":"fastly-native"})
            ))
            .is_err()
        );
    }

    #[test]
    fn persisted_record_evidence_requires_one_native_suite() {
        let event = json!({
            "event":"fastly-record-contract", "status":"pass", "executed_suites":1,
            "receipt":{"record_contract":"passed","provider":"fastly-native","executed_suites":1},
        });
        let mut events = vec![event];
        for mode in ["add", "cas"] {
            events.push(
                json!({"event":"fastly-record-race","status":"pass","mode":mode,
                "independent_writers":2,"rounds":RACE_ROUNDS,"overlapping_rounds":3,
                "written":RACE_ROUNDS,"precondition_failed":RACE_ROUNDS}),
            );
        }
        events.push(
            json!({"event":"fastly-record-existence","status":"pass","receipt":{
                "descendants":1001,"native_pages":2,"exact_absent_before":true,
                "exact_present":true,"exact_absent_after":true,
            }}),
        );
        events.push(
            json!({"event":"fastly-record-cleanup","status":"pass","receipt":{"remaining_keys":0}}),
        );
        assert!(validate_events(&events).is_ok());
        assert!(validate_events(&[]).is_err());
        for index in 0..events.len() {
            let mut missing = events.clone();
            missing.remove(index);
            assert!(validate_events(&missing).is_err());
            let mut duplicate = events.clone();
            duplicate.push(events[index].clone());
            assert!(validate_events(&duplicate).is_err());
        }
        let mut failed = events.clone();
        failed.push(json!({"status":"fail"}));
        assert!(validate_events(&failed).is_err());
        let mut wrong = events.clone();
        wrong[0]["receipt"]["executed_suites"] = json!(0);
        assert!(validate_events(&wrong).is_err());
        // A single sequential pair, or rounds that never overlapped, prove no race.
        for (field, value) in [
            ("rounds", json!(1)),
            ("overlapping_rounds", json!(0)),
            ("overlapping_rounds", json!(RACE_ROUNDS + 1)),
            ("written", json!(1)),
            ("precondition_failed", json!(RACE_ROUNDS - 1)),
        ] {
            let mut weak = events.clone();
            weak[1][field] = value;
            assert!(validate_events(&weak).is_err(), "{field}");
        }
        let mut single = events;
        single[1]["rounds"] = json!(1);
        single[1]["overlapping_rounds"] = json!(0);
        single[1]["written"] = json!(1);
        single[1]["precondition_failed"] = json!(1);
        assert!(validate_events(&single).is_err());
    }

    #[test]
    fn race_overlap_requires_both_insert_intervals_to_intersect() {
        let reply = |before: u64, after: u64| json!({"before_ns":before,"after_ns":after});
        assert!(inserts_overlap(&[reply(10, 20), reply(15, 25)]).unwrap());
        assert!(inserts_overlap(&[reply(15, 25), reply(10, 20)]).unwrap());
        assert!(inserts_overlap(&[reply(10, 30), reply(15, 20)]).unwrap());
        assert!(!inserts_overlap(&[reply(10, 20), reply(20, 30)]).unwrap());
        assert!(!inserts_overlap(&[reply(20, 30), reply(10, 15)]).unwrap());
        assert!(inserts_overlap(&[reply(10, 20), json!({"before_ns":15})]).is_err());
        assert!(inserts_overlap(&[reply(10, 20)]).is_err());
    }

    #[test]
    fn receipt_requires_successful_native_nonzero_execution() {
        let receipt = json!({
            "record_contract":"passed", "provider":"fastly-native", "executed_suites":1,
        });
        assert!(validate_reply(&reply(200, receipt.clone())).is_ok());
        assert!(validate_reply(&reply(500, receipt.clone())).is_err());
        for (field, wrong) in [
            ("record_contract", json!("skipped")),
            ("provider", json!("stub")),
            ("executed_suites", json!(0)),
            ("executed_suites", json!(2)),
            ("executed_suites", json!("1")),
        ] {
            let mut invalid = receipt.clone();
            invalid[field] = wrong;
            assert!(validate_reply(&reply(200, invalid)).is_err());
        }
        assert!(validate_reply(&reply(200, json!({}))).is_err());
        assert!(validate_reply(&json!({"status":200,"body":"not json"})).is_err());
    }
}
