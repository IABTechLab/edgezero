use super::*;
use crate::outbound::AxumOutboundClient;
use crate::outbound_executor::AxumOutboundExecutor;
use edgezero_core::manifest::ManifestLoader;
use edgezero_core::outbound::{
    ClientIdentityPolicy, HttpClient, OutboundCollectedSlot, OutboundFollowFailure,
    OutboundRedirectAction, OutboundRedirectLimit, OutboundRequest,
};
use edgezero_core::time::Deadline;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::crypto::aws_lc_rs::default_provider;
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig};
use std::env::current_exe;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::process::Command;
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;

fn policy(hosts: &str) -> Arc<ClientIdentityPolicy> {
    let manifest = ManifestLoader::load_from_str(&format!(
        r#"
[capabilities.outbound]
hosts = ["{hosts}"]
[capabilities.outbound.client-identities.one]
[capabilities.outbound.client-identities.two]
"#
    ));
    Arc::new(ClientIdentityPolicy::from_manifest(manifest.manifest()))
}

fn request(url: &str, name: &str) -> OutboundRequest {
    OutboundRequest::get(url)
        .unwrap()
        .client_identity(ClientIdentityName::new(name).unwrap())
}

fn issue(root: &Path, name: &str, hosts: &str, issuer: &CertifiedIssuer<'_, KeyPair>) -> Vec<u8> {
    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::default()
        .signed_by(&key, issuer)
        .unwrap();
    fs::write(root.join(format!("{name}.hosts")), hosts).unwrap();
    fs::write(root.join(format!("{name}.certificate")), certificate.pem()).unwrap();
    fs::write(
        root.join(format!("{name}.private-key")),
        key.serialize_pem(),
    )
    .unwrap();
    certificate.der().to_vec()
}

fn server(issuer: &CertifiedIssuer<'_, KeyPair>) -> TlsAcceptor {
    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::new(vec!["127.0.0.1".to_owned()])
        .unwrap()
        .signed_by(&key, issuer)
        .unwrap();
    let provider = Arc::new(default_provider());
    let mut roots = RootCertStore::empty();
    roots.add(issuer.der().clone()).unwrap();
    let verifier =
        WebPkiClientVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
            .build()
            .unwrap();
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![certificate.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

async fn serve(listener: &TcpListener, tls: &TlsAcceptor, expected: &[u8], redirect: Option<&str>) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut conn = BufReader::new(tls.accept(socket).await.unwrap());
    assert_eq!(
        conn.get_ref()
            .get_ref()
            .1
            .peer_certificates()
            .unwrap()
            .first()
            .unwrap()
            .as_ref(),
        expected
    );
    let mut line = String::new();
    loop {
        line.clear();
        assert_ne!(conn.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
    }
    let status = redirect.map_or_else(
        || "200 OK".to_owned(),
        |url| format!("302 Found\r\nLocation: {url}"),
    );
    let response = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    conn.get_mut().write_all(response.as_bytes()).await.unwrap();
    conn.get_mut().shutdown().await.unwrap();
}

#[tokio::test]
async fn client_identity_dispatch() {
    timeout(Duration::from_secs(15), dispatch()).await.unwrap();
}

async fn dispatch() {
    let mut params = CertificateParams::default();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let issuer = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
    let ca = reqwest::Certificate::from_der(issuer.der()).unwrap();
    let tls = server(&issuer);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("https://{}", listener.local_addr().unwrap());
    let denied = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other = format!("https://{}", denied.local_addr().unwrap());
    let dir = tempdir().unwrap();
    let first = issue(dir.path(), "one", &origin, &issuer);
    let second = issue(dir.path(), "two", &origin, &issuer);
    let mut executor = AxumOutboundExecutor::new();
    let handle = executor.handle();
    let make_client = || {
        let mut native = AxumOutboundClient::try_new(handle.clone())
            .unwrap()
            .with_client_identity_dir(dir.path())
            .unwrap();
        native.client = Arc::new(
            reqwest::Client::builder()
                .no_proxy()
                .tls_certs_only([ca.clone()])
                .build()
                .unwrap(),
        );
        native.identities.as_mut().unwrap().test_ca = Some(ca.clone());
        HttpClient::with_client(native).with_client_identity_policy(policy("https://*:*"))
    };
    let client = make_client();
    for (name, expected) in [("one", &first), ("two", &second)] {
        let (result, ()) = tokio::join!(
            client.send(request(&origin, name)),
            serve(&listener, &tls, expected, None)
        );
        result.unwrap();
    }
    check_plain(&client, &origin, &tls, &listener).await;
    let limit = OutboundRedirectLimit::new(3).unwrap();
    let (allowed, ()) = tokio::join!(
        client.follow(request(&origin, "one"), limit, |_| Ok::<_, ()>(
            OutboundRedirectAction::FollowPrepared
        )),
        async {
            serve(&listener, &tls, &first, Some("/end")).await;
            serve(&listener, &tls, &first, None).await;
        }
    );
    assert_eq!(allowed.unwrap().redirects_followed(), 1);
    let replacement = issue(dir.path(), "one", &other, &issuer);

    let (followed, ()) = tokio::join!(
        client.follow(request(&origin, "one"), limit, |_| Ok::<_, ()>(
            OutboundRedirectAction::FollowPrepared
        )),
        serve(&listener, &tls, &first, Some(&other))
    );
    assert!(
        matches!(followed, Err(OutboundFollowFailure::Hop {index:1,error}) if matches!(error.client_identity_error(),Some(ClientIdentityError::HostNotAllowed {redirect:true,..})))
    );
    let restricted = client
        .clone()
        .with_client_identity_policy(policy("https://other.example"));
    let invalid = restricted.send(request(&origin, "one")).await.unwrap_err();
    assert_eq!(
        invalid.client_identity_error(),
        Some(&ClientIdentityError::MaterialInvalid {
            which: ClientIdentityMaterial::Hosts
        })
    );
    assert!(matches!(
        client
            .send(request(&origin, "one").require_public_destination())
            .await,
        Err(EdgeError::OutboundDestinationRefused)
    ));
    let (batch, ()) = tokio::join!(
        executor.run_until(client.send_all_until(
            vec![request(&other, "one"), request(&origin, "two")],
            Deadline::after(Duration::from_secs(5))
        )),
        serve(&listener, &tls, &second, None)
    );
    let (slots, _) = batch.unwrap().into_parts();
    check_batch(&slots);
    for socket in [&listener, &denied] {
        timeout(Duration::from_millis(50), socket.accept())
            .await
            .expect_err("no connection");
    }
    let restarted = make_client();
    let (result, ()) = tokio::join!(
        restarted.send(request(&other, "one")),
        serve(&denied, &tls, &replacement, None)
    );
    result.unwrap();
}

async fn check_plain(client: &HttpClient, origin: &str, tls: &TlsAcceptor, listener: &TcpListener) {
    let (plain, failure) =
        tokio::join!(client.send(OutboundRequest::get(origin).unwrap()), async {
            tls.accept(listener.accept().await.unwrap().0)
                .await
                .unwrap_err()
        });
    plain.expect_err("no certificate");
    assert!(
        failure.to_string().contains("peer sent no certificates"),
        "{failure}"
    );
}

#[tokio::test]
async fn client_identity_material_errors_precede_connections() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("https://{}", listener.local_addr().unwrap());
    let dir = tempdir().unwrap();
    let issuer =
        CertifiedIssuer::self_signed(CertificateParams::default(), KeyPair::generate().unwrap())
            .unwrap();
    let owner = AxumOutboundExecutor::new();
    let send = || {
        let native = AxumOutboundClient::try_new(owner.handle())
            .unwrap()
            .with_client_identity_dir(dir.path())
            .unwrap();
        HttpClient::with_client(native)
            .with_client_identity_policy(policy("https://*:*"))
            .send(request(&origin, "one"))
    };
    for (suffix, which, limit) in [
        (
            "hosts",
            ClientIdentityMaterial::Hosts,
            ClientIdentityHosts::MAX_BYTES,
        ),
        (
            "certificate",
            ClientIdentityMaterial::Certificate,
            MAX_PEM_BYTES,
        ),
        ("private-key", ClientIdentityMaterial::Key, MAX_PEM_BYTES),
    ] {
        issue(dir.path(), "one", &origin, &issuer);
        let file = dir.path().join(format!("one.{suffix}"));
        fs::remove_file(&file).unwrap();
        assert_eq!(
            send().await.unwrap_err().client_identity_error(),
            Some(&ClientIdentityError::MaterialMissing { which })
        );
        for value in [
            "sensitive-placeholder".to_owned(),
            "x".repeat(limit.saturating_add(1)),
        ] {
            fs::write(&file, value).unwrap();
            let error = send().await.unwrap_err();
            assert_eq!(
                error.client_identity_error(),
                Some(&ClientIdentityError::MaterialInvalid { which })
            );
            assert!(!format!("{error} {error:?}").contains("sensitive-placeholder"));
        }
    }
    issue(dir.path(), "one", &origin, &issuer);
    let cert = dir.path().join("one.certificate");
    let pem = fs::read_to_string(&cert).unwrap();
    fs::write(
        &cert,
        format!("{pem}-----BEGIN CERTIFICATE-----\nYWJj\n-----END CERTIFICATE-----\n"),
    )
    .unwrap();
    assert_eq!(
        send().await.unwrap_err().client_identity_error(),
        Some(&ClientIdentityError::MaterialInvalid {
            which: ClientIdentityMaterial::Certificate
        })
    );
    fs::write(cert, pem).unwrap();
    let key = dir.path().join("one.private-key");
    fs::write(&key, fs::read_to_string(&key).unwrap().repeat(2)).unwrap();
    assert_eq!(
        send().await.unwrap_err().client_identity_error(),
        Some(&ClientIdentityError::MaterialInvalid {
            which: ClientIdentityMaterial::Key
        })
    );
    fs::write(
        dir.path().join("one.private-key"),
        KeyPair::generate().unwrap().serialize_pem(),
    )
    .unwrap();
    assert_eq!(
        send().await.unwrap_err().client_identity_error(),
        Some(&ClientIdentityError::MaterialInvalid {
            which: ClientIdentityMaterial::Key
        })
    );
    timeout(Duration::from_millis(50), listener.accept())
        .await
        .expect_err("no connection");
}

#[cfg(unix)]
#[tokio::test]
async fn client_identity_retries_only_transient_file_errors() {
    let dir = tempdir().unwrap();
    let issuer =
        CertifiedIssuer::self_signed(CertificateParams::default(), KeyPair::generate().unwrap())
            .unwrap();
    let owner = AxumOutboundExecutor::new();
    let make_client = || {
        let mut native = AxumOutboundClient::try_new(owner.handle())
            .unwrap()
            .with_client_identity_dir(dir.path())
            .unwrap();
        native.identities.as_mut().unwrap().test_ca =
            Some(reqwest::Certificate::from_der(issuer.der()).unwrap());
        HttpClient::with_client(native).with_client_identity_policy(policy("https://*:*"))
    };
    for (suffix, which) in [
        ("hosts", ClientIdentityMaterial::Hosts),
        ("certificate", ClientIdentityMaterial::Certificate),
        ("private-key", ClientIdentityMaterial::Key),
    ] {
        for transient in [true, false] {
            issue(dir.path(), "one", "https://listed.example", &issuer);
            let file = dir.path().join(format!("one.{suffix}"));
            let contents = fs::read(&file).unwrap();
            fs::remove_file(&file).unwrap();
            if transient {
                // A symlink loop fails to open even as root, without reading as absent.
                symlink(&file, &file).unwrap();
            }
            let client = make_client();
            let missing = ClientIdentityError::MaterialMissing { which };
            let send = || client.send(request("https://127.0.0.1:9", "one"));
            assert_eq!(
                send().await.unwrap_err().client_identity_error(),
                Some(&missing)
            );
            if transient {
                fs::remove_file(&file).unwrap();
            }
            fs::write(&file, contents).unwrap();
            let error = send().await.unwrap_err();
            let reason = error.client_identity_error().unwrap();
            if transient {
                // The host check runs only once the binding has loaded.
                assert!(
                    matches!(reason, ClientIdentityError::HostNotAllowed { .. }),
                    "{suffix}: {reason}"
                );
            } else {
                assert_eq!(reason, &missing);
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn client_identity_load_outlives_its_request() {
    let dir = tempdir().unwrap();
    let issuer =
        CertifiedIssuer::self_signed(CertificateParams::default(), KeyPair::generate().unwrap())
            .unwrap();
    let owner = AxumOutboundExecutor::new();
    let name = ClientIdentityName::new("one").unwrap();
    let certificate = dir.path().join("one.certificate");
    for host_failure in [false, true] {
        issue(dir.path(), "one", "https://listed.example", &issuer);
        let contents = fs::read(&certificate).unwrap();
        if host_failure {
            fs::remove_file(&certificate).unwrap();
            symlink(&certificate, &certificate).unwrap();
        }
        let mut native = AxumOutboundClient::try_new(owner.handle())
            .unwrap()
            .with_client_identity_dir(dir.path())
            .unwrap();
        let bindings = native.identities.as_mut().unwrap();
        bindings.test_ca = Some(reqwest::Certificate::from_der(issuer.der()).unwrap());
        let loads = Arc::clone(&bindings.loads);
        let client =
            HttpClient::with_client(native).with_client_identity_policy(policy("https://*:*"));
        let send = || client.send(request("https://127.0.0.1:9", "one"));

        // One poll starts the load, then the request is dropped as at its deadline.
        drop(send().now_or_never());
        let started = loads.lock().unwrap().get(&name).cloned().unwrap();
        assert_eq!(started.await.is_err(), host_failure);

        fs::remove_file(&certificate).unwrap();
        if host_failure {
            // The abandoned failure must not be this request's answer.
            fs::write(&certificate, contents).unwrap();
        }
        let error = send().await.unwrap_err();
        assert!(
            matches!(
                error.client_identity_error(),
                Some(ClientIdentityError::HostNotAllowed { .. })
            ),
            "host_failure={host_failure}: {error}"
        );
    }
}

#[test]
fn client_identity_ignores_environment_proxies() {
    // reqwest reads proxies from the process environment, so dispatch runs in a child.
    let output = Command::new(current_exe().unwrap())
        .args([
            "--exact",
            "outbound::client_identity::tests::client_identity_dispatch",
        ])
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .env("https_proxy", "http://127.0.0.1:9")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}"
    );
}

#[tokio::test]
async fn client_identity_public_destination_filters_resolved_addresses() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!(
        "https://localhost:{}",
        listener.local_addr().unwrap().port()
    );
    let dir = tempdir().unwrap();
    let issuer =
        CertifiedIssuer::self_signed(CertificateParams::default(), KeyPair::generate().unwrap())
            .unwrap();
    issue(dir.path(), "one", &origin, &issuer);
    let owner = AxumOutboundExecutor::new();
    let native = AxumOutboundClient::try_new(owner.handle())
        .unwrap()
        .with_client_identity_dir(dir.path())
        .unwrap();
    let client = HttpClient::with_client(native).with_client_identity_policy(policy("https://*:*"));
    let result = timeout(
        Duration::from_secs(10),
        client.send(request(&origin, "one").require_public_destination()),
    )
    .await
    .expect("refused before the handshake");
    assert!(
        matches!(result, Err(EdgeError::OutboundDestinationRefused)),
        "hostname resolving to loopback must be refused"
    );
    timeout(Duration::from_millis(50), listener.accept())
        .await
        .expect_err("no connection");
}

fn check_batch(slots: &[OutboundCollectedSlot]) {
    let [
        OutboundCollectedSlot::Resolved(bad),
        OutboundCollectedSlot::Resolved(good),
    ] = slots
    else {
        panic!("both batch slots must resolve");
    };
    assert!(matches!(
        bad.outcome.as_ref().unwrap_err().client_identity_error(),
        Some(ClientIdentityError::HostNotAllowed {
            redirect: false,
            ..
        })
    ));
    good.outcome.as_ref().expect("listed sibling");
}

#[tokio::test]
async fn client_identity_unconfigured_and_incompatible_options() {
    use edgezero_core::http::HeaderValue;
    use edgezero_core::outbound::{OutboundCachePolicy, OutboundImageOptimizerOptions};
    let owner = AxumOutboundExecutor::new();
    let client = HttpClient::with_client(AxumOutboundClient::try_new(owner.handle()).unwrap())
        .with_client_identity_policy(policy("https://*:*"));
    let get = || request("https://127.0.0.1:9", "one");
    assert_eq!(
        client
            .send(get())
            .await
            .unwrap_err()
            .client_identity_error(),
        Some(&ClientIdentityError::MaterialMissing {
            which: ClientIdentityMaterial::Store
        })
    );
    for incompatible in [
        get().cache_policy(OutboundCachePolicy::PlatformDefaultWithSurrogateKey(
            HeaderValue::from_static("test"),
        )),
        get().image_optimizer(OutboundImageOptimizerOptions::new()),
    ] {
        assert_eq!(
            client
                .send(incompatible)
                .await
                .unwrap_err()
                .client_identity_error(),
            Some(&ClientIdentityError::Unsupported { adapter: "axum" })
        );
    }
}
