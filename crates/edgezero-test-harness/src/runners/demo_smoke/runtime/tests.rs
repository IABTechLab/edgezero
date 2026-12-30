use super::*;

#[test]
fn staging_copies_only_declared_inputs_and_never_follows_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("app-demo");
    let package = source.join("crates/app-demo-adapter-axum");
    fs::create_dir_all(&package).unwrap();
    let cli = source.join("app-demo-cli");
    let runner = source.join("app-demo-adapter-axum");
    for input in [
        source.join("edgezero.toml"),
        source.join("app-demo.toml"),
        package.join("Cargo.toml"),
        cli.clone(),
        runner.clone(),
    ] {
        fs::write(input, "declared input").unwrap();
    }
    let ignored = [
        source.join(".env"),
        source.join(".edgezero/local-config-app_config.json"),
        package.join("axum.toml"),
        package.join(".wrangler/state/operator"),
        package.join(".spin/sqlite_key_value.db"),
        package.join(".dev.vars"),
    ];
    for input in &ignored {
        fs::create_dir_all(input.parent().unwrap()).unwrap();
        fs::write(input, "operator state").unwrap();
    }
    let build = Build {
        adapter: "axum",
        source: source.clone(),
        cli,
        runner,
        payload: None,
    };
    let staged = build
        .stage_inputs(temp.path().join("run"), temp.path())
        .unwrap();
    fs::write(staged.root.join("app-demo.toml"), "fixture mutation").unwrap();
    assert_eq!(
        fs::read_to_string(source.join("app-demo.toml")).unwrap(),
        "declared input"
    );
    for input in &ignored {
        assert!(
            !staged
                .root
                .join(input.strip_prefix(&source).unwrap())
                .exists()
        );
        assert_eq!(fs::read_to_string(input).unwrap(), "operator state");
    }
    #[cfg(unix)]
    {
        fs::remove_file(package.join("Cargo.toml")).unwrap();
        std::os::unix::fs::symlink(&ignored[0], package.join("Cargo.toml")).unwrap();
        let outcome = build.stage_inputs(temp.path().join("symlinked"), temp.path());
        assert!(
            matches!(outcome, Err(error) if error.to_string().contains("symlinked demo input"))
        );
        assert_eq!(fs::read_to_string(&ignored[0]).unwrap(), "operator state");
    }
}

#[test]
fn demo_runtime_refuses_a_foreign_listener_before_spawn() {
    let temp = tempfile::tempdir().unwrap();
    let log = temp.path().join("runtime.log");
    let listener = TcpListener::bind(address(0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let err = with_server(
        &mut Command::new("child-must-not-be-spawned"),
        &log,
        port,
        None,
        Duration::from_secs(1),
        |_| panic!("foreign responder credited"),
    )
    .unwrap_err();
    assert!(err.to_string().contains("is not free"));
    assert!(!log.exists());
    assert!(TcpStream::connect(address(port)).is_ok());
}

#[test]
fn demo_runtime_bounds_hung_start_and_reaps_child() {
    let temp = tempfile::tempdir().unwrap();
    let port = free_ports(false).unwrap().0;
    let result = with_server(
        Command::new("sh").args(["-c", "exec sleep 60"]),
        &temp.path().join("hang.log"),
        port,
        None,
        Duration::from_millis(70),
        |_| panic!("hung process credited"),
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("did not become ready")
    );
    assert!(TcpStream::connect(address(port)).is_err());
}

fn child(port: u16, body: &str) -> Command {
    let mut child = Command::new(std::env::current_exe().unwrap());
    let module = module_path!().split_once("::").unwrap().1;
    child
        .args(["--ignored", "--exact"])
        .arg(format!("{module}::demo_http_child"))
        .env("DEMO_TEST_PORT", port.to_string())
        .env("DEMO_TEST_BODY", body);
    child
}

#[test]
fn demo_runtime_rejects_wrong_responder_and_tears_down_after_failed_checks() {
    let temp = tempfile::tempdir().unwrap();
    let (wrong, _) = free_ports(false).unwrap();
    let err = with_server(
        &mut child(wrong, "not app-demo"),
        &temp.path().join("wrong.log"),
        wrong,
        None,
        Duration::from_secs(3),
        |_| panic!("wrong responder credited"),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("wrong app-demo responder"),
        "{err}"
    );
    assert!(TcpStream::connect(address(wrong)).is_err());

    let (right, _) = free_ports(false).unwrap();
    let err = with_server(
        &mut child(right, "app-demo app"),
        &temp.path().join("right.log"),
        right,
        None,
        Duration::from_secs(3),
        |_| Err("deliberate probe failure".into()),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("deliberate probe failure"),
        "{err}"
    );
    assert!(TcpStream::connect(address(right)).is_err());
}

#[test]
fn readiness_retries_a_listener_with_a_slow_first_response_within_overall_budget() {
    let temp = tempfile::tempdir().unwrap();
    let port = free_ports(false).unwrap().0;
    with_server(
        child(port, "app-demo app").env("DEMO_TEST_FIRST_RESPONSE_DELAY_MS", "2100"),
        &temp.path().join("slow-start.log"),
        port,
        None,
        Duration::from_secs(6),
        |_| Ok(()),
    )
    .unwrap();
}

#[test]
fn demo_runtime_detects_exit_before_ready() {
    let temp = tempfile::tempdir().unwrap();
    let port = free_ports(false).unwrap().0;
    let err = with_server(
        Command::new("sh").args(["-c", "exit 7"]),
        &temp.path().join("early-exit.log"),
        port,
        None,
        Duration::from_secs(3),
        |_| panic!("exited process credited"),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("runtime exited before shutdown"),
        "{err}"
    );
}

#[test]
#[ignore = "spawned only by the demo runtime lifecycle test"]
fn demo_http_child() {
    use std::io::{BufRead, BufReader};

    let port: u16 = std::env::var("DEMO_TEST_PORT").unwrap().parse().unwrap();
    let body = std::env::var("DEMO_TEST_BODY").unwrap();
    let listener = TcpListener::bind(address(port)).unwrap();
    let mut delay = std::env::var("DEMO_TEST_FIRST_RESPONSE_DELAY_MS")
        .ok()
        .map(|value| Duration::from_millis(value.parse().unwrap()));
    for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        let mut request = BufReader::new(&mut stream);
        let mut line = String::new();
        while request.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
            line.clear();
        }
        if let Some(delay) = delay.take() {
            thread::sleep(delay);
        }
        // An initial readiness attempt may have timed out and closed its socket.
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }
}
