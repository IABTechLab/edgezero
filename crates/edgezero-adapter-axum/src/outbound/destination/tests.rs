use super::{PublicResolver, transport};
use crate::outbound::{AxumOutboundClient, native_time};
use crate::outbound_executor::AxumOutboundExecutor;
use edgezero_core::http::{HeaderMap, HeaderValue, StatusCode};
use edgezero_core::{
    BadGatewayReason, EdgeError, HttpClient, MonotonicClock, OutboundBatch,
    OutboundDispatchRequest, OutboundExchangeOwner, OutboundFollowFailure, OutboundFuture,
    OutboundHead, OutboundHeaderFidelity, OutboundHeaderInput, OutboundHttpClient, OutboundPending,
    OutboundPreparedBatch, OutboundProgressRuntime, OutboundRedirectAction, OutboundRedirectLimit,
    OutboundRequest, OutboundSendMode, OutboundTime,
};
use futures::executor::block_on;
use futures::stream;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::env;
use std::future::{pending, ready};
use std::io;
use std::net::SocketAddr;
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;
use tokio::task::spawn_blocking;
use tokio::time::timeout;
use tower::{layer::layer_fn, service_fn};

const PROXY_LITERAL_CONTROLS: [&str; 2] = ["http://169.254.169.254/", "http://100.64.0.1/"];
const WITNESS_TIMEOUT: Duration = Duration::from_secs(3);
const PROXY_CASE: &str = "EDGEZERO_PUBLIC_DESTINATION_PROXY_CASE";

#[derive(Clone)]
struct Addresses(Vec<SocketAddr>);

impl Resolve for Addresses {
    fn resolve(&self, name: Name) -> Resolving {
        assert_eq!(name.as_str(), "origin.test");
        let addresses: Addrs = Box::new(self.0.clone().into_iter());
        Box::pin(ready(Ok(addresses)))
    }
}

struct FailedResolution;

impl Resolve for FailedResolution {
    fn resolve(&self, _name: Name) -> Resolving {
        Box::pin(ready(Err(io::Error::other("fixture DNS failure").into())))
    }
}

struct PendingResolution;

impl Resolve for PendingResolution {
    fn resolve(&self, _name: Name) -> Resolving {
        Box::pin(pending())
    }
}

struct RedirectThenAxum {
    axum: AxumOutboundClient,
    location: HeaderValue,
}

impl OutboundHttpClient for RedirectThenAxum {
    fn begin(&self, request: OutboundDispatchRequest) -> Result<OutboundPending, EdgeError> {
        self.axum.begin(request)
    }

    fn dispatch_head(&self, request: OutboundDispatchRequest) -> OutboundFuture<OutboundHead> {
        if request.request().uri().host() == Some("redirect.test") {
            assert!(request.request().requires_public_destination());
            let (_, context) = request.into_parts();
            let mut headers = HeaderMap::new();
            headers.insert("location", self.location.clone());
            Box::pin(ready(OutboundHead::new(
                StatusCode::FOUND,
                OutboundHeaderInput::new(
                    "axum",
                    headers,
                    OutboundHeaderFidelity::AdapterVisibleFields,
                ),
                Box::pin(stream::empty()),
                context,
                OutboundExchangeOwner::new(|| {}),
            )))
        } else {
            self.axum.dispatch_head(request)
        }
    }

    fn progress(&self) -> Rc<dyn OutboundProgressRuntime> {
        self.axum.progress()
    }

    fn start_batch_until(&self, batch: OutboundPreparedBatch) -> OutboundBatch {
        self.axum.start_batch_until(batch)
    }

    fn time(&self) -> OutboundTime {
        self.axum.time()
    }

    fn validate_supported_options(
        &self,
        request: &OutboundRequest,
        mode: OutboundSendMode,
    ) -> Result<(), EdgeError> {
        self.axum.validate_supported_options(request, mode)
    }
}

fn request(url: &str) -> OutboundRequest {
    OutboundRequest::get(url)
        .expect("request")
        .timeout(WITNESS_TIMEOUT)
}

fn assert_refusal(error: &EdgeError) {
    assert!(matches!(error, EdgeError::OutboundDestinationRefused));
    assert_eq!(error.kind(), "outbound_destination_refused");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    assert_eq!(error.to_string(), "outbound destination refused");
    assert_eq!(format!("{error:?}"), "OutboundDestinationRefused");
}

fn with_resolver(executor: &AxumOutboundExecutor, resolver: impl Resolve + 'static) -> HttpClient {
    let client = AxumOutboundClient::try_new(executor.handle()).expect("client");
    with_filtered_transport(client, transport(resolver).expect("filtered transport"))
}

fn with_filtered_transport(client: AxumOutboundClient, filtered: reqwest::Client) -> HttpClient {
    client
        .public_client
        .set(Ok(filtered))
        .expect("fresh lazy transport");
    HttpClient::with_client(client)
}

async fn recording_response(listener: &TcpListener, response: &[u8]) -> String {
    let (socket, _) = listener.accept().await.expect("connection");
    let mut reader = BufReader::new(socket);
    let mut first_line = String::new();
    reader
        .read_line(&mut first_line)
        .await
        .expect("request line");
    let mut line = String::new();
    loop {
        let read = reader.read_line(&mut line).await.expect("header line");
        if read == 0 || line == "\r\n" {
            break;
        }
        line.clear();
    }
    reader
        .get_mut()
        .write_all(response)
        .await
        .expect("response");
    first_line
}

async fn assert_local_control(client: &HttpClient, listener: &TcpListener, host: &str) {
    let target = format!(
        "http://{host}:{}/private-path?private-query",
        listener.local_addr().expect("address").port()
    );
    let error = client
        .send(request(&target).require_public_destination())
        .await
        .expect_err("refused");
    assert_refusal(&error);
    assert_no_connection(listener).await;
    let (control, receipt) = tokio::join!(
        client.send(request(&target)),
        timeout(
            WITNESS_TIMEOUT,
            recording_response(
                listener,
                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
        )
    );
    assert_eq!(control.expect("unflagged request").status(), StatusCode::OK);
    assert_eq!(
        receipt.expect("recorded control"),
        "GET /private-path?private-query HTTP/1.1\r\n"
    );
}

async fn assert_no_connection(listener: &TcpListener) {
    timeout(Duration::from_millis(20), listener.accept())
        .await
        .expect_err("no connection queued");
}

#[test]
fn mixed_answers_keep_only_permitted_candidates_in_order() {
    let records: Vec<SocketAddr> = [
        "127.0.0.1:0",
        "[2001:db8::1]:0",
        "[::1]:0",
        "192.0.2.1:0",
        "[::ffff:127.0.0.1]:0",
    ]
    .map(|value| value.parse().expect("address"))
    .into();
    let allowed = block_on(
        PublicResolver(Addresses(records.clone())).resolve("origin.test".parse().expect("name")),
    )
    .expect("allowed candidates")
    .collect::<Vec<_>>();
    assert_eq!(allowed, [records[1], records[3]]);
}

#[tokio::test(flavor = "current_thread")]
async fn flagged_names_and_literals_are_refused_without_a_connection() {
    let executor = AxumOutboundExecutor::new();
    let loopback_transport = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("direct client");
    let native = AxumOutboundClient::with_transport_and_time(
        loopback_transport.into(),
        executor.handle(),
        native_time(MonotonicClock::default()),
    );
    let client = HttpClient::with_client(native.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let address = listener.local_addr().expect("address");

    for host in ["localhost", "127.0.0.1", "[::ffff:127.0.0.1]"] {
        assert_local_control(&client, &listener, host).await;
    }
    // Hosts without IPv6 loopback skip only this control; the mapped literal above and the
    // predicate tests still cover IPv6 refusals.
    if let Ok(ipv6_listener) = TcpListener::bind("[::1]:0").await {
        assert_local_control(&client, &ipv6_listener, "[::1]").await;
    }
    for host in ["169.254.169.254", "100.64.0.1"] {
        let target = format!(
            "http://{host}:{}/private-path?private-query",
            address.port()
        );
        let error = client
            .send(request(&target).require_public_destination())
            .await
            .expect_err("refused literal");
        assert_refusal(&error);
    }
    assert!(
        native.public_client.get().is_some(),
        "the clones share lazy state"
    );

    let answers = Addresses(vec![
        address,
        SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], address.port())),
    ]);
    let direct = reqwest::Client::builder()
        .no_proxy()
        .dns_resolver(answers.clone())
        .build()
        .expect("fixture client");
    let fixture = AxumOutboundClient::with_transport_and_time(
        direct.into(),
        executor.handle(),
        native_time(MonotonicClock::default()),
    );
    let dns_client =
        with_filtered_transport(fixture, transport(answers).expect("filtered transport"));
    assert_local_control(&dns_client, &listener, "origin.test").await;
}

#[tokio::test(flavor = "current_thread")]
async fn transport_failures_keep_their_existing_kinds() {
    let executor = AxumOutboundExecutor::new();
    let dns_error = with_resolver(&executor, FailedResolution)
        .send(request("http://origin.test/").require_public_destination())
        .await
        .expect_err("DNS failure");
    assert_eq!(dns_error.kind(), "bad_gateway");
    let timeout_error = with_resolver(&executor, PendingResolution)
        .send(
            request("http://origin.test/")
                .require_public_destination()
                .timeout(Duration::from_millis(25)),
        )
        .await
        .expect_err("DNS timeout");
    assert_eq!(timeout_error.kind(), "gateway_timeout");

    // Inject a connector failure so the opted-in request never needs a public socket.
    let filtered = reqwest::Client::builder()
        .no_proxy()
        .connector_layer(layer_fn(|_connector| {
            service_fn(|_target| {
                ready(Err(io::Error::from(io::ErrorKind::ConnectionRefused).into()))
            })
        }))
        .build()
        .expect("fixture connector");
    let native = AxumOutboundClient::try_new(executor.handle()).expect("client");
    let client = with_filtered_transport(native, filtered);
    let connect_error = client
        .send(request("http://origin.test/").require_public_destination())
        .await
        .expect_err("connect failure");
    assert!(matches!(
        connect_error,
        EdgeError::BadGateway {
            reason: BadGatewayReason::Unreachable,
            ..
        }
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn public_destination_ignores_environment_proxies() {
    for case in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("proxy listener");
        let address = listener.local_addr().expect("address");
        let result = spawn_blocking(move || {
            Command::new(env::current_exe().expect("test executable"))
                .args([
                    "--exact",
                    "outbound::destination::tests::proxy_request_child",
                    "--nocapture",
                ])
                .env_clear()
                .env(PROXY_CASE, case)
                .env(case, format!("http://{address}"))
                .output()
                .expect("proxy request child")
        });
        let response = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let first_line = timeout(WITNESS_TIMEOUT, recording_response(&listener, response))
            .await
            .expect("unflagged proxy control");
        if case == "HTTPS_PROXY" {
            assert_eq!(first_line, "CONNECT origin.test:443 HTTP/1.1\r\n");
        } else {
            assert_eq!(first_line, "GET http://origin.test/ HTTP/1.1\r\n");
        }
        if case == "HTTP_PROXY" {
            for target in PROXY_LITERAL_CONTROLS {
                let receipt = timeout(WITNESS_TIMEOUT, recording_response(&listener, response))
                    .await
                    .expect("unflagged literal proxy control");
                assert_eq!(receipt, format!("GET {target} HTTP/1.1\r\n"));
            }
        }
        let output = result.await.expect("child task");
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        assert_no_connection(&listener).await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn proxy_request_child() {
    let Ok(case) = env::var(PROXY_CASE) else {
        return;
    };
    let executor = AxumOutboundExecutor::new();
    let client = with_resolver(
        &executor,
        Addresses(vec!["127.0.0.1:0".parse().expect("address")]),
    );
    let target = if case == "HTTPS_PROXY" {
        "https://origin.test/"
    } else {
        "http://origin.test/"
    };
    let error = client
        .send(request(target).require_public_destination())
        .await
        .expect_err("refused before proxy");
    assert_refusal(&error);
    let control = client.send(request(target)).await;
    if case == "HTTPS_PROXY" {
        assert_eq!(
            control.expect_err("proxy closes tunnel").kind(),
            "bad_gateway"
        );
    } else {
        assert_eq!(control.expect("proxy response").status(), StatusCode::OK);
        if case == "HTTP_PROXY" {
            for literal in PROXY_LITERAL_CONTROLS {
                let response = client
                    .send(request(literal))
                    .await
                    .expect("literal proxy response");
                assert_eq!(response.status(), StatusCode::OK);
            }
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn prepared_redirect_into_refused_destination_uses_axum_policy() {
    let executor = AxumOutboundExecutor::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let location = format!(
        "http://{}/redirect-path?redirect-query",
        listener.local_addr().expect("address")
    );
    let client = HttpClient::with_client(RedirectThenAxum {
        axum: AxumOutboundClient::try_new(executor.handle()).expect("client"),
        location: location.parse().expect("location header"),
    });
    let result = client
        .follow(
            request("http://redirect.test/").require_public_destination(),
            OutboundRedirectLimit::new(1).expect("limit"),
            |_| Ok::<_, ()>(OutboundRedirectAction::FollowPrepared),
        )
        .await;
    match result {
        Err(OutboundFollowFailure::Hop { index, error }) => {
            assert_eq!(index, 1);
            assert_refusal(&error);
        }
        other => panic!("expected redirect refusal, got {other:?}"),
    }
    assert_no_connection(&listener).await;
}
