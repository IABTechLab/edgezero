//! Test-only HTTP administration for local AWS emulators. There is no AWS SDK,
//! credential lookup, proxy discovery, redirect handling, or retry policy here.

#[cfg(test)]
#[path = "local_aws/fake.rs"]
pub mod fake;
#[path = "local_aws/http.rs"]
mod http;
#[cfg(test)]
#[path = "local_aws/tests.rs"]
mod tests;

use std::fmt;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use time::{OffsetDateTime, error::Format, macros::format_description};

// DynamoDB Local 3.3.1, pinned to the multi-architecture index.
pub const DYNAMODB_LOCAL_IMAGE: &str =
    "amazon/dynamodb-local@sha256:ff89bd48ff32cd8d9be5fee8873b65b8854dc408f1afe881be6eb00247bc0dab";

#[derive(Clone, Copy, Debug)]
pub struct Endpoint(SocketAddr);

impl Endpoint {
    pub fn new(endpoint: &str) -> Result<Self, String> {
        let port = endpoint
            .strip_prefix("http://")
            .and_then(local_port)
            .ok_or("Fixture endpoint must be literal http://127.0.0.1:<port>")?;
        Ok(Self(SocketAddr::from((Ipv4Addr::LOCALHOST, port))))
    }

    pub fn request(
        self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        limit: usize,
    ) -> io::Result<(u16, Vec<u8>)> {
        let timeout = Duration::from_secs(3);
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| io::Error::other("invalid fixture deadline"))?;
        let stream = TcpStream::connect_timeout(&self.0, timeout)?;
        http::exchange(stream, deadline, method, path, headers, body, limit)
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "http://{}", self.0)
    }
}

#[derive(Clone, Copy)]
pub enum Service {
    DynamoDb,
    SecretsManager,
}

pub struct FixtureClient {
    endpoint: Endpoint,
    service: Service,
}

impl FixtureClient {
    pub fn call(&self, operation: &str, payload: &Value) -> Result<Value, String> {
        let (service, target, version) = match self.service {
            Service::DynamoDb => ("dynamodb", "DynamoDB_20120810", "1.0"),
            Service::SecretsManager => ("secretsmanager", "secretsmanager", "1.1"),
        };
        let date = amz_date(SystemTime::now()).map_err(|error| error.to_string())?;
        let day = date.get(..8).ok_or("missing YYYYMMDD in fixture date")?;
        // These emulators require a credential scope but don't validate this dummy signature.
        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential=DUMMYLOCAL/{day}/us-east-1/{service}/aws4_request, SignedHeaders=host;x-amz-date, Signature={}",
            "0".repeat(64)
        );
        let body = serde_json::to_vec(payload).map_err(|error| error.to_string())?;
        let (status, response) = self
            .endpoint
            .request(
                "POST",
                "/",
                &[
                    ("Content-Type", &format!("application/x-amz-json-{version}")),
                    ("X-Amz-Target", &format!("{target}.{operation}")),
                    ("X-Amz-Date", &date),
                    ("Authorization", &authorization),
                ],
                &body,
                1024 * 1024,
            )
            .map_err(|error| format!("{service}.{operation} failed: {error}"))?;
        if status != 200 {
            return Err(format!(
                "{service}.{operation} failed: HTTP {status} {}",
                String::from_utf8_lossy(&response)
            ));
        }
        serde_json::from_slice(&response).map_err(|error| error.to_string())
    }

    pub fn new(endpoint: &str, service: Service) -> Result<Self, String> {
        Ok(Self {
            endpoint: Endpoint::new(endpoint)?,
            service,
        })
    }
}

fn amz_date(now: SystemTime) -> Result<String, Format> {
    OffsetDateTime::from(now).format(format_description!(
        "[year][month][day]T[hour][minute][second]Z"
    ))
}

pub fn published_endpoint(address: &str) -> Result<String, String> {
    local_port(address.trim())
        .map(|port| format!("http://127.0.0.1:{port}"))
        .ok_or_else(|| format!("Expected one exclusively loopback-published port, got: {address}"))
}

fn local_port(address: &str) -> Option<u16> {
    let raw_port = address.strip_prefix("127.0.0.1:")?;
    if !raw_port.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw_port.parse::<u16>().ok().filter(|port| *port != 0)
}
