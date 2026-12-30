//! A recording loopback fixture for the admin and runner regressions.

use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::str::from_utf8;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;

#[derive(Clone, Debug)]
pub struct EmulatorCall {
    pub authorization: String,
    pub method: String,
    pub path: String,
    pub payload: Value,
    pub target: String,
}

pub struct FakeEmulator {
    calls: Arc<Mutex<Vec<EmulatorCall>>>,
    endpoint: String,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeEmulator {
    pub fn calls(&self) -> Vec<EmulatorCall> {
        self.calls.lock().expect("recorded calls").clone()
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn start(reply: impl Fn(&EmulatorCall) -> (u16, String) + Send + 'static) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("fake emulator listener");
        listener.set_nonblocking(true).expect("nonblocking accept");
        let endpoint = format!(
            "http://{}",
            listener.local_addr().expect("fake bind address")
        );
        let calls = Arc::new(Mutex::new(Vec::new()));
        let stopped = Arc::new(AtomicBool::new(false));
        let observed = Arc::clone(&calls);
        let stop = Arc::clone(&stopped);
        let thread = thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let call = receive(&mut stream).expect("fixture HTTP request");
                        let (status, body) = reply(&call);
                        observed.lock().expect("recorded calls").push(call);
                        write!(
                            stream,
                            "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .expect("fake HTTP response");
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("fake emulator accept: {error}"),
                }
            }
        });
        Self {
            endpoint,
            calls,
            stopped,
            thread: Some(thread),
        }
    }
}

impl Drop for FakeEmulator {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let outcome = thread.join();
            if !thread::panicking() {
                outcome.expect("fake emulator should not panic");
            }
        }
    }
}

fn receive(stream: &mut TcpStream) -> io::Result<EmulatorCall> {
    let timeout = Some(Duration::from_secs(3));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    loop {
        let remaining =
            (16_u64 * 1024).saturating_sub(u64::try_from(head.len()).map_err(io::Error::other)?);
        let read = (&mut reader).take(remaining).read_until(b'\n', &mut head)?;
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
        if read == 0 {
            return Err(io::Error::other("missing or oversized fake request head"));
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut request = httparse::Request::new(&mut headers);
    if request.parse(&head).map_err(io::Error::other)?.is_partial() {
        return Err(io::Error::other("incomplete fake request"));
    }
    let header = |name: &str| {
        request
            .headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .and_then(|header| from_utf8(header.value).ok())
            .unwrap_or_default()
    };
    let size = header("content-length")
        .parse::<usize>()
        .map_err(io::Error::other)?;
    if size > 1024 * 1024 {
        return Err(io::Error::other("oversized fake request body"));
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body)?;
    Ok(EmulatorCall {
        method: request.method.unwrap_or_default().to_owned(),
        path: request.path.unwrap_or_default().to_owned(),
        target: header("x-amz-target").to_owned(),
        authorization: header("authorization").to_owned(),
        payload: if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).map_err(io::Error::other)?
        },
    })
}
