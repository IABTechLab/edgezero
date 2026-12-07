use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use edgezero_core::key_value_store::{KvError, KvHandle};
use edgezero_core::record_store::{
    RecordGeneration, RecordWrite, RecordWriteMode, RecordWriteOutcome,
};
use serde_json::{Value, json};

const DESCENDANTS: usize = 1001;
const EXACT: &str = "pages/needle";
const MAX_RACE_ROUNDS: usize = 100;
const MAX_RACE_START_DELAY: Duration = Duration::from_secs(1);

fn write(body: &[u8], mode: RecordWriteMode) -> RecordWrite<'_> {
    RecordWrite {
        body,
        metadata: None,
        ttl: None,
        mode,
    }
}

fn invalid_route() -> KvError {
    KvError::Validation("invalid native record case".to_owned())
}

fn descendant(index: usize) -> String {
    format!("{EXACT}/{index:04}")
}

fn race_key(mode: &str, round: usize) -> String {
    format!("race/{mode}/{round}")
}

fn race_rounds(rounds: &str) -> Result<usize, KvError> {
    rounds
        .parse()
        .ok()
        .filter(|rounds| (1..=MAX_RACE_ROUNDS).contains(rounds))
        .ok_or_else(invalid_route)
}

fn wall_clock() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("wall clock after the Unix epoch")
}

fn wall_clock_ns() -> u64 {
    u64::try_from(wall_clock().as_nanos()).expect("wall clock in u64 nanoseconds")
}

/// Holds this writer until the shared wall-clock start, so both racing inserts begin together.
fn wait_until(start_ns: u64) -> Result<(), KvError> {
    let start = Duration::from_nanos(start_ns);
    if start.saturating_sub(wall_clock()) > MAX_RACE_START_DELAY {
        return Err(invalid_route());
    }
    while wall_clock() < start {
        std::hint::spin_loop();
    }
    Ok(())
}

pub async fn run(kv: &KvHandle, path: &str) -> Result<Value, KvError> {
    let records = kv.require_records()?;
    let parts: Vec<_> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["record-race", "prepare", rounds] => {
            let mut generations = Vec::new();
            for round in 0..race_rounds(rounds)? {
                let cas = race_key("cas", round);
                records.delete(&race_key("add", round)).await?;
                records.delete(&cas).await?;
                assert_eq!(
                    records
                        .insert(&cas, write(b"seed", RecordWriteMode::Add))
                        .await?,
                    RecordWriteOutcome::Written
                );
                let generation = records.lookup(&cas).await?.unwrap().generation;
                generations.push(generation.as_u64());
            }
            Ok(json!({"record_race":"prepared","generations":generations}))
        }
        ["record-race", "result", mode, rounds] if ["add", "cas"].contains(mode) => {
            let mut bodies = Vec::new();
            for round in 0..race_rounds(rounds)? {
                let record = records.lookup(&race_key(mode, round)).await?.unwrap();
                bodies.push(std::str::from_utf8(&record.body).unwrap().to_owned());
            }
            Ok(json!({"record_race":mode,"bodies":bodies}))
        }
        ["record-race", "cleanup", rounds] => {
            for round in 0..race_rounds(rounds)? {
                records.delete(&race_key("add", round)).await?;
                records.delete(&race_key("cas", round)).await?;
            }
            Ok(json!({"record_race":"cleaned"}))
        }
        ["record-race", mode, writer, round, start, rest @ ..] if ["a", "b"].contains(writer) => {
            let round: usize = round
                .parse()
                .ok()
                .filter(|round| *round < MAX_RACE_ROUNDS)
                .ok_or_else(invalid_route)?;
            let start: u64 = start.parse().map_err(|_| invalid_route())?;
            let condition = match (*mode, rest) {
                ("add", []) => RecordWriteMode::Add,
                ("cas", [generation]) => RecordWriteMode::IfGenerationMatch(
                    RecordGeneration::from_u64(generation.parse().map_err(|_| invalid_route())?),
                ),
                _ => return Err(invalid_route()),
            };
            let key = race_key(mode, round);
            wait_until(start)?;
            // The runner counts a round as a race only when both writers' intervals overlap.
            let before_ns = wall_clock_ns();
            let outcome = records
                .insert(&key, write(writer.as_bytes(), condition))
                .await?;
            let after_ns = wall_clock_ns();
            Ok(json!({"record_race":mode,"writer":writer,"round":round,
            "before_ns":before_ns,"after_ns":after_ns,"outcome":match outcome {
                RecordWriteOutcome::Written => "written",
                RecordWriteOutcome::PreconditionFailed => "precondition-failed",
            }}))
        }
        ["record-existence", operation, start, end] if ["seed", "cleanup"].contains(operation) => {
            let start: usize = start.parse().map_err(|_| invalid_route())?;
            let end: usize = end.parse().map_err(|_| invalid_route())?;
            if start >= end || end > DESCENDANTS {
                return Err(invalid_route());
            }
            for index in start..end {
                let key = descendant(index);
                if *operation == "seed" {
                    assert_eq!(
                        records
                            .insert(&key, write(b"descendant", RecordWriteMode::Add))
                            .await?,
                        RecordWriteOutcome::Written
                    );
                } else {
                    records.delete(&key).await?;
                }
            }
            Ok(json!({"record_existence":operation,"count":end-start}))
        }
        ["record-existence", "check"] => {
            let partition = records.partition("pages/")?;
            let mut cursor = None;
            let mut keys = HashSet::new();
            let mut cursors = HashSet::new();
            let mut pages = 0;
            loop {
                let page = records
                    .list_partition(&partition, cursor.as_deref(), 1000)
                    .await?;
                pages += 1;
                assert!(page.keys.len() <= 1000);
                for key in page.keys {
                    assert!(keys.insert(key));
                }
                cursor = page.cursor;
                let Some(next) = &cursor else { break };
                assert!(cursors.insert(next.clone()));
            }
            assert!(pages >= 2);
            assert_eq!(keys, (0..DESCENDANTS).map(descendant).collect());
            assert!(!records.exists_strong(EXACT).await?);
            assert_eq!(
                records
                    .insert(EXACT, write(b"exact", RecordWriteMode::Add))
                    .await?,
                RecordWriteOutcome::Written
            );
            assert!(records.exists_strong(EXACT).await?);
            records.delete(EXACT).await?;
            assert!(!records.exists_strong(EXACT).await?);
            Ok(
                json!({"record_existence":"passed","descendants":DESCENDANTS,"native_pages":pages,
                "exact_absent_before":true,"exact_present":true,"exact_absent_after":true}),
            )
        }
        ["record-cases", "clean"] => {
            let page = kv.list_keys_page("", None, 1).await?;
            assert!(page.keys.is_empty() && page.cursor.is_none());
            Ok(json!({"record_cases":"clean","remaining_keys":0}))
        }
        _ => Err(invalid_route()),
    }
}
