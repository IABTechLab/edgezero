//! Loopback TLS termination for stock celld, which serves plain HTTP.
#![allow(dead_code, reason = "each proof uses the part it needs")]
#![allow(
    clippy::arbitrary_source_item_ordering,
    reason = "group the relay, fixture identity and tests by purpose"
)]
#![allow(
    clippy::disallowed_methods,
    reason = "test-only OpenSSL command uses inherited diagnostics"
)]

use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _};
use rustls::{ClientConfig, RootCertStore, ServerConfig, crypto::aws_lc_rs};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener as AsyncListener, TcpStream};
use tokio::runtime::Builder;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;

/// A local TLS proxy that operates independently of the caller's runtime.
pub struct TlsProxy {
    address: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl TlsProxy {
    /// Bind synchronously so clients can connect as soon as this returns.
    pub fn start(
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        target: SocketAddr,
    ) -> Self {
        assert!(target.ip().is_loopback(), "test-only loopback forwarding");
        let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("TLS protocols")
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .expect("TLS fixture identity");
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("TLS proxy loopback bind");
        let address = listener.local_addr().expect("TLS proxy address");
        listener
            .set_nonblocking(true)
            .expect("TLS proxy nonblocking");
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("TLS proxy runtime");
        let (stop, stopped) = oneshot::channel();
        let worker = thread::spawn(move || {
            runtime.block_on(async {
                let async_listener = AsyncListener::from_std(listener).expect("TLS proxy listener");
                serve(async_listener, acceptor, target, stopped).await;
            });
        });
        Self {
            address,
            stop: Some(stop),
            worker: Some(worker),
        }
    }

    /// The actual endpoint, with an ephemeral port allocated by the OS.
    pub fn address(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for TlsProxy {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _sent = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _finished = worker.join();
        }
    }
}

async fn serve(
    listener: AsyncListener,
    acceptor: TlsAcceptor,
    target: SocketAddr,
    mut stopped: oneshot::Receiver<()>,
) {
    let mut relays = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = &mut stopped => break,
            _ = relays.join_next(), if !relays.is_empty() => {},
            accepted = listener.accept() => {
                let (socket, _) = accepted.expect("TLS proxy accept");
                let handshake = acceptor.clone();
                relays.spawn(async move {
                    // Reject failed/abandoned handshakes before contacting celld.
                    let Ok(Ok(mut client)) = timeout(Duration::from_secs(5), handshake.accept(socket)).await else { return };
                    let Ok(Ok(mut upstream)) = timeout(Duration::from_secs(5), TcpStream::connect(target)).await else { return };
                    let _relayed = copy_bidirectional(&mut client, &mut upstream).await;
                });
            },
        }
    }
    drop(listener);
    relays.shutdown().await;
}

/// Generate a fresh self-signed IP SAN leaf, trusted only by the fixture client.
pub fn certificate(dir: &Path, common_name: &str) -> (PathBuf, PathBuf) {
    let cert = dir.join("cert.pem");
    let key = dir.join("key.pem");
    let status = Command::new("openssl")
        .args([
            "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj",
        ])
        .arg(format!("/CN={common_name}"))
        .args([
            "-addext",
            "subjectAltName=IP:127.0.0.1",
            "-addext",
            "basicConstraints=critical,CA:FALSE",
            "-addext",
            "extendedKeyUsage=serverAuth",
            "-keyout",
        ])
        .arg(&key)
        .arg("-out")
        .arg(&cert)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("explicit OpenSSL prerequisite");
    assert!(
        status.success(),
        "OpenSSL certificate generation failed: {status}"
    );
    (cert, key)
}

/// Load the file identities generated by the fixture's OpenSSL command.
pub fn pem_identity(
    cert: &Path,
    key: &Path,
) -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
    let chain = CertificateDer::pem_file_iter(cert)
        .expect("TLS certificate PEM file")
        .collect::<Result<Vec<_>, _>>()
        .expect("TLS certificate chain");
    let private_key = PrivateKeyDer::from_pem_file(key).expect("TLS private key PEM file");
    (chain, private_key)
}

/// Configure a fixture client that trusts only the supplied test root.
pub fn client_config(root: CertificateDer<'static>) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(root).expect("fixture trust root");
    Arc::new(
        ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("TLS protocols")
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::{PrivatePkcs8KeyDer, ServerName};
    use std::io::ErrorKind;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio_rustls::TlsConnector;

    const CA: &[u8] = include_bytes!("../../../edgezero-store-celld/src/fixtures/tls-ca.der");
    const LEAF: &[u8] = include_bytes!("../../../edgezero-store-celld/src/fixtures/tls-valid.der");
    const KEY: &[u8] = include_bytes!("../../../edgezero-store-celld/src/fixtures/tls-key.der");
    const WAIT: Duration = Duration::from_secs(3);

    fn proxy(listener: &AsyncListener) -> TlsProxy {
        TlsProxy::start(
            vec![CertificateDer::from(LEAF.to_vec())],
            PrivatePkcs8KeyDer::from(KEY.to_vec()).into(),
            listener.local_addr().unwrap(),
        )
    }

    #[tokio::test]
    async fn relays_both_directions_and_forwards_eof() {
        timeout(WAIT, async {
            let backend = AsyncListener::bind("127.0.0.1:0").await.unwrap();
            let proxy = proxy(&backend);
            let socket = TcpStream::connect(proxy.address()).await.unwrap();
            let mut client = TlsConnector::from(client_config(CertificateDer::from(CA.to_vec())))
                .connect(ServerName::from(Ipv4Addr::LOCALHOST), socket)
                .await
                .unwrap();
            let (mut upstream, _) = backend.accept().await.unwrap();
            client.write_all(b"request").await.unwrap();
            client.shutdown().await.unwrap();
            let mut request = Vec::new();
            upstream.read_to_end(&mut request).await.unwrap();
            assert_eq!(request, b"request");
            upstream.write_all(b"reply").await.unwrap();
            upstream.shutdown().await.unwrap();
            let mut reply = Vec::new();
            client.read_to_end(&mut reply).await.unwrap();
            assert_eq!(reply, b"reply");
        })
        .await
        .expect("bounded relay and EOF");
    }

    #[tokio::test]
    async fn rejects_failed_handshake_without_contacting_upstream() {
        timeout(WAIT, async {
            let backend = AsyncListener::bind("127.0.0.1:0").await.unwrap();
            let proxy = proxy(&backend);
            let socket = TcpStream::connect(proxy.address()).await.unwrap();
            let invalid = TlsConnector::from(client_config(CertificateDer::from(CA.to_vec())))
                .connect(ServerName::try_from("wrong-name.invalid").unwrap(), socket)
                .await;
            assert!(
                invalid.is_err(),
                "the certificate does not authorize this name"
            );
            let _no_upstream = timeout(Duration::from_millis(100), backend.accept())
                .await
                .expect_err("failed handshake must not open an upstream connection");
        })
        .await
        .expect("bounded rejected handshake");
    }

    #[tokio::test]
    async fn dropping_proxy_closes_listener_and_an_active_relay() {
        timeout(WAIT, async {
            let backend = AsyncListener::bind("127.0.0.1:0").await.unwrap();
            let proxy = proxy(&backend);
            let address = proxy.address();
            let socket = TcpStream::connect(address).await.unwrap();
            let _client = TlsConnector::from(client_config(CertificateDer::from(CA.to_vec())))
                .connect(ServerName::from(Ipv4Addr::LOCALHOST), socket)
                .await
                .unwrap();
            let (mut upstream, _) = backend.accept().await.unwrap();
            drop(proxy);
            assert_eq!(
                TcpStream::connect(address).await.unwrap_err().kind(),
                ErrorKind::ConnectionRefused
            );
            assert_eq!(upstream.read(&mut [0]).await.unwrap(), 0);
        })
        .await
        .expect("bounded listener and relay shutdown");
    }
}
