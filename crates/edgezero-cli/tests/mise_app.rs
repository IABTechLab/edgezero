//! Opt-in end-to-end checks using the real `mise` and `edgezero` executables.

#![cfg(unix)]

#[cfg(test)]
#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "fixture operations and checks follow the application lifecycle"
)]
mod tests {
    use serde_json::{Value, json};
    use std::env;
    use std::ffi::OsStr;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};
    use std::str::from_utf8;
    use std::time::UNIX_EPOCH;
    use tempfile::TempDir;

    const UPSTREAM: &str = "https://github.com/IABTechLab/edgezero";
    const CLI_SETTING: &str = "EDGEZERO__TASKS__CLI";
    const APP_CLI_SETTING: &str = "EDGEZERO__TASKS__APP_CLI";
    const MANIFEST: &str = "EDGEZERO_MANIFEST";
    const FAKE_CLI: &str = r#"#!/usr/bin/env bash
{ printf '<%s>' "$@"; echo; } >>"$FAKE_LOG"
if [[ "${1:-} ${2:-}" == "config diff" ]]; then
    echo '-  "note": "no changes planned"'
    exit "${FAKE_DIFF_STATUS:-0}"
fi
compgen -e | grep '^EDGEZERO__' >"$FAKE_ENV" || true
"#;

    #[test]
    #[ignore = "requires the real mise executable and a bundled EdgeZero CLI"]
    fn mise_app_tasks() {
        let mut app = App::new();
        sync_and_link(&app);
        shared_tasks_and_preflight(&app);
        selected_manifests(&app);
        unlink(&app);
        git_include_and_upgrade(&mut app);
        toolchain_and_repo_tasks(&app);
    }

    struct App {
        _temp: TempDir,
        work: PathBuf,
        dir: PathBuf,
        root: PathBuf,
        cli: PathBuf,
        fake: PathBuf,
        git_remote: Option<PathBuf>,
    }

    impl App {
        fn new() -> Self {
            let root =
                fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
            let supplied_cli =
                env::var_os(CLI_SETTING).unwrap_or_else(|| env!("CARGO_BIN_EXE_edgezero").into());
            let cli = fs::canonicalize(&supplied_cli).unwrap_or_else(|err| {
                panic!("resolve {}: {err}", Path::new(&supplied_cli).display())
            });
            let metadata = fs::metadata(&cli).unwrap();
            assert!(
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
                "not an executable CLI: {}",
                cli.display()
            );
            let temp = tempfile::Builder::new()
                .prefix("edgezero-mise-app-")
                .tempdir()
                .unwrap();
            let work = fs::canonicalize(temp.path()).unwrap();
            let dir = work.join("app");
            copy_tree(&root.join("scripts/fixtures/mise-app"), &dir);
            let fake = work.join("fake-cli");
            fs::write(&fake, FAKE_CLI).unwrap();
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
            let app = Self {
                _temp: temp,
                work,
                dir,
                root,
                cli,
                fake,
                git_remote: None,
            };
            success(app.git(&app.dir, &["init", "-q"]));
            app.commit(&app.dir, "fixture");
            app
        }

        fn command(&self, program: impl AsRef<OsStr>, cwd: &Path) -> Command {
            let mut command = Command::new(program);
            command.current_dir(cwd).stdin(Stdio::null());
            for (key, _) in env::vars_os() {
                let name = key.to_string_lossy();
                if ["MISE_", "GIT_", "EDGEZERO__"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
                    || ["CI", MANIFEST, "FAKE_DIFF_STATUS"].contains(&name.as_ref())
                {
                    command.env_remove(key);
                }
            }
            command
                .env("LC_ALL", "C")
                .env(CLI_SETTING, &self.cli)
                .env("FAKE_LOG", self.work.join("fake-log"))
                .env("FAKE_ENV", self.work.join("fake-env"))
                .env("FAKE_EXTRA", self.work.join("extra"))
                .env("MISE_YES", "1")
                .env("MISE_TRUSTED_CONFIG_PATHS", &self.work)
                .env("MISE_CEILING_PATHS", &self.work)
                .env("MISE_CONFIG_DIR", self.work.join("mise-config"))
                .env("MISE_CACHE_DIR", self.work.join("mise-cache"))
                .env("MISE_DATA_DIR", self.work.join("mise-data"))
                .env("MISE_STATE_DIR", self.work.join("mise-state"))
                .env("MISE_TASK_RUN_AUTO_INSTALL", "false")
                .env("CARGO_NET_OFFLINE", "true")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_ALLOW_PROTOCOL", "file");
            if let Some(remote) = &self.git_remote {
                command
                    .env("GIT_CONFIG_COUNT", "1")
                    .env(
                        "GIT_CONFIG_KEY_0",
                        format!("url.file://{}.insteadOf", remote.display()),
                    )
                    .env("GIT_CONFIG_VALUE_0", UPSTREAM);
            }
            command
        }

        fn git(&self, cwd: &Path, args: &[&str]) -> Command {
            let mut command = self.command("git", cwd);
            command.args(args);
            command
        }

        fn commit(&self, cwd: &Path, message: &str) {
            // Commit only inside the disposable application or the local tagged remote.
            success(self.git(cwd, &["add", "-A"]));
            success(self.git(
                cwd,
                &[
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-qm",
                    message,
                ],
            ));
        }

        fn cli(&self, args: &[&str]) -> Command {
            let mut command = self.command(&self.cli, &self.dir);
            command.args(args);
            command
        }

        fn mise(&self, args: &[&str]) -> Command {
            let mut command = self.command("mise", &self.dir);
            command.args(args);
            command
        }

        fn task(&self, task: &str, args: &[&str]) -> Command {
            let mut command = self.mise(&["run", "-q", task]);
            command.args(args);
            command
        }

        fn preflight(&self, status: &str, args: &[&str]) -> Command {
            let mut command = self.task("edgezero:preflight", &["cloudflare", "--allow-linked"]);
            command
                .args(args)
                .env("FAKE_DIFF_STATUS", status)
                .env("CI", "true")
                .env(APP_CLI_SETTING, &self.fake);
            command
        }

        #[track_caller]
        fn last_call(&self, expected: &[&str]) {
            let formatted = format!("<{}>", expected.join("><"));
            let calls = fs::read_to_string(self.work.join("fake-log")).unwrap();
            assert_eq!(
                calls.lines().last(),
                Some(formatted.as_str()),
                "CLI calls:\n{calls}"
            );
        }

        fn only_app_settings(&self) {
            assert_eq!(
                fs::read_to_string(self.work.join("fake-env")).unwrap(),
                "EDGEZERO__STORES__KV__CACHE__NAME\n",
                "only the app's store setting should reach the CLI"
            );
        }

        fn assert_clean(&self) {
            assert_eq!(
                stdout(&success(self.git(&self.dir, &["status", "--porcelain"]))),
                "",
                "upgrade changed the app"
            );
        }
    }

    fn copy_tree(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for result in fs::read_dir(from).unwrap() {
            let entry = result.unwrap();
            let dest = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &dest);
            } else {
                fs::copy(entry.path(), dest).unwrap();
            }
        }
    }

    fn invoke(command: &mut Command) -> Output {
        command
            .output()
            .unwrap_or_else(|err| panic!("run {command:?}: {err}"))
    }

    fn stdout(output: &Output) -> &str {
        from_utf8(&output.stdout).unwrap()
    }

    fn stderr(output: &Output) -> &str {
        from_utf8(&output.stderr).unwrap()
    }

    #[track_caller]
    fn success(mut command: Command) -> Output {
        let output = invoke(&mut command);
        assert!(
            output.status.success(),
            "{command:?} exited {}\n{}{}",
            output.status,
            stdout(&output),
            stderr(&output)
        );
        output
    }

    #[track_caller]
    fn refuses(mut command: Command, expected: &str) {
        let output = invoke(&mut command);
        assert!(
            !output.status.success()
                && (stdout(&output).contains(expected) || stderr(&output).contains(expected)),
            "expected {command:?} to fail with {expected:?}, got {}\n{}{}",
            output.status,
            stdout(&output),
            stderr(&output)
        );
    }

    fn pin(root: &Path, tool: &str) -> String {
        fs::read_to_string(root.join(".tool-versions"))
            .unwrap()
            .lines()
            .find_map(|line| {
                let mut words = line.split_whitespace();
                (words.next()? == tool).then(|| words.next().unwrap().to_owned())
            })
            .unwrap_or_else(|| panic!("missing {tool} pin"))
    }

    fn has_words(text: &str, prefix: &[&str]) -> bool {
        text.lines().any(|line| {
            line.split_whitespace()
                .take(prefix.len())
                .eq(prefix.iter().copied())
        })
    }

    fn sync_and_link(app: &App) {
        // The fixture's stale Rust entry is not treated as the app policy.
        let stale = success(app.cli(&["tools", "check"]));
        assert!(
            has_words(stdout(&stale), &["rust", "older"]),
            "expected a stale Rust pin: {stale:?}"
        );
        success(app.cli(&["tools", "sync", "--with-mise", "--rust-toolchain"]));
        let mise_toml = app.dir.join("mise.toml");
        let synced = fs::read_to_string(&mise_toml).unwrap();
        assert!(synced.contains("read_toml(path='Cargo.toml')"), "{synced}");
        assert!(synced.contains("//mise/tasks?ref="), "{synced}");
        let tools = fs::read_to_string(app.dir.join(".tool-versions")).unwrap();
        assert!(
            tools.lines().any(|line| line == "terraform 1.9.0"),
            "sync lost the app's tool: {tools}"
        );
        let rust = format!("rust {}", pin(&app.root, "rust"));
        assert!(
            tools.lines().any(|line| line == rust),
            "sync did not write {rust}: {tools}"
        );
        success(app.cli(&["tools", "sync", "--with-mise"]));
        assert_eq!(
            fs::read_to_string(&mise_toml).unwrap(),
            synced,
            "sync rewrote an already synced file"
        );

        // The built CLI is injected; the fixture must not install the bundled CLI from Git.
        let bundler = format!("\"cargo:{UPSTREAM}\"");
        assert!(
            synced.lines().any(|line| line.starts_with(&bundler)),
            "{synced}"
        );
        let mut injected_cli_config = synced
            .lines()
            .filter(|line| !line.starts_with(&bundler))
            .collect::<Vec<_>>()
            .join("\n");
        injected_cli_config.push('\n');
        fs::write(&mise_toml, injected_cli_config).unwrap();
        app.commit(&app.dir, "synced");

        let root = app.root.to_str().unwrap();
        success(app.cli(&["tools", "link", root]));
        let cargo = fs::read_to_string(app.dir.join("Cargo.toml")).unwrap();
        assert!(
            cargo.contains(&format!("path = \"{root}/crates/edgezero-cli\"")),
            "{cargo}"
        );
        assert!(cargo.contains("# edgezero:link was { git = "), "{cargo}");
        let mut relink = app.cli(&["tools", "link", root, "--allow-dirty"]);
        let relink_result = invoke(&mut relink);
        assert!(
            !relink_result.status.success(),
            "link unexpectedly succeeded twice"
        );

        success(app.mise(&["trust", "-q", "."]));
        let current_tools = success(app.mise(&["ls", "--current"]));
        assert!(
            has_words(stdout(&current_tools), &["spin", &pin(&app.root, "spin")]),
            "{}",
            stdout(&current_tools)
        );
        let tasks = success(app.mise(&["tasks", "ls"]));
        assert!(
            has_words(stdout(&tasks), &["edgezero:check"]),
            "{}",
            stdout(&tasks)
        );
        refuses(
            app.task("edgezero:build", &["fastly"]),
            "adapter 'fastly' is not declared",
        );
        success(app.task("edgezero:check", &[]));
        let app_env = success(app.cli(&["env", "--format", "json"]));
        assert_eq!(
            serde_json::from_slice::<Value>(&app_env.stdout).unwrap(),
            json!({"GREETING": "hello"}),
            "the CLI did not export the selected manifest value"
        );
        refuses(
            app.task("edgezero:preflight", &["axum"]),
            "edgezero:link is active",
        );
    }

    fn shared_tasks_and_preflight(app: &App) {
        for (args, expected) in [
            (
                &["axum", "--", "--flag", "two words", "*"][..],
                &["build", "--adapter", "axum", "--flag", "two words", "*"][..],
            ),
            (&["axum"][..], &["build", "--adapter", "axum"][..]),
        ] {
            let mut command = app.task("edgezero:build", args);
            command.env(CLI_SETTING, &app.fake);
            success(command);
            app.last_call(expected);
        }
        let mut config_push = app.task("edgezero:config-push", &["axum", "--", "--dry-run"]);
        config_push.env(APP_CLI_SETTING, &app.fake);
        success(config_push);
        app.last_call(&[
            "config",
            "push",
            "--manifest",
            "edgezero.toml",
            "--adapter",
            "axum",
            "--dry-run",
        ]);

        for (task, args, subcommand) in [
            ("edgezero:serve", &["axum"][..], "serve"),
            ("edgezero:deploy", &["axum", "--allow-linked"][..], "deploy"),
        ] {
            let mut command = app.task(task, args);
            command
                .env(CLI_SETTING, &app.fake)
                .env("EDGEZERO__TASKS__CHECK_EXTRA", "true")
                .env("EDGEZERO__STORES__KV__CACHE__NAME", "cache");
            success(command);
            app.last_call(&[subcommand, "--adapter", "axum"]);
            app.only_app_settings();
        }

        for _ in 0..2_usize {
            let mut command = app.task("edgezero:check", &[]);
            command.env(
                "EDGEZERO__TASKS__CHECK_EXTRA",
                r#"printf 'run\n' >>"$FAKE_EXTRA""#,
            );
            success(command);
        }
        assert_eq!(
            fs::read_to_string(app.work.join("extra")).unwrap(),
            "run\nrun\n",
            "the app's extra check must run even if the app did not change"
        );

        fs::write(
        app.dir.join("wrangler.toml"),
        "name = \"mise-app-worker\"\naccount_id = \"acc123\"\n[vars]\nname = \"not-the-worker\"\n",
    )
    .unwrap();
        let no_changes = success(app.preflight("0", &[]));
        assert_identity(&no_changes, "mise-app-worker", "acc123");
        refuses(
            app.preflight("1", &[]),
            "need EDGEZERO__TASKS__DEPLOY_APPROVED=1",
        );
        success(app.preflight("1", &["--yes"]));
        let mut approved = app.preflight("1", &[]);
        approved.env("EDGEZERO__TASKS__DEPLOY_APPROVED", "1");
        success(approved);
        refuses(app.preflight("2", &["--yes"]), "config diff failed");
        let output = success(app.task("edgezero:preflight", &["axum", "--allow-linked"]));
        assert!(
            stderr(&output).contains("config diff skipped"),
            "{output:?}"
        );
    }

    fn assert_identity(output: &Output, name: &str, account: &str) {
        let identity: Vec<_> = stdout(output)
            .lines()
            .filter(|line| line.starts_with("  "))
            .collect();
        assert_eq!(
            identity,
            [
                format!("  name = \"{name}\""),
                format!("  account_id = \"{account}\"")
            ],
            "preflight must report only the selected root identity fields"
        );
    }

    fn selected_manifests(app: &App) {
        let env_dir = app.dir.join("env");
        let old_dir = app.dir.join("old");
        let spin_dir = app.dir.join("spin");
        for dir in [&env_dir, &old_dir, &spin_dir] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::copy(app.dir.join("edgezero.toml"), env_dir.join("edgezero.toml")).unwrap();
        for dir in [&env_dir, &spin_dir] {
            fs::copy(app.dir.join("mise-app.toml"), dir.join("mise-app.toml")).unwrap();
        }
        fs::write(
            env_dir.join("wrangler.toml"),
            "name = \"env-worker\"\naccount_id = \"env456\"\n",
        )
        .unwrap();
        let old_manifest = old_dir.join("edgezero.toml");
        let old = fs::File::create(&old_manifest).unwrap();
        fs::write(&old_manifest, "not a manifest\n").unwrap();
        old.set_modified(UNIX_EPOCH).unwrap();
        fs::write(spin_dir.join("edgezero.toml"), "[app]\nname = \"mise-app\"\n\n[adapters.spin.adapter]\ncrate = \".\"\nmanifest = \"spin.toml\"\n").unwrap();
        fs::write(
        spin_dir.join("Cargo.toml"),
        "[package]\nname = \"mise-app-adapter-spin\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();

        let mut check_selected = app.task("edgezero:check", &[]);
        check_selected.env(MANIFEST, "env/edgezero.toml");
        success(check_selected);
        let mut check_older = app.task("edgezero:check", &[]);
        check_older.env(MANIFEST, "old/edgezero.toml");
        refuses(check_older, "old/edgezero.toml");

        let mut push = app.task("edgezero:config-push", &["cloudflare"]);
        push.env(MANIFEST, "env/edgezero.toml")
            .env(APP_CLI_SETTING, &app.fake);
        success(push);
        app.last_call(&[
            "config",
            "push",
            "--manifest",
            "env/edgezero.toml",
            "--adapter",
            "cloudflare",
        ]);
        let mut provision = app.task("edgezero:provision", &["cloudflare"]);
        provision
            .env(MANIFEST, "env/edgezero.toml")
            .env(CLI_SETTING, &app.fake);
        success(provision);
        app.last_call(&[
            "provision",
            "--manifest",
            "env/edgezero.toml",
            "--adapter",
            "cloudflare",
        ]);
        let mut preflight = app.preflight("0", &[]);
        preflight.env(MANIFEST, "env/edgezero.toml");
        let output = success(preflight);
        app.last_call(&[
            "config",
            "diff",
            "--manifest",
            "env/edgezero.toml",
            "--adapter",
            "cloudflare",
            "--exit-code",
        ]);
        assert_identity(&output, "env-worker", "env456");

        let mut check_spin = app.task("edgezero:check", &[]);
        check_spin.env(MANIFEST, "spin/edgezero.toml");
        refuses(check_spin, "spin manifest");
        let mut provision_spin = app.task(
            "edgezero:provision",
            &["spin", "--", "--local", "--dry-run"],
        );
        provision_spin.env(MANIFEST, "spin/edgezero.toml");
        success(provision_spin);
        assert!(
            !spin_dir.join("spin.toml").exists(),
            "dry run created a manifest"
        );
        for dir in [env_dir, old_dir, spin_dir] {
            fs::remove_dir_all(dir).unwrap();
        }
        fs::remove_file(app.dir.join("wrangler.toml")).unwrap();
    }

    fn unlink(app: &App) {
        let path = app.dir.join("Cargo.toml");
        let linked = fs::read_to_string(&path).unwrap();
        let edited = linked.replacen(
            "\nedgezero-cli = { ",
            "\nedgezero-cli = { default-features = false, ",
            1,
        );
        assert_ne!(
            edited, linked,
            "fixture failed to edit the linked dependency"
        );
        fs::write(&path, &edited).unwrap();
        refuses(
            app.cli(&["tools", "unlink"]),
            "edgezero-cli in Cargo.toml changed since linking",
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            edited,
            "failed unlink must preserve the app's edits"
        );
        fs::write(&path, linked).unwrap();
        success(app.cli(&["tools", "unlink"]));
        success(app.git(
            &app.dir,
            &[
                "diff",
                "--quiet",
                "--",
                "Cargo.toml",
                ".tool-versions",
                "rust-toolchain.toml",
            ],
        ));
        assert!(
            !app.dir.join(".edgezero/link-backup").exists(),
            "unlink left a stale backup"
        );
    }

    fn git_include_and_upgrade(app: &mut App) {
        let remote = app.work.join("remote");
        fs::create_dir_all(&remote).unwrap();
        copy_tree(&app.root.join("mise"), &remote.join("mise"));
        success(app.git(&remote, &["init", "-q"]));
        app.commit(&remote, "mise");
        for tag in ["v1.0.1", "v1.1.0", "v1.2.0-rc.1"] {
            success(app.git(&remote, &["tag", tag]));
        }
        symlink(&remote, remote.with_extension("git")).unwrap();
        app.git_remote = Some(remote);
        let tagged_tasks = success(app.mise(&["tasks", "ls"]));
        assert!(
            has_words(stdout(&tagged_tasks), &["edgezero:upgrade"]),
            "{}",
            stdout(&tagged_tasks)
        );
        let cargo = app.dir.join("Cargo.toml");
        let original = fs::read_to_string(&cargo).unwrap();
        let indented = original.replacen("\nedgezero-core", "\n  edgezero-core", 1);
        assert_ne!(
            indented, original,
            "fixture failed to indent the dependency"
        );
        fs::write(&cargo, &indented).unwrap();
        app.commit(&app.dir, "an indented dependency");
        let dry_run = success(app.task("edgezero:upgrade", &["--dry-run"]));
        let additions: Vec<_> = stdout(&dry_run)
            .lines()
            .filter(|line| line.starts_with('+') && !line.starts_with("++"))
            .collect();
        assert_eq!(
            additions,
            [
                format!("+  edgezero-core = {{ git = \"{UPSTREAM}\", tag = \"v1.1.0\" }}"),
                format!("+edgezero-cli = {{ git = \"{UPSTREAM}\", tag = \"v1.1.0\" }}"),
            ],
            "upgrade must select the next stable release for both dependencies"
        );
        app.assert_clean();

        let prerelease = indented.replace("tag = \"v1.0.1\"", "tag = \"v1.2.0-rc.1\"");
        fs::write(&cargo, prerelease).unwrap();
        app.commit(&app.dir, "a newer pre-release");
        let output = success(app.task("edgezero:upgrade", &[]));
        assert!(
            stdout(&output).contains("already at v1.2.0-rc.1"),
            "{output:?}"
        );
        app.assert_clean();
    }

    fn toolchain_and_repo_tasks(app: &App) {
        let guide = fs::read_to_string(app.root.join("docs/guide/mise-apps.md")).unwrap();
        let rust_pin = guide
            .lines()
            .find(|line| line.starts_with("rust = { version = "))
            .unwrap();
        let override_version = "1.98.1";
        fs::write(
            app.dir.join("rust-toolchain.toml"),
            format!("[toolchain]\nchannel = \"{override_version}\"\n"),
        )
        .unwrap();
        let mise_rust = || {
            let versions: Vec<Value> = serde_json::from_slice(
                &success(app.mise(&["ls", "--current", "--json", "rust"])).stdout,
            )
            .unwrap();
            assert_eq!(versions.len(), 1, "{versions:?}");
            versions[0]["version"].as_str().unwrap().to_owned()
        };
        assert_eq!(
            mise_rust(),
            pin(&app.root, "rust"),
            "the included Rust pin wins before adding the app's override"
        );
        let mise_toml = app.dir.join("mise.toml");
        let config = fs::read_to_string(&mise_toml).unwrap();
        let header = "[tools]\n";
        assert!(config.contains(header), "{config}");
        fs::write(
            &mise_toml,
            config.replacen(header, &format!("{header}{rust_pin}\n"), 1),
        )
        .unwrap();
        assert_eq!(
            mise_rust(),
            override_version,
            "the documented override selects the app's Rust"
        );
        let mut action = app.command("bash", &app.dir);
        action
            .args([
                "-c",
                r#"source "$1" && resolve_rust_toolchain auto "$2" "$2" "$3""#,
                "action-rust",
            ])
            .arg(
                app.root
                    .join(".github/actions/build-app-cli/scripts/build-app-cli.sh"),
            )
            .arg(&app.dir)
            .arg(&app.root);
        assert_eq!(
            stdout(&success(action)).trim(),
            override_version,
            "the action should also select the app's Rust"
        );
        let output = success(app.cli(&["tools", "check"]));
        assert!(
            has_words(stdout(&output), &["rust", "override"]),
            "{output:?}"
        );
        assert!(
            !stdout(&output).contains("toolchain-conflict"),
            "{output:?}"
        );

        let mut root_tasks = app.command("mise", &app.root);
        root_tasks
            .args(["tasks", "ls", "--all", "--no-header"])
            .env("MISE_TRUSTED_CONFIG_PATHS", &app.root);
        let repo_tasks = success(root_tasks);
        assert!(
            has_words(stdout(&repo_tasks), &["lint:sh"]),
            "{repo_tasks:?}"
        );
        assert!(
            !stdout(&repo_tasks)
                .lines()
                .any(|line| line.starts_with("edgezero:")),
            "{repo_tasks:?}"
        );
    }
}
