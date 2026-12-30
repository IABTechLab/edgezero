use std::{
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response,
    body::{Body, Incoming},
    header,
    server::conn::http1,
};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    runtime::Runtime,
    sync::watch,
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_rustls::TlsConnector;

#[derive(Clone, Copy)]
pub enum Scheme {
    Http,
    Https,
}

impl Scheme {
    fn prefix(self) -> &'static str {
        match self {
            Self::Http => "http://",
            Self::Https => "https://",
        }
    }
}

#[derive(Clone)]
pub struct Endpoint {
    address: SocketAddr,
    tls: Option<Arc<rustls::ClientConfig>>,
}

pub fn local_endpoint(origin: &str, scheme: Scheme) -> Result<SocketAddr> {
    let port = origin
        .strip_prefix(scheme.prefix())
        .and_then(|rest| rest.strip_prefix("127.0.0.1:"))
        .context("literal loopback endpoint required")?;
    ensure!(
        !port.starts_with('0') && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()),
        "literal loopback endpoint required"
    );
    let port = port.parse::<u16>().context("invalid loopback port")?;
    // The old URL parser required an explicit, non-default port.
    ensure!(
        !matches!((scheme, port), (Scheme::Http, 80) | (Scheme::Https, 443)),
        "explicit non-default loopback port required"
    );
    Ok(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into())
}

impl Endpoint {
    pub fn http(origin: &str) -> Result<Self> {
        Ok(Self {
            address: local_endpoint(origin, Scheme::Http)?,
            tls: None,
        })
    }

    pub fn https(address: SocketAddr, config: Arc<rustls::ClientConfig>) -> Result<Self> {
        Ok(Self {
            address: local_endpoint(&format!("https://{address}"), Scheme::Https)?,
            tls: Some(config),
        })
    }

    pub fn ephemeral() -> Result<Self> {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        Self::http(&format!("http://{}", listener.local_addr()?))
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn origin(&self) -> String {
        let scheme = if self.tls.is_some() {
            Scheme::Https
        } else {
            Scheme::Http
        };
        format!("{}{address}", scheme.prefix(), address = self.address)
    }

    pub fn request(
        &self,
        rt: &Runtime,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Bytes,
    ) -> Result<(u16, Bytes)> {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, self.address.to_string());
        for &(name, value) in headers {
            request = request.header(name, value);
        }
        let response = rt.block_on(self.exchange(request.body(Full::new(body))?))?;
        let (head, body) = response.into_parts();
        Ok((head.status.as_u16(), body.into_inner().unwrap_or_default()))
    }

    async fn exchange(&self, mut request: Request<Full<Bytes>>) -> Result<Response<Full<Bytes>>> {
        request.headers_mut().remove(header::TRANSFER_ENCODING);
        request
            .headers_mut()
            .insert(header::CONNECTION, "close".parse()?);
        timeout(Duration::from_secs(3), async {
            let stream = TcpStream::connect(self.address).await?;
            if let Some(config) = &self.tls {
                let stream = TlsConnector::from(config.clone())
                    .connect(ServerName::IpAddress(self.address.ip().into()), stream)
                    .await?;
                exchange(stream, request).await
            } else {
                exchange(stream, request).await
            }
        })
        .await
        .context("local request timed out")?
    }
}

async fn exchange(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    request: Request<Full<Bytes>>,
) -> Result<Response<Full<Bytes>>> {
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    let (response, ()) = tokio::try_join!(
        async {
            let (mut head, body) = sender.send_request(request).await?.into_parts();
            let body = body.collect().await?.to_bytes();
            head.headers.remove(header::TRANSFER_ENCODING);
            Ok::<_, hyper::Error>(Response::from_parts(head, Full::new(body)))
        },
        connection,
    )?;
    Ok(response)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Publisher,
    Serving,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub role: Role,
    pub operation: String,
    pub write: bool,
    pub status: Option<u16>,
    pub response_bytes: usize,
}

struct Fault {
    applied: Option<mpsc::Sender<u16>>,
    pending: watch::Sender<()>,
}

struct Held {
    remaining: usize,
    entered: mpsc::Sender<()>,
    pending: watch::Sender<()>,
}

#[derive(Default)]
struct Audit {
    calls: Vec<Call>,
    fault: Option<Fault>,
    held: Option<Held>,
}

pub struct AuditProxy {
    pub endpoint: Endpoint,
    state: Arc<Mutex<Audit>>,
    listener: JoinHandle<()>,
}

impl AuditProxy {
    pub fn start(
        rt: &Runtime,
        target: Endpoint,
        classify: impl Fn(&Request<Incoming>) -> (Role, String, bool) + Send + Sync + 'static,
    ) -> Result<Self> {
        let state = Arc::new(Mutex::new(Audit::default()));
        let audit = state.clone();
        let (endpoint, listener) = serve(rt, move |request| {
            let (role, operation, write) = classify(&request);
            let audit = audit.clone();
            let target = target.clone();
            async move {
                let (index, held, fault) = {
                    let mut audit = audit.lock().unwrap();
                    let index = audit.calls.len();
                    audit.calls.push(Call {
                        role,
                        operation,
                        write,
                        status: None,
                        response_bytes: 0,
                    });
                    let held = audit.held.as_mut().and_then(|held| {
                        if role != Role::Serving || write || held.remaining == 0 {
                            return None;
                        }
                        held.remaining -= 1;
                        if held.remaining == 0 {
                            let _ = held.entered.send(());
                        }
                        Some(held.pending.subscribe())
                    });
                    let fault = if write {
                        audit.fault.as_mut().and_then(|fault| {
                            Some((fault.applied.take()?, fault.pending.subscribe()))
                        })
                    } else {
                        None
                    };
                    (index, held, fault)
                };
                if let Some(mut held) = held {
                    // Never forward saturated reads; keep the response pending until
                    // the client hits its deadline and the test releases this gate.
                    let _ = held.changed().await;
                    return Err(io::Error::other("held read closed").into());
                }
                let (mut head, body) = request.into_parts();
                head.uri = head
                    .uri
                    .path_and_query()
                    .context("no request path")?
                    .as_str()
                    .parse()?;
                let body = body.collect().await?.to_bytes();
                let response = target
                    .exchange(Request::from_parts(head, Full::new(body)))
                    .await?;
                let status = response.status().as_u16();
                {
                    let call = &mut audit.lock().unwrap().calls[index];
                    call.status = Some(status);
                    call.response_bytes = response.body().size_hint().exact().unwrap() as usize;
                }
                if let Some((applied, mut pending)) = fault {
                    // Record completion only after consuming the entire backend reply.
                    let _ = applied.send(status);
                    let _ = pending.changed().await;
                    return Err(io::Error::other("withheld write closed").into());
                }
                Ok(response)
            }
        })?;
        Ok(Self {
            endpoint,
            state,
            listener,
        })
    }

    pub fn calls(&self) -> Vec<Call> {
        self.state.lock().unwrap().calls.clone()
    }

    pub fn len(&self) -> usize {
        self.state.lock().unwrap().calls.len()
    }

    pub fn arm(&self) -> mpsc::Receiver<u16> {
        let (applied, receiver) = mpsc::channel();
        self.state.lock().unwrap().fault = Some(Fault {
            applied: Some(applied),
            pending: watch::channel(()).0,
        });
        receiver
    }

    pub fn disarm(&self) {
        self.state.lock().unwrap().fault = None;
    }

    pub fn hold(&self, remaining: usize) -> mpsc::Receiver<()> {
        let (entered, receiver) = mpsc::channel();
        self.state.lock().unwrap().held = Some(Held {
            remaining,
            entered,
            pending: watch::channel(()).0,
        });
        receiver
    }

    pub fn release_holds(&self) {
        self.state.lock().unwrap().held = None;
    }
}

impl Drop for AuditProxy {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

pub fn operation(request: &Request<Incoming>) -> String {
    request
        .headers()
        .get("x-amz-target")
        .and_then(|header| header.to_str().ok())
        .and_then(|target| target.rsplit('.').next())
        .unwrap_or("unknown")
        .to_owned()
}

fn serve<F>(
    rt: &Runtime,
    handler: impl Fn(Request<Incoming>) -> F + Send + Sync + 'static,
) -> Result<(Endpoint, JoinHandle<()>)>
where
    F: Future<Output = Result<Response<Full<Bytes>>>> + Send + 'static,
{
    let listener = rt.block_on(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))?;
    let endpoint = Endpoint::http(&format!("http://{}", listener.local_addr()?))?;
    let handler = Arc::new(handler);
    let task = rt.spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break; };
                    let handler = handler.clone();
                    connections.spawn(async move {
                        let _ = http1::Builder::new()
                            .keep_alive(false)
                            .serve_connection(TokioIo::new(stream), hyper::service::service_fn(move |request| handler(request)))
                            .await;
                    });
                }
                _ = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    });
    Ok((endpoint, task))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        sync::atomic::{AtomicUsize, Ordering},
    };

    fn classify(request: &Request<Incoming>) -> (Role, String, bool) {
        let operation = operation(request);
        let write = operation == "PutItem";
        (Role::Publisher, operation, write)
    }

    #[test]
    fn audit_forwards_each_call_once_and_records_operation_without_reader_ips_or_credentials() {
        let rt = Runtime::new().unwrap();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let capture = bodies.clone();
        let (target, _task) = serve(&rt, move |request| {
            let capture = capture.clone();
            async move {
                assert_eq!(request.headers()[header::AUTHORIZATION], "Bearer secret");
                assert_eq!(request.headers()["forwarded"], "for=192.0.2.0");
                let body = request.into_body().collect().await?.to_bytes();
                capture.lock().unwrap().push(body);
                Ok(Response::new(Full::new(Bytes::from_static(
                    br#"{"Item":null}"#,
                ))))
            }
        })
        .unwrap();
        let proxy = AuditProxy::start(&rt, target, classify).unwrap();
        let payload = Bytes::from_static(br#"{"key":"synthetic"}"#);
        let (status, body) = proxy
            .endpoint
            .request(
                &rt,
                "POST",
                "/",
                &[
                    ("x-amz-target", "DynamoDB_20120810.GetItem"),
                    ("authorization", "Bearer secret"),
                    ("forwarded", "for=192.0.2.0"),
                ],
                payload.clone(),
            )
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, br#"{"Item":null}"#.as_slice());
        assert_eq!(*bodies.lock().unwrap(), [payload]);
        assert_eq!(
            proxy.calls(),
            [Call {
                role: Role::Publisher,
                operation: "GetItem".into(),
                write: false,
                status: Some(200),
                response_bytes: 13
            }]
        );
    }

    #[test]
    fn uncertain_write_fault_observes_backend_completion_withholds_acknowledgement_and_never_retries()
     {
        let rt = Runtime::new().unwrap();
        let applied = Arc::new(AtomicUsize::new(0));
        let counter = applied.clone();
        let (target, _task) = serve(&rt, move |request| {
            let counter = counter.clone();
            async move {
                request.into_body().collect().await?;
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(Response::new(Full::new(Bytes::from_static(b"{}"))))
            }
        })
        .unwrap();
        let proxy = AuditProxy::start(&rt, target, classify).unwrap();
        let ack = proxy.arm();
        let mut uploader = std::net::TcpStream::connect(proxy.endpoint.address()).unwrap();
        uploader
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        uploader.write_all(b"POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nx-amz-target: DynamoDB_20120810.PutItem\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n").unwrap();
        assert_eq!(ack.recv_timeout(Duration::from_secs(5)).unwrap(), 200);
        assert_eq!(applied.load(Ordering::SeqCst), 1);
        let error = uploader.read(&mut [0]).unwrap_err();
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ),
            "{error}"
        );
        drop(uploader);
        proxy.disarm();
        let (status, _) = proxy
            .endpoint
            .request(
                &rt,
                "POST",
                "/",
                &[("x-amz-target", "DynamoDB_20120810.GetItem")],
                Bytes::from_static(b"{}"),
            )
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(
            applied.load(Ordering::SeqCst),
            2,
            "one call per explicit request; fault does not replay"
        );
    }
}
