use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use super::{
    artifacts::{Artifact, Licensed},
    backends::Backend,
    http::{Call, Endpoint, Role},
    process::{
        COMMAND_TIMEOUT, Env, LICENSED_TIMEOUT, Process, check_interrupt, peak_rss, wait_for,
    },
};

struct Tool<'a> {
    binary: &'a Path,
    work: &'a Path,
    env: Env,
    settings: PathBuf,
}

impl Tool<'_> {
    fn start(&self, action: &str, artifact: &Artifact, samples: Option<&str>) -> Result<Process> {
        check_interrupt()?;
        let mut args = vec![
            OsStr::new(action),
            artifact.dir.as_os_str(),
            self.settings.as_os_str(),
        ];
        if let Some(samples) = samples {
            args.extend([artifact.source.as_os_str(), OsStr::new(samples)]);
        }
        Process::start(self.binary, args, self.work, Some(&self.env))
    }

    fn json(
        &self,
        action: &str,
        artifact: &Artifact,
        samples: Option<&str>,
        timeout: Duration,
    ) -> Result<Value> {
        let output = self
            .start(action, artifact, samples)?
            .success(timeout, true)?;
        serde_json::from_str(&output)
            .with_context(|| format!("decoding {action} output:\n{output}"))
    }

    fn expect_failure(
        &self,
        action: &str,
        artifact: &Artifact,
        samples: Option<&str>,
        reason: &str,
    ) -> Result<()> {
        let mut tool = self.start(action, artifact, samples)?;
        assert_eq!(
            tool.wait(Duration::from_secs(30), true)?.code(),
            Some(1),
            "expected failed command: {}",
            tool.output()?
        );
        let output = tool.output()?;
        ensure!(
            output
                .lines()
                .any(|line| line == format!("geo publication failed: {reason}")),
            "{output}"
        );
        Ok(())
    }
}

struct Host {
    endpoint: Endpoint,
    child: Process,
    startup_ms: f64,
    _dir: tempfile::TempDir,
}

impl Host {
    fn get(&self, rt: &Runtime, path: &str, headers: &[(&str, &str)]) -> Result<(u16, Bytes)> {
        self.endpoint
            .request(rt, "GET", path, headers, Bytes::new())
    }

    fn geo(&self, rt: &Runtime, reader: Option<&str>) -> Result<Value> {
        check_interrupt()?;
        let mut headers = vec![("cloudfront-viewer-country", "FR")];
        let forwarded;
        if let Some(address) = reader {
            forwarded = format!("for={address}");
            headers.push(("forwarded", &forwarded));
        }
        let (status, body) = self.get(rt, "/geo", &headers)?;
        assert_eq!(status, 200);
        let value: Value = serde_json::from_slice(&body)?;
        assert_eq!(value["immutable"], true);
        assert_eq!(value["credential_absent"], true);
        assert_eq!(value["geo"]["provider"], "kv");
        Ok(value["geo"].clone())
    }

    fn stop(mut self, rt: &Runtime) -> Result<()> {
        assert_eq!(self.get(rt, "/stop", &[])?.0, 200);
        self.child.success(COMMAND_TIMEOUT, true)?;
        Ok(())
    }
}

pub struct Proof<'a> {
    rt: &'a Runtime,
    backend: Backend<'a>,
    publisher: Tool<'a>,
    serving: Tool<'a>,
    host_binary: &'a Path,
    bindings: PathBuf,
}

impl<'a> Proof<'a> {
    pub fn new(
        rt: &'a Runtime,
        backend: Backend<'a>,
        work: &'a Path,
        base: &Env,
        tool: &'a Path,
        host_binary: &'a Path,
    ) -> Result<Self> {
        let (publisher_env, publisher_settings) = backend.settings(base, work, false)?;
        let (serving_env, serving_settings) = backend.settings(base, work, true)?;
        let publisher = Tool {
            binary: tool,
            work,
            env: publisher_env,
            settings: publisher_settings,
        };
        let serving = Tool {
            binary: tool,
            work,
            env: serving_env,
            settings: serving_settings,
        };
        let bindings = backend.bindings(work)?;
        Ok(Self {
            rt,
            backend,
            publisher,
            serving,
            host_binary,
            bindings,
        })
    }

    fn start_host(&self, artifact: &Artifact) -> Result<Host> {
        check_interrupt()?;
        let start = Instant::now();
        let endpoint = Endpoint::ephemeral()?;
        let address = endpoint.address();
        let dir = tempfile::Builder::new()
            .prefix(self.backend.name())
            .tempdir_in(self.serving.work)?;
        let mut env = self.serving.env.clone();
        env.extend([
            ("FIXTURE_MODE", "geo-kv".into()),
            ("FIXTURE_BIND", address.to_string().into()),
            ("EDGEZERO__ADAPTER__HOST", "127.0.0.1".into()),
            ("EDGEZERO__ADAPTER__PORT", address.port().to_string().into()),
            (
                "EDGEZERO__STORE_BINDINGS_FILE",
                self.bindings.as_os_str().to_owned(),
            ),
            ("EDGEZERO__ADAPTER__GEO__PROVIDER", "kv".into()),
            ("EDGEZERO__ADAPTER__GEO__STORE_ID", "fixture_geo".into()),
            (
                "EDGEZERO__ADAPTER__GEO__READER_IP",
                "forwarded-required".into(),
            ),
            ("EDGEZERO__ADAPTER__GEO__PIN", artifact.pin.as_str().into()),
            ("EDGEZERO__ADAPTER__GEO__LOOKUP_TIMEOUT_MS", "1000".into()),
            ("EDGEZERO__ADAPTER__GEO__MAX_IN_FLIGHT", "4".into()),
            (
                "EDGEZERO__ADAPTER__TRUSTED_PROXY_CIDRS",
                "127.0.0.1/32".into(),
            ),
            (
                "EDGEZERO__ADAPTER__FORWARDING_HEADER_FAMILY",
                "forwarded".into(),
            ),
            ("EDGEZERO__ADAPTER__SHUTDOWN_GRACE_SECONDS", "1".into()),
        ]);
        let child = Process::start(
            self.host_binary,
            std::iter::empty::<&str>(),
            dir.path(),
            Some(&env),
        )?;
        Ok(Host {
            endpoint,
            child,
            startup_ms: millis(start.elapsed()),
            _dir: dir,
        })
    }

    fn launch(&self, artifact: &Artifact) -> Result<Host> {
        let start = Instant::now();
        let mut host = self.start_host(artifact)?;
        wait_for("managed readiness", Some(&mut host.child), |_| {
            host.endpoint
                .request(self.rt, "GET", "/ready", &[], Bytes::new())
                .map(|reply| reply.0 == 200)
        })?;
        assert!(host.child.output()?.contains("INITIALIZED"));
        host.startup_ms = millis(start.elapsed());
        Ok(host)
    }

    fn publish(&self, artifact: &Artifact) -> Result<Value> {
        self.publisher
            .json("publish", artifact, None, COMMAND_TIMEOUT)
    }

    fn observed(
        &self,
        artifact: &Artifact,
        read: bool,
        samples: Option<&str>,
        timeout: Duration,
    ) -> Result<Value> {
        let audit = self.backend.audit(read);
        let start = audit.len();
        let (command, tool) = if read {
            ("verify-remote", &self.serving)
        } else {
            ("publish", &self.publisher)
        };
        tool.json(command, artifact, samples, timeout)
            .with_context(|| {
                let calls = audit.calls();
                let recent = &calls[start.max(calls.len().saturating_sub(8))..];
                format!(
                    "{} {command} failed after {} calls; last responses: {recent:?}",
                    self.backend.name(),
                    calls.len() - start
                )
            })
    }

    fn verify(&self, artifact: &Artifact) -> Result<Value> {
        self.observed(artifact, true, Some("256"), COMMAND_TIMEOUT)
    }

    fn serving_calls(&self) -> Vec<Call> {
        self.backend
            .audit(true)
            .calls()
            .into_iter()
            .filter(|call| call.role == Role::Serving)
            .collect()
    }

    fn retire(&self, artifact: &Artifact) -> Result<()> {
        for item in &artifact.inventory {
            check_interrupt()?;
            self.backend.remove(self.rt, &item.key)?;
        }
        Ok(())
    }

    pub fn synthetic(&self, [a, b]: [&Artifact; 2]) -> Result<Value> {
        let rt = self.rt;
        let backend = self.backend;
        let audit = backend.audit(false);
        let applied = audit.arm();
        let mut uploader = self.publisher.start("publish", a, None)?;
        let applied_status = wait_event(
            &applied,
            "interrupted applied publication",
            Duration::from_secs(30),
            Some(&mut uploader),
        )
        .with_context(|| {
            format!(
                "uploader log: {}\naudit: {:?}",
                uploader.output().unwrap_or_default(),
                audit.calls()
            )
        });
        uploader.kill()?;
        audit.disarm();
        let expected_status = match backend {
            Backend::Celld(_) => 204,
            Backend::Dynamo(_) => 200,
        };
        assert_eq!(applied_status?, expected_status);
        assert_eq!(
            backend.read(rt, &a.receipt.manifest_key)?,
            None,
            "manifest must not be published by interrupted uploader"
        );
        let resumed = self.publish(a)?;
        assert!(
            resumed["identical"].as_u64().unwrap() >= 1
                && resumed["written"].as_u64().unwrap() >= 1,
            "rerun must reconcile the applied write"
        );
        assert_eq!(
            self.publish(a)?,
            json!({"objects": a.inventory.len(), "written": 0, "identical": a.inventory.len()})
        );
        assert_eq!(self.verify(a)?["oracle_samples"], 512);

        let damaged = a
            .inventory
            .iter()
            .find(|item| item.key != a.receipt.manifest_key)
            .context("no descendant to damage")?;
        let original = Bytes::from(fs::read(a.dir.join(&damaged.key))?);
        let conflict = Bytes::from_static(b"conflicting immutable bytes");
        backend.put(rt, &damaged.key, conflict.clone())?;
        self.publisher
            .expect_failure("publish", a, None, "immutable remote object conflict")?;
        assert_eq!(
            backend.read(rt, &damaged.key)?,
            Some(conflict),
            "conflict must not be overwritten"
        );
        backend.put(rt, &damaged.key, original)?;
        backend.remove(rt, &damaged.key)?;
        assert_eq!(
            backend.read(rt, &damaged.key)?,
            None,
            "required object must be absent before verification"
        );
        self.serving.expect_failure(
            "verify-remote",
            a,
            Some("256"),
            "verify serving index tree",
        )?;
        self.publish(a)?;
        assert_eq!(self.verify(a)?["status"], "verified");
        self.publish(b)?;
        assert_eq!(self.verify(b)?["status"], "verified");
        backend.deny_serving_writes(rt, &a.receipt.manifest_key)?;

        let host_a = self.launch(a)?;
        let host_b = self.launch(b)?;
        self.deadlines(&host_a)?;
        let before_missing = self.serving_calls().len();
        assert_eq!(host_a.geo(rt, None)?["status"], "missing_reader_ip");
        assert_eq!(
            host_a.geo(rt, Some("unknown"))?["status"],
            "missing_reader_ip"
        );
        assert_eq!(
            self.serving_calls().len(),
            before_missing,
            "missing/untrusted reader must issue zero KV reads"
        );
        let aborted = host_a
            .get(rt, "/geo-abort", &[("forwarded", "for=192.0.2.238")])
            .unwrap_err();
        assert!(
            aborted
                .downcast_ref::<hyper::Error>()
                .is_some_and(hyper::Error::is_incomplete_message),
            "expected connection closed without a response, got {aborted:#}"
        );
        assert_eq!(
            self.serving_calls().len(),
            before_missing,
            "aborted admission must issue zero KV reads"
        );
        assert_eq!(host_a.geo(rt, Some("192.0.2.1"))?["status"], "no_match");
        assert_eq!(
            host_a.geo(rt, Some("192.0.2.2"))?["status"],
            "unsupported_geography"
        );
        assert_eq!(
            host_a.geo(rt, Some("198.51.100.1"))?["status"],
            "no_match",
            "registered country must not substitute"
        );
        let first = host_a.geo(rt, Some("192.0.2.0"))?;
        assert_eq!(first["country"], "US");
        assert_eq!(first["subdivision"], "CA");
        assert_eq!(first["trust_basis"], "CheckedForwardedClient");
        assert_eq!(host_a.geo(rt, Some("\"[::ffff:192.0.2.0]\""))?, first);
        let ipv6 = host_a.geo(rt, Some("\"[2001:db8::1]\""))?;
        assert_eq!(ipv6["country"], "GB");
        assert_eq!(ipv6.get("subdivision"), Some(&Value::Null));
        assert_eq!(host_b.geo(rt, Some("192.0.2.0"))?["country"], "DE");
        assert_eq!(
            host_a.geo(rt, Some("192.0.2.0"))?,
            first,
            "simultaneous B pin cannot change A cache"
        );

        let root = a.root_v4()?;
        let mut leaves = a
            .inventory
            .iter()
            .filter(|item| item.key.contains("/v4/") && item.key != root)
            .rev();
        let leaf = &leaves
            .next()
            .context("synthetic artifact must exercise uncached descendants")?
            .key;
        assert!(
            leaves.next().is_some(),
            "synthetic artifact must exercise uncached descendants"
        );
        let original = Bytes::from(fs::read(a.dir.join(leaf))?);
        backend.remove(rt, leaf)?;
        assert_eq!(
            host_a.geo(rt, Some("192.0.2.238"))?["status"],
            "provider_failure",
            "missing descendant is not a gap or fallback"
        );
        backend.put(rt, leaf, Bytes::from_static(b"corrupt descendant"))?;
        assert_eq!(
            host_a.geo(rt, Some("192.0.2.238"))?["status"],
            "provider_failure",
            "corrupt descendant is not a gap or fallback"
        );
        backend.put(rt, leaf, original)?;
        assert_eq!(
            host_a.geo(rt, Some("192.0.2.238"))?["country"],
            "US",
            "restored immutable descendant resolves"
        );
        host_a.stop(rt)?;
        let restarted = self.launch(a)?;
        assert_eq!(
            restarted.geo(rt, Some("192.0.2.0"))?,
            first,
            "restart retains explicit A pin"
        );
        restarted.stop(rt)?;
        host_b.stop(rt)?;
        self.verify(a)?;
        let rollback = self.launch(a)?;
        assert_eq!(
            rollback.geo(rt, Some("192.0.2.0"))?,
            first,
            "reverified rollback to A"
        );
        rollback.stop(rt)?;

        let original = Bytes::from(fs::read(a.dir.join(&root))?);
        backend.remove(rt, &root)?;
        let mut failed = self.start_host(a)?;
        assert_eq!(
            failed.child.wait(Duration::from_secs(30), true)?.code(),
            Some(1)
        );
        assert!(
            !failed.child.output()?.contains("INITIALIZED"),
            "invalid root must fail before initialization/readiness"
        );
        let error = failed.get(rt, "/ready", &[]).unwrap_err();
        assert!(
            error
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::ConnectionRefused),
            "invalid root must fail before readiness: {error:#}"
        );
        backend.put(rt, &root, original)?;
        let calls = self.serving_calls();
        match backend {
            Backend::Dynamo(_) => {
                assert!(calls.iter().any(|call| call.operation == "GetItem"));
                assert!(calls.iter().any(|call| call.operation == "DescribeTable"));
                assert!(
                    calls
                        .iter()
                        .all(|call| matches!(call.operation.as_str(), "GetItem" | "DescribeTable")),
                    "serving must issue no writes or scans"
                );
            }
            Backend::Celld(_) => assert_eq!(
                calls.iter().filter(|call| call.write).count(),
                2,
                "only the two intentional denied serving mutations"
            ),
        }
        for artifact in [b, a] {
            self.retire(artifact)?;
            for item in &artifact.inventory {
                assert_eq!(
                    backend.read(rt, &item.key)?,
                    None,
                    "inventory retirement readback"
                );
            }
        }
        Ok(json!({
            "backend": backend.name(), "pin": a.pin, "objects": a.inventory.len(), "interrupted_resume": resumed,
            "oracle_samples_per_generation": 512,
            "serving_operations": unique_operations(&calls),
            "checks": [
                "interrupted-and-identical-publication", "conflict-preserved", "incomplete-tree-rejected", "read-only-serving",
                "managed-axum-ipv4-ipv6-mapped-gap-unsupported", "missing-reader-and-admission-abort-zero-reads",
                "missing-corrupt-descendant-provider-failure", "missing-root-prevents-readiness", "deadline-and-saturation-release-slots",
                "simultaneous-pins", "restart", "rollback", "inventory-retirement",
            ],
        }))
    }

    fn deadlines(&self, host: &Host) -> Result<()> {
        let audit = self.backend.audit(true);
        let held = audit.hold(4);
        let result = thread::scope(|scope| -> Result<()> {
            let workers = (0..4)
                .map(|_| scope.spawn(|| host.geo(self.rt, Some("192.0.2.238"))))
                .collect::<Vec<_>>();
            wait_event(
                &held,
                "four lookup slots entered",
                Duration::from_secs(3),
                None,
            )?;
            let before = self.serving_calls().len();
            assert_eq!(
                host.geo(self.rt, Some("192.0.2.238"))?["status"],
                "provider_failure"
            );
            assert_eq!(
                self.serving_calls().len(),
                before,
                "a saturated request must not begin I/O"
            );
            for worker in workers {
                assert_eq!(
                    worker.join().expect("lookup worker panicked")?["status"],
                    "provider_failure"
                );
            }
            Ok(())
        });
        audit.release_holds();
        result
    }

    pub fn licensed(&self, licensed: &Licensed) -> Result<Value> {
        let artifact = &licensed.artifact;
        let written = self.observed(artifact, false, None, LICENSED_TIMEOUT)?;
        assert_eq!(written["objects"], artifact.inventory.len());
        let checked = self.observed(artifact, true, Some("2048"), LICENSED_TIMEOUT)?;
        assert_eq!(checked["oracle_samples"], 4096);
        let host = self.launch(artifact)?;
        let startup_rss = peak_rss(host.child.pid())?;
        let startup_ms = host.startup_ms;
        let mut passes = Vec::new();
        for pass in ["cold-cache-start", "repeated-pass"] {
            let before = self.serving_calls().len();
            let mut durations = Vec::new();
            for addresses in licensed.workload.chunks(4) {
                thread::scope(|scope| -> Result<()> {
                    let host = &host;
                    let workers = addresses
                        .iter()
                        .map(|address| {
                            scope.spawn(move || -> Result<f64> {
                                let start = Instant::now();
                                let value = host.geo(self.rt, Some(address))?;
                                assert!(
                                    matches!(
                                        value["status"].as_str(),
                                        Some("located" | "no_match" | "unsupported_geography")
                                    ),
                                    "licensed-size lookup failed"
                                );
                                Ok(millis(start.elapsed()))
                            })
                        })
                        .collect::<Vec<_>>();
                    for worker in workers {
                        durations.push(worker.join().expect("licensed lookup worker panicked")?);
                    }
                    Ok(())
                })?;
            }
            durations.sort_by(f64::total_cmp);
            let reads = self.serving_calls();
            let reads = &reads[before..];
            let count = durations.len() as f64;
            passes.push(json!({
                "pass": pass, "requests": durations.len(),
                "p50_ms": quantile(&durations, 50), "p95_ms": quantile(&durations, 95), "p99_ms": quantile(&durations, 99),
                "reads_per_request": reads.len() as f64 / count,
                "backend_response_body_bytes_per_request": reads.iter().map(|call| call.response_bytes).sum::<usize>() as f64 / count,
                "peak_process_rss_bytes": peak_rss(host.child.pid())?,
            }));
        }
        host.stop(self.rt)?;
        self.retire(artifact)?;
        let budget = &licensed.report["object_budget_bytes"];
        println!(
            "{}: {budget}-byte City objects published, verified and measured",
            self.backend.name()
        );
        Ok(json!({
            "backend": self.backend.name(), "pin": artifact.pin, "object_bytes": budget, "objects": written["objects"],
            "encoded_bytes": licensed.report["encoded_bytes_including_manifest"], "ipv4_lookup_objects": licensed.report["ipv4_lookup_objects"],
            "ipv6_lookup_objects": licensed.report["ipv6_lookup_objects"], "source": artifact.manifest.source,
            "inventory_sha256": artifact.inventory_digest()?, "oracle_samples": checked["oracle_samples"],
            "startup_ms": startup_ms, "startup_peak_process_rss_bytes": startup_rss, "request_concurrency": 4, "passes": passes,
        }))
    }
}

fn quantile(samples: &[f64], percentile: usize) -> f64 {
    samples[(percentile * samples.len()).div_ceil(100) - 1]
}

fn unique_operations(calls: &[Call]) -> Vec<&str> {
    let mut seen = BTreeSet::new();
    calls
        .iter()
        .map(|call| call.operation.as_str())
        .filter(|op| seen.insert(*op))
        .collect()
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn wait_event<T>(
    event: &std::sync::mpsc::Receiver<T>,
    label: &str,
    timeout: Duration,
    mut process: Option<&mut Process>,
) -> Result<T> {
    use std::sync::mpsc::RecvTimeoutError;
    let deadline = Instant::now() + timeout;
    loop {
        check_interrupt()?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(!remaining.is_zero(), "{label} timed out");
        match event.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(value) => return Ok(value),
            Err(RecvTimeoutError::Timeout) => {
                if let Some(child) = process.as_deref_mut() {
                    ensure!(
                        child.status()?.is_none(),
                        "{label}: process exited before proof event"
                    );
                }
            }
            Err(error) => return Err(error).context(label.to_owned()),
        }
    }
}
