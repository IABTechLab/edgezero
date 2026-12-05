//! Real local processes, public entrypoints and ordinary main termination output.
#![cfg(all(feature = "axum", feature = "test-utils", unix))]

#[cfg(test)]
#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "subprocess fixtures group setup, process ownership and acceptance scenarios"
)]
mod tests {
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::io::{self, BufRead as _, BufReader, Read, Write as _};
    use std::net::{SocketAddr, TcpStream};
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
    use std::os::unix::process::ExitStatusExt as _;
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use edgezero_core::blob_envelope::BlobEnvelope;
    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tokio::net::TcpSocket;

    const WAIT: Duration = Duration::from_secs(5);
    const STARTUP_PROBE_TIMEOUT: Duration = Duration::from_millis(50);
    const BIND_IN_USE: &str = "startup bind: listener: address in use";
    /// Launch attempts before a host that keeps losing its released port fails the test.
    const SPAWN_ATTEMPTS: usize = 3;

    struct Roots {
        config: TempDir,
        cwd: TempDir,
        data: TempDir,
    }

    impl Roots {
        fn new() -> Self {
            let roots = Self {
                config: tempfile::tempdir().expect("config root"),
                cwd: tempfile::tempdir().expect("unrelated cwd"),
                data: tempfile::tempdir().expect("data root"),
            };
            roots.map(&json!({"settings": blob("configured-greeting", "fixture_token")}));
            roots
        }

        fn map(&self, value: &Value) {
            fs::write(
                self.config.path().join("local-config-settings.json"),
                serde_json::to_vec(value).expect("JSON"),
            )
            .expect("config fixture");
        }
    }

    fn blob(greeting: &str, token: &str) -> String {
        serde_json::to_string(&BlobEnvelope::new(
            json!({"greeting": greeting, "token": token}),
            "2026-10-05T00:00:00Z".to_owned(),
        ))
        .expect("envelope")
    }

    /// macOS marks a new socket close-on-exec only after `socket()` returns, so a fixture
    /// process spawned by a parallel test in that gap inherits it. An inherited reservation
    /// stays bound in that process, so the fixture server that later binds the port fails with
    /// `AddrInUse`, and an inherited client stream stays open after the test drops it. Port
    /// reservations, client streams and spawns hold this lock so they never overlap.
    static RESERVE_OR_SPAWN: Mutex<()> = Mutex::new(());

    fn reserve_or_spawn() -> MutexGuard<'static, ()> {
        RESERVE_OR_SPAWN
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens a client stream without letting a concurrently spawned fixture inherit it.
    fn connect(addr: SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
        let _connecting = reserve_or_spawn();
        TcpStream::connect_timeout(&addr, timeout)
    }

    /// Reserves a loopback port for a fixture server that binds it itself.
    fn address() -> SocketAddr {
        reserved_address().0
    }

    /// Reserves a loopback port and keeps it bound, but not listening, until the holder drops.
    /// Use this to prove failure before bind: an early bind would produce the same
    /// address-in-use error as the occupied-bind control, not the expected startup category.
    fn reserved_address() -> (SocketAddr, TcpSocket) {
        let _reserving = reserve_or_spawn();
        let socket = TcpSocket::new_v4().expect("port reservation socket");
        socket
            .bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .expect("port reservation");
        let addr = socket.local_addr().expect("reserved address");
        (addr, socket)
    }

    fn command(mode: &str, roots: &Roots, addr: SocketAddr) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_edgezero-hosting-fixture"));
        command
            .env_clear()
            .current_dir(roots.cwd.path())
            .env("FIXTURE_MODE", mode)
            .env("FIXTURE_BIND", addr.to_string())
            .env("FIXTURE_CONFIG_ROOT", roots.config.path())
            .env("FIXTURE_DATA_ROOT", roots.data.path())
            .env("EDGEZERO__ADAPTER__HOST", "127.0.0.1")
            .env("EDGEZERO__ADAPTER__PORT", addr.port().to_string())
            .env("EDGEZERO__ADAPTER__SHUTDOWN_GRACE_SECONDS", "1")
            .env("EDGEZERO__ADAPTER__CONFIG_DIR", roots.config.path())
            .env("EDGEZERO__ADAPTER__DATA_DIR", roots.data.path())
            .env("EDGEZERO__STORES__KV__FIRST__NAME", "shared-fixture")
            .env("EDGEZERO__STORES__KV__SECOND__NAME", "shared-fixture")
            .env("EDGEZERO__SECRETS__FIXTURE_TOKEN", "resolved-fixture-token");
        command
    }

    struct Server {
        addr: SocketAddr,
        child: Child,
        command: Command,
        events: mpsc::Receiver<String>,
        output: Arc<Mutex<String>>,
        readers: Vec<JoinHandle<()>>,
        token: String,
    }

    /// One launched host process and the threads collecting its output.
    struct Launched {
        child: Child,
        events: mpsc::Receiver<String>,
        output: Arc<Mutex<String>>,
        readers: Vec<JoinHandle<()>>,
    }

    /// A token unique to one launch, which the fixture echoes from `/fixture-ready`.
    fn spawn_token() -> String {
        use std::process::id as process_id;
        use std::sync::atomic::{AtomicU64, Ordering};

        static LAUNCHES: AtomicU64 = AtomicU64::new(0);
        format!(
            "{}-{}",
            process_id(),
            LAUNCHES.fetch_add(1, Ordering::Relaxed)
        )
    }

    fn launch(command: &mut Command, token: &str) -> Launched {
        let spawning = reserve_or_spawn();
        let mut child = command
            .env("FIXTURE_SPAWN_TOKEN", token)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("fixture process");
        drop(spawning);
        let output = Arc::new(Mutex::new(String::new()));
        let (sender, events) = mpsc::channel();
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");
        let mut readers = Vec::new();
        let streams: [Box<dyn Read + Send>; 2] = [Box::new(stdout), Box::new(stderr)];
        for stream in streams {
            let captured = Arc::clone(&output);
            let stream_sender = sender.clone();
            readers.push(thread::spawn(move || {
                for result in BufReader::new(stream).lines() {
                    let Ok(line) = result else { break };
                    let mut captured_output = captured.lock().expect("output");
                    captured_output.push_str(&line);
                    captured_output.push('\n');
                    drop(captured_output);
                    let _sent = stream_sender.send(line);
                }
            }));
        }
        Launched {
            child,
            events,
            output,
            readers,
        }
    }

    impl Server {
        fn spawn(mut command: Command, addr: SocketAddr) -> Self {
            let token = spawn_token();
            let Launched {
                child,
                events,
                output,
                readers,
            } = launch(&mut command, &token);
            Self {
                addr,
                child,
                command,
                events,
                output,
                readers,
                token,
            }
        }

        /// The address the live host serves, which a respawn may have moved.
        fn addr(&self) -> SocketAddr {
            self.addr
        }

        /// Replaces a host that lost its released port with one on a fresh reservation.
        fn respawn(&mut self, cause: &str, attempts: &mut usize) {
            *attempts = attempts.checked_add(1).expect("attempt count");
            assert!(
                *attempts < SPAWN_ATTEMPTS,
                "fixture host failed to keep a port after {SPAWN_ATTEMPTS} attempts ({cause}): {}",
                self.log()
            );
            let _killed = self.child.kill();
            let _status = self.child.wait();
            for reader in self.readers.drain(..) {
                let _joined = reader.join();
            }
            let old_port = self.addr.port().to_string();
            let uses_ambient_port = self.command.get_envs().any(|(key, value)| {
                key == "EDGEZERO__ADAPTER__PORT"
                    && value.and_then(OsStr::to_str) == Some(old_port.as_str())
            });
            let addr = address();
            self.command.env("FIXTURE_BIND", addr.to_string());
            if uses_ambient_port {
                self.command
                    .env("EDGEZERO__ADAPTER__PORT", addr.port().to_string());
            }
            self.addr = addr;
            self.token = spawn_token();
            let Launched {
                child,
                events,
                output,
                readers,
            } = launch(&mut self.command, &self.token);
            self.child = child;
            self.events = events;
            self.output = output;
            self.readers = readers;
        }

        fn serves_own_token(&self, response: &str) -> bool {
            let (head, _body) = response.split_once("\r\n\r\n").unwrap_or((response, ""));
            head.lines().any(|line| {
                line.split_once(':').is_some_and(|(name, value)| {
                    name.eq_ignore_ascii_case("x-fixture-spawn") && value.trim() == self.token
                })
            })
        }

        fn log(&self) -> String {
            self.output.lock().expect("output").clone()
        }

        fn ready(&mut self) {
            let mut attempts = 0;
            let mut deadline = Instant::now().checked_add(WAIT).expect("startup timer");
            loop {
                assert!(
                    Instant::now() < deadline,
                    "startup deadline: {}",
                    self.log()
                );
                if self.child.try_wait().expect("status").is_some() {
                    for reader in self.readers.drain(..) {
                        reader.join().expect("output reader");
                    }
                    let log = self.log();
                    assert!(log.contains(BIND_IN_USE), "early process failure: {log}");
                    self.respawn(BIND_IN_USE, &mut attempts);
                    deadline = Instant::now().checked_add(WAIT).expect("startup timer");
                    continue;
                }
                if let Ok(response) =
                    self.request_with_timeout("/fixture-ready", STARTUP_PROBE_TIMEOUT)
                    && response.starts_with("HTTP/1.1 200")
                    && self.serves_own_token(&response)
                {
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn request(&self, path: &str) -> io::Result<String> {
            self.request_with_timeout(path, WAIT)
        }

        fn request_with_timeout(&self, path: &str, timeout: Duration) -> io::Result<String> {
            let mut socket = self.socket()?;
            socket.set_read_timeout(Some(timeout))?;
            socket.set_write_timeout(Some(timeout))?;
            write!(
                socket,
                "GET {path} HTTP/1.1\r\nHost: fixture\r\nConnection: close\r\n\r\n"
            )?;
            let mut response = String::new();
            socket.read_to_string(&mut response)?;
            Ok(response)
        }

        fn signal(&self, name: &str) {
            let spawning = reserve_or_spawn();
            let status = Command::new("kill")
                .arg(format!("-{name}"))
                .arg(self.child.id().to_string())
                .status()
                .expect("send signal");
            drop(spawning);
            assert!(status.success());
        }

        fn socket(&self) -> io::Result<TcpStream> {
            let socket = connect(self.addr, Duration::from_millis(50))?;
            socket.set_read_timeout(Some(WAIT))?;
            socket.set_write_timeout(Some(WAIT))?;
            Ok(socket)
        }

        fn wait(&mut self) -> ExitStatus {
            let deadline = Instant::now().checked_add(WAIT).expect("exit timer");
            loop {
                if let Some(status) = self.child.try_wait().expect("process status") {
                    for reader in self.readers.drain(..) {
                        reader.join().expect("output reader");
                    }
                    return status;
                }
                assert!(
                    Instant::now() < deadline,
                    "process exit deadline: {}",
                    self.log()
                );
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn wait_line(&self, expected: &str) {
            let deadline = Instant::now().checked_add(WAIT).expect("event timer");
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let line = self.events.recv_timeout(remaining).unwrap_or_else(|error| {
                    panic!("waiting for {expected}: {error}; {}", self.log())
                });
                if line == expected {
                    return;
                }
            }
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "`Drop::pin_drop` is unstable (`pin_ergonomics`) and conflicts with `drop`"
    )]
    impl Drop for Server {
        fn drop(&mut self) {
            let _killed = self.child.kill();
            let _status = self.child.wait();
            for reader in self.readers.drain(..) {
                let _joined = reader.join();
            }
        }
    }

    fn failed(mut command: Command, addr: SocketAddr, category: &str) -> String {
        command.env("FIXTURE_LOG_STARTUP", "1");
        let mut server = Server::spawn(command, addr);
        assert!(!server.wait().success());
        let log = server.log();
        assert!(log.contains(category), "missing category {category}: {log}");
        assert!(
            !log.contains("SENTINEL"),
            "startup diagnostic leaked fixture contents: {log}"
        );
        assert!(!log.contains("INITIALIZED"));
        assert!(
            !log.contains("startup bind"),
            "failed startup reached bind: {log}"
        );
        assert!(
            !log.contains("native server ready"),
            "failed startup became ready: {log}"
        );
        log
    }

    fn exact_json(bytes: usize) -> Vec<u8> {
        assert!(bytes >= 2);
        let mut body = vec![b'x'; bytes];
        body[0] = b'"';
        *body.last_mut().expect("JSON closing quote") = b'"';
        body
    }

    fn upload(
        server: &Server,
        path: &str,
        media: Option<&str>,
        body: Vec<u8>,
        chunked: bool,
    ) -> String {
        let mut socket = server.socket().expect("upload connection");
        let mut writer = socket.try_clone().expect("upload writer");
        let content_type =
            media.map_or_else(String::new, |value| format!("Content-Type: {value}\r\n"));
        let framing = if chunked {
            "Transfer-Encoding: chunked\r\n".to_owned()
        } else {
            format!("Content-Length: {}\r\n", body.len())
        };
        let request_head = format!(
            "POST {path} HTTP/1.1\r\nHost: fixture\r\n{content_type}{framing}Connection: close\r\n\r\n"
        );
        let sending = thread::spawn(move || -> io::Result<()> {
            writer.write_all(request_head.as_bytes())?;
            for chunk in body.chunks(16 * 1024) {
                if chunked {
                    write!(writer, "{:x}\r\n", chunk.len())?;
                }
                writer.write_all(chunk)?;
                if chunked {
                    writer.write_all(b"\r\n")?;
                }
            }
            if chunked {
                writer.write_all(b"0\r\n\r\n")?;
            }
            Ok(())
        });
        let mut response = String::new();
        let reading = socket.read_to_string(&mut response);
        let sent = sending.join().expect("bounded upload writer");
        let (head, payload) = response
            .split_once("\r\n\r\n")
            .expect("usable response head");
        let is_413 = head.starts_with("HTTP/1.1 413");
        let length = head
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().expect("response length"))
            })
            .expect("finite response framing");
        assert_eq!(payload.len(), length, "complete response: {response}");
        if let Err(error) = reading {
            assert!(
                is_413 && error.kind() == io::ErrorKind::ConnectionReset,
                "response read: {error}"
            );
        }
        if let Err(error) = sent {
            assert!(is_413, "upload failure without 413: {error}");
        }
        response
    }

    fn assert_upload_status(response: &str, status: u16) {
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status}")),
            "{response}"
        );
        if status == 413 {
            let (_, body) = response.split_once("\r\n\r\n").expect("response");
            let value: Value = serde_json::from_str(body).expect("usable error body");
            assert_eq!(value["error"]["kind"], "payload_too_large");
            assert_eq!(value["error"]["message"], "request body too large");
        }
    }

    #[test]
    fn json_body_limit_wire_content_length_and_chunked() {
        const DEFAULT_LIMIT: usize = 2 * 1024 * 1024;

        let roots = Roots::new();
        let addr = address();
        let mut server = Server::spawn(command("bare", &roots, addr), addr);
        server.ready();
        server.wait_line("HOOK_ENTERED");
        for chunked in [false, true] {
            assert_upload_status(
                &upload(
                    &server,
                    "/json",
                    Some("application/json"),
                    exact_json(DEFAULT_LIMIT),
                    chunked,
                ),
                200,
            );
            server.wait_line("JSON_HANDLER_ENTERED");
            assert_upload_status(
                &upload(
                    &server,
                    "/json",
                    Some("application/json"),
                    exact_json(DEFAULT_LIMIT + 1),
                    chunked,
                ),
                413,
            );
        }
        server.signal("TERM");
        assert!(server.wait().success());
        assert_eq!(server.log().matches("JSON_HANDLER_ENTERED").count(), 2);
    }

    #[test]
    fn json_limit_overrides_helpers_generic_reads_and_taken_streams() {
        for mode in ["bare", "bare-dev", "embedding-bare"] {
            let roots = Roots::new();
            let addr = address();
            let mut launch = command(mode, &roots, addr);
            launch.env("EDGEZERO__ADAPTER__JSON_BODY_LIMIT_BYTES", "64");
            if mode == "embedding-bare" {
                launch.env("FIXTURE_JSON_LIMIT", "64").env(
                    "EDGEZERO__ADAPTER__JSON_BODY_LIMIT_BYTES",
                    "INVALID_SENTINEL",
                );
            }
            let mut server = Server::spawn(launch, addr);
            server.ready();
            for media in [
                None,
                Some("text/plain"),
                Some("APPLICATION/JSON; charset=utf-8"),
                Some("application/vnd.fixture+json"),
            ] {
                assert_upload_status(&upload(&server, "/json", media, exact_json(64), false), 200);
                assert_upload_status(&upload(&server, "/json", media, exact_json(65), true), 413);
            }
            assert_upload_status(
                &upload(&server, "/json-explicit", None, exact_json(65), false),
                413,
            );
            assert_upload_status(
                &upload(&server, "/json-small", None, exact_json(32), false),
                200,
            );
            assert_upload_status(
                &upload(&server, "/json-small", None, exact_json(33), false),
                413,
            );
            assert_upload_status(
                &upload(&server, "/json", None, b"invalid json".to_vec(), false),
                400,
            );
            for media in [
                "application/json",
                "Application/Problem+JSON \t;\tcharset=utf-8; profile=\"\"",
            ] {
                assert_upload_status(
                    &upload(&server, "/generic", Some(media), exact_json(64), false),
                    200,
                );
                assert_upload_status(
                    &upload(&server, "/generic", Some(media), exact_json(65), true),
                    413,
                );
            }
            for media in ["text/plain", "application/json+xml"] {
                assert_upload_status(
                    &upload(&server, "/generic", Some(media), exact_json(65), false),
                    200,
                );
            }
            for media in ["application/json", "application/octet-stream"] {
                assert_upload_status(
                    &upload(&server, "/taken", Some(media), exact_json(4096), true),
                    200,
                );
            }
        }
        let roots = Roots::new();
        let addr = address();
        let cap = 9 * 1024 * 1024;
        let mut launch = command("bare", &roots, addr);
        launch.env("EDGEZERO__ADAPTER__JSON_BODY_LIMIT_BYTES", cap.to_string());
        let mut server = Server::spawn(launch, addr);
        server.ready();
        assert_upload_status(&upload(&server, "/json", None, exact_json(cap), true), 200);
        assert_upload_status(
            &upload(&server, "/json", None, exact_json(cap + 1), false),
            413,
        );
    }

    #[test]
    fn invalid_json_limits_fail_before_application_hooks_in_dev_and_production() {
        use std::os::unix::ffi::OsStringExt as _;
        for mode in ["bare", "bare-dev"] {
            for value in [
                OsString::from("0"),
                OsString::from("INVALID_SENTINEL"),
                OsString::from_vec(vec![0xff]),
            ] {
                let roots = Roots::new();
                let (addr, _addr_held) = reserved_address();
                let mut launch = command(mode, &roots, addr);
                launch.env("EDGEZERO__ADAPTER__JSON_BODY_LIMIT_BYTES", value);
                let log = failed(launch, addr, "JSON_BODY_LIMIT_BYTES");
                assert!(!log.contains("HOOK_ENTERED"));
            }
        }
    }

    #[test]
    fn both_signals_stop_idle_processes() {
        for signal in ["INT", "TERM"] {
            let roots = Roots::new();
            let addr = address();
            let mut server = Server::spawn(command("bare", &roots, addr), addr);
            server.ready();
            server.signal(signal);
            assert!(server.wait().success(), "{}", server.log());
        }
    }

    #[test]
    fn legacy_dev_ctrl_c_cancels_without_a_drain_budget() {
        for mode in ["bare-dev", "dev-server", "dev-serve"] {
            let roots = Roots::new();
            let addr = address();
            let mut cmd = command(mode, &roots, addr);
            cmd.env(
                "EDGEZERO__ADAPTER__SHUTDOWN_GRACE_SECONDS",
                "not-a-dev-setting",
            );
            let mut server = Server::spawn(cmd, addr);
            server.ready();
            let mut client = server.socket().expect("dev socket");
            client
                .write_all(b"GET /pending HTTP/1.1\r\nHost: fixture\r\n\r\n")
                .expect("request");
            server.wait_line("DISPATCH");
            server.signal("INT");
            assert!(server.wait().success(), "{mode}: {}", server.log());
            assert_eq!(server.log().matches("WORK_DROPPED").count(), 1);
            assert!(!server.log().contains("grace exhausted"));
            if mode == "bare-dev" {
                assert!(
                    server
                        .log()
                        .contains(&format!("native server ready on http://{}", server.addr()))
                );
            }
        }
    }

    #[test]
    fn legacy_dev_leaves_sigterm_to_the_host() {
        for mode in ["bare-dev", "dev-server", "dev-serve"] {
            let roots = Roots::new();
            let addr = address();
            let mut server = Server::spawn(command(mode, &roots, addr), addr);
            server.ready();
            server.signal("TERM");
            assert_eq!(
                server.wait().signal(),
                Some(libc::SIGTERM),
                "{mode}: {}",
                server.log()
            );
        }
    }

    #[test]
    fn standalone_logs_during_configuration_before_readiness() {
        let roots = Roots::new();
        let addr = address();
        let mut server = Server::spawn(command("managed-logging", &roots, addr), addr);
        server.ready();
        server.signal("TERM");
        assert!(server.wait().success());
        let log = server.log();
        let configure = log
            .find("fixture configured")
            .expect("managed configuration log");
        let ready = log.find("native server ready").expect("readiness log");
        assert!(configure < ready, "{log}");
    }

    #[test]
    fn repeated_embedding_keeps_the_host_logger_and_filter() {
        let roots = Roots::new();
        let (addr, _addr_held) = reserved_address();
        let mut server = Server::spawn(command("embedding-logging", &roots, addr), addr);
        assert!(server.wait().success(), "{}", server.log());
        assert_eq!(server.log().matches("INITIALIZED").count(), 2);
    }

    #[test]
    fn sigterm_drains_dispatched_response_closes_idle_and_gates_pipeline() {
        let roots = Roots::new();
        let addr = address();
        let mut server = Server::spawn(command("bare", &roots, addr), addr);
        server.ready();
        let mut idle = server.socket().expect("idle socket");
        idle.write_all(b"GET /ready HTTP/1.1\r\nHost: fixture\r\n\r\n")
            .expect("idle request");
        let mut idle_response = Vec::new();
        while !idle_response.ends_with(b"ready") {
            let mut buffer = [0_u8; 1024];
            let read = idle.read(&mut buffer).expect("idle response");
            assert_ne!(read, 0);
            idle_response.extend_from_slice(buffer.get(..read).expect("read length"));
        }
        let mut client = server.socket().expect("finite socket");
        client.write_all(b"GET /finite HTTP/1.1\r\nHost: fixture\r\n\r\nGET /after HTTP/1.1\r\nHost: fixture\r\nConnection: close\r\n\r\n")
        .expect("pipeline");
        server.wait_line("DISPATCH");
        server.signal("TERM");
        server.wait_line("DRAINING");
        let mut response = String::new();
        client
            .read_to_string(&mut response)
            .expect("complete finite response");
        assert!(response.contains("finite-complete"));
        assert!(!response.contains("forbidden"));
        assert_eq!(idle.read(&mut [0_u8; 1]).expect("idle close"), 0);
        assert!(server.wait().success(), "{}", server.log());
        assert!(!server.log().contains("FORBIDDEN_DISPATCH"));
    }

    #[test]
    fn process_budget_forces_pending_handler_stream_and_zero_read_peer() {
        for (path, marker, dropped) in [
            ("/pending", "DISPATCH", "WORK_DROPPED"),
            ("/stream", "STREAM_READY", "STREAM_DROPPED"),
            ("/flood", "STREAM_READY", "STREAM_DROPPED"),
        ] {
            let roots = Roots::new();
            let addr = address();
            let mut cmd = command("bare", &roots, addr);
            cmd.env("FIXTURE_FREEZE_CLOCK", "1");
            let mut server = Server::spawn(cmd, addr);
            server.ready();
            let mut client = server.socket().expect("pending socket");
            write!(client, "GET {path} HTTP/1.1\r\nHost: fixture\r\n\r\n").expect("request");
            server.wait_line(marker);
            let started = Instant::now();
            server.signal("TERM");
            assert!(!server.wait().success());
            assert!(started.elapsed() >= Duration::from_millis(700));
            assert!(started.elapsed() < Duration::from_secs(4));
            assert!(server.log().contains("grace exhausted"), "{}", server.log());
            assert_eq!(server.log().matches(dropped).count(), 1);
        }
    }

    #[test]
    fn second_signal_forces_before_budget_exhaustion() {
        let roots = Roots::new();
        let addr = address();
        let mut server = Server::spawn(command("bare", &roots, addr), addr);
        server.ready();
        let mut client = server.socket().expect("pending socket");
        client
            .write_all(b"GET /pending HTTP/1.1\r\nHost: fixture\r\n\r\n")
            .expect("request");
        server.wait_line("DISPATCH");
        server.signal("TERM");
        server.wait_line("DRAINING");
        let started = Instant::now();
        server.signal("INT");
        assert!(!server.wait().success());
        assert!(started.elapsed() < Duration::from_millis(700));
        assert!(server.log().contains("forced stop"));
        assert_eq!(server.log().matches("WORK_DROPPED").count(), 1);
    }

    #[test]
    fn stop_during_startup_never_binds_or_becomes_ready() {
        let roots = Roots::new();
        let (addr, _addr_held) = reserved_address();
        let mut cmd = command("starting", &roots, addr);
        cmd.env("FIXTURE_LOG_STARTUP", "1");
        let mut server = Server::spawn(cmd, addr);
        server.wait_line("INITIALIZING");
        server.signal("TERM");
        assert!(server.wait().success());
        let log = server.log();
        assert!(log.contains("STARTUP_DROPPED"));
        assert!(
            !log.contains("native server ready") && !log.contains("startup bind"),
            "{log}"
        );
    }

    #[test]
    fn invalid_settings_and_callback_sources_are_redacted_nonzero_failures() {
        let roots = Roots::new();
        for (key, value, category) in [
            ("EDGEZERO__ADAPTER__HOST", "HOST_SENTINEL", "HOST"),
            ("EDGEZERO__ADAPTER__PORT", "PORT_SENTINEL", "PORT"),
            ("EDGEZERO__ADAPTER__PORT", "0", "PORT"),
            ("EDGEZERO__LOGGING__LEVEL", "LOGGING_SENTINEL", "LEVEL"),
            (
                "EDGEZERO__ADAPTER__SHUTDOWN_GRACE_SECONDS",
                "0",
                "SHUTDOWN_GRACE_SECONDS",
            ),
            (
                "EDGEZERO__ADAPTER__CONFIG_DIR",
                "ROOT_SENTINEL",
                "CONFIG_DIR",
            ),
            (
                "EDGEZERO__STORES__CONFIG__SETTINGS__KEY",
                "KEY_SENTINEL\n",
                "settings",
            ),
        ] {
            let (addr, _addr_held) = reserved_address();
            let mut cmd = command("initialized", &roots, addr);
            cmd.env(key, value);
            failed(cmd, addr, category);
        }
        for (mode, category) in [
            (
                "hook-error",
                "startup configure: application: assembly failed",
            ),
            ("initializer-error", "initializer"),
        ] {
            let (addr, _addr_held) = reserved_address();
            failed(command(mode, &roots, addr), addr, category);
        }
        let (addr, _addr_held) = reserved_address();
        let mut cmd = command("initialized", &roots, addr);
        cmd.env_remove("EDGEZERO__ADAPTER__CONFIG_DIR");
        failed(cmd, addr, "CONFIG_DIR");
        let missing = roots.cwd.path().join("missing-data-SENTINEL");
        let (missing_addr, _missing_addr_held) = reserved_address();
        let mut missing_cmd = command("initialized", &roots, missing_addr);
        missing_cmd.env("EDGEZERO__ADAPTER__DATA_DIR", &missing);
        failed(missing_cmd, missing_addr, "DATA_DIR");
        assert!(!missing.exists());
    }

    #[test]
    fn store_free_production_validates_explicit_config_limits() {
        let roots = Roots::new();
        let (addr, _addr_held) = reserved_address();
        let mut cmd = command("bare", &roots, addr);
        cmd.env(
            "EDGEZERO__ADAPTER__CONFIG_STORE__MAX_ENTRIES",
            "VALUE_SENTINEL",
        );
        failed(cmd, addr, "invalid Axum config-store setting `max_entries`");
    }

    #[test]
    fn occupied_bind_is_a_real_redacted_process_failure() {
        let roots = Roots::new();
        let (addr, _addr_held) = reserved_address();
        let mut server = Server::spawn(command("bare", &roots, addr), addr);
        assert!(!server.wait().success());
        let log = server.log();
        assert!(log.contains(BIND_IN_USE), "{log}");
        assert!(!log.contains("SENTINEL"));
        assert!(!log.contains(&addr.to_string()));
    }

    #[test]
    fn fixture_respawns_only_after_losing_its_bind() {
        let roots = Roots::new();
        let (addr, _addr_held) = reserved_address();
        let mut server = Server::spawn(command("bare", &roots, addr), addr);
        server.ready();
        assert_ne!(server.addr(), addr);
        server.signal("TERM");
        assert!(server.wait().success(), "{}", server.log());
    }

    #[test]
    fn required_files_and_typed_initializer_fail_before_acceptance() {
        let roots = Roots::new();
        let file = roots.config.path().join("local-config-settings.json");
        fs::remove_file(&file).expect("missing file fixture");
        let (addr, _addr_held) = reserved_address();
        failed(command("initialized", &roots, addr), addr, "missing");
        fs::create_dir_all(&file).expect("non-regular fixture");
        let (directory_addr, _directory_addr_held) = reserved_address();
        failed(
            command("initialized", &roots, directory_addr),
            directory_addr,
            "regular file",
        );
        fs::remove_dir(&file).expect("remove fixture directory");
        roots.map(&json!({"settings": {"CONFIG_SENTINEL": true}}));
        let (malformed_addr, _malformed_addr_held) = reserved_address();
        failed(
            command("initialized", &roots, malformed_addr),
            malformed_addr,
            "malformed",
        );
        for (map, category) in [
            (json!({}), "MissingBlob"),
            (json!({"settings": "BLOB_SENTINEL"}), "MalformedEnvelope"),
            (
                json!({"settings": blob("x", "fixture_token")}),
                "Validation",
            ),
            (
                json!({"settings": blob("valid-greeting", "MISSING_SECRET_SENTINEL")}),
                "MissingSecret",
            ),
        ] {
            roots.map(&map);
            let (typed_addr, _typed_addr_held) = reserved_address();
            failed(
                command("initialized", &roots, typed_addr),
                typed_addr,
                category,
            );
        }
        let mut envelope: Value =
            serde_json::from_str(&blob("valid-greeting", "fixture_token")).expect("envelope");
        envelope["data"]["greeting"] = json!("CHANGED_CONFIG_SENTINEL");
        roots.map(&json!({"settings": serde_json::to_string(&envelope).expect("envelope")}));
        let (integrity_addr, _integrity_addr_held) = reserved_address();
        failed(
            command("initialized", &roots, integrity_addr),
            integrity_addr,
            "IntegrityMismatch",
        );
    }

    #[test]
    fn convenience_checks_framework_without_guessing_required_schema() {
        let roots = Roots::new();
        roots.map(&json!({"settings": "INVALID_TYPED_SENTINEL"}));
        let addr = address();
        let mut server = Server::spawn(command("framework", &roots, addr), addr);
        server.ready();
        assert!(
            !server
                .request("/typed")
                .expect("typed failure")
                .starts_with("HTTP/1.1 200")
        );
        server.signal("TERM");
        assert!(server.wait().success());
        assert!(!server.log().contains("INITIALIZED"));
    }

    #[test]
    fn retained_state_key_aliases_snapshot_restart_and_closed_backup_restore() {
        let roots = Roots::new();
        roots.map(&json!({"settings": blob("wrong-key-greeting", "fixture_token"), "selected": blob("selected-greeting", "fixture_token")}));
        let addr = address();
        let mut cmd = command("initialized", &roots, addr);
        cmd.env("EDGEZERO__STORES__CONFIG__SETTINGS__KEY", "selected");
        let mut server = Server::spawn(cmd, addr);
        server.ready();
        for _request in 0..3_u8 {
            assert!(
                server
                    .request("/state")
                    .expect("state")
                    .ends_with("selected-greeting")
            );
            assert!(
                server
                    .request("/typed")
                    .expect("typed")
                    .ends_with("selected-greeting")
            );
        }
        assert!(
            server
                .request("/write")
                .expect("write")
                .ends_with("written")
        );
        assert!(
            server
                .request("/alias")
                .expect("alias")
                .ends_with("durable-value")
        );
        assert!(
            !server
                .request("/distinct")
                .expect("distinct")
                .contains("durable-value")
        );
        roots.map(&json!({"settings": blob("restart-greeting", "fixture_token")}));
        assert!(
            server
                .request("/typed")
                .expect("snapshot")
                .ends_with("selected-greeting")
        );
        let (second_addr, _second_addr_held) = reserved_address();
        failed(
            command("initialized", &roots, second_addr),
            second_addr,
            "startup KV: first: locked by another owner",
        );
        assert_eq!(
            fs::read_dir(roots.data.path()).expect("databases").count(),
            2
        );
        server.signal("TERM");
        assert!(server.wait().success());
        assert_eq!(server.log().matches("INITIALIZED").count(), 1);
        let mut restarted = Server::spawn(command("initialized", &roots, addr), addr);
        restarted.ready();
        assert!(
            restarted
                .request("/state")
                .expect("restarted config")
                .ends_with("restart-greeting")
        );
        assert!(
            restarted
                .request("/read")
                .expect("persisted")
                .ends_with("durable-value")
        );
        restarted.signal("TERM");
        assert!(restarted.wait().success());
        let restore = tempfile::tempdir().expect("restore root");
        for result in fs::read_dir(roots.data.path()).expect("closed databases") {
            let entry = result.expect("database entry");
            fs::copy(entry.path(), restore.path().join(entry.file_name()))
                .expect("stopped-writer backup");
        }
        let mut restored_command = command("initialized", &roots, addr);
        restored_command.env("EDGEZERO__ADAPTER__DATA_DIR", restore.path());
        let mut restored = Server::spawn(restored_command, addr);
        restored.ready();
        assert!(
            restored
                .request("/read")
                .expect("restored value")
                .ends_with("durable-value")
        );
        restored.signal("TERM");
        assert!(restored.wait().success());
    }

    #[test]
    fn development_kv_aliases_reuse_the_same_database() {
        let roots = Roots::new();
        let addr = address();
        let mut server = Server::spawn(command("development", &roots, addr), addr);
        server.ready();
        assert!(
            server
                .request("/write")
                .expect("write to first binding")
                .ends_with("written")
        );
        assert!(
            server
                .request("/alias")
                .expect("read through second binding")
                .ends_with("durable-value")
        );
        let distinct = server.request("/distinct").expect("read third binding");
        assert!(distinct.starts_with("HTTP/1.1 200") && !distinct.contains("durable-value"));
        server.signal("INT");
        assert!(server.wait().success(), "{}", server.log());
    }

    #[test]
    fn explicit_embedding_ignores_ambient_settings_and_uses_local_rc_stop() {
        let roots = Roots::new();
        let addr = address();
        let mut cmd = command("embedding", &roots, addr);
        cmd.env("EDGEZERO__ADAPTER__HOST", "IGNORED_HOST_SENTINEL")
            .env("EDGEZERO__ADAPTER__PORT", "0")
            .env("EDGEZERO__ADAPTER__CONFIG_DIR", "IGNORED_ROOT_SENTINEL")
            .env(
                "EDGEZERO__STORES__CONFIG__SETTINGS__KEY",
                "IGNORED_KEY_SENTINEL",
            );
        let mut server = Server::spawn(cmd, addr);
        server.ready();
        assert!(
            server
                .request("/state")
                .expect("state")
                .ends_with("configured-greeting")
        );
        let mut client = server.socket().expect("finite socket");
        client
            .write_all(b"GET /finite HTTP/1.1\r\nHost: fixture\r\nConnection: close\r\n\r\n")
            .expect("finite request");
        server.wait_line("DISPATCH");
        assert!(
            server
                .request("/stop")
                .expect("caller stop")
                .ends_with("stopping")
        );
        let mut response = String::new();
        client
            .read_to_string(&mut response)
            .expect("embedded drain response");
        assert!(response.ends_with("finite-complete"), "{response}");
        assert!(server.wait().success(), "{}", server.log());
        assert_eq!(server.log().matches("INITIALIZED").count(), 1);
    }

    #[test]
    fn embedding_does_not_install_process_signal_handlers() {
        for (name, signal) in [("INT", libc::SIGINT), ("TERM", libc::SIGTERM)] {
            let roots = Roots::new();
            let addr = address();
            let mut server = Server::spawn(command("embedding-bare", &roots, addr), addr);
            server.ready();
            server.signal(name);
            assert_eq!(server.wait().signal(), Some(signal), "{}", server.log());
        }
    }

    #[test]
    fn projected_readonly_config_and_writable_data_preserve_uid_and_permissions() {
        let roots = Roots::new();
        let file = roots.config.path().join("local-config-settings.json");
        let target = roots.config.path().join("projected-value");
        fs::rename(&file, &target).expect("projected target");
        symlink(&target, &file).expect("projected symlink");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o444)).expect("read-only config");
        fs::set_permissions(roots.config.path(), fs::Permissions::from_mode(0o555))
            .expect("read-only root");
        let config_before = fs::metadata(roots.config.path()).expect("config metadata");
        let data_before = fs::metadata(roots.data.path()).expect("data metadata");
        let addr = address();
        let mut server = Server::spawn(command("initialized", &roots, addr), addr);
        server.ready();
        assert!(
            server
                .request("/write")
                .expect("write")
                .ends_with("written")
        );
        server.signal("TERM");
        assert!(server.wait().success());
        let config_after = fs::metadata(roots.config.path()).expect("config metadata");
        let data_after = fs::metadata(roots.data.path()).expect("data metadata");
        assert_eq!(
            (config_before.uid(), config_before.mode()),
            (config_after.uid(), config_after.mode())
        );
        assert_eq!(
            (data_before.uid(), data_before.mode()),
            (data_after.uid(), data_after.mode())
        );
        fs::set_permissions(roots.config.path(), fs::Permissions::from_mode(0o700))
            .expect("fixture cleanup");
    }
}
