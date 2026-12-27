//! End-to-end `--format` stream contract, against the real `edgezero` binary.
//!
//! Under `--format json`, stdout must be exactly one JSON envelope, even when a
//! child process (here: a manifest shell command, or a fake `curl`) writes to
//! its inherited stdout. That output, and every log line, must land on stderr.
//! `--format text` (the default) must keep today's bytes on stdout.
//!
//! Hermetic: manifest commands are `echo` / `false`, and the Fastly commands
//! talk to a fake `curl` on `PATH` (health probes and the versions API). No
//! network, no platform credentials.

#![cfg(unix)]

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    use std::process::{Command, Output};

    use serde_json::{Value, json};
    use tempfile::TempDir;

    const MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"

[adapters.axum.commands]
build = "echo child-wrote-to-stdout"
auth-status = "echo child-wrote-to-stdout; false"

[stores.kv]
ids = ["sessions"]
"#;

    /// A Fastly app whose production deploy is a manifest command, so `deploy`
    /// runs it through the capturing (tee) path.
    const FASTLY_MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.fastly.adapter]
crate = "crates/demo-fastly"

[adapters.fastly.commands]
deploy = "echo 'SUCCESS: Deployed package (service SVC1, version 12)'"
"#;

    /// A Fastly app with one config store, for `config gc`.
    const FASTLY_GC_MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.fastly.adapter]
crate = "crates/demo-fastly"
manifest = "fastly.toml"

[stores.config]
ids = ["app_config"]
"#;

    /// An app whose axum session probe succeeds, and a cloudflare adapter
    /// with no override (its probe is `wrangler whoami --json`).
    const AUTH_MANIFEST: &str = r#"
[app]
name = "demo-app"

[adapters.axum.adapter]
crate = "crates/demo-axum"

[adapters.axum.commands]
auth-status = "echo logged-in"

[adapters.cloudflare.adapter]
crate = "crates/demo-cloudflare"
"#;

    /// The versions API answer: 6 inactive, 7 active, 8 staged.
    const VERSIONS: &str = r#"[{"number":6,"active":false,"locked":true,"staging":false,"deployed":true,"environments":[]},{"number":7,"active":true,"locked":true,"staging":false,"deployed":true,"environments":[]},{"number":8,"active":false,"locked":true,"staging":false,"deployed":false,"environments":[{"active_version":8,"name":"staging","service_id":"SVC1"}]}]"#;

    /// `healthcheck` against a fake `curl`: one attempt, no delay.
    const HEALTHCHECK: [&str; 13] = [
        "healthcheck",
        "--adapter",
        "fastly",
        "--domain",
        "app.example.com",
        "--service-id",
        "SVC1",
        "--version",
        "7",
        "--retry",
        "1",
        "--retry-delay",
        "0",
    ];

    const ACTIVE_VERSION: [&str; 5] = [
        "active-version",
        "--adapter",
        "fastly",
        "--service-id",
        "SVC1",
    ];

    const ROLLBACK: [&str; 9] = [
        "rollback",
        "--adapter",
        "fastly",
        "--service-id",
        "SVC1",
        "--version",
        "7",
        "--rollback-to",
        "6",
    ];

    const DEPLOY: [&str; 5] = ["deploy", "--adapter", "fastly", "--service-id", "SVC1"];

    /// A temp project holding [`MANIFEST`] as `edgezero.toml`.
    fn project() -> TempDir {
        project_with(MANIFEST)
    }

    /// A temp project holding `manifest` as `edgezero.toml`.
    fn project_with(manifest: &str) -> TempDir {
        let dir = TempDir::new().expect("temp dir");
        fs::write(dir.path().join("edgezero.toml"), manifest).expect("write manifest");
        dir
    }

    /// `edgezero <args>` in `dir`, with every variable that could change a
    /// result removed: the Fastly credentials, and the `EDGEZERO__*` and
    /// `DEMO_APP__*` overlays that `provision`, `config validate` and
    /// `config gc` read.
    fn command(dir: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_edgezero"));
        command
            .args(args)
            .current_dir(dir)
            .env("EDGEZERO_MANIFEST", dir.join("edgezero.toml"))
            .env_remove("FASTLY_API_TOKEN")
            .env_remove("FASTLY_SERVICE_ID");
        for (key, _) in env::vars_os() {
            let name = key.to_string_lossy();
            if name.starts_with("EDGEZERO__") || name.starts_with("DEMO_APP__") {
                command.env_remove(&key);
            }
        }
        command
    }

    /// Put `bin_dir` first on the command's `PATH`.
    fn prepend_path(command: &mut Command, bin_dir: &Path) {
        let path = env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![bin_dir.to_path_buf()];
        paths.extend(env::split_paths(&path));
        command.env("PATH", env::join_paths(paths).expect("join PATH"));
    }

    /// Run `edgezero <args>` in `dir`, optionally with `bin_dir` first on `PATH`.
    fn edgezero(dir: &Path, args: &[&str], bin_dir: Option<&Path>) -> Output {
        edgezero_with_token(dir, args, bin_dir, None)
    }

    /// [`edgezero`], with `FASTLY_API_TOKEN` set to `token` (removed when `None`).
    fn edgezero_with_token(
        dir: &Path,
        args: &[&str],
        bin_dir: Option<&Path>,
        token: Option<&str>,
    ) -> Output {
        let mut command = command(dir, args);
        if let Some(value) = token {
            command.env("FASTLY_API_TOKEN", value);
        }
        if let Some(bin) = bin_dir {
            prepend_path(&mut command, bin);
        }
        command.output().expect("run edgezero")
    }

    fn stdout_of(output: &Output) -> String {
        String::from_utf8(output.stdout.clone()).expect("utf-8 stdout")
    }

    fn stderr_of(output: &Output) -> String {
        String::from_utf8(output.stderr.clone()).expect("utf-8 stderr")
    }

    /// stdout parses as exactly ONE JSON value (nothing before or after it).
    fn sole_json_document(output: &Output) -> Value {
        let stdout = stdout_of(output);
        let mut stream = serde_json::Deserializer::from_str(&stdout).into_iter::<Value>();
        let document = stream
            .next()
            .expect("stdout holds a JSON document")
            .unwrap_or_else(|err| panic!("stdout is not clean JSON ({err}): {stdout:?}"));
        assert!(
            stream.next().is_none(),
            "stdout holds more than one JSON value: {stdout:?}"
        );
        document
    }

    /// A fake `curl` answering every probe with HTTP `code`.
    fn fake_curl(code: u16) -> TempDir {
        fake_curl_script(&format!("echo {code}"))
    }

    /// A fake `curl` that also serves the Fastly API: a request read from
    /// `--config -` gets [`VERSIONS`] (GET) or a bare 200 (PUT), and is logged
    /// to `api.log` as `GET` / `PUT`. A health probe gets HTTP `code`.
    fn fake_curl_api(code: u16) -> TempDir {
        fake_curl_script(&format!(
            "case \" $* \" in *\" --config \"*)\n\
             \x20 cfg=$(cat)\n\
             \x20 case \"$cfg\" in *'request = \"PUT\"'*) echo PUT >> \"$(dirname \"$0\")/api.log\"; printf 200;;\n\
             \x20 *) echo GET >> \"$(dirname \"$0\")/api.log\"; printf '%s\\n200' '{VERSIONS}';; esac\n\
             \x20 exit 0;;\n\
             esac\n\
             echo {code}"
        ))
    }

    fn fake_curl_script(body: &str) -> TempDir {
        fake_binary("curl", body)
    }

    /// A temp dir holding an executable `name` that runs the shell `body`.
    fn fake_binary(name: &str, body: &str) -> TempDir {
        let dir = TempDir::new().expect("temp dir");
        let script = dir.path().join(name);
        fs::write(&script, format!("#!/bin/sh\n{body}\n")).expect("write fake binary");
        let mut perms = fs::metadata(&script).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).expect("chmod +x");
        dir
    }

    /// A fake `fastly` for `config gc`: one config store (`app_config`, id
    /// `store-1`) holding only a plain `greeting` entry, so there is nothing to
    /// reclaim. Any `delete` is logged to `deletes.log` next to the script.
    fn fake_fastly_gc() -> TempDir {
        fake_binary(
            "fastly",
            "case \"$1 $2\" in\n\
             \x20 'config-store list') echo '[{\"name\":\"app_config\",\"id\":\"store-1\"}]';;\n\
             \x20 'config-store-entry list') echo '[{\"item_key\":\"greeting\",\"item_value\":\"hello\",\"created_at\":\"2026-07-01T00:00:00Z\"}]';;\n\
             \x20 'config-store-entry delete') echo \"$*\" >> \"$(dirname \"$0\")/deletes.log\";;\n\
             esac",
        )
    }

    /// A project holding `manifest` and an empty `fastly.toml`.
    fn fastly_project(manifest: &str) -> TempDir {
        let dir = project_with(manifest);
        fs::write(dir.path().join("fastly.toml"), "name = \"app\"\n").expect("fastly.toml");
        dir
    }

    /// The text stdout of a manifest command: the `[edgezero] executing …`
    /// line, then what the command printed (`child_output`).
    fn executed(command: &str, adapter: &str, dir: &Path, child_output: &str) -> String {
        format!(
            "[edgezero] executing `{command}` for adapter `{adapter}` in {}\n{child_output}",
            dir.display()
        )
    }

    /// The Fastly API calls a [`fake_curl_api`] served, in order.
    fn api_calls(curl: &TempDir) -> Vec<String> {
        fs::read_to_string(curl.path().join("api.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn json_build_keeps_child_stdout_off_the_envelope_stream() {
        let dir = project();
        let output = edgezero(
            dir.path(),
            &["build", "--adapter", "axum", "--format", "json"],
            None,
        );
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        let envelope = sole_json_document(&output);
        assert_eq!(
            envelope,
            json!({
                "command": "build",
                "error": null,
                "ok": true,
                "result": {"adapter": "axum", "artifact": null},
                "schema_version": 1_i32
            })
        );
        let stderr = stderr_of(&output);
        assert!(stderr.contains("child-wrote-to-stdout"), "stderr: {stderr}");
        assert!(stderr.contains("[edgezero] executing"), "stderr: {stderr}");
    }

    #[test]
    fn text_build_output_is_unchanged() {
        let dir = project();
        let output = edgezero(dir.path(), &["build", "--adapter", "axum"], None);
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        assert_eq!(
            stdout_of(&output),
            executed(
                "echo child-wrote-to-stdout",
                "axum",
                dir.path(),
                "child-wrote-to-stdout\n"
            )
        );
        assert!(output.stderr.is_empty(), "stderr: {}", stderr_of(&output));
    }

    #[test]
    fn json_failure_still_emits_an_envelope_with_the_partial_result() {
        let dir = project();
        let output = edgezero(
            dir.path(),
            &["auth", "status", "--adapter", "axum", "--format", "json"],
            None,
        );
        assert_eq!(output.status.code(), Some(1_i32));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["command"], json!("auth status"));
        assert_eq!(envelope["ok"], json!(false));
        assert_eq!(
            envelope["result"],
            json!({"adapter": "axum", "state": "unauthenticated"})
        );
        let message = envelope["error"]["message"]
            .as_str()
            .expect("error message");
        assert!(message.contains("exited with status"), "{message}");
        // The binary still logs the error to stderr, as in text mode.
        assert!(
            stderr_of(&output).contains(message),
            "stderr repeats the error"
        );
    }

    #[test]
    fn json_provision_reports_each_store() {
        let dir = project();
        let output = edgezero(
            dir.path(),
            &["provision", "--adapter", "axum", "--format", "json"],
            None,
        );
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        let envelope = sole_json_document(&output);
        assert_eq!(
            envelope["result"],
            json!({
                "adapter": "axum",
                "dry_run": false,
                "entries": [{
                    "action": "not_applicable",
                    "message": "axum KV store `sessions` persists in `.edgezero/kv-<slug>-<hash>.redb`; nothing to provision",
                    "store": {"kind": "kv", "logical": "sessions", "platform": "sessions"}
                }],
                "local": false
            })
        );
    }

    /// `--local` writes local files only; its lines are `note` entries, and
    /// a dry run's preview goes to stderr, never stdout.
    #[test]
    fn json_local_provision_reports_notes_and_keeps_stdout_clean() {
        let dir = project_with(&MANIFEST.replace(
            "crate = \"crates/demo-axum\"",
            "crate = \"crates/demo-axum\"\nmanifest = \"crates/demo-axum/axum.toml\"",
        ));
        fs::create_dir_all(dir.path().join("crates/demo-axum")).expect("adapter crate dir");
        fs::write(
            dir.path().join("crates/demo-axum/Cargo.toml"),
            "[package]\nname = \"demo-axum\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("adapter crate manifest");
        for dry_run in [true, false] {
            let mut args = vec![
                "provision",
                "--adapter",
                "axum",
                "--local",
                "--format",
                "json",
            ];
            if dry_run {
                args.push("--dry-run");
            }
            let output = edgezero(dir.path(), &args, None);
            assert!(output.status.success(), "stderr: {}", stderr_of(&output));
            let envelope = sole_json_document(&output);
            let result = &envelope["result"];
            assert_eq!(result["local"], json!(true));
            assert_eq!(result["dry_run"], json!(dry_run));
            let entries = result["entries"].as_array().expect("entries");
            assert!(!entries.is_empty(), "dry_run={dry_run}: {envelope}");
            assert!(
                entries
                    .iter()
                    .all(|entry| entry["action"] == "note" && entry["store"].is_null()),
                "local lines are notes: {entries:?}"
            );
            if dry_run {
                assert!(
                    !dir.path().join(".edgezero").exists(),
                    "a dry run writes nothing"
                );
                assert!(
                    entries.iter().all(|entry| {
                        entry["message"]
                            .as_str()
                            .is_some_and(|line| line.starts_with("axum: would "))
                    }),
                    "dry-run entries are the step lines, not the preview's diff: {entries:?}"
                );
                assert!(
                    stderr_of(&output).contains("+++ "),
                    "the diff stays in the stderr preview"
                );
                let first = entries[0]["message"].as_str().expect("message");
                assert!(
                    stderr_of(&output).contains(first),
                    "the preview still reaches stderr"
                );
            }
        }
        assert!(
            dir.path().join(".edgezero/.env").exists(),
            "the real run wrote the local env file"
        );
    }

    #[test]
    fn json_config_validate_reports_the_validated_inputs() {
        let dir = project();
        fs::write(dir.path().join("demo-app.toml"), "").expect("write app config");
        let output = edgezero(
            dir.path(),
            &["config", "validate", "--format", "json"],
            None,
        );
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["command"], json!("config validate"));
        assert_eq!(
            envelope["result"],
            json!({
                "app_config": "demo-app.toml", "app_name": "demo-app", "manifest": "edgezero.toml",
                "mode": "raw", "store_bindings": null, "strict": false
            })
        );
        assert!(
            stderr_of(&output).contains("config validate (raw): edgezero.toml OK"),
            "the human summary moves to stderr"
        );
    }

    #[test]
    fn json_config_validate_reports_bindings_only_validation() {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(
            dir.path().join("edgezero.toml"),
            "[app]\nname = \"demo-app\"\n[adapters.axum.adapter]\ncrate = \"crates/demo-axum\"\n\
             [stores.config]\nids = [\"remote\"]\ndefault = \"remote\"\n",
        )
        .expect("write manifest");
        let bindings = dir.path().join("bindings.toml");
        fs::write(
            &bindings,
            "version = 1\n[config.remote]\nprovider = \"aws-appconfig-agent\"\n\
             default_key = \"main\"\nendpoint = \"http://127.0.0.1:2772\"\n\
             [config.remote.documents.main]\napplication = \"demo-app\"\n\
             environment = \"production\"\nprofile = \"envelope\"\n",
        )
        .expect("write bindings");
        let bindings_arg = bindings.to_str().expect("utf-8 path");
        let output = edgezero(
            dir.path(),
            &[
                "config",
                "validate",
                "--adapter",
                "axum",
                "--store-bindings",
                bindings_arg,
                "--format",
                "json",
            ],
            None,
        );
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["ok"], json!(true));
        assert_eq!(
            envelope["result"],
            json!({
                "app_config": null, "app_name": null, "manifest": "edgezero.toml",
                "mode": "bindings", "store_bindings": bindings_arg, "strict": false
            })
        );
    }

    #[test]
    fn healthcheck_text_bytes_match_the_line_contract() {
        let dir = project();
        let curl = fake_curl(200);
        let output = edgezero(dir.path(), &HEALTHCHECK, Some(curl.path()));
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        assert_eq!(
            stdout_of(&output),
            "no FASTLY_API_TOKEN available; production healthcheck is service-level (probes the \
             live domain for service SVC1, not specifically version 7)\n\
             status-code=200\n\
             healthy=true\n"
        );
    }

    #[test]
    fn json_unhealthy_healthcheck_fails_with_its_measurements() {
        let dir = project();
        let curl = fake_curl(503);
        let mut args = HEALTHCHECK.to_vec();
        args.extend(["--format", "json"]);
        let output = edgezero(dir.path(), &args, Some(curl.path()));
        assert_eq!(output.status.code(), Some(1_i32));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["ok"], json!(false));
        assert_eq!(
            envelope["result"],
            json!({
                "adapter": "fastly", "attempts": 1_i32, "domain": "app.example.com",
                "healthy": false, "path": "/", "service_id": "SVC1", "staging": false,
                "staging_ip": null, "status_code": 503_i32, "version": 7_i32,
                "version_verified": false
            })
        );
        // The line contract still reaches the logs, on stderr.
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("status-code=503\nhealthy=false\n"),
            "stderr: {stderr}"
        );
    }

    /// A transport failure keeps the last status: `503`, then curl exit 7.
    /// curl's `000` instead resets it to `null`.
    #[test]
    fn json_healthcheck_status_code_after_a_failed_retry() {
        let dir = project();
        let run = |second: &str| {
            let curl = fake_curl_script(&format!(
                "n=\"$(dirname \"$0\")/n\"\n\
                 if [ -e \"$n\" ]; then {second}; fi\n\
                 touch \"$n\"\n\
                 echo 503"
            ));
            let mut args = HEALTHCHECK.to_vec();
            args[10] = "2";
            args.extend(["--format", "json"]);
            let output = edgezero(dir.path(), &args, Some(curl.path()));
            assert_eq!(output.status.code(), Some(1_i32));
            let result = sole_json_document(&output)["result"].clone();
            assert_eq!(result["attempts"], json!(2_i32), "{result}");
            result["status_code"].clone()
        };
        assert_eq!(run("exit 7"), json!(503_i32));
        assert_eq!(run("echo 000; exit 0"), json!(null));
    }

    #[test]
    fn usage_errors_leave_stdout_empty() {
        let dir = project();
        let output = edgezero(
            dir.path(),
            &["build", "--adapter", "axum", "--format", "yaml"],
            None,
        );
        assert_eq!(output.status.code(), Some(2_i32));
        assert!(output.stdout.is_empty(), "stdout: {:?}", stdout_of(&output));
    }

    #[test]
    fn bundled_stub_ignores_format_and_leaves_stdout_empty() {
        let dir = project();
        let output = edgezero(
            dir.path(),
            &["config", "diff", "--adapter", "fastly", "--format", "json"],
            None,
        );
        assert_eq!(output.status.code(), Some(2_i32));
        assert!(output.stdout.is_empty(), "stdout: {:?}", stdout_of(&output));
    }

    #[test]
    fn json_build_rejects_a_format_after_passthrough_args() {
        let dir = project();
        let output = edgezero(
            dir.path(),
            &[
                "build",
                "--adapter",
                "axum",
                "--release",
                "--format",
                "json",
            ],
            None,
        );
        assert_eq!(output.status.code(), Some(1_i32));
        // The late `--format` was never read, so this is a text-mode failure:
        // nothing on stdout, and the build command never ran.
        assert!(output.stdout.is_empty(), "stdout: {:?}", stdout_of(&output));
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("`--format` among the passthrough arguments is rejected"),
            "stderr: {stderr}"
        );
        assert!(
            !stderr.contains("child-wrote-to-stdout"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn build_rejects_every_passthrough_format_spelling() {
        let dir = project();
        for args in [
            &["build", "--adapter", "axum", "--release", "--format=json"][..],
            // clap drops a leading `--`, so this cannot be told apart from a
            // misplaced flag: `build` never forwards `--format`.
            &["build", "--adapter", "axum", "--", "--format", "json"][..],
        ] {
            let output = edgezero(dir.path(), args, None);
            assert_eq!(output.status.code(), Some(1_i32), "{args:?}");
            assert!(
                output.stdout.is_empty(),
                "{args:?}: {:?}",
                stdout_of(&output)
            );
            assert!(
                stderr_of(&output).contains("among the passthrough arguments is rejected"),
                "{args:?}: {}",
                stderr_of(&output)
            );
        }
    }

    #[test]
    fn json_config_validate_failure_has_no_result() {
        // No `demo-app.toml`: the raw validator requires it.
        let dir = project();
        let output = edgezero(
            dir.path(),
            &["config", "validate", "--format", "json"],
            None,
        );
        assert_eq!(output.status.code(), Some(1_i32));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["ok"], json!(false));
        assert!(envelope["result"].is_null(), "{envelope}");
        let message = envelope["error"]["message"]
            .as_str()
            .expect("error message");
        assert!(message.contains("demo-app.toml"), "{message}");
    }

    #[test]
    fn json_healthcheck_with_a_token_verifies_the_version() {
        let dir = project();
        let curl = fake_curl_api(200);
        let mut args = HEALTHCHECK.to_vec();
        args.extend(["--format", "json"]);
        let output = edgezero_with_token(dir.path(), &args, Some(curl.path()), Some("tok"));
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["result"]["healthy"], json!(true));
        assert_eq!(envelope["result"]["version_verified"], json!(true));
        assert_eq!(
            api_calls(&curl),
            ["GET", "GET"],
            "before and after the probe"
        );
    }

    #[test]
    fn json_unhealthy_healthcheck_with_a_token_is_not_verified() {
        let dir = project();
        let curl = fake_curl_api(503);
        let mut args = HEALTHCHECK.to_vec();
        args.extend(["--format", "json"]);
        let output = edgezero_with_token(dir.path(), &args, Some(curl.path()), Some("tok"));
        assert_eq!(output.status.code(), Some(1_i32));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["result"]["healthy"], json!(false));
        assert_eq!(
            envelope["result"]["version_verified"],
            json!(false),
            "the after-probe check never ran"
        );
        assert_eq!(api_calls(&curl), ["GET"]);
    }

    #[test]
    fn active_version_text_and_json() {
        let dir = project();
        let curl = fake_curl_api(200);
        let text = edgezero_with_token(dir.path(), &ACTIVE_VERSION, Some(curl.path()), Some("t"));
        assert!(text.status.success(), "stderr: {}", stderr_of(&text));
        assert_eq!(stdout_of(&text), "version=7\n");

        let mut args = ACTIVE_VERSION.to_vec();
        args.extend(["--format", "json"]);
        let output = edgezero_with_token(dir.path(), &args, Some(curl.path()), Some("t"));
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        assert_eq!(
            sole_json_document(&output)["result"],
            json!({"adapter": "fastly", "service_id": "SVC1", "version": 7_i32})
        );
        assert!(stderr_of(&output).contains("version=7\n"));
    }

    #[test]
    fn active_version_with_none_active_reports_null() {
        let dir = project();
        // Overwrite the API answer: no version is active yet.
        let curl = fake_curl_script(
            "case \" $* \" in *\" --config \"*) cat >/dev/null; \
             printf '%s\\n200' '[{\"number\":1,\"active\":false,\"locked\":false,\"staging\":false,\"deployed\":false,\"environments\":[]}]'; exit 0;; esac",
        );
        let text = edgezero_with_token(dir.path(), &ACTIVE_VERSION, Some(curl.path()), Some("t"));
        assert!(text.status.success(), "stderr: {}", stderr_of(&text));
        assert_eq!(
            stdout_of(&text),
            "version=\nservice SVC1 has no active version yet; emitting an empty rollback target\n"
        );

        let mut args = ACTIVE_VERSION.to_vec();
        args.extend(["--format", "json"]);
        let output = edgezero_with_token(dir.path(), &args, Some(curl.path()), Some("t"));
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        assert_eq!(
            sole_json_document(&output)["result"]["version"],
            json!(null)
        );
    }

    #[test]
    fn rollback_text_and_json() {
        let dir = project();
        let curl = fake_curl_api(200);
        let text = edgezero_with_token(dir.path(), &ROLLBACK, Some(curl.path()), Some("t"));
        assert!(text.status.success(), "stderr: {}", stderr_of(&text));
        assert_eq!(stdout_of(&text), "rolled-back-to=6\n");

        let mut args = ROLLBACK.to_vec();
        args.extend(["--format", "json"]);
        let output = edgezero_with_token(dir.path(), &args, Some(curl.path()), Some("t"));
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        assert_eq!(
            sole_json_document(&output)["result"],
            json!({
                "adapter": "fastly", "rolled_back_to": 6_i32, "service_id": "SVC1",
                "staging": false, "version": 7_i32
            })
        );
        assert!(stderr_of(&output).contains("rolled-back-to=6\n"));
    }

    #[test]
    fn deploy_reads_the_version_from_the_captured_output() {
        let dir = project_with(FASTLY_MANIFEST);
        // The version parsed from the output is verified active via the API.
        let curl = fake_curl_script(
            "case \" $* \" in *\" --config \"*) cat >/dev/null; \
             printf '%s\\n200' '[{\"number\":12,\"active\":true,\"locked\":true,\"staging\":false,\"deployed\":true,\"environments\":[]}]'; exit 0;; esac",
        );
        let text = edgezero_with_token(dir.path(), &DEPLOY, Some(curl.path()), Some("t"));
        assert!(text.status.success(), "stderr: {}", stderr_of(&text));
        // The manifest command receives `--service-id SVC1` as passthrough. The
        // tee echoes the child live, then the adapter's `finalize_deploy` logs
        // the version line.
        assert_eq!(
            stdout_of(&text),
            executed(
                "echo 'SUCCESS: Deployed package (service SVC1, version 12)'",
                "fastly",
                dir.path(),
                "SUCCESS: Deployed package (service SVC1, version 12) --service-id SVC1\n\
                 version=12\n"
            )
        );

        let mut args = DEPLOY.to_vec();
        args.extend(["--format", "json"]);
        let output = edgezero_with_token(dir.path(), &args, Some(curl.path()), Some("t"));
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        assert_eq!(
            sole_json_document(&output)["result"],
            json!({
                "adapter": "fastly", "package_sha256": null, "service_id": "SVC1",
                "staging": false, "version": 12_i32, "version_state": "published",
            })
        );
        // The tee sends the captured child's stdout to stderr under JSON.
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("SUCCESS: Deployed package (service SVC1, version 12) --service-id"),
            "stderr: {stderr}"
        );
        assert!(stderr.contains("version=12\n"), "stderr: {stderr}");
    }

    #[test]
    fn deploy_keeps_a_reported_version_it_could_not_verify() {
        let dir = project_with(FASTLY_MANIFEST);
        let mut args = DEPLOY.to_vec();
        args.extend(["--format", "json"]);
        // The command reports `version=12`, but without a token it cannot be
        // verified active.
        let output = edgezero(dir.path(), &args, None);
        assert_eq!(output.status.code(), Some(1_i32));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["ok"], json!(false));
        assert_eq!(
            envelope["result"],
            json!({
                "adapter": "fastly", "package_sha256": null, "service_id": "SVC1",
                "staging": false, "version": 12_i32, "version_state": "unknown",
            })
        );
        let message = envelope["error"]["message"]
            .as_str()
            .expect("error message");
        assert!(message.contains("FASTLY_API_TOKEN"), "{message}");
    }

    #[test]
    fn deploy_that_went_live_without_a_version_keeps_its_result() {
        let manifest = FASTLY_MANIFEST.replace(
            "echo 'SUCCESS: Deployed package (service SVC1, version 12)'",
            "echo deployed",
        );
        let dir = project_with(&manifest);
        let mut args = DEPLOY.to_vec();
        args.extend(["--format", "json"]);
        // No token: the API fallback cannot resolve the version either.
        let output = edgezero(dir.path(), &args, None);
        assert_eq!(output.status.code(), Some(1_i32));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["ok"], json!(false));
        assert_eq!(
            envelope["result"],
            json!({
                "adapter": "fastly", "package_sha256": null, "service_id": "SVC1",
                "staging": false, "version": null, "version_state": null,
            }),
            "the deploy went live, so the result is present"
        );
        let message = envelope["error"]["message"]
            .as_str()
            .expect("error message");
        assert!(message.contains("FASTLY_API_TOKEN"), "{message}");
    }

    /// A failing manifest deploy command reports no version, so no result.
    #[test]
    fn failing_manifest_deploy_command_has_no_result() {
        let manifest = FASTLY_MANIFEST.replace(
            "echo 'SUCCESS: Deployed package (service SVC1, version 12)'",
            "exit 3",
        );
        let dir = project_with(&manifest);
        let mut args = DEPLOY.to_vec();
        args.extend(["--format", "json"]);
        let output = edgezero(dir.path(), &args, None);
        assert_eq!(output.status.code(), Some(1_i32));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["ok"], json!(false));
        assert_eq!(envelope["result"], json!(null));
        let message = envelope["error"]["message"]
            .as_str()
            .expect("error message");
        assert!(message.contains("exited with status"), "{message}");
    }

    /// A deploy that relies on `FASTLY_SERVICE_ID` instead of `--service-id`
    /// succeeds but reports no service or version (see the CLI reference).
    #[test]
    fn deploy_with_the_service_id_from_the_environment() {
        let dir = project_with(FASTLY_MANIFEST);
        let curl = fake_curl_script(
            "case \" $* \" in *\" --config \"*) cat >/dev/null; \
             printf '%s\\n200' '[{\"number\":12,\"active\":true,\"locked\":true,\"staging\":false,\"deployed\":true,\"environments\":[]}]'; exit 0;; esac",
        );
        let mut command = command(
            dir.path(),
            &["deploy", "--adapter", "fastly", "--format", "json"],
        );
        prepend_path(&mut command, curl.path());
        let output = command
            .env("FASTLY_API_TOKEN", "t")
            .env("FASTLY_SERVICE_ID", "SVC1")
            .output()
            .expect("run edgezero");
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["ok"], json!(true));
        // Only `--service-id` reaches the result; the deploy still succeeds.
        assert_eq!(
            envelope["result"],
            json!({
                "adapter": "fastly", "package_sha256": null, "service_id": null,
                "staging": false, "version": null, "version_state": null,
            })
        );
    }

    /// A non-Fastly deploy reports the adapter and nothing it cannot know.
    #[test]
    fn non_fastly_deploy_reports_an_empty_result() {
        let dir = project_with(&MANIFEST.replace(
            "build = \"echo child-wrote-to-stdout\"",
            "build = \"echo child-wrote-to-stdout\"\ndeploy = \"echo child-deployed\"",
        ));
        let output = edgezero(
            dir.path(),
            &["deploy", "--adapter", "axum", "--format", "json"],
            None,
        );
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        let envelope = sole_json_document(&output);
        assert_eq!(
            envelope["result"],
            json!({
                "adapter": "axum", "package_sha256": null, "service_id": null,
                "staging": false, "version": null, "version_state": null,
            })
        );
        assert!(stderr_of(&output).contains("child-deployed"));
    }

    /// Without `curl` every probe is a transport failure: still a result,
    /// with no status code.
    #[test]
    fn healthcheck_without_curl_reports_every_attempt() {
        let dir = project();
        let empty = TempDir::new().expect("empty PATH dir");
        let mut args = HEALTHCHECK.to_vec();
        args.extend(["--format", "json"]);
        let output = command(dir.path(), &args)
            .env("PATH", empty.path())
            .output()
            .expect("run edgezero");
        assert_eq!(output.status.code(), Some(1_i32));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["ok"], json!(false));
        assert_eq!(envelope["result"]["healthy"], json!(false));
        assert_eq!(envelope["result"]["status_code"], json!(null));
        assert_eq!(envelope["result"]["attempts"], json!(1_i32));
        let message = envelope["error"]["message"]
            .as_str()
            .expect("error message");
        assert!(message.contains("`curl` not found"), "{message}");
    }

    /// With stdout closed (`>&-`), writes to it are dropped: the command
    /// still exits `0`, with no envelope.
    #[cfg(unix)]
    #[test]
    fn closed_stdout_exits_zero_with_no_envelope() {
        let dir = project();
        let output = command(dir.path(), &[])
            .args(["provision", "--adapter", "axum", "--format", "json"])
            .output()
            .expect("baseline run");
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        let status = Command::new("sh")
            .arg("-c")
            .arg("exec \"$0\" provision --adapter axum --format json >&-")
            .arg(env!("CARGO_BIN_EXE_edgezero"))
            .current_dir(dir.path())
            .env("EDGEZERO_MANIFEST", dir.path().join("edgezero.toml"))
            .output()
            .expect("run edgezero with stdout closed");
        assert_eq!(status.status.code(), Some(0_i32), "{status:?}");
    }

    #[test]
    fn auth_status_text_failure_is_unchanged() {
        let dir = project();
        let output = edgezero(dir.path(), &["auth", "status", "--adapter", "axum"], None);
        assert_eq!(output.status.code(), Some(1_i32));
        assert_eq!(
            stdout_of(&output),
            executed(
                "echo child-wrote-to-stdout; false",
                "axum",
                dir.path(),
                "child-wrote-to-stdout\n"
            )
        );
        assert_eq!(
            stderr_of(&output),
            "[edgezero] auth status command `echo child-wrote-to-stdout; false` exited with \
             status exit status: 1\n"
        );
    }

    /// A JSON envelope that cannot be written turns a success into a failure
    /// that says why. (Under JSON the probe's own output goes to stderr, so
    /// only the envelope write fails.)
    #[cfg(target_os = "linux")]
    #[test]
    fn json_envelope_write_failure_is_reported() {
        let dir = project_with(AUTH_MANIFEST);
        let run = |format: &str| -> Output {
            // Every write to `/dev/full` fails with ENOSPC.
            let stdout = fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .expect("open /dev/full");
            command(
                dir.path(),
                &["auth", "status", "--adapter", "axum", "--format", format],
            )
            .stdout(stdout)
            .output()
            .expect("run edgezero")
        };

        let json = run("json");
        assert_eq!(json.status.code(), Some(1_i32));
        let stderr = stderr_of(&json);
        assert!(
            stderr.contains("failed to write the JSON result to stdout"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn auth_status_text_and_json_when_authenticated() {
        let dir = project_with(AUTH_MANIFEST);
        let text = edgezero(dir.path(), &["auth", "status", "--adapter", "axum"], None);
        assert!(text.status.success(), "stderr: {}", stderr_of(&text));
        assert_eq!(
            stdout_of(&text),
            executed("echo logged-in", "axum", dir.path(), "logged-in\n")
        );

        let output = edgezero(
            dir.path(),
            &["auth", "status", "--adapter", "axum", "--format", "json"],
            None,
        );
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        assert_eq!(
            sole_json_document(&output),
            json!({
                "command": "auth status",
                "error": null,
                "ok": true,
                "result": {"adapter": "axum", "state": "authenticated"},
                "schema_version": 1_i32
            })
        );
        assert!(stderr_of(&output).contains("logged-in\n"));
    }

    /// The Cloudflare built-in probe reads `loggedIn` from a captured
    /// `wrangler whoami --json`; wrangler's own output is not echoed.
    #[test]
    fn cloudflare_auth_status_reads_whoami_json() {
        const ARGS: [&str; 4] = ["auth", "status", "--adapter", "cloudflare"];
        let dir = project_with(AUTH_MANIFEST);
        let run = |whoami: &str, format: Option<&str>| {
            let wrangler = fake_binary(
                "wrangler",
                &format!("[ \"$*\" = 'whoami --json' ] || exit 64\nprintf '%s' '{whoami}'"),
            );
            let mut args = ARGS.to_vec();
            if let Some(value) = format {
                args.extend(["--format", value]);
            }
            edgezero(dir.path(), &args, Some(wrangler.path()))
        };
        let logged_in = r#"{"loggedIn":true,"email":"a@example.com"}"#;
        let logged_out = r#"{"loggedIn":false}"#;

        let text = run(logged_in, None);
        assert!(text.status.success(), "stderr: {}", stderr_of(&text));
        assert_eq!(
            stdout_of(&text),
            "[edgezero] wrangler is logged in as a@example.com\n"
        );
        let json = run(logged_in, Some("json"));
        assert!(json.status.success(), "stderr: {}", stderr_of(&json));
        assert_eq!(
            sole_json_document(&json)["result"],
            json!({"adapter": "cloudflare", "state": "authenticated"})
        );

        // Logged out exits 1 even though wrangler itself exited 0.
        let out_text = run(logged_out, None);
        assert_eq!(out_text.status.code(), Some(1_i32));
        assert!(
            out_text.stdout.is_empty(),
            "stdout: {:?}",
            stdout_of(&out_text)
        );
        let out_json = run(logged_out, Some("json"));
        assert_eq!(out_json.status.code(), Some(1_i32));
        let envelope = sole_json_document(&out_json);
        assert_eq!(envelope["ok"], json!(false));
        assert_eq!(
            envelope["result"],
            json!({"adapter": "cloudflare", "state": "unauthenticated"})
        );

        // Output without `loggedIn` is a probe failure with no result.
        let plain = run("You are not authenticated.", Some("json"));
        assert_eq!(plain.status.code(), Some(1_i32));
        assert!(sole_json_document(&plain)["result"].is_null());
    }

    #[test]
    fn auth_status_without_the_native_cli_has_no_result() {
        let dir = project_with(AUTH_MANIFEST);
        let empty_path = TempDir::new().expect("temp dir");
        let output = command(
            dir.path(),
            &[
                "auth",
                "status",
                "--adapter",
                "cloudflare",
                "--format",
                "json",
            ],
        )
        .env("PATH", empty_path.path())
        .output()
        .expect("run edgezero");
        assert_eq!(output.status.code(), Some(1_i32));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["ok"], json!(false));
        assert!(envelope["result"].is_null(), "{envelope}");
        let message = envelope["error"]["message"]
            .as_str()
            .expect("error message");
        assert!(
            message.contains("`wrangler` not found on PATH"),
            "{message}"
        );
    }

    #[test]
    fn provision_text_is_unchanged() {
        let dir = project();
        let output = edgezero(dir.path(), &["provision", "--adapter", "axum"], None);
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        assert_eq!(
            stdout_of(&output),
            "axum KV store `sessions` persists in `.edgezero/kv-<slug>-<hash>.redb`; nothing to provision\n"
        );
        assert!(output.stderr.is_empty(), "stderr: {}", stderr_of(&output));
    }

    #[test]
    fn config_validate_text_is_unchanged() {
        let dir = project();
        // No `demo-app.toml` yet: the failure goes to stderr only.
        let failed = edgezero(dir.path(), &["config", "validate"], None);
        assert_eq!(failed.status.code(), Some(1_i32));
        assert!(failed.stdout.is_empty(), "stdout: {:?}", stdout_of(&failed));
        assert_eq!(
            stderr_of(&failed),
            "[edgezero] failed to read demo-app.toml: No such file or directory (os error 2)\n"
        );

        fs::write(dir.path().join("demo-app.toml"), "").expect("write app config");
        let output = edgezero(dir.path(), &["config", "validate"], None);
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        assert_eq!(
            stdout_of(&output),
            "[edgezero] config validate (raw): edgezero.toml OK\n"
        );
    }

    /// The `config gc` report lines for the [`fake_fastly_gc`] store, with the
    /// `older_than` window `secs`.
    fn gc_report_lines(secs: u64) -> String {
        format!(
            "[edgezero] fastly config-store `app_config` (id=store-1): 1 entries, 1 root(s), 0 \
             referenced chunk(s), 0 orphan(s) in 0 generation(s) older than {secs}s, 0 orphan(s) \
             too recent\n\
             [edgezero] keeping 1 retained root(s) (0 referenced chunk(s) held by them):\n\
             [edgezero]   keeping `greeting`\n\
             [edgezero] nothing to reclaim\n"
        )
    }

    #[test]
    fn config_gc_dry_run_text_and_json() {
        let dir = fastly_project(FASTLY_GC_MANIFEST);
        let fastly = fake_fastly_gc();
        let text = edgezero(
            dir.path(),
            &["config", "gc", "--adapter", "fastly"],
            Some(fastly.path()),
        );
        assert!(text.status.success(), "stderr: {}", stderr_of(&text));
        let stdout = stdout_of(&text);
        assert!(
            stdout.starts_with(&gc_report_lines(0)),
            "the report, then the dry-run advisory: {stdout:?}"
        );
        let advisory = stdout.strip_prefix(&gc_report_lines(0)).unwrap_or_default();
        assert!(
            advisory.starts_with("[edgezero] dry-run: previewing ALL orphans")
                && advisory.ends_with("(a bare `--yes` is rejected).\n")
                && advisory.lines().count() == 1,
            "one advisory line: {advisory:?}"
        );

        // No `--yes`: a dry run by default, with no `--older-than` window.
        let output = edgezero(
            dir.path(),
            &["config", "gc", "--adapter", "fastly", "--format", "json"],
            Some(fastly.path()),
        );
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        assert_eq!(
            sole_json_document(&output)["result"],
            json!({
                "adapter": "fastly", "deleted": null, "dry_run": true, "failed": [],
                "kept_roots": ["greeting"], "older_than_secs": null, "planned_deletions": [],
                "store": {"id": "store-1", "logical": "app_config", "platform": "app_config"},
                "stranded": [],
                "summary": {
                    "entries": 1_i32, "generations_planned": 0_i32, "orphans_planned": 0_i32,
                    "orphans_too_recent": 0_i32, "referenced_chunks": 0_i32, "roots": 1_i32,
                    "unprovable": 0_i32
                },
                "uncertain": [], "warnings": []
            })
        );
        assert!(stderr_of(&output).contains(&gc_report_lines(0)));
        assert!(
            !fastly.path().join("deletes.log").exists(),
            "nothing deleted"
        );
    }

    #[test]
    fn config_gc_real_run_with_nothing_to_reclaim_reports_zero_deleted() {
        let dir = fastly_project(FASTLY_GC_MANIFEST);
        let fastly = fake_fastly_gc();
        let args = [
            "config",
            "gc",
            "--adapter",
            "fastly",
            "--yes",
            "--older-than",
            "1h",
        ];
        let text = edgezero(dir.path(), &args, Some(fastly.path()));
        assert!(text.status.success(), "stderr: {}", stderr_of(&text));
        assert_eq!(stdout_of(&text), gc_report_lines(3600));

        let mut json_args = args.to_vec();
        json_args.extend(["--format", "json"]);
        let output = edgezero(dir.path(), &json_args, Some(fastly.path()));
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        let result = &sole_json_document(&output)["result"];
        assert_eq!(result["dry_run"], json!(false));
        assert_eq!(result["deleted"], json!(0_i32), "a real run, not a dry run");
        assert_eq!(result["older_than_secs"], json!(3600_i32));
        assert_eq!(stderr_of(&output), gc_report_lines(3600));
        assert!(
            !fastly.path().join("deletes.log").exists(),
            "nothing deleted"
        );
    }

    #[test]
    fn staged_deploy_without_a_release_fails_with_a_json_envelope() {
        let dir = fastly_project(&FASTLY_MANIFEST.replace(
            "crate = \"crates/demo-fastly\"",
            "crate = \"crates/demo-fastly\"\nmanifest = \"fastly.toml\"",
        ));
        // A staged deploy is adapter-managed and needs an immutable release;
        // without one it fails before any provider call, so no result exists.
        let mut command = command(
            dir.path(),
            &[
                "deploy",
                "--adapter",
                "fastly",
                "--staging",
                "--format",
                "json",
            ],
        );
        let output = command
            .env("FASTLY_API_TOKEN", "t")
            .env("FASTLY_SERVICE_ID", "SVC1")
            .output()
            .expect("run edgezero");
        assert_eq!(output.status.code(), Some(1_i32));
        let envelope = sole_json_document(&output);
        assert_eq!(envelope["command"], json!("deploy"));
        assert_eq!(envelope["ok"], json!(false));
        assert_eq!(envelope["result"], json!(null));
        let message = envelope["error"]["message"]
            .as_str()
            .expect("error message");
        assert!(message.contains("--application-release"), "{message}");
    }

    #[test]
    fn staged_rollback_text_and_json() {
        let dir = project();
        let curl = fake_curl_api(200);
        let args = [
            "rollback",
            "--adapter",
            "fastly",
            "--service-id",
            "SVC1",
            "--version",
            "8",
            "--staging",
        ];
        let line = "[edgezero] deactivated staged version 8 on Fastly service SVC1\n";
        let text = edgezero_with_token(dir.path(), &args, Some(curl.path()), Some("t"));
        assert!(text.status.success(), "stderr: {}", stderr_of(&text));
        assert_eq!(stdout_of(&text), line);
        // The staged version is confirmed from the version list before deactivating.
        assert_eq!(api_calls(&curl), ["GET", "PUT"]);

        let mut json_args = args.to_vec();
        json_args.extend(["--format", "json"]);
        let output = edgezero_with_token(dir.path(), &json_args, Some(curl.path()), Some("t"));
        assert!(output.status.success(), "stderr: {}", stderr_of(&output));
        assert_eq!(
            sole_json_document(&output)["result"],
            json!({
                "adapter": "fastly", "rolled_back_to": null, "service_id": "SVC1",
                "staging": true, "version": 8_i32
            })
        );
        assert_eq!(stderr_of(&output), line);
    }
}
