//! Deterministic loopback HTTP fixtures through the public native runner.
//! This is not real celld, the store service, TLS, fleet, persistence or
//! generated-consumer acceptance.
#![expect(
    clippy::disallowed_methods,
    reason = "integration tests spawn host processes with captured stdio; the `--format json` stdout policy does not apply"
)]
#![cfg(feature = "celld-kv")]
#![expect(
    clippy::arbitrary_source_item_ordering,
    reason = "fixture helpers precede startup scenarios"
)]

#[cfg(test)]
mod tests {
    use edgezero_core::test_net::accept_blocking;
    use std::fs;
    use std::io::{ErrorKind, Read, Write as _};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::panic::resume_unwind;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use serde_json::json;
    use tokio::net::TcpSocket;

    const WAIT: Duration = Duration::from_secs(12);

    /// macOS marks a new socket close-on-exec only after `socket()` returns, so a host spawned
    /// by a parallel test in that gap inherits it and keeps the port bound after the test
    /// releases it. Port reservations and spawns hold this lock so they never overlap.
    static RESERVE_OR_SPAWN: Mutex<()> = Mutex::new(());

    fn reserve_or_spawn() -> MutexGuard<'static, ()> {
        RESERVE_OR_SPAWN
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Reserves a loopback port and keeps it bound, but not listening, until the holder drops.
    /// No parallel test can listen on the port meanwhile, so a "nothing answers" check cannot
    /// reach another test's server. While held, the check cannot fail by itself: failed hosts
    /// also prove they never reached their listener bind. Callers hold `reserve_or_spawn()`.
    fn reserved_address() -> (SocketAddr, TcpSocket) {
        let socket = TcpSocket::new_v4().expect("port reservation socket");
        socket
            .bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .expect("port reservation");
        let address = socket.local_addr().expect("reserved address");
        (address, socket)
    }

    struct ScopedFixture {
        address: SocketAddr,
        value: Arc<Mutex<(u16, Vec<u8>)>>,
        requests: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
    }

    impl ScopedFixture {
        fn new(initial_status: u16, initial_value: Vec<u8>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("loopback fixture");
            listener.set_nonblocking(true).expect("nonblocking fixture");
            let address = listener.local_addr().expect("fixture address");
            let value = Arc::new(Mutex::new((initial_status, initial_value)));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let worker = {
                let worker_value = Arc::clone(&value);
                let worker_requests = Arc::clone(&requests);
                let worker_stop = Arc::clone(&stop);
                thread::spawn(move || {
                    while !worker_stop.load(Ordering::Relaxed) {
                        match accept_blocking(&listener) {
                            Ok((mut stream, peer)) => {
                                assert!(peer.ip().is_loopback());
                                stream
                                    .set_read_timeout(Some(Duration::from_secs(2)))
                                    .expect("bounded read");
                                stream
                                    .set_write_timeout(Some(Duration::from_secs(2)))
                                    .expect("bounded write");
                                let request = read_request(&mut stream);
                                assert!(!request.to_ascii_lowercase().contains("authorization:"));
                                let line = request.lines().next().expect("request line").to_owned();
                                worker_requests
                                    .lock()
                                    .expect("request log")
                                    .push(line.clone());
                                assert!(
                                    line.starts_with(
                                        "GET /v1/stores/state-fixture/value?key=value "
                                    ),
                                    "unexpected store request"
                                );
                                let (status, body) = worker_value.lock().expect("value").clone();
                                let content_type = if status == 200 {
                                    "application/octet-stream"
                                } else {
                                    "application/json"
                                };
                                // Failure tests may close early after checking Content-Length.
                                let _sent = write!(stream, "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nContent-Type: {content_type}\r\nx-edgezero-store-version: 1\r\nx-edgezero-store-instance: AAAAAAAAAAAAAAAAAAAAAA\r\nConnection: close\r\n\r\n", body.len())
                                .and_then(|()| stream.write_all(&body));
                            }
                            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(5));
                            }
                            Err(error) => panic!("fixture accept failed: {error}"),
                        }
                    }
                })
            };
            Self {
                address,
                value,
                requests,
                stop,
                worker: Some(worker),
            }
        }

        fn endpoint(&self) -> String {
            format!("http://{}", self.address)
        }

        fn count(&self) -> usize {
            self.requests.lock().expect("request log").len()
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "`Drop::pin_drop` is unstable (`pin_ergonomics`) and conflicts with `drop`"
    )]
    impl Drop for ScopedFixture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(worker) = self.worker.take()
                && let Err(payload) = worker.join()
                && !thread::panicking()
            {
                resume_unwind(payload);
            }
        }
    }

    fn read_request(stream: &mut TcpStream) -> String {
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 1_024];
        while !bytes.windows(4).any(|part| part == b"\r\n\r\n") {
            let count = stream.read(&mut buffer).expect("request read");
            assert_ne!(count, 0, "complete request headers");
            bytes.extend_from_slice(buffer.get(..count).expect("read fits buffer"));
            assert!(bytes.len() <= 0x4000, "bounded request");
        }
        String::from_utf8(bytes).expect("HTTP fixture request")
    }

    struct Host {
        child: Child,
        address: SocketAddr,
        reservation: Option<TcpSocket>,
        readers: Vec<JoinHandle<Vec<u8>>>,
    }

    impl Host {
        fn spawn(root: &Path, bindings: &Path, initializer_gate: bool, supply_state: bool) -> Self {
            let spawning = reserve_or_spawn();
            let (address, reservation) = reserved_address();
            let mut command = Command::new(env!("CARGO_BIN_EXE_edgezero-native-celld-host"));
            command
                .env_clear()
                .current_dir(root)
                .env("AWS_EC2_METADATA_DISABLED", "true")
                .env("EDGEZERO__STORE_BINDINGS_FILE", bindings)
                .env("EDGEZERO__ADAPTER__HOST", "127.0.0.1")
                .env("EDGEZERO__ADAPTER__PORT", address.port().to_string())
                .env("EDGEZERO__LOGGING__LEVEL", "off")
                .env(
                    "FIXTURE_INITIALIZER_ENTERED",
                    root.join("initializer-entered"),
                )
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if initializer_gate {
                command.env("FIXTURE_INITIALIZER_GATE", root.join("initializer-release"));
            }
            if supply_state {
                command.env("FIXTURE_DEFERRED_MARKER", root.join("deferred-polled"));
            }
            let mut child = command.spawn().expect("public runner child");
            drop(spawning);
            let streams: [Box<dyn Read + Send>; 2] = [
                Box::new(child.stdout.take().expect("stdout")),
                Box::new(child.stderr.take().expect("stderr")),
            ];
            let readers = streams
                .into_iter()
                .map(|mut stream| {
                    thread::spawn(move || {
                        let mut bytes = Vec::new();
                        stream.read_to_end(&mut bytes).expect("child output");
                        bytes
                    })
                })
                .collect();
            Self {
                child,
                address,
                reservation: Some(reservation),
                readers,
            }
        }

        /// Frees the reserved port for the host's own bind after its initializer returns.
        fn release_address(&mut self) {
            self.reservation = None;
        }

        fn no_listener(&self) {
            TcpStream::connect_timeout(&self.address, Duration::from_millis(40))
                .expect_err("no listener before readiness");
        }

        fn get(&mut self, path: &str) -> String {
            let deadline = Instant::now()
                .checked_add(WAIT)
                .expect("readiness deadline");
            loop {
                assert!(
                    self.child.try_wait().expect("child status").is_none(),
                    "host exited before readiness"
                );
                if let Ok(mut stream) =
                    TcpStream::connect_timeout(&self.address, Duration::from_millis(40))
                {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .expect("bounded app read");
                    write!(
                        stream,
                        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
                    )
                    .expect("app request");
                    let mut response = String::new();
                    stream.read_to_string(&mut response).expect("app response");
                    assert!(
                        response.starts_with("HTTP/1.1 200"),
                        "successful fixture response"
                    );
                    return response
                        .split_once("\r\n\r\n")
                        .expect("response headers")
                        .1
                        .to_owned();
                }
                assert!(Instant::now() < deadline, "host readiness timeout");
                thread::sleep(Duration::from_millis(10));
            }
        }

        fn failure(&mut self) -> String {
            let deadline = Instant::now().checked_add(WAIT).expect("failure deadline");
            loop {
                if let Some(status) = self.child.try_wait().expect("child status") {
                    assert!(!status.success(), "expected startup failure");
                    self.child.wait().expect("reap failed host");
                    let mut bytes = Vec::new();
                    for reader in self.readers.drain(..) {
                        bytes.extend(reader.join().expect("output reader"));
                    }
                    let output = String::from_utf8_lossy(&bytes).into_owned();
                    assert!(
                        !output.contains("startup bind"),
                        "host failed at its listener bind, not before it"
                    );
                    return output;
                }
                assert!(Instant::now() < deadline, "startup failure timeout");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "`Drop::pin_drop` is unstable (`pin_ergonomics`) and conflicts with `drop`"
    )]
    impl Drop for Host {
        fn drop(&mut self) {
            if self.child.try_wait().ok().flatten().is_none() {
                let _killed = self.child.kill();
            }
            let _reaped = self.child.wait();
            for reader in self.readers.drain(..) {
                let _joined = reader.join();
            }
        }
    }

    fn wait_until<Ready>(ready: Ready, label: &str)
    where
        Ready: Fn() -> bool,
    {
        let deadline = Instant::now().checked_add(WAIT).expect("fixture deadline");
        while !ready() {
            assert!(Instant::now() < deadline, "timeout waiting for {label}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn bindings(endpoint: &str) -> String {
        format!(
            "version=1
[kv.state]
provider='celld-kv'
endpoint='{endpoint}'
store='state-fixture'
[kv.state.access]
mode='trusted-network'
[kv.other]
provider='celld-kv'
endpoint='{endpoint}'
store='other-fixture'
[kv.other.access]
mode='trusted-network'
"
        )
    }

    #[test]
    fn public_runner_prepares_without_probe_and_initializer_reads_live_kv() {
        let root = tempfile::tempdir().expect("isolated child root");
        let fixture = ScopedFixture::new(200, b"first-value".to_vec());
        let path = root.path().join("bindings.toml");
        fs::write(&path, bindings(&fixture.endpoint())).expect("bindings");
        let mut host = Host::spawn(root.path(), &path, true, false);
        wait_until(
            || root.path().join("initializer-entered").is_file(),
            "initializer entry",
        );
        // File settings were captured before the initializer; later edits cannot change sources.
        fs::write(&path, "invalid later file contents").expect("replace captured file");
        host.no_listener();
        assert_eq!(fixture.count(), 0, "KV setup performs no remote probe");
        host.release_address();
        fs::write(root.path().join("initializer-release"), b"ready").expect("release initializer");
        assert_eq!(host.get("/startup"), "first-value");
        assert_eq!(fixture.count(), 1);
        *fixture.value.lock().expect("edit remote value") = (200, b"second-value".to_vec());
        assert_eq!(host.get("/kv"), "second-value");
        assert_eq!(host.get("/startup"), "first-value");
        assert_eq!(
            fixture.count(),
            2,
            "KV reads are live; state is the app's own"
        );
    }

    #[test]
    fn failed_initializer_read_never_listens_or_falls_back() {
        let root = tempfile::tempdir().expect("root");
        let fixture = ScopedFixture::new(
            503,
            json!({"error": "unavailable"}).to_string().into_bytes(),
        );
        let path = root.path().join("bindings.toml");
        fs::write(&path, bindings(&fixture.endpoint())).expect("bindings");
        let mut host = Host::spawn(root.path(), &path, false, false);
        let error = host.failure();
        host.no_listener();
        assert_eq!(fixture.count(), 1);
        assert!(!error.contains("state-fixture"));
        assert!(!error.contains(&fixture.endpoint()));
    }

    #[test]
    fn supplied_remote_source_conflict_never_polls_or_fetches() {
        let root = tempfile::tempdir().expect("root");
        let fixture = ScopedFixture::new(200, b"unused".to_vec());
        let path = root.path().join("bindings.toml");
        fs::write(&path, bindings(&fixture.endpoint())).expect("bindings");
        let mut host = Host::spawn(root.path(), &path, false, true);
        let error = host.failure();
        host.no_listener();
        assert!(error.contains("duplicate"));
        assert_eq!(fixture.count(), 0);
        assert!(!root.path().join("initializer-entered").exists());
        assert!(!root.path().join("deferred-polled").exists());
    }

    #[test]
    fn invalid_later_kv_credentials_fail_before_any_request() {
        let root = tempfile::tempdir().expect("root");
        let fixture = ScopedFixture::new(200, b"unused".to_vec());
        let path = root.path().join("bindings.toml");
        let input = bindings(&fixture.endpoint()).replace(
            &format!(
                "endpoint='{}'\nstore='other-fixture'\n[kv.other.access]\nmode='trusted-network'",
                fixture.endpoint()
            ),
            "endpoint='https://unreachable.invalid'\nstore='other-fixture'\n[kv.other.access]\nmode='authenticated'\ntoken_env='ABSENT_TOKEN'",
        );
        assert!(input.contains("ABSENT_TOKEN"));
        fs::write(&path, input).expect("bindings");
        let mut host = Host::spawn(root.path(), &path, false, false);
        let error = host.failure();
        host.no_listener();
        assert!(error.contains("celld token"));
        assert!(!root.path().join("initializer-entered").exists());
        assert_eq!(fixture.count(), 0);
        assert!(!error.contains("ABSENT_TOKEN"));
        assert!(!error.contains("unreachable.invalid"));
    }
}
