use super::*;

fn guarded(options: &[&str], arguments: &[&str]) -> Command {
    let mut command = Command::new("bash");
    command
        .arg("scripts/run_test_nonzero.sh")
        .args(options)
        .arg("cargo")
        .args(arguments);
    command
}

fn cloudflare_runner(configured: Option<std::ffi::OsString>) -> std::ffi::OsString {
    configured.unwrap_or_else(|| "wasm-bindgen-test-runner".into())
}

fn fixture_check_command(adapter: &str, target: &str, runner: Option<&str>) -> Result<Command> {
    let mut command = if adapter == "fastly" {
        require(
            target == "wasm32-wasip1",
            "Fastly fixture units require their SDK target",
        )?;
        guarded(
            &[
                "callback_cleanup::tests::callback_mode_accepts_only_exact_case_tokens\ncallback_cleanup::tests::native_operation_cleanup_requires_real_pending_ownership_and_release\ncallback_cleanup::tests::native_operation_evidence_remains_bounded_with_all_five_roles",
            ],
            &[],
        )
    } else {
        Command::new("cargo")
    };
    command
        .args([
            if adapter == "fastly" { "test" } else { "check" },
            "--offline",
            "--locked",
            "--manifest-path",
        ])
        .arg(fixture_root().join("Cargo.toml"))
        .args([
            "-p",
            &format!("fixture-{adapter}"),
            "--target",
            target,
            "--all-targets",
        ]);
    if adapter == "fastly" {
        let runner = runner
            .filter(|value| !value.trim().is_empty())
            .ok_or("Fastly fixture tests require the selected Viceroy runner")?;
        command
            .args(["--features", "progress,assembly-attestation"])
            .env("CARGO_TARGET_WASM32_WASIP1_RUNNER", runner);
    }
    Ok(command)
}

fn nested(adapter: &str, suite: &str, output: &Path) -> Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--adapter", adapter, "--suite", suite, "--output"])
        .arg(output);
    Ok(command)
}

fn validate_wire(events: &[Value], adapter: &str) -> Result<()> {
    require(
        !events.is_empty() && events.iter().all(|event| event["status"] != "fail"),
        "missing or failed redirect wire evidence",
    )?;
    let inventory_name = format!("{adapter}-wire-inventory");
    let case_name = format!("{adapter}-wire-case");
    let inventories = events
        .iter()
        .filter(|event| event["event"] == inventory_name)
        .collect::<Vec<_>>();
    require(
        inventories.len() == 1
            && inventories[0]["status"] == "pass"
            && inventories[0]["exchanges"] == 68
            && inventories[0]["origin_requests"] == 84
            && inventories[0]["qualification"] == false,
        "invalid redirect wire inventory",
    )?;
    let cases = events
        .iter()
        .filter(|event| event["event"] == case_name)
        .collect::<Vec<_>>();
    let receipts = cases
        .iter()
        .map(|case| case["origin_requests"].as_array().map(Vec::len))
        .collect::<Option<Vec<_>>>()
        .ok_or("missing redirect origin receipts")?;
    require(
        cases.len() == 68 && receipts.iter().sum::<usize>() == 84,
        "incomplete redirect wire cases or origin receipts",
    )?;
    super::super::wire::replay_wire(adapter, cases)?;
    super::super::wire::validate_batch_artifact(events, adapter)?;
    super::super::wire::validate_marker_artifact(events, adapter)?;
    super::super::wire::validate_encoding_artifact(events, adapter)?;
    if adapter != "axum" {
        super::super::wire::validate_forwarding_artifact(events, adapter)?;
    }
    super::super::wire::validate_transport_artifact(events, adapter)?;
    Ok(())
}

fn validate_progress(events: &[Value]) -> Result<()> {
    require(
        !events.is_empty() && events.iter().all(|event| event["status"] != "fail"),
        "missing or failed Fastly progress evidence",
    )?;
    for (name, probes, receipts) in [
        ("fastly-client-progress-inventory", 12, 18),
        ("fastly-p5-inventory", 23, 43),
    ] {
        let inventories = events
            .iter()
            .filter(|event| event["event"] == name)
            .collect::<Vec<_>>();
        require(
            inventories.len() == 1
                && inventories[0]["status"] == "pass"
                && inventories[0]["probes"] == probes
                && inventories[0]["expected_probes"] == probes
                && inventories[0]["origin_requests"] == receipts
                && inventories[0]["qualification"] == false,
            "invalid Fastly client progress inventory",
        )?;
    }
    require(
        events
            .iter()
            .any(|event| event["status"] == "unverified" && event["qualification"] == false),
        "Fastly progress qualification disposition must remain unverified",
    )
}

pub(super) fn run(args: &Args, output: &Path, records: &mut Records) -> Result<()> {
    let adapter = args.adapter.as_str();
    let repo = repository_root();
    match adapter {
        "axum" => {
            let ownership_build = phase(
                adapter,
                "executor-ownership-build",
                Command::new("cargo")
                    .args(["rustc", "--offline", "--locked", "--manifest-path"])
                    .arg(fixture_root().join("Cargo.toml"))
                    .args([
                        "-p",
                        "fixture-axum",
                        "--features",
                        "progress",
                        "--bin",
                        "fixture-axum-executor-ownership",
                        "--message-format=json",
                        "--",
                        "-C",
                        "panic=abort",
                    ]),
                &repo,
                output,
                records,
            )?;
            let executable = built_executable(
                read_artifact(&ownership_build)?.as_bytes(),
                "fixture-axum-executor-ownership",
            )?;
            let executable = stage(&executable, output)?;
            let ownership_log = phase(
                adapter,
                "executor-ownership",
                &mut Command::new(executable),
                &repo,
                output,
                records,
            )?;
            let ownership = read_events(&ownership_log, CI_ARTIFACT_RECORDS)?;
            require(
                ownership.len() == 1
                    && ownership[0]["event"] == "axum-executor-ownership"
                    && ownership[0]["status"] == "pass"
                    && ownership[0]["panic"] == "abort"
                    && ownership[0]["live_without_ambient"] == true
                    && ownership[0]["foreign_rejected"] == true
                    && ownership[0]["dropped_rejected"] == true
                    && ownership[0]["qualification"] == false,
                "missing abort-profile executor ownership proof",
            )?;
            phase(
                adapter,
                "native-tests",
                &mut guarded(
                    &["--inventory", "axum/native-tcp,unit/axum,axum/http1,axum"],
                    &[
                        "test",
                        "--offline",
                        "--locked",
                        "-p",
                        "edgezero-adapter-axum",
                        "--no-default-features",
                        "--features",
                        "axum,test-utils",
                        "--all-targets",
                    ],
                ),
                &repo,
                output,
                records,
            )?;
            phase(
                adapter,
                "fixture-check",
                Command::new("cargo")
                    .args(["check", "--offline", "--locked", "--manifest-path"])
                    .arg(fixture_root().join("Cargo.toml"))
                    .args(["-p", "fixture-axum"]),
                &repo,
                output,
                records,
            )?;
        }
        "cloudflare" => {
            let runner = cloudflare_runner(std::env::var_os(
                "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER",
            ));
            phase(
                adapter,
                "native-contracts",
                &mut guarded(
                    &["--inventory", "unit/cloudflare"],
                    &[
                        "test",
                        "--offline",
                        "--locked",
                        "-p",
                        "edgezero-adapter-cloudflare",
                        "--no-default-features",
                        "--features",
                        "test-utils",
                        "--all-targets",
                    ],
                ),
                &repo,
                output,
                records,
            )?;
            phase(
                adapter,
                "guest-shim-tests",
                Command::new("node").args([
                    "--test",
                    "crates/edgezero-adapter-cloudflare/tests/worker_runtime.test.mjs",
                ]),
                &repo,
                output,
                records,
            )?;
            phase(
                adapter,
                "sdk-tests",
                guarded(
                    &["dispatch_runs_router_and_returns_response"],
                    &[
                        "test",
                        "--offline",
                        "--locked",
                        "-p",
                        "edgezero-adapter-cloudflare",
                        "--no-default-features",
                        "--features",
                        "cloudflare,test-utils",
                        "--target",
                        "wasm32-unknown-unknown",
                        "--test",
                        "contract",
                    ],
                )
                .env("CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER", &runner)
                .env_remove("HEADLESS"),
                &repo,
                output,
                records,
            )?;
            phase(
                adapter,
                "browser-ingress",
                guarded(
                    &["ingress_preserves_runtime_extension_methods_and_header_strings"],
                    &[
                        "test",
                        "--offline",
                        "--locked",
                        "-p",
                        "edgezero-adapter-cloudflare",
                        "--no-default-features",
                        "--features",
                        "cloudflare,test-utils",
                        "--target",
                        "wasm32-unknown-unknown",
                        "--test",
                        "ingress_fidelity",
                    ],
                )
                .env("CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER", &runner)
                .env("HEADLESS", "1"),
                &repo,
                output,
                records,
            )?;
            phase(
                adapter,
                "runtime-unit-tests",
                guarded(
                    &["--inventory", "unit/cloudflare"],
                    &[
                        "test",
                        "--offline",
                        "--locked",
                        "-p",
                        "edgezero-adapter-cloudflare",
                        "--no-default-features",
                        "--features",
                        "cloudflare,test-utils",
                        "--target",
                        "wasm32-unknown-unknown",
                        "--lib",
                    ],
                )
                .env("CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER", &runner)
                .env_remove("HEADLESS"),
                &repo,
                output,
                records,
            )?;
        }
        "fastly" => {
            phase(
                adapter,
                "native-contracts",
                &mut guarded(
                    &["--inventory", "unit/fastly"],
                    &[
                        "test",
                        "--offline",
                        "--locked",
                        "-p",
                        "edgezero-adapter-fastly",
                        "--no-default-features",
                        "--features",
                        "test-utils",
                        "--all-targets",
                    ],
                ),
                &repo,
                output,
                records,
            )?;
            let viceroy = executable("VICEROY_BIN", "viceroy").ok_or("Viceroy is not installed")?;
            let runner = format!("{} run", viceroy.display());
            phase(adapter, "sdk-tests", guarded(
                &["dispatch_runs_router_and_returns_response\nclosed_lifecycle_orders_hooks_and_returns_state_after_delivery\ntests::ingress_contract::policy_decisions_preserve_closed_delivery_without_finalization"],
                &["test", "--offline", "--locked", "-p", "edgezero-adapter-fastly", "--no-default-features", "--features", "fastly,test-utils", "--target", "wasm32-wasip1", "--test", "contract"],
            ).env("CARGO_TARGET_WASM32_WASIP1_RUNNER", &runner), &repo, output, records)?;
            phase(
                adapter,
                "runtime-unit-tests",
                guarded(
                    &["--inventory", "unit/fastly"],
                    &[
                        "test",
                        "--offline",
                        "--locked",
                        "-p",
                        "edgezero-adapter-fastly",
                        "--no-default-features",
                        "--features",
                        "fastly,test-utils",
                        "--target",
                        "wasm32-wasip1",
                        "--lib",
                    ],
                )
                .env("CARGO_TARGET_WASM32_WASIP1_RUNNER", runner),
                &repo,
                output,
                records,
            )?;
        }
        _ => return Err("unsupported integration CI adapter".into()),
    }
    if adapter != "axum" {
        let target = if adapter == "fastly" {
            "wasm32-wasip1"
        } else {
            "wasm32-unknown-unknown"
        };
        phase(
            adapter,
            "feature-matrix",
            Command::new("bash").args(["scripts/check_adapter_feature_matrix.sh", adapter, target]),
            &repo,
            output,
            records,
        )?;
        phase(
            adapter,
            "ingress",
            &mut nested(adapter, "ingress-fidelity", &output.join("ingress"))?,
            &repo,
            output,
            records,
        )?;
        let fixture_runner = if adapter == "fastly" {
            Some(format!(
                "{} run",
                executable("VICEROY_BIN", "viceroy")
                    .ok_or("Viceroy is not installed")?
                    .display()
            ))
        } else {
            None
        };
        phase(
            adapter,
            "fixture-check",
            &mut fixture_check_command(adapter, target, fixture_runner.as_deref())?,
            &repo,
            output,
            records,
        )?;
    }
    if adapter == "cloudflare" {
        // Ingress installed the fixture's lockfile-pinned Wrangler package.
        let worker = fixture_root().join("crates/fixture-cloudflare");
        let tools =
            repo.join("crates/edgezero-test-harness/fixtures/request-fidelity/node_modules/.bin");
        phase(
            adapter,
            "records-build",
            Command::new("worker-build")
                .env("ESBUILD_BIN", tools.join("esbuild"))
                .args([
                    "--dev",
                    ".",
                    "--",
                    "--locked",
                    "--offline",
                    "--features",
                    "records",
                ]),
            &worker,
            output,
            records,
        )?;
        phase(
            adapter,
            "records-workerd",
            Command::new("node")
                .arg("records.test.mjs")
                .arg(tools.join("wrangler")),
            &worker,
            output,
            records,
        )?;
    }
    if adapter == "fastly" {
        phase(
            adapter,
            "smoke",
            &mut nested(adapter, "smoke", &output.join("smoke"))?,
            &repo,
            output,
            records,
        )?;
        let progress = output.join("client-progress");
        phase_with_exit(
            adapter,
            "client-progress",
            &mut nested(adapter, "outbound-client-progress", &progress)?,
            &repo,
            output,
            records,
            2,
        )?;
        validate_progress(&read_events(
            &progress.join("events.jsonl"),
            CI_ARTIFACT_RECORDS,
        )?)?;
    }
    if matches!(adapter, "axum" | "fastly") {
        let wire = output.join("wire");
        phase(
            adapter,
            "wire",
            &mut nested(adapter, "outbound-wire", &wire)?,
            &repo,
            output,
            records,
        )?;
        validate_wire(
            &read_events(&wire.join("events.jsonl"), WIRE_ARTIFACT_RECORDS)?,
            adapter,
        )?;
    }
    records.push(
        json!({"event":"ci-inventory","adapter":adapter,"status":"pass","qualification":false}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fastly_fixture_owner_runs_guarded_units_with_the_selected_runtime() {
        let command =
            fixture_check_command("fastly", "wasm32-wasip1", Some("/selected/viceroy run"))
                .unwrap();
        let args = command
            .get_args()
            .map(|value| value.to_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(command.get_program(), "bash");
        assert!(args.contains(&"test") && args.contains(&"--all-targets"));
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--features", "progress,assembly-attestation"])
        );
        for name in [
            "callback_cleanup::tests::callback_mode_accepts_only_exact_case_tokens",
            "callback_cleanup::tests::native_operation_cleanup_requires_real_pending_ownership_and_release",
            "callback_cleanup::tests::native_operation_evidence_remains_bounded_with_all_five_roles",
        ] {
            assert!(args[1].lines().any(|line| line == name));
        }
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == "CARGO_TARGET_WASM32_WASIP1_RUNNER"
                    && value == Some(std::ffi::OsStr::new("/selected/viceroy run")))
        );
        assert!(fixture_check_command("fastly", "wasm32-wasip1", None).is_err());
        let cloudflare =
            fixture_check_command("cloudflare", "wasm32-unknown-unknown", None).unwrap();
        assert_eq!(cloudflare.get_program(), "cargo");
        assert_eq!(cloudflare.get_args().next().unwrap(), "check");
        assert!(!cloudflare.get_args().any(|arg| arg == "progress"));
    }

    #[test]
    fn cloudflare_preserves_explicit_cargo_runner_selection() {
        assert_eq!(cloudflare_runner(None), "wasm-bindgen-test-runner");
        for configured in ["/locked/tools/wasm-bindgen-test-runner", ""] {
            assert_eq!(cloudflare_runner(Some(configured.into())), configured);
        }
    }

    fn wire(adapter: &str) -> Vec<Value> {
        let mut cases = super::super::super::wire::redirect_artifact(adapter);
        cases.push(json!({"event":format!("{adapter}-wire-inventory"),"status":"pass","exchanges":68,"origin_requests":84,"qualification":false}));
        cases.extend(super::super::super::wire::batch_recovery_artifact(adapter));
        cases.extend(super::super::super::wire::marker_artifact(adapter));
        cases.extend(super::super::super::wire::encoding_artifact(adapter));
        if adapter != "axum" {
            cases.extend(super::super::super::wire::forwarding_artifact(adapter));
        }
        cases.extend(super::super::super::wire::transport_artifact(adapter));
        cases
    }

    #[test]
    fn persisted_redirect_rejects_count_preserving_content_corruption() {
        for adapter in ["axum", "fastly", "cloudflare"] {
            let valid = wire(adapter);
            validate_wire(&valid, adapter).unwrap();
            let mut missing_report = valid.clone();
            missing_report[0].as_object_mut().unwrap().remove("report");
            let mut duplicate = valid.clone();
            duplicate[1] = duplicate[0].clone();
            let mut corrupt_receipt = valid.clone();
            corrupt_receipt[0]["origin_requests"][0] = json!([4001, "/foreign"]);
            let accepted = [missing_report, duplicate, corrupt_receipt]
                .map(|events| validate_wire(&events, adapter).is_ok());
            assert_eq!(
                accepted, [false; 3],
                "{adapter}: malformed persisted evidence"
            );
        }
    }

    #[test]
    fn persisted_wire_requires_all_cases_and_receipts_from_the_selected_adapter() {
        for adapter in ["axum", "fastly", "cloudflare"] {
            let events = wire(adapter);
            validate_wire(&events, adapter).unwrap();
            assert!(
                validate_wire(
                    &events,
                    if adapter == "cloudflare" {
                        "fastly"
                    } else {
                        "cloudflare"
                    }
                )
                .is_err()
            );
            if adapter == "cloudflare" {
                let mut corrupt = events.clone();
                let relay = corrupt
                    .iter_mut()
                    .find(|e| e["event"] == "outbound-encoding-case" && e["case"] == 9)
                    .unwrap();
                relay["client"]["body_bytes"] = json!(b"decoded".as_slice());
                assert!(validate_wire(&corrupt, adapter).is_err());
            }
            let mut changed = events.clone();
            changed.pop();
            assert!(validate_wire(&changed, adapter).is_err());
            let without_encoding: Vec<_> = events
                .iter()
                .filter(|event| {
                    !event["event"]
                        .as_str()
                        .is_some_and(|name| name.starts_with("outbound-encoding-"))
                })
                .cloned()
                .collect();
            assert!(validate_wire(&without_encoding, adapter).is_err());
            let without_transport = events
                .iter()
                .filter(|event| {
                    !event["event"].as_str().is_some_and(|name| {
                        name.starts_with("native-transport-") || name.starts_with("native-parity-")
                    })
                })
                .cloned()
                .collect::<Vec<_>>();
            assert!(validate_wire(&without_transport, adapter).is_err());
            if adapter != "axum" {
                let without_forwarding = events
                    .iter()
                    .filter(|event| {
                        !event["event"]
                            .as_str()
                            .is_some_and(|name| name.starts_with("inbound-forwarding-"))
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                assert!(validate_wire(&without_forwarding, adapter).is_err());
            }
            let mut changed = events.clone();
            changed.remove(0);
            assert!(validate_wire(&changed, adapter).is_err());
            let mut changed = events.clone();
            changed[0]["origin_requests"] = json!([]);
            assert!(validate_wire(&changed, adapter).is_err());
            let mut changed = events.clone();
            changed.push(events.last().unwrap().clone());
            assert!(validate_wire(&changed, adapter).is_err());
            let mut changed = events.clone();
            changed[0]["status"] = json!("fail");
            assert!(validate_wire(&changed, adapter).is_err());
        }
    }

    #[test]
    fn progress_keeps_both_inventories_and_the_explicit_unqualified_disposition() {
        let events = vec![
            json!({"event":"fastly-client-progress-inventory","status":"pass","probes":12,"expected_probes":12,"origin_requests":18,"qualification":false}),
            json!({"event":"fastly-p5-inventory","status":"pass","probes":23,"expected_probes":23,"origin_requests":43,"qualification":false}),
            json!({"status":"unverified","qualification":false}),
        ];
        validate_progress(&events).unwrap();
        for index in 0..events.len() {
            let mut changed = events.clone();
            changed.remove(index);
            assert!(validate_progress(&changed).is_err());
        }
        for field in [
            "probes",
            "expected_probes",
            "origin_requests",
            "qualification",
            "status",
        ] {
            let mut changed = events.clone();
            changed[1][field] = json!(null);
            assert!(validate_progress(&changed).is_err(), "{field}");
        }
        let mut changed = events.clone();
        changed.push(json!({"status":"fail"}));
        assert!(validate_progress(&changed).is_err());
    }
}
