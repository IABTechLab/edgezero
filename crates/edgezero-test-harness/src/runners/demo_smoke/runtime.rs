use super::*;
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};

mod http;
#[cfg(test)]
mod tests;
pub(super) use http::{Reply, request};

pub(super) const CONFIG_KEY_ENV: &str = "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY";
pub(super) const STAGING_KEY: &str = "app_config_staging";
const DEMO_TOKEN: &str = "demo-smoke-token";

pub(super) struct Build<'a> {
    adapter: &'a str,
    source: PathBuf,
    cli: PathBuf,
    runner: PathBuf,
    payload: Option<PathBuf>,
}

impl<'a> Build<'a> {
    pub(super) fn new(adapter: &'a str, scratch: &Path, logs: &Path) -> Result<Self> {
        let repo = repository_root();
        let source = checked_input(&repo, Path::new("examples/app-demo"), true)?;
        let krate = format!("app-demo-adapter-{adapter}");
        for path in [
            "Cargo.toml",
            "Cargo.lock",
            "edgezero.toml",
            "app-demo.toml",
            &format!("crates/{krate}/Cargo.toml"),
        ] {
            checked_input(&source, Path::new(path), false)?;
        }
        let target = source.join("target");
        let cargo = || {
            let mut command =
                Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
            command
                .current_dir(&source)
                .env("CARGO_TARGET_DIR", &target)
                .args(["build", "--locked", "--offline"]);
            command
        };
        let mut native = cargo();
        native.args(["-p", "app-demo-cli"]);
        if adapter == "axum" {
            native.args(["-p", &krate]);
        }
        command_log(
            &mut native,
            &logs.join("native-build.log"),
            0,
            BUILD_TIMEOUT,
        )?;
        let (runner, payload) = match adapter {
            "axum" => (
                target
                    .join("debug")
                    .join(format!("{krate}{}", std::env::consts::EXE_SUFFIX)),
                None,
            ),
            "fastly" | "spin" => {
                let (variable, tool, triple, filename) = if adapter == "fastly" {
                    (
                        "VICEROY_BIN",
                        "viceroy",
                        "wasm32-wasip1",
                        format!("{krate}.wasm"),
                    )
                } else {
                    (
                        "SPIN_BIN",
                        "spin",
                        "wasm32-wasip2",
                        format!("{}.wasm", krate.replace('-', "_")),
                    )
                };
                let runtime = executable(variable, tool)
                    .ok_or_else(|| format!("{tool} is required for demo smoke"))?;
                if adapter == "spin" {
                    let log = logs.join("spin-version.log");
                    command_log(
                        Command::new(&runtime).arg("--version"),
                        &log,
                        0,
                        CLI_TIMEOUT,
                    )?;
                    require_spin_floor(&log_excerpt(&log)?)?;
                }
                command_log(
                    cargo().args(["-p", &krate, "--target", triple, "--features", adapter]),
                    &logs.join("wasm-build.log"),
                    0,
                    BUILD_TIMEOUT,
                )?;
                (
                    runtime,
                    Some(target.join(triple).join("debug").join(filename)),
                )
            }
            "cloudflare" => cloudflare_build(&source, &target, &krate, scratch, logs)?,
            _ => return Err("unsupported demo smoke adapter".into()),
        };
        let cli = target
            .join("debug")
            .join(format!("app-demo-cli{}", std::env::consts::EXE_SUFFIX));
        Ok(Self {
            adapter,
            source,
            cli,
            runner,
            payload,
        })
    }

    pub(super) fn stage(&self, root: PathBuf, logs: &'a Path) -> Result<Fixture<'a>> {
        let fixture = self.stage_inputs(root, logs)?;
        fixture.provision()?;
        match self.adapter {
            "cloudflare" => {
                let payload = self
                    .payload
                    .as_deref()
                    .ok_or("missing Cloudflare build directory")?;
                // Only serving generated modules: no build command survives in
                // the runtime manifest. Wrangler's local KV default directory
                // is shared by the CLI's push and dev's explicit persist path.
                cloudflare_module_files(payload)?;
                copy_tree(payload, &fixture.package.join("build"))?;
                edit_toml(&fixture.package.join("wrangler.toml"), |config| {
                    config.remove("build");
                    Ok(())
                })?;
            }
            "fastly" | "spin" => {
                let payload = self
                    .payload
                    .as_deref()
                    .ok_or("missing demo WASM artifact")?;
                copy_file(
                    &self.source,
                    payload.strip_prefix(&self.source)?,
                    &fixture.package.join("app-demo.wasm"),
                )?;
                if self.adapter == "spin" {
                    edit_toml(&fixture.package.join("spin.toml"), |config| {
                        spin_component(config)?.insert("source".into(), "app-demo.wasm".into());
                        Ok(())
                    })?;
                }
            }
            "axum" => {}
            _ => unreachable!(),
        }
        Ok(fixture)
    }

    fn stage_inputs(&self, root: PathBuf, logs: &'a Path) -> Result<Fixture<'a>> {
        fs::create_dir(&root)?;
        let relative_package = PathBuf::from(format!("crates/app-demo-adapter-{}", self.adapter));
        let package = root.join(&relative_package);
        let home = root.join("home");
        fs::create_dir(&home)?;
        for path in [
            PathBuf::from("edgezero.toml"),
            "app-demo.toml".into(),
            relative_package.join("Cargo.toml"),
        ] {
            copy_file(&self.source, &path, &root.join(&path))?;
        }
        let cli = root.join(
            self.cli
                .file_name()
                .ok_or("demo CLI executable has no name")?,
        );
        copy_file(&self.source, self.cli.strip_prefix(&self.source)?, &cli)?;
        let runner = if self.adapter == "axum" {
            let destination = root.join(self.runner.file_name().ok_or("demo binary has no name")?);
            copy_file(
                &self.source,
                self.runner.strip_prefix(&self.source)?,
                &destination,
            )?;
            destination
        } else {
            self.runner.clone()
        };
        Ok(Fixture {
            adapter: self.adapter,
            root,
            package,
            home,
            cli,
            runner,
            logs,
        })
    }
}

fn checked_input(root: &Path, path: &Path, directory: bool) -> Result<PathBuf> {
    use std::path::Component;
    let mut source = root.to_owned();
    let mut components = path.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err("invalid demo input path".into());
        };
        source.push(name);
        let metadata = fs::symlink_metadata(&source)?;
        require(
            !metadata.is_symlink(),
            format!("refusing symlinked demo input {}", source.display()),
        )?;
        require(
            if components.peek().is_some() || directory {
                metadata.is_dir()
            } else {
                metadata.is_file()
            },
            format!("unexpected demo input type at {}", source.display()),
        )?;
    }
    Ok(source)
}

fn copy_file(root: &Path, relative: &Path, destination: &Path) -> Result<()> {
    let source = checked_input(root, relative, false)?;
    fs::create_dir_all(
        destination
            .parent()
            .ok_or("demo destination must have a parent")?,
    )?;
    fs::copy(source, destination)?;
    Ok(())
}

fn locked_bindgen(source: &Path) -> Result<String> {
    let lock: toml::Table = toml::from_str(&fs::read_to_string(source.join("Cargo.lock"))?)?;
    let packages = lock
        .get("package")
        .and_then(toml::Value::as_array)
        .ok_or("missing demo Cargo.lock packages")?;
    let versions: Vec<_> = packages
        .iter()
        .filter(|package| package.get("name").and_then(toml::Value::as_str) == Some("wasm-bindgen"))
        .collect();
    let [package] = versions.as_slice() else {
        return Err("demo Cargo.lock must pin a single wasm-bindgen version".into());
    };
    Ok(package
        .get("version")
        .and_then(toml::Value::as_str)
        .ok_or("missing demo wasm-bindgen version")?
        .to_owned())
}

fn cloudflare_build(
    source: &Path,
    target: &Path,
    krate: &str,
    scratch: &Path,
    logs: &Path,
) -> Result<(PathBuf, Option<PathBuf>)> {
    let tools = repository_root().join("crates/edgezero-test-harness/fixtures/request-fidelity");
    let lock: Value = serde_json::from_slice(&fs::read(tools.join("package-lock.json"))?)?;
    let npm_tool = |name: &str| -> Result<PathBuf> {
        let tool = tools.join("node_modules/.bin").join(name);
        let expected = lock["packages"][format!("node_modules/{name}")]["version"]
            .as_str()
            .ok_or("missing locked npm tool version")?;
        verify_version(&tool, expected, &logs.join(format!("{name}-version.log")))?;
        Ok(tool)
    };
    let wrangler = npm_tool("wrangler")?;
    let esbuild = npm_tool("esbuild")?;
    let bindgen = executable("WASM_BINDGEN_BIN", "wasm-bindgen")
        .ok_or("wasm-bindgen is required for demo smoke")?;
    verify_version(
        &bindgen,
        &format!("wasm-bindgen {}", locked_bindgen(source)?),
        &logs.join("wasm-bindgen-version.log"),
    )?;
    let builder = executable("WORKER_BUILD_BIN", "worker-build")
        .ok_or("worker-build is required for demo smoke")?;
    let pin: toml::Value = toml::from_str(&fs::read_to_string(tools.join("Cargo.toml"))?)?;
    let expected = pin
        .get("package")
        .and_then(|package| package.get("metadata"))
        .and_then(|metadata| metadata.get("request-fidelity"))
        .and_then(|pins| pins.get("worker-build"))
        .and_then(toml::Value::as_str)
        .ok_or("missing worker-build pin")?;
    verify_version(&builder, expected, &logs.join("worker-build-version.log"))?;
    let artifacts = scratch.join("worker-build");
    command_log(
        Command::new(builder)
            .current_dir(source.join("crates").join(krate))
            .env("CARGO_TARGET_DIR", target)
            .env("WASM_BINDGEN_BIN", bindgen)
            .env("ESBUILD_BIN", esbuild)
            .args(["--dev", "--no-opt", "--out-dir"])
            .arg(&artifacts)
            .args([
                ".",
                "--",
                "--locked",
                "--offline",
                "--features",
                "cloudflare",
            ]),
        &logs.join("worker-build.log"),
        0,
        BUILD_TIMEOUT,
    )?;
    Ok((wrangler, Some(artifacts)))
}

fn verify_version(tool: &Path, expected: &str, log: &Path) -> Result<()> {
    command_log(
        Command::new(tool).arg("--version").env("CI", "true"),
        log,
        0,
        CLI_TIMEOUT,
    )?;
    let version = log_excerpt(log)?;
    require(
        version.lines().any(|line| line.trim() == expected),
        format!(
            "{} must be {expected}; see {}",
            tool.display(),
            log.display()
        ),
    )
}

pub(super) fn edit_toml(
    path: &Path,
    edit: impl FnOnce(&mut toml::Table) -> Result<()>,
) -> Result<()> {
    let mut config: toml::Table = toml::from_str(&fs::read_to_string(path)?)?;
    edit(&mut config)?;
    fs::write(path, toml::to_string(&config)?)?;
    Ok(())
}

fn spin_component(manifest: &mut toml::Table) -> Result<&mut toml::Table> {
    let components = manifest
        .get_mut("component")
        .and_then(toml::Value::as_table_mut)
        .ok_or("missing Spin components")?;
    require(
        components.len() == 1,
        "expected exactly one app-demo Spin component",
    )?;
    components
        .iter_mut()
        .next()
        .and_then(|(_, component)| component.as_table_mut())
        .ok_or_else(|| "invalid Spin component".into())
}

pub(super) struct Fixture<'a> {
    pub(super) adapter: &'a str,
    pub(super) root: PathBuf,
    pub(super) package: PathBuf,
    pub(super) logs: &'a Path,
    home: PathBuf,
    cli: PathBuf,
    runner: PathBuf,
}

impl Fixture<'_> {
    fn env(&self, command: &mut Command) -> Result<()> {
        let inherited = std::env::var_os("PATH").ok_or("missing PATH")?;
        let path = if self.adapter == "cloudflare" {
            let tools = self
                .runner
                .parent()
                .ok_or("missing pinned Wrangler directory")?;
            std::env::join_paths(
                std::iter::once(tools.to_owned()).chain(std::env::split_paths(&inherited)),
            )?
        } else {
            inherited
        };
        command
            .env_clear()
            .env("PATH", path)
            .env("HOME", &self.home)
            .env("CI", "true")
            .env("WRANGLER_SEND_METRICS", "false");
        Ok(())
    }

    pub(super) fn cli(&self) -> Result<Command> {
        let mut command = Command::new(&self.cli);
        self.env(&mut command)?;
        command.current_dir(&self.root);
        Ok(command)
    }

    fn provision(&self) -> Result<()> {
        command_log(
            self.cli()?
                .args(["provision", "--adapter", self.adapter, "--local"]),
            &self.logs.join("provision.log"),
            0,
            CLI_TIMEOUT,
        )
    }

    pub(super) fn push(&self, label: &str, extra: &[&str], expected: i32) -> Result<PathBuf> {
        let log = self.logs.join(format!("{label}.log"));
        command_log(
            self.cli()?
                .args([
                    "config",
                    "push",
                    "--adapter",
                    self.adapter,
                    "--local",
                    "--no-env",
                    "--yes",
                ])
                .args(extra),
            &log,
            expected,
            CLI_TIMEOUT,
        )?;
        Ok(log)
    }

    pub(super) fn add_secret_binding(&self) -> Result<()> {
        match self.adapter {
            "fastly" => {
                let manifest = self.package.join("fastly.toml");
                writeln!(
                    OpenOptions::new().append(true).open(manifest)?,
                    "\n[[local_server.secret_stores.default]]\nkey = \"SMOKE_SECRET\"\nenv = \"SMOKE_SECRET\""
                )?;
            }
            "spin" => edit_toml(&self.package.join("spin.toml"), |manifest| {
                manifest
                    .entry("variables".to_owned())
                    .or_insert_with(|| toml::Table::new().into())
                    .as_table_mut()
                    .ok_or("invalid Spin variables")?
                    .insert(
                        "smoke_secret".into(),
                        toml::Table::from_iter([("required".into(), true.into())]).into(),
                    );
                spin_component(manifest)?
                    .entry("variables".to_owned())
                    .or_insert_with(|| toml::Table::new().into())
                    .as_table_mut()
                    .ok_or("invalid Spin component variables")?
                    .insert("smoke_secret".into(), "{{ smoke_secret }}".into());
                Ok(())
            })?,
            _ => {}
        }
        Ok(())
    }

    pub(super) fn serve(
        &self,
        label: &str,
        staging: bool,
        secret: Option<&str>,
        timeout: Duration,
        checks: impl FnOnce(u16) -> Result<()>,
    ) -> Result<()> {
        let (port, inspector) = free_ports(self.adapter == "cloudflare")?;
        let listen = format!("127.0.0.1:{port}");
        let mut command = Command::new(&self.runner);
        self.env(&mut command)?;
        command.current_dir(&self.package);
        match self.adapter {
            "axum" => {
                command
                    .current_dir(&self.root)
                    .env("EDGEZERO__ADAPTER__PORT", port.to_string())
                    .env("EDGEZERO__ADAPTER__HOST", "127.0.0.1")
                    .env("EDGEZERO__SECRETS__DEMO_API_TOKEN", DEMO_TOKEN);
                if staging {
                    command.env(CONFIG_KEY_ENV, STAGING_KEY);
                }
                if let Some(secret) = secret {
                    command.env("EDGEZERO__SECRETS__SMOKE_SECRET", secret);
                }
            }
            "fastly" => {
                command
                    .args([
                        "serve",
                        "-C",
                        "fastly.toml",
                        "--addr",
                        &listen,
                        "app-demo.wasm",
                    ])
                    .env("DEMO_API_TOKEN", DEMO_TOKEN);
                if let Some(secret) = secret {
                    command.env("SMOKE_SECRET", secret);
                }
            }
            "spin" => {
                command
                    .args([
                        "up",
                        "--listen",
                        &listen,
                        "--runtime-config-file",
                        "runtime-config.toml",
                    ])
                    .env("SPIN_VARIABLE_DEMO_API_TOKEN", DEMO_TOKEN);
                if staging {
                    command
                        .arg("--env")
                        .arg(format!("{CONFIG_KEY_ENV}={STAGING_KEY}"));
                }
                if let Some(secret) = secret {
                    command.env("SPIN_VARIABLE_SMOKE_SECRET", secret);
                }
            }
            "cloudflare" => {
                let mut vars = format!("demo_api_token={DEMO_TOKEN}\n");
                if staging {
                    vars.push_str(&format!("{CONFIG_KEY_ENV}={STAGING_KEY}\n"));
                }
                if let Some(secret) = secret {
                    vars.push_str(&format!("SMOKE_SECRET={secret}\n"));
                }
                fs::write(self.package.join(".dev.vars"), vars)?;
                command.args([
                    "dev",
                    "--local",
                    "--ip",
                    "127.0.0.1",
                    "--port",
                    &port.to_string(),
                    "--inspector-port",
                    &inspector
                        .ok_or("missing Wrangler inspector port")?
                        .to_string(),
                    "--persist-to",
                    ".wrangler/state",
                ]);
            }
            _ => unreachable!(),
        }
        with_server(
            &mut command,
            &self.logs.join(format!("{label}.log")),
            port,
            inspector,
            timeout,
            checks,
        )
    }
}

fn address(port: u16) -> SocketAddr {
    ([127, 0, 0, 1], port).into()
}

fn free_ports(inspector: bool) -> Result<(u16, Option<u16>)> {
    let server = TcpListener::bind(address(0))?;
    let inspector = if inspector {
        Some(TcpListener::bind(address(0))?.local_addr()?.port())
    } else {
        None
    };
    Ok((server.local_addr()?.port(), inspector))
}

fn with_server(
    command: &mut Command,
    log: &Path,
    port: u16,
    inspector: Option<u16>,
    timeout: Duration,
    checks: impl FnOnce(u16) -> Result<()>,
) -> Result<()> {
    // Check both TCP endpoints before spawning. A listener other than our child
    // is never killed to clear a port; stopping the owned group must free them.
    let reservations = std::iter::once(port)
        .chain(inspector)
        .map(|port| {
            TcpListener::bind(address(port)).map_err(|err| {
                io::Error::new(
                    err.kind(),
                    format!("demo smoke port {port} is not free: {err}"),
                )
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    check_cancelled(&CANCELLED)?;
    drop(reservations);
    let mut process = Process::spawn(command, log)?;
    let result = wait_ready(&mut process, port, timeout)
        .and_then(|()| checks(port))
        .and_then(|()| process.check_running());
    let cleanup = process.finish().and_then(|()| {
        for port in std::iter::once(port).chain(inspector) {
            require(matches!(TcpStream::connect_timeout(&address(port), Duration::from_millis(250)), Err(err) if err.kind() == io::ErrorKind::ConnectionRefused), format!("demo smoke port {port} still in use after teardown"))?;
        }
        Ok(())
    });
    match (result, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => {
            Err(format!("{error}; runtime log: {}", log.display()).into())
        }
        (Err(error), Err(cleanup)) => Err(format!(
            "{error}; teardown: {cleanup}; runtime log: {}",
            log.display()
        )
        .into()),
    }
}

fn wait_ready(process: &mut Process, port: u16, timeout: Duration) -> Result<()> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or("demo readiness timeout exceeds the clock range")?;
    loop {
        process.check_running()?;
        let budget = deadline.saturating_duration_since(Instant::now());
        require(!budget.is_zero(), "demo runtime did not become ready")?;
        match request(port, "GET", "/", "", budget.min(Duration::from_secs(2))) {
            Ok(reply) => {
                process.check_running()?;
                return require(
                    reply.status == 200 && reply.body == "app-demo app",
                    format!(
                        "wrong app-demo responder on {port}: GET / returned {}, expected 200 and app-demo app",
                        reply.status
                    ),
                );
            }
            // Wrangler can accept the socket while its worker is still loading.
            // Credit a valid response only, but spend the whole readiness budget.
            Err(error)
                if error.downcast_ref::<io::Error>().is_some_and(|e| {
                    matches!(
                        e.kind(),
                        io::ErrorKind::ConnectionRefused | io::ErrorKind::TimedOut
                    )
                }) =>
            {
                thread::sleep(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(50)),
                );
            }
            Err(error) => return Err(error),
        }
    }
}
