use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
#[cfg(test)]
use std::task::{Context, Poll};

use axum::body::Body as AxumBody;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Request, Response};
use edgezero_core::OutboundScopeOwner;
use edgezero_core::app::App;
use edgezero_core::config_store::ConfigStoreHandle;
use edgezero_core::error::EdgeError;
use edgezero_core::http::Method;
use edgezero_core::ingress::{
    IngressBeginOutcome, IngressDispatchOutcome, IngressFraming, IngressHeadAccounting,
    IngressHeadParts, validate_normalized_ingress_parts,
};
use edgezero_core::key_value_store::KvHandle;
use edgezero_core::outbound::HttpClient;
use edgezero_core::probe::{LifecyclePhase, LifecycleReader};
#[cfg(test)]
use edgezero_core::router::RouterService;
use edgezero_core::secret_store::SecretHandle;
use edgezero_core::store_registry::{
    BoundSecretStore, ConfigRegistry, ConfigStoreBinding, KvRegistry, SecretRegistry,
};
use edgezero_core::time::{MonotonicClock, MonotonicInstant};
use hyper::body::Incoming;
use hyper::service::Service as HyperService;
use tokio::sync::watch;
#[cfg(test)]
use tower::Service as TowerService;

#[cfg(test)]
use crate::connection::{ConnectionExit, serve_http1};
#[cfg(test)]
use crate::ingress_config::AxumIngressConfig;
use crate::outbound::{AxumOutboundClient, native_time};
use crate::outbound_executor::AxumOutboundExecutorHandle;
use crate::request::{HttpTransport, into_core_request_parts};
use crate::response::{AxumEgressBody, EgressConnection, prepare_egress_response};
use crate::run_options::JsonBodyLimit;

/// Private Hyper service error used only to close/reset an admission-aborted connection.
#[derive(Debug, thiserror::Error)]
#[error("ingress admission aborted")]
pub(crate) struct AxumIngressAbort;

/// Shared application state used to construct one private Hyper service per HTTP/1 connection.
#[derive(Clone)]
pub(crate) struct AxumServiceState {
    app: Arc<App>,
    config_registry: Option<ConfigRegistry>,
    config_store_handle: Option<ConfigStoreHandle>,
    executor: AxumOutboundExecutorHandle,
    json_body_limit: JsonBodyLimit,
    kv_handle: Option<KvHandle>,
    kv_registry: Option<KvRegistry>,
    outbound_client: Option<HttpClient>,
    phase: Option<watch::Receiver<LifecyclePhase>>,
    secret_handle: Option<SecretHandle>,
    secret_registry: Option<SecretRegistry>,
}

#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "constructor and store wiring methods remain grouped ahead of request dispatch"
)]
impl AxumServiceState {
    /// Creates a service that preserves all policies configured on `App`.
    #[must_use]
    #[inline]
    #[cfg(test)]
    pub fn from_app(app: App, executor: AxumOutboundExecutorHandle) -> Self {
        Self::from_app_with_client_factory(app, executor.clone(), |clock| {
            AxumOutboundClient::try_with_time(executor, native_time(clock))
                .ok()
                .map(HttpClient::with_client)
        })
    }

    fn from_app_with_client_factory(
        app: App,
        executor: AxumOutboundExecutorHandle,
        initialize: impl FnOnce(MonotonicClock) -> Option<HttpClient>,
    ) -> Self {
        let outbound_client = app
            .state::<HttpClient>()
            .cloned()
            .or_else(|| initialize(app.monotonic_clock()));
        Self {
            app: Arc::new(app),
            executor,
            config_registry: None,
            config_store_handle: None,
            json_body_limit: JsonBodyLimit::DEFAULT,
            kv_handle: None,
            kv_registry: None,
            outbound_client,
            phase: None,
            secret_handle: None,
            secret_registry: None,
        }
    }

    pub(crate) fn with_transport(
        app: App,
        transport: Arc<reqwest::Client>,
        executor: AxumOutboundExecutorHandle,
        json_body_limit: JsonBodyLimit,
    ) -> Self {
        let mut state = Self::from_app_with_client_factory(app, executor.clone(), |clock| {
            Some(HttpClient::with_client(
                AxumOutboundClient::with_transport_and_time(
                    transport,
                    executor,
                    native_time(clock),
                ),
            ))
        });
        state.json_body_limit = json_body_limit;
        state
    }

    #[must_use]
    #[inline]
    #[cfg(test)]
    pub fn new(router: RouterService, executor: AxumOutboundExecutorHandle) -> Self {
        Self::from_app(App::new(router), executor)
    }

    /// Attach an id-keyed config-store registry to this service.
    #[must_use]
    #[inline]
    pub fn with_config_registry(mut self, registry: ConfigRegistry) -> Self {
        self.config_registry = Some(registry);
        self
    }

    /// Attach a shared config store to this service.
    ///
    /// Single-handle setter; the dispatcher synthesises a one-id
    /// `ConfigRegistry` keyed under `"default"`. Handlers read it
    /// via `ctx.config_store_default()` or the `Config` extractor
    /// (the pre-rewrite `ctx.config_handle()` accessor is gone --
    /// see the runtime-store-API hard-cutoff in
    /// docs/guide/manifest-store-migration.md). New code that
    /// declares multiple ids should use [`Self::with_config_registry`]
    /// directly.
    #[must_use]
    #[inline]
    #[cfg(test)]
    pub fn with_config_store_handle(mut self, handle: ConfigStoreHandle) -> Self {
        self.config_store_handle = Some(handle);
        self
    }

    /// Attach a shared KV store to this service.
    ///
    /// Single-handle setter; the dispatcher synthesises a one-id
    /// `KvRegistry` keyed under `"default"`. Handlers read it via
    /// `ctx.kv_store_default()` or the `Kv` extractor (the
    /// pre-rewrite `ctx.kv_handle()` accessor is gone -- see the
    /// runtime-store-API hard-cutoff in
    /// docs/guide/manifest-store-migration.md). New code that
    /// declares multiple ids should use [`Self::with_kv_registry`]
    /// directly.
    #[must_use]
    #[inline]
    #[cfg(test)]
    pub fn with_kv_handle(mut self, handle: KvHandle) -> Self {
        self.kv_handle = Some(handle);
        self
    }

    /// Attach an id-keyed KV registry to this service.
    #[must_use]
    #[inline]
    pub fn with_kv_registry(mut self, registry: KvRegistry) -> Self {
        self.kv_registry = Some(registry);
        self
    }

    /// Attach a shared secret store to this service.
    ///
    /// Single-handle setter; the dispatcher synthesises a one-id
    /// `SecretRegistry` keyed under `"default"` (the handle is
    /// bound to the platform store name `"default"`). Handlers
    /// read it via `ctx.secret_store_default()` or the `Secrets`
    /// extractor (the pre-rewrite `ctx.secret_handle()` accessor
    /// is gone -- see the runtime-store-API hard-cutoff in
    /// docs/guide/manifest-store-migration.md). New code that
    /// declares multiple ids should use
    /// [`Self::with_secret_registry`] directly.
    #[must_use]
    #[inline]
    #[cfg(test)]
    pub fn with_secret_handle(mut self, handle: SecretHandle) -> Self {
        self.secret_handle = Some(handle);
        self
    }

    /// Attach an id-keyed secret-store registry to this service.
    #[must_use]
    #[inline]
    pub fn with_secret_registry(mut self, registry: SecretRegistry) -> Self {
        self.secret_registry = Some(registry);
        self
    }

    pub(crate) fn with_phase(mut self, phase: watch::Receiver<LifecyclePhase>) -> Self {
        self.phase = Some(phase);
        self
    }

    pub(crate) fn for_connection(
        &self,
        remote_addr: SocketAddr,
        connection: EgressConnection,
    ) -> AxumConnectionService {
        AxumConnectionService {
            connection,
            remote_addr,
            state: self.clone(),
        }
    }

    fn resolved_store_registries(
        &self,
    ) -> (
        Option<ConfigRegistry>,
        Option<KvRegistry>,
        Option<SecretRegistry>,
    ) {
        // Legacy single-handle constructors synthesize only the conventional
        // `default` registry entry; request extensions contain registries only.
        let config_registry = self.config_registry.clone().or_else(|| {
            self.config_store_handle.clone().map(|handle| {
                ConfigRegistry::single_id(
                    "default".to_owned(),
                    ConfigStoreBinding {
                        handle,
                        default_key: "default".to_owned(),
                    },
                )
            })
        });
        let kv_registry = self.kv_registry.clone().or_else(|| {
            self.kv_handle
                .clone()
                .map(|handle| KvRegistry::single_id("default".to_owned(), handle))
        });
        let secret_registry = self.secret_registry.clone().or_else(|| {
            self.secret_handle.clone().map(|handle| {
                SecretRegistry::single_id(
                    "default".to_owned(),
                    BoundSecretStore::new(handle, "default".to_owned()),
                )
            })
        });
        (config_registry, kv_registry, secret_registry)
    }

    fn admission_open(&self) -> bool {
        self.phase
            .as_ref()
            .is_none_or(|phase| *phase.borrow() == LifecyclePhase::Ready)
    }

    async fn dispatch_request(
        &self,
        request: Request<AxumBody>,
        connection: &EgressConnection,
        remote_addr: Option<SocketAddr>,
    ) -> Result<Response<AxumEgressBody>, AxumIngressAbort> {
        let callback = OutboundScopeOwner::callback();
        callback
            .run(self.dispatch_scoped_request(request, connection, remote_addr))
            .await
    }

    async fn dispatch_scoped_request(
        &self,
        mut request: Request<AxumBody>,
        connection: &EgressConnection,
        remote_addr: Option<SocketAddr>,
    ) -> Result<Response<AxumEgressBody>, AxumIngressAbort> {
        // This private gate defines dispatched work. Public extensions and app
        // admission policy cannot admit new work after the owner starts draining.
        if !self.admission_open() {
            return Err(AxumIngressAbort);
        }
        if let Some(peer_addr) = remote_addr {
            request.extensions_mut().insert(ConnectInfo(peer_addr));
        }
        let request_start = self.app.monotonic_now();
        let app = Arc::clone(&self.app);
        let configured_client = self.outbound_client.clone();
        let (config_registry, kv_registry, secret_registry) = self.resolved_store_registries();
        let (mut parts, native_body) = request.into_parts();
        parts.extensions.insert(self.executor.clone());
        let request_method = parts.method.clone();
        if let Err(error) = validate_normalized_ingress_parts(&parts, app.ingress_head_limits()) {
            return prepare_detached_ingress_error(
                &app,
                error,
                request_method.clone(),
                request_start,
                connection,
            )
            .await;
        }
        let head_parts = IngressHeadParts::from_parts(
            &parts,
            IngressHeadAccounting::HostManaged,
            IngressFraming::HostManaged,
        );
        let prepared = match app.begin_ingress(head_parts, request_start) {
            Ok(IngressBeginOutcome::Admitted(prepared)) => prepared,
            Ok(IngressBeginOutcome::Refused(response)) => {
                return Ok(prepare_egress_response(response, connection).await);
            }
            Ok(IngressBeginOutcome::Aborted) => return Err(AxumIngressAbort),
            Ok(_) => {
                return prepare_detached_ingress_error(
                    &app,
                    EdgeError::internal(anyhow::anyhow!("unsupported ingress admission outcome")),
                    request_method,
                    request_start,
                    connection,
                )
                .await;
            }
            Err(error) => {
                return prepare_detached_ingress_error(
                    &app,
                    error,
                    request_method.clone(),
                    request_start,
                    connection,
                )
                .await;
            }
        };
        let read_deadline = prepared.read_deadline();
        let monotonic_clock = prepared.monotonic_clock();
        let Some(outbound_client) = configured_client else {
            let egress = app.admitted_error_egress(
                prepared,
                EdgeError::internal(anyhow::anyhow!(
                    "failed to initialize outbound HTTP transport"
                )),
            );
            return Ok(prepare_egress_response(egress, connection).await);
        };
        let mut core_request = into_core_request_parts(
            parts,
            native_body,
            Some((read_deadline, monotonic_clock)),
            outbound_client,
            self.json_body_limit,
        );

        if let Some(phase) = self.phase.clone() {
            core_request
                .extensions_mut()
                .insert(LifecycleReader::new(move || Some(*phase.borrow())));
        }
        if let Some(registry) = config_registry {
            core_request.extensions_mut().insert(registry);
        }
        if let Some(registry) = kv_registry {
            core_request.extensions_mut().insert(registry);
        }
        if let Some(registry) = secret_registry {
            core_request.extensions_mut().insert(registry);
        }

        let egress = app.dispatch_admitted(prepared, core_request).await;
        Ok(prepare_egress_response(egress, connection).await)
    }
}

#[derive(Clone)]
pub(crate) struct AxumConnectionService {
    connection: EgressConnection,
    remote_addr: SocketAddr,
    state: AxumServiceState,
}

impl HyperService<Request<Incoming>> for AxumConnectionService {
    type Error = AxumIngressAbort;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>>>>;
    type Response = Response<AxumEgressBody>;

    #[inline]
    fn call(&self, req: Request<Incoming>) -> Self::Future {
        let state = self.state.clone();
        let connection = self.connection.clone();
        let remote_addr = self.remote_addr;
        let mut converted_request = req.map(AxumBody::new);
        converted_request.extensions_mut().insert(HttpTransport);
        Box::pin(async move {
            state
                .dispatch_request(converted_request, &connection, Some(remote_addr))
                .await
        })
    }
}

#[cfg(test)]
impl TowerService<Request<AxumBody>> for AxumServiceState {
    type Error = AxumIngressAbort;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>>>>;
    type Response = Response<AxumEgressBody>;

    fn call(&mut self, req: Request<AxumBody>) -> Self::Future {
        let state = self.clone();
        Box::pin(async move {
            state
                .dispatch_request(req, &EgressConnection::default(), None)
                .await
        })
    }

    fn poll_ready(&mut self, _context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
}

async fn prepare_detached_ingress_error(
    app: &App,
    error: EdgeError,
    request_method: Method,
    request_start: MonotonicInstant,
    connection: &EgressConnection,
) -> Result<Response<AxumEgressBody>, AxumIngressAbort> {
    match app.detached_ingress_error_egress(error, request_method, request_start) {
        IngressDispatchOutcome::Response(envelope) => {
            Ok(prepare_egress_response(*envelope, connection).await)
        }
        IngressDispatchOutcome::Aborted | _ => Err(AxumIngressAbort),
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::arbitrary_source_item_ordering,
        reason = "shared test collectors precede fixtures and behavior cases"
    )]

    use super::*;
    use crate::outbound_executor::AxumOutboundExecutor;
    use async_stream::stream;
    use bytes::{Bytes, BytesMut};
    use edgezero_core::action;
    use edgezero_core::body::Body;
    use edgezero_core::config_store::{
        BoundedStoreRead, ConfigStore, ConfigStoreError, ConfigStoreHandle,
        finish_bounded_config_read,
    };
    use edgezero_core::context::RequestContext;
    use edgezero_core::error::EdgeError;
    use edgezero_core::extractor::Json;
    use edgezero_core::http::{
        HeaderMap, HeaderValue, Response as CoreResponse, StatusCode, response_builder,
    };
    use edgezero_core::ingress::{
        AdmissionDecision, BufferedIngressResponse, IngressGrant, IngressHeadLimits,
    };
    use edgezero_core::key_value_store::KvStore;
    use edgezero_core::middleware::{Middleware, Next};
    #[cfg(feature = "test-utils")]
    use edgezero_core::outbound::test_support::NativeBodyWitness;
    use edgezero_core::outbound::{
        HttpClient, OutboundBatch, OutboundCollectedSlot, OutboundFuture, OutboundPending,
        OutboundRequest, OutboundResponse,
    };
    use edgezero_core::response_egress::{
        DEFAULT_RESPONSE_WRITE_BUDGET, DetachedResponseEgressDecision, ResponseEgressCompletion,
        ResponseEgressDeadline, ResponseEgressFallbackDisposition, ResponseEgressObserver,
        ResponseEgressOutcome, ResponseEgressPolicy, ResponseEgressReport,
    };
    use edgezero_core::router::{RouteMetadata, RouteResolution};
    use edgezero_core::time::{Deadline, MonotonicClock, MonotonicInstant};
    use futures_util::FutureExt as _;
    use futures_util::future::pending;
    use futures_util::stream::poll_fn;
    use http_body::Body as _;
    #[cfg(feature = "test-utils")]
    use std::array::from_fn;
    use std::cell::RefCell;
    use std::future::poll_fn as poll_future;
    use std::io;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::Poll;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::oneshot;
    use tokio::task::{JoinHandle, JoinSet, yield_now};
    use tokio::time::{Instant as TokioInstant, sleep, sleep_until, timeout};
    use tower::ServiceExt as _;

    thread_local! {
        static RETAINED_SEND: RefCell<Option<OutboundFuture<OutboundResponse>>> = const { RefCell::new(None) };
        static RETAINED_PROGRESS: RefCell<Option<RetainedProgress>> = const { RefCell::new(None) };
    }

    struct RetainedProgress {
        batch: OutboundBatch,
        #[cfg(feature = "test-utils")]
        native: [NativeBodyWitness; 3],
        origin: OutboundPending,
    }

    async fn waiting_outbound_origin() -> (String, Arc<AtomicUsize>, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("origin");
        let target = format!("http://{}/", listener.local_addr().expect("address"));
        let received = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&received);
        let server = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            for _ in 0_u8..3 {
                let (mut socket, _) = listener.accept().await.expect("connection");
                let ready = Arc::clone(&observed);
                connections.spawn(async move {
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        assert!(head.len() < 8192, "bounded request head");
                        head.push(socket.read_u8().await.expect("request head"));
                    }
                    ready.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(
                        socket.read(&mut [0_u8]).await.expect("cancelled transport"),
                        0
                    );
                });
            }
            while let Some(result) = connections.join_next().await {
                result.expect("origin connection");
            }
        });
        (target, received, server)
    }

    async fn start_retained_progress(client: &HttpClient, target: &str) -> Result<(), EdgeError> {
        let untagged = [
            OutboundRequest::get(target)?,
            OutboundRequest::get(target)?,
            OutboundRequest::get(target)?,
        ];
        #[cfg(feature = "test-utils")]
        let native = from_fn(|_| NativeBodyWitness::new());
        #[cfg(feature = "test-utils")]
        let prepared = {
            let mut observed = untagged;
            for (witness, request) in native.iter().zip(&mut observed) {
                witness.attach(request)?;
            }
            observed
        };
        #[cfg(not(feature = "test-utils"))]
        let prepared = untagged;
        let mut dispatches = prepared.into_iter();
        let pending = client
            .begin(dispatches.next().expect("origin request"))
            .await?;
        let batch = client.start_batch_until(
            dispatches.collect(),
            Deadline::after(Duration::from_secs(10)),
        );
        RETAINED_PROGRESS.with(|retained| {
            *retained.borrow_mut() = Some(RetainedProgress {
                origin: pending,
                batch,
                #[cfg(feature = "test-utils")]
                native,
            });
        });
        Ok(())
    }

    async fn await_outbound_requests(received: &AtomicUsize) {
        timeout(Duration::from_secs(2), async {
            while received.load(Ordering::SeqCst) != 3 {
                yield_now().await;
            }
        })
        .await
        .expect("all begin/batch exchanges enter native I/O");
    }

    async fn assert_retained_progress_cancelled(mut server: JoinHandle<()>) {
        let result = timeout(Duration::from_secs(2), &mut server).await;
        if result.is_err() {
            server.abort();
            let _cancelled = server.await;
        }
        result
            .expect("scope exit closes every native exchange")
            .expect("origin task");
        let retained = RETAINED_PROGRESS
            .with(|retained| retained.borrow_mut().take())
            .expect("caller retains both progress handles");
        #[cfg(feature = "test-utils")]
        let before = retained.native.each_ref().map(NativeBodyWitness::snapshot);
        #[cfg(feature = "test-utils")]
        for snapshot in &before {
            assert!(!snapshot.invalid);
            assert_eq!(snapshot.operation_acquisitions, 1);
            assert_eq!(snapshot.operation_releases, 1);
            assert!(snapshot.operation_polls > 0);
            assert!(
                snapshot
                    .first_operation_poll
                    .expect("original SDK send poll")
                    .pending
            );
            assert_eq!(snapshot.heads, 0);
            assert_eq!(snapshot.source_acquisitions, 0);
        }
        assert!(matches!(
            retained
                .origin
                .collect()
                .now_or_never()
                .expect("closed begun receiver ready"),
            Err(EdgeError::Internal { .. })
        ));
        let failure = retained
            .batch
            .collect()
            .now_or_never()
            .expect("closed batch ready")
            .expect_err("closed batch scope");
        assert!(matches!(failure.error(), EdgeError::Internal { .. }));
        assert_eq!(failure.slots().len(), 2);
        assert!(
            failure
                .slots()
                .iter()
                .all(|slot| matches!(slot, OutboundCollectedSlot::Unresolved))
        );
        #[cfg(feature = "test-utils")]
        for (witness, stopped) in retained.native.iter().zip(before) {
            let after = witness.snapshot();
            assert!(!after.invalid);
            assert_eq!(after.operation_acquisitions, stopped.operation_acquisitions);
            assert_eq!(after.operation_polls, stopped.operation_polls);
            assert_eq!(after.operation_releases, stopped.operation_releases);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn attached_progress_closes_before_retained_handles_on_terminal_egress() {
        let mut executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        executor_owner.run_until(async {
            for (mode,expected) in [("eof",ResponseEgressOutcome::HostHandoff),("source",ResponseEgressOutcome::SourceError),
                ("deadline",ResponseEgressOutcome::DeadlineExceeded),("transport",ResponseEgressOutcome::TransportError)] {
                let (target,receipts,server)=waiting_outbound_origin().await;
                let (source_release,source_wait)=oneshot::channel::<()>();
                let gate_slot=Arc::new(Mutex::new(Some(source_wait)));
                let released=Arc::new(AtomicUsize::new(0));
                let polls=Arc::new(AtomicUsize::new(0));
                let source_released=Arc::clone(&released);
                let source_polls=Arc::clone(&polls);
                let router=RouterService::builder().get("/",move |ctx:RequestContext| {
                    let destination=target.clone();let observed_requests=Arc::clone(&receipts);
                    let source_gate=gate_slot.lock().expect("receiver").take().expect("one request");
                    let owner=DropSignal(Arc::clone(&source_released));
                    let observed_polls=Arc::clone(&source_polls);
                    async move {
                        let scope=OutboundScopeOwner::response_body();
                        scope.run(start_retained_progress(&ctx.http_client().expect("client"),&destination)).await?;
                        await_outbound_requests(&observed_requests).await;
                        let source=stream! {
                            let _owner=owner;
                            observed_polls.fetch_add(1,Ordering::SeqCst);
                            yield Ok(Bytes::from_static(b"live"));
                            observed_polls.fetch_add(1,Ordering::SeqCst);
                            source_gate.await.expect("release source");
                            observed_polls.fetch_add(1,Ordering::SeqCst);
                            if mode=="source" {yield Err(EdgeError::bad_gateway("controlled source failure"));}
                        };
                        let mut response=CoreResponse::new(Body::from_stream(source));
                        if mode=="deadline" {response.extensions_mut().insert(ResponseEgressDeadline::after(Duration::from_secs(1)));}
                        scope.attach(response)
                    }
                }).build();
                let reports=Arc::new(Mutex::new(Vec::new()));
                let mut app=App::new(router);
                app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
                let connection=EgressConnection::default();
                let response=AxumServiceState::from_app(app, executor_handle.clone()).dispatch_request(Request::new(AxumBody::empty()),&connection,None)
                    .await.expect("response handoff");
                let mut body=response.into_body();
                assert_eq!(poll_future(|cx|Pin::new(&mut body).poll_frame(cx)).await.expect("prefix").expect("prefix frame").into_data().expect("data"),"live");
                assert!(poll_future(|cx|Pin::new(&mut body).poll_frame(cx)).now_or_never().is_none());
                assert!(!server.is_finished(),"original SDK I/O remains pending");
                RETAINED_PROGRESS.with(|storage| {
                    let mut state=storage.borrow_mut();
                    let retained=state.as_mut().expect("original handles");
                    assert!(!retained.origin.is_ready());
                    assert!(matches!(retained.batch.check().expect("batch check"),edgezero_core::OutboundBatchCheck::Pending));
                });
                assert_eq!(released.load(Ordering::SeqCst),0);
                assert!(reports.lock().expect("reports").is_empty());
                let mut pending_release=Some(source_release);
                if matches!(mode,"eof"|"source") {pending_release.take().expect("release").send(()).expect("source retained");}
                if mode=="transport" {connection.signal_transport_error();}
                if mode=="deadline" {
                    let deadline=connection.next_deadline().expect("registered connection deadline");
                    sleep_until(deadline).await;
                    assert!(connection.signal_elapsed_deadline(TokioInstant::now()),"connection timer, not a safety timeout, signals expiry");
                }
                let next=poll_future(|cx|Pin::new(&mut body).poll_frame(cx)).now_or_never().expect("triggered terminal is immediately observable");
                if mode=="eof" {assert!(next.is_none());}else{
                    let error=next.expect("error frame").expect_err("terminal failure");
                    assert_eq!(error.is_deadline(),mode=="deadline");
                }
                assert_eq!(released.load(Ordering::SeqCst),1,"source released before retained body drop");
                {
                    let recorded_before=reports.lock().expect("reports");
                    assert_eq!(recorded_before.len(),1,"terminal report precedes later body/handle drops");
                    assert_eq!(recorded_before[0].outcome,expected);assert_eq!(recorded_before[0].bytes_written,4);
                    if mode=="deadline" {assert!(recorded_before[0].elapsed>=Duration::from_secs(1));}
                }
                if let Some(pending_sender)=pending_release {assert!(pending_sender.send(()).is_err(),"terminal source no longer owns its receiver");}
                assert_retained_progress_cancelled(server).await;
                let terminal_polls=polls.load(Ordering::SeqCst);
                assert!(poll_future(|cx|Pin::new(&mut body).poll_frame(cx)).now_or_never().expect("terminal EOF does not await a timer").is_none());
                drop(body);yield_now().await;
                assert_eq!(polls.load(Ordering::SeqCst),terminal_polls);
                assert_eq!(released.load(Ordering::SeqCst),1);
                assert!(connection.next_deadline().is_none());
                let recorded_after=reports.lock().expect("reports");
                assert_eq!(recorded_after.len(),1);assert_eq!(recorded_after[0].outcome,expected);
                assert_eq!(recorded_after[0].bytes_written,4);
            }
        }).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn callback_handoff_cancels_native_begin_and_batch_while_handles_are_retained() {
        let mut executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        executor_owner
            .run_until(async {
                let (target, received, server) = waiting_outbound_origin().await;
                let router = RouterService::builder()
                    .get("/", move |ctx: RequestContext| {
                        let destination = target.clone();
                        let ready = Arc::clone(&received);
                        async move {
                            start_retained_progress(
                                &ctx.http_client().expect("HTTP client"),
                                &destination,
                            )
                            .await?;
                            await_outbound_requests(&ready).await;
                            Ok::<_, EdgeError>(CoreResponse::new(Body::empty()))
                        }
                    })
                    .build();
                let response = AxumServiceState::new(router, executor_handle.clone())
                    .oneshot(Request::new(AxumBody::empty()))
                    .await
                    .expect("native handoff");
                assert_eq!(response.status(), StatusCode::OK);
                assert_retained_progress_cancelled(server).await;
                drop(response);
            })
            .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn attached_body_owner_keeps_pre_head_jobs_live_without_changing_framing() {
        let mut executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        executor_owner
            .run_until(async {
                for streamed in [false, true] {
                    let (target, received, server) = waiting_outbound_origin().await;
                    let bytes = Bytes::from_static(b"live");
                    let payload = bytes.clone();
                    let router = RouterService::builder()
                        .get("/", move |ctx: RequestContext| {
                            let destination = target.clone();
                            let data = payload.clone();
                            async move {
                                let owner = OutboundScopeOwner::response_body();
                                owner
                                    .run(start_retained_progress(
                                        &ctx.http_client().expect("HTTP client"),
                                        &destination,
                                    ))
                                    .await?;
                                let body = if streamed {
                                    Body::from_stream(stream! {
                                        yield Ok(data);
                                    })
                                } else {
                                    Body::from(data)
                                };
                                owner.attach(CoreResponse::new(body))
                            }
                        })
                        .build();
                    let response = AxumServiceState::new(router, executor_handle.clone())
                        .oneshot(Request::new(AxumBody::empty()))
                        .await
                        .expect("native handoff before origin heads");
                    assert_eq!(response.status(), StatusCode::OK);
                    if streamed {
                        assert!(response.headers().get("content-length").is_none());
                    } else {
                        assert_eq!(response.headers()["content-length"], "4");
                    }
                    await_outbound_requests(&received).await;
                    assert!(
                        !server.is_finished(),
                        "attached jobs survive callback return"
                    );
                    let mut body = response.into_body();
                    let first = poll_future(|cx| Pin::new(&mut body).poll_frame(cx))
                        .await
                        .expect("first frame")
                        .expect("live body")
                        .into_data()
                        .expect("data");
                    assert_eq!(first, bytes);
                    assert_eq!(first.as_ptr(), bytes.as_ptr(), "buffer is not copied");
                    assert!(
                        poll_future(|cx| Pin::new(&mut body).poll_frame(cx))
                            .await
                            .is_none()
                    );
                    assert_retained_progress_cancelled(server).await;
                    drop(body);
                }
            })
            .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn response_body_scope_keeps_native_work_live_until_eof_or_drop() {
        let mut executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        executor_owner
            .run_until(async {
                for clean_eof in [false, true] {
                    let (target, received, server) = waiting_outbound_origin().await;
                    let source_drops = Arc::new(AtomicUsize::new(0));
                    let source_polls = Arc::new(AtomicUsize::new(0));
                    let observed_drops = Arc::clone(&source_drops);
                    let observed_polls = Arc::clone(&source_polls);
                    let router = RouterService::builder()
                        .get("/", move |ctx: RequestContext| {
                            let destination = target.clone();
                            let source_guard = DropSignal(Arc::clone(&observed_drops));
                            let polls = Arc::clone(&observed_polls);
                            async move {
                                let client = ctx.http_client().expect("HTTP client");
                                let source = stream! {
                                    let _guard = source_guard;
                                    polls.fetch_add(1, Ordering::SeqCst);
                                    start_retained_progress(&client, &destination).await.expect("body progress");
                                    yield Ok(Bytes::from_static(b"live"));
                                    polls.fetch_add(1, Ordering::SeqCst);
                                    if !clean_eof {
                                        pending::<()>().await;
                                    }
                                };
                                Ok::<_, EdgeError>(CoreResponse::new(Body::from_stream(source)))
                            }
                        })
                        .build();
                    let reports = Arc::new(Mutex::new(Vec::new()));
                    let mut app = App::new(router);
                    app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
                    let response = AxumServiceState::from_app(app, executor_handle.clone())
                        .oneshot(Request::new(AxumBody::empty()))
                        .await
                        .expect("native streaming handoff");
                    let mut body = response.into_body();
                    let first = poll_future(|cx| Pin::new(&mut body).poll_frame(cx))
                        .await.expect("first frame").expect("live body");
                    assert_eq!(first.into_data().expect("data"), "live");
                    await_outbound_requests(&received).await;
                    assert!(!server.is_finished(), "body work survives callback handoff");
                    if clean_eof {
                        assert!(poll_future(|cx| Pin::new(&mut body).poll_frame(cx)).await.is_none());
                    } else {
                        assert!(poll_future(|cx| Pin::new(&mut body).poll_frame(cx)).now_or_never().is_none());
                        assert!(reports.lock().expect("reports").is_empty());
                    }
                    let polls_at_terminal = source_polls.load(Ordering::SeqCst);
                    drop(body);
                    assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                    assert_retained_progress_cancelled(server).await;
                    assert_eq!(source_polls.load(Ordering::SeqCst), polls_at_terminal);
                    let recorded = reports.lock().expect("reports");
                    assert_eq!(recorded.len(), 1);
                    assert_eq!(recorded[0].bytes_written, 4);
                    assert_eq!(recorded[0].outcome, if clean_eof {
                        ResponseEgressOutcome::HostHandoff
                    } else {
                        ResponseEgressOutcome::TransportError
                    });
                }
            })
            .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn callback_handoff_releases_retained_unpolled_send_without_polling_upload() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let drops = Arc::new(AtomicUsize::new(0));
        let polls = Arc::new(AtomicUsize::new(0));
        let observed_drops = Arc::clone(&drops);
        let observed_polls = Arc::clone(&polls);
        let router = RouterService::builder()
            .get("/", move |ctx: RequestContext| {
                let source = DropSignal(Arc::clone(&observed_drops));
                let counted = Arc::clone(&observed_polls);
                async move {
                    let body = Body::from_stream(poll_fn(move |_| {
                        let _keep_source_alive = &source;
                        counted.fetch_add(1, Ordering::SeqCst);
                        Poll::<Option<Result<Bytes, EdgeError>>>::Pending
                    }));
                    let client = ctx.http_client().expect("request HTTP client");
                    let send = client.send(
                        OutboundRequest::post("http://127.0.0.1:9/")
                            .expect("request")
                            .body(body),
                    );
                    RETAINED_SEND.with(|retained| *retained.borrow_mut() = Some(send));
                    Ok::<_, EdgeError>(CoreResponse::new(Body::empty()))
                }
            })
            .build();
        let response = AxumServiceState::new(router, executor_handle.clone())
            .oneshot(Request::new(AxumBody::empty()))
            .await
            .expect("native handoff");
        let released_at_handoff = drops.load(Ordering::SeqCst);
        let retained = RETAINED_SEND.with(|slot| slot.borrow_mut().take());
        assert!(retained.is_some(), "caller still retains the unpolled send");
        drop(retained);
        drop(response);
        assert_eq!(polls.load(Ordering::SeqCst), 0);
        assert_eq!(released_at_handoff, 1, "callback closes at native handoff");
        assert_eq!(drops.load(Ordering::SeqCst), 1, "source releases once");
    }

    async fn to_bytes(mut body: AxumEgressBody, limit: usize) -> Result<Bytes, anyhow::Error> {
        let mut buffered = BytesMut::new();
        loop {
            let next_frame = poll_future(|context| Pin::new(&mut body).poll_frame(context)).await;
            let Some(frame_result) = next_frame else {
                return Ok(buffered.freeze());
            };
            let response_frame = frame_result.map_err(anyhow::Error::new)?;
            let Ok(bytes) = response_frame.into_data() else {
                continue;
            };
            if buffered.len().saturating_add(bytes.len()) > limit {
                return Err(anyhow::anyhow!("response body exceeded test limit"));
            }
            buffered.extend_from_slice(&bytes);
        }
    }

    #[action]
    async fn json_limit_probe(Json(value): Json<String>) -> Result<String, EdgeError> {
        Ok(value.len().to_string())
    }

    fn managed_json_app(reports: &Arc<Mutex<Vec<ResponseEgressReport>>>) -> App {
        let router = RouterService::builder()
            .post("/json", json_limit_probe)
            .build();
        let mut app = App::new(router);
        app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(reports)));
        app
    }

    fn managed_json_request(body: AxumBody) -> Request<AxumBody> {
        Request::builder()
            .method("POST")
            .uri("/json")
            .header("content-type", "application/json")
            .body(body)
            .expect("request")
    }

    #[tokio::test]
    async fn managed_json_overflow_drops_source_once_stops_polling_and_keeps_error_egress() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let polls = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&polls);
        let guard = DropSignal(Arc::clone(&drops));
        let source = poll_fn(move |_| {
            let _retained = &guard;
            let index = observed.fetch_add(1, Ordering::SeqCst);
            let chunk = match index {
                0 => Bytes::from_static(b"\"ab"),
                1 => Bytes::from_static(b"cdef\""),
                _ => panic!("source polled after oversized chunk"),
            };
            Poll::Ready(Some(Ok::<_, io::Error>(chunk)))
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        let mut app = managed_json_app(&reports);
        app.set_error_response_renderer(|error| {
            assert_eq!(error.kind(), "payload_too_large");
            CoreResponse::new(Body::from("custom renderer"))
        });
        let mut service = AxumServiceState::from_app(app, executor_handle.clone());
        service.json_body_limit = JsonBodyLimit::new(4).expect("cap");
        let request = managed_json_request(AxumBody::from_stream(source));
        let response = service
            .dispatch_request(request, &EgressConnection::default(), None)
            .await
            .expect("dispatch");
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(polls.load(Ordering::SeqCst), 2);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(
            to_bytes(response.into_body(), 1024).await.expect("egress"),
            "custom renderer"
        );
        let observed_reports = reports.lock().expect("reports");
        assert_eq!(observed_reports.len(), 1);
        assert_eq!(
            observed_reports[0].outcome,
            ResponseEgressOutcome::HostHandoff
        );
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn managed_json_source_error_releases_partial_body_and_keeps_error_egress() {
        let executor_owner = AxumOutboundExecutor::new();
        let polls = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&polls);
        let guard = DropSignal(Arc::clone(&drops));
        let source = poll_fn(move |_| {
            let _retained = &guard;
            let result = match observed.fetch_add(1, Ordering::SeqCst) {
                0 => Ok(Bytes::from_static(b"\"ab")),
                1 => Err(io::Error::other("test source failure")),
                _ => panic!("source polled after its error"),
            };
            Poll::Ready(Some(result))
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        let service =
            AxumServiceState::from_app(managed_json_app(&reports), executor_owner.handle());
        let response = service
            .oneshot(managed_json_request(AxumBody::from_stream(source)))
            .await
            .expect("dispatch");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(polls.load(Ordering::SeqCst), 2);
        assert_eq!(drops.load(Ordering::SeqCst), 1);

        let payload = to_bytes(response.into_body(), 1024).await.expect("egress");
        let error: serde_json::Value = serde_json::from_slice(&payload).expect("JSON error");
        assert_eq!(
            error
                .pointer("/error/kind")
                .and_then(serde_json::Value::as_str),
            Some("internal")
        );
        let observed_reports = reports.lock().expect("reports");
        assert_eq!(observed_reports.len(), 1);
        assert_eq!(
            observed_reports[0].outcome,
            ResponseEgressOutcome::HostHandoff
        );
        assert_eq!(polls.load(Ordering::SeqCst), 2);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn managed_json_cancelled_partial_read_releases_source_without_egress() {
        let executor_owner = AxumOutboundExecutor::new();
        let polls = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&polls);
        let guard = DropSignal(Arc::clone(&drops));
        let source = poll_fn(move |_| {
            let _retained = &guard;
            match observed.fetch_add(1, Ordering::SeqCst) {
                0 => Poll::Ready(Some(Ok::<_, io::Error>(Bytes::from_static(b"\"ab")))),
                1 => Poll::Pending,
                _ => panic!("source polled past the pending read"),
            }
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        let service =
            AxumServiceState::from_app(managed_json_app(&reports), executor_owner.handle());
        let mut dispatch =
            Box::pin(service.oneshot(managed_json_request(AxumBody::from_stream(source))));
        assert!(futures_util::poll!(&mut dispatch).is_pending());
        assert_eq!(polls.load(Ordering::SeqCst), 2);
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        drop(dispatch);
        assert_eq!(polls.load(Ordering::SeqCst), 2);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert!(reports.lock().expect("reports").is_empty());
    }

    struct FixedConfigStore(String);

    #[test]
    fn state_client_skips_real_transport_initialization_factory() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let supplied = HttpClient::with_client(
            AxumOutboundClient::try_new(executor_handle.clone()).expect("test client"),
        )
        .with_proxy_marker(false);
        let app = App::new(RouterService::builder().with_state(supplied).build());
        let service = AxumServiceState::from_app_with_client_factory(app, executor_handle, |_| {
            panic!("supplied client must avoid transport initialization")
        });
        assert!(
            !service
                .outbound_client
                .expect("supplied client")
                .proxy_marker_enabled()
        );
    }

    struct CountingMiddleware(Arc<AtomicUsize>);

    struct DropSignal(Arc<AtomicUsize>);

    #[derive(Clone)]
    struct RecordingEgressObserver(Arc<Mutex<Vec<ResponseEgressReport>>>);

    impl ResponseEgressObserver for RecordingEgressObserver {
        fn complete(&self, report: &ResponseEgressReport) {
            self.0.lock().expect("reports lock").push(report.clone());
        }
    }

    #[async_trait::async_trait(?Send)]
    impl Middleware for CountingMiddleware {
        async fn handle(
            &self,
            ctx: RequestContext,
            next: Next<'_>,
        ) -> Result<CoreResponse, EdgeError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            next.run(ctx).await
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "`Drop::pin_drop` is unstable (`pin_ergonomics`) and conflicts with `drop`"
    )]
    impl Drop for DropSignal {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[async_trait::async_trait(?Send)]
    impl ConfigStore for FixedConfigStore {
        async fn get(
            &self,
            _key: &str,
        ) -> Result<Option<edgezero_core::ConfigValue>, ConfigStoreError> {
            Ok(Some(self.0.clone().into()))
        }

        async fn get_bounded(
            &self,
            key: &str,
            clock: &MonotonicClock,
            deadline: Deadline,
            max_backend_bytes: u64,
            max_value_bytes: u64,
        ) -> Result<BoundedStoreRead<edgezero_core::ConfigValue>, ConfigStoreError> {
            if deadline.is_expired_at(clock.now()) {
                return Err(ConfigStoreError::DeadlineExceeded);
            }
            finish_bounded_config_read(
                self.get(key).await,
                clock,
                deadline,
                max_backend_bytes,
                max_value_bytes,
            )
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn forwards_request_to_router() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let router = RouterService::builder()
            .get("/", |_ctx: RequestContext| async move {
                let response = response_builder()
                    .status(StatusCode::OK)
                    .body(Body::from("ok"))
                    .expect("response");
                Ok::<_, EdgeError>(response)
            })
            .build();
        let mut service = AxumServiceState::new(router, executor_handle.clone());

        let request = Request::builder().uri("/").body(AxumBody::empty()).unwrap();
        let response = service.ready().await.unwrap().call(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn admission_abort_skips_body_handler_middleware_and_egress() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let body_polls = Arc::new(AtomicUsize::new(0));
        let observed_body_polls = Arc::clone(&body_polls);
        let native_body = AxumBody::from_stream(poll_fn(move |_cx| {
            observed_body_polls.fetch_add(1, Ordering::SeqCst);
            Poll::<Option<Result<Bytes, io::Error>>>::Pending
        }));
        let handler_calls = Arc::new(AtomicUsize::new(0));
        let observed_handler_calls = Arc::clone(&handler_calls);
        let middleware_calls = Arc::new(AtomicUsize::new(0));
        let reports = Arc::new(Mutex::new(Vec::new()));
        let router = RouterService::builder()
            .post("/upload", move |_ctx: RequestContext| {
                let calls = Arc::clone(&observed_handler_calls);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, EdgeError>("unexpected")
                }
            })
            .middleware(CountingMiddleware(Arc::clone(&middleware_calls)))
            .build();
        let mut app = App::new(router);
        app.set_ingress_admission_policy(|_| AdmissionDecision::Abort);
        app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
        let request = Request::builder()
            .method("POST")
            .uri("/upload")
            .body(native_body)
            .expect("request");

        let result = AxumServiceState::from_app(app, executor_handle.clone())
            .oneshot(request)
            .await;

        assert!(result.is_err());
        assert_eq!(body_polls.load(Ordering::SeqCst), 0);
        assert_eq!(handler_calls.load(Ordering::SeqCst), 0);
        assert_eq!(middleware_calls.load(Ordering::SeqCst), 0);
        assert!(reports.lock().expect("reports lock").is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn admission_abort_closes_http1_without_response_bytes() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let address = listener.local_addr().expect("listener address");
        let mut app = App::new(RouterService::builder().build());
        app.set_ingress_admission_policy(|_| AdmissionDecision::Abort);
        let state = AxumServiceState::from_app(app, executor_handle.clone());

        let server = async move {
            let (stream, remote_addr) = listener.accept().await.expect("accept client");
            let responses = EgressConnection::default();
            serve_http1(
                stream,
                state.for_connection(remote_addr, responses.clone()),
                responses,
                AxumIngressConfig::default(),
            )
            .await
            .expect("intentional admission abort")
        };
        let client = async move {
            let mut stream = TcpStream::connect(address).await.expect("connect client");
            stream
                .write_all(
                    b"POST /missing HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\n\r\ndata",
                )
                .await
                .expect("write request");
            let mut response = Vec::new();
            let read = stream.read_to_end(&mut response).await;
            (read, response)
        };

        let (exit, (read, response)) = tokio::join!(server, client);
        assert_eq!(exit, ConnectionExit::AdmissionAborted);
        if let Err(error) = read {
            assert!(matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
            ));
        }
        assert!(response.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn standard_service_installs_the_exact_application_outbound_clock() {
        async fn elapsed(ctx: RequestContext) -> Result<String, EdgeError> {
            let client = ctx
                .http_client()
                .ok_or_else(|| EdgeError::internal(anyhow::anyhow!("missing HTTP client")))?;
            let request = OutboundRequest::get("https://example.com/")?.stream_response();
            let results = client
                .send_all_until(vec![request], Deadline::after(Duration::from_secs(1)))
                .await
                .map_err(|failure| failure.into_parts().0)?;
            let edgezero_core::OutboundCollectedSlot::Resolved(slot) = &results.slots()[0] else {
                return Err(EdgeError::internal(anyhow::anyhow!("unresolved HTTP slot")));
            };
            Ok(slot.elapsed.as_millis().to_string())
        }

        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let start = MonotonicInstant::now();
        let completed = start
            .checked_add(Duration::from_millis(7))
            .expect("completed instant");
        let observations = Arc::new(AtomicUsize::new(0));
        let clock_observations = Arc::clone(&observations);
        let router = RouterService::builder().get("/clock", elapsed).build();
        let mut app = App::new(router);
        app.set_monotonic_clock(MonotonicClock::new(move || {
            if clock_observations.fetch_add(1, Ordering::SeqCst) < 2 {
                start
            } else {
                completed
            }
        }));
        let request = Request::builder()
            .uri("/clock")
            .body(AxumBody::empty())
            .expect("request");

        let response = AxumServiceState::from_app(app, executor_handle.clone())
            .oneshot(request)
            .await
            .expect("response");
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body");

        assert_eq!(body, "7");
        assert!(observations.load(Ordering::SeqCst) >= 3);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn configured_admission_refuses_before_native_body_poll() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let body_polls = Arc::new(AtomicUsize::new(0));
        let observed_polls = Arc::clone(&body_polls);
        let native_body = AxumBody::from_stream(poll_fn(move |_cx| {
            observed_polls.fetch_add(1, Ordering::SeqCst);
            Poll::<Option<Result<Bytes, io::Error>>>::Pending
        }));
        let admission_calls = Arc::new(AtomicUsize::new(0));
        let observed_calls = Arc::clone(&admission_calls);
        let observed_during_admission = Arc::clone(&body_polls);

        let router = RouterService::builder()
            .post("/upload", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("handler must not run")
            })
            .build();
        let mut app = App::new(router);
        app.set_ingress_admission_policy(move |head| {
            observed_calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(observed_during_admission.load(Ordering::SeqCst), 0);
            assert!(matches!(
                head.route_resolution(),
                RouteResolution::Matched(_)
            ));
            AdmissionDecision::Refuse {
                completion: ResponseEgressCompletion::empty(),
                response: response_builder()
                    .status(StatusCode::TOO_MANY_REQUESTS)
                    .body(Body::empty())
                    .expect("refusal"),
            }
        });
        let mut service = AxumServiceState::from_app(app, executor_handle.clone());
        let request = Request::builder()
            .method("POST")
            .uri("/upload")
            .body(native_body)
            .expect("request");

        let response = service.ready().await.unwrap().call(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(admission_calls.load(Ordering::SeqCst), 1);
        assert_eq!(body_polls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn normalized_ingress_error_returns_typed_response_without_application_observation() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let completion_reports = Arc::new(Mutex::new(Vec::new()));
        let clock_samples = Arc::new(AtomicUsize::new(0));
        let factory_calls = Arc::new(AtomicUsize::new(0));
        let completion_calls = Arc::new(AtomicUsize::new(0));
        let observed_clock_samples = Arc::clone(&clock_samples);
        let now = MonotonicInstant::now();
        let mut app = App::new(RouterService::builder().build());
        app.set_monotonic_clock(MonotonicClock::new(move || {
            observed_clock_samples.fetch_add(1, Ordering::SeqCst);
            now
        }));
        app.set_ingress_head_limits(
            IngressHeadLimits::default()
                .with_max_request_target_bytes(4)
                .expect("target limit"),
        );
        app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
        let observed_factory_calls = Arc::clone(&factory_calls);
        let observed_completion_calls = Arc::clone(&completion_calls);
        let observed_completion_reports = Arc::clone(&completion_reports);
        app.set_detached_response_egress_decision_factory(move |head| {
            observed_factory_calls.fetch_add(1, Ordering::SeqCst);
            let terminal_calls = Arc::clone(&observed_completion_calls);
            let terminal_reports = Arc::clone(&observed_completion_reports);
            DetachedResponseEgressDecision::Send {
                completion: ResponseEgressCompletion::new(move |report| {
                    terminal_calls.fetch_add(1, Ordering::SeqCst);
                    terminal_reports
                        .lock()
                        .expect("completion reports lock")
                        .push(report.clone());
                }),
                deadline: head.write_deadline_after(Duration::ZERO),
            }
        });
        let request = Request::builder()
            .uri("/too-long")
            .body(AxumBody::empty())
            .expect("request");

        let response = AxumServiceState::from_app(app, executor_handle.clone())
            .oneshot(request)
            .await
            .expect("typed response");
        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body");
        assert_eq!(body, b"response write deadline exceeded".as_slice());
        assert!(reports.lock().expect("reports lock").is_empty());
        assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
        assert_eq!(completion_calls.load(Ordering::SeqCst), 1);
        let completed = completion_reports.lock().expect("completion reports lock");
        assert_eq!(completed.len(), 1);
        assert_eq!(
            completed[0].outcome,
            ResponseEgressOutcome::DeadlineExceeded
        );
        assert_eq!(
            completed[0].fallback_disposition,
            Some(ResponseEgressFallbackDisposition::Completed)
        );
        assert!(clock_samples.load(Ordering::SeqCst) >= 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn normalized_ingress_error_decision_abort_closes_without_response() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let address = listener.local_addr().expect("listener address");
        let factory_calls = Arc::new(AtomicUsize::new(0));
        let observed_factory_calls = Arc::clone(&factory_calls);
        let mut app = App::new(RouterService::builder().build());
        app.set_ingress_head_limits(
            IngressHeadLimits::default()
                .with_max_request_target_bytes(4)
                .expect("target limit"),
        );
        app.set_detached_response_egress_decision_factory(move |_head| {
            observed_factory_calls.fetch_add(1, Ordering::SeqCst);
            DetachedResponseEgressDecision::Abort
        });
        let state = AxumServiceState::from_app(app, executor_handle.clone());

        let server = async move {
            let (stream, remote_addr) = listener.accept().await.expect("accept client");
            let responses = EgressConnection::default();
            serve_http1(
                stream,
                state.for_connection(remote_addr, responses.clone()),
                responses,
                AxumIngressConfig::default(),
            )
            .await
            .expect("intentional detached error abort")
        };
        let client = async move {
            let mut stream = TcpStream::connect(address).await.expect("connect client");
            stream
                .write_all(b"GET /too-long HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .await
                .expect("write request");
            let mut response = Vec::new();
            let read = stream.read_to_end(&mut response).await;
            (read, response)
        };

        let (exit, (read, response)) = tokio::join!(server, client);
        assert_eq!(exit, ConnectionExit::AdmissionAborted);
        if let Err(error) = read {
            assert!(matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
            ));
        }
        assert!(response.is_empty());
        assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn admission_policy_error_decision_send_uses_detached_completion() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let body_polls = Arc::new(AtomicUsize::new(0));
        let observed_body_polls = Arc::clone(&body_polls);
        let native_body = AxumBody::from_stream(poll_fn(move |_cx| {
            observed_body_polls.fetch_add(1, Ordering::SeqCst);
            Poll::<Option<Result<Bytes, io::Error>>>::Pending
        }));
        let handler_calls = Arc::new(AtomicUsize::new(0));
        let observed_handler_calls = Arc::clone(&handler_calls);
        let middleware_calls = Arc::new(AtomicUsize::new(0));
        let router = RouterService::builder()
            .get("/matched", move |_ctx: RequestContext| {
                let request_handler_calls = Arc::clone(&observed_handler_calls);
                async move {
                    request_handler_calls.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, EdgeError>("handler must not run")
                }
            })
            .middleware(CountingMiddleware(Arc::clone(&middleware_calls)))
            .build();
        let decision_completion_calls = Arc::new(AtomicUsize::new(0));
        let decision_resource_drops = Arc::new(AtomicUsize::new(0));
        let grant_drops = Arc::new(AtomicUsize::new(0));
        let mut app = App::new(router);
        let observed_decision_completion_calls = Arc::clone(&decision_completion_calls);
        let observed_decision_resource_drops = Arc::clone(&decision_resource_drops);
        let observed_grant_drops = Arc::clone(&grant_drops);
        app.set_ingress_admission_policy(move |head| {
            assert!(matches!(
                head.route_resolution(),
                RouteResolution::Matched(_)
            ));
            let decision_resource = DropSignal(Arc::clone(&observed_decision_resource_drops));
            let terminal_calls = Arc::clone(&observed_decision_completion_calls);
            AdmissionDecision::ReadBodyBeforeFallback {
                completion: ResponseEgressCompletion::new(move |_report| {
                    let _resource = decision_resource;
                    terminal_calls.fetch_add(1, Ordering::SeqCst);
                }),
                grant: IngressGrant::new(DropSignal(Arc::clone(&observed_grant_drops))),
                max_body_bytes: 1,
                read_deadline: head.read_deadline_after(Duration::from_secs(1)),
                on_exceeded: BufferedIngressResponse::text(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "too large",
                ),
                on_timeout: BufferedIngressResponse::text(StatusCode::REQUEST_TIMEOUT, "timeout"),
            }
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
        let factory_calls = Arc::new(AtomicUsize::new(0));
        let completion_calls = Arc::new(AtomicUsize::new(0));
        let observed_factory_calls = Arc::clone(&factory_calls);
        let observed_completion_calls = Arc::clone(&completion_calls);
        app.set_detached_response_egress_decision_factory(move |head| {
            observed_factory_calls.fetch_add(1, Ordering::SeqCst);
            let terminal_calls = Arc::clone(&observed_completion_calls);
            DetachedResponseEgressDecision::Send {
                completion: ResponseEgressCompletion::new(move |_report| {
                    terminal_calls.fetch_add(1, Ordering::SeqCst);
                }),
                deadline: head.write_deadline_after(DEFAULT_RESPONSE_WRITE_BUDGET),
            }
        });
        let request = Request::builder()
            .uri("/matched")
            .body(native_body)
            .expect("request");

        let response = AxumServiceState::from_app(app, executor_handle.clone())
            .oneshot(request)
            .await
            .expect("typed policy error response");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let _body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body");

        assert_eq!(body_polls.load(Ordering::SeqCst), 0);
        assert_eq!(handler_calls.load(Ordering::SeqCst), 0);
        assert_eq!(middleware_calls.load(Ordering::SeqCst), 0);
        assert_eq!(decision_completion_calls.load(Ordering::SeqCst), 0);
        assert_eq!(decision_resource_drops.load(Ordering::SeqCst), 1);
        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
        assert_eq!(completion_calls.load(Ordering::SeqCst), 1);
        assert!(reports.lock().expect("reports lock").is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn admission_policy_error_decision_abort_skips_response_and_application_work() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let body_polls = Arc::new(AtomicUsize::new(0));
        let observed_body_polls = Arc::clone(&body_polls);
        let native_body = AxumBody::from_stream(poll_fn(move |_cx| {
            observed_body_polls.fetch_add(1, Ordering::SeqCst);
            Poll::<Option<Result<Bytes, io::Error>>>::Pending
        }));
        let handler_calls = Arc::new(AtomicUsize::new(0));
        let observed_handler_calls = Arc::clone(&handler_calls);
        let middleware_calls = Arc::new(AtomicUsize::new(0));
        let router = RouterService::builder()
            .get("/matched", move |_ctx: RequestContext| {
                let calls = Arc::clone(&observed_handler_calls);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, EdgeError>("handler must not run")
                }
            })
            .middleware(CountingMiddleware(Arc::clone(&middleware_calls)))
            .build();
        let decision_resource_drops = Arc::new(AtomicUsize::new(0));
        let grant_drops = Arc::new(AtomicUsize::new(0));
        let observed_decision_resource_drops = Arc::clone(&decision_resource_drops);
        let observed_grant_drops = Arc::clone(&grant_drops);
        let mut app = App::new(router);
        app.set_ingress_admission_policy(move |head| AdmissionDecision::ReadBodyBeforeFallback {
            completion: ResponseEgressCompletion::new({
                let resource = DropSignal(Arc::clone(&observed_decision_resource_drops));
                move |_report| drop(resource)
            }),
            grant: IngressGrant::new(DropSignal(Arc::clone(&observed_grant_drops))),
            max_body_bytes: 1,
            read_deadline: head.read_deadline_after(Duration::from_secs(1)),
            on_exceeded: BufferedIngressResponse::text(StatusCode::PAYLOAD_TOO_LARGE, "too large"),
            on_timeout: BufferedIngressResponse::text(StatusCode::REQUEST_TIMEOUT, "timeout"),
        });
        let reports = Arc::new(Mutex::new(Vec::new()));
        app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
        let factory_calls = Arc::new(AtomicUsize::new(0));
        let observed_factory_calls = Arc::clone(&factory_calls);
        app.set_detached_response_egress_decision_factory(move |_head| {
            observed_factory_calls.fetch_add(1, Ordering::SeqCst);
            DetachedResponseEgressDecision::Abort
        });
        let request = Request::builder()
            .uri("/matched")
            .body(native_body)
            .expect("request");

        let outcome = AxumServiceState::from_app(app, executor_handle.clone())
            .oneshot(request)
            .await;

        assert!(outcome.is_err());
        assert_eq!(body_polls.load(Ordering::SeqCst), 0);
        assert_eq!(handler_calls.load(Ordering::SeqCst), 0);
        assert_eq!(middleware_calls.load(Ordering::SeqCst), 0);
        assert_eq!(decision_resource_drops.load(Ordering::SeqCst), 1);
        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
        assert!(reports.lock().expect("reports lock").is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn post_admission_failure_uses_owned_error_egress() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let grant_drops = Arc::new(AtomicUsize::new(0));
        let observed_grant_drops = Arc::clone(&grant_drops);
        let router = RouterService::builder()
            .get("/owned", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("handler must not run")
            })
            .build();
        let mut app = App::new(router);
        app.set_ingress_admission_policy(move |head| AdmissionDecision::Admit {
            completion: ResponseEgressCompletion::empty(),
            grant: IngressGrant::new(DropSignal(Arc::clone(&observed_grant_drops))),
            read_deadline: head.read_deadline_after(Duration::from_secs(1)),
        });
        app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
        let mut service = AxumServiceState::from_app(app, executor_handle.clone());
        service.outbound_client = None;
        let request = Request::builder()
            .uri("/owned")
            .body(AxumBody::empty())
            .expect("request");

        let response = service
            .oneshot(request)
            .await
            .expect("owned error response");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let _body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body");
        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        let observed = reports.lock().expect("reports lock");
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].outcome, ResponseEgressOutcome::HostHandoff);
        assert_eq!(
            observed[0].route.as_ref().map(RouteMetadata::pattern),
            Some("/owned")
        );
    }

    fn guarded_fallback_app() -> (App, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let handler_call_count = Arc::new(AtomicUsize::new(0));
        let observed_handler_calls = Arc::clone(&handler_call_count);
        let middleware_calls = Arc::new(AtomicUsize::new(0));
        let router = RouterService::builder()
            .get("/known", move |_ctx: RequestContext| {
                let request_handler_calls = Arc::clone(&observed_handler_calls);
                async move {
                    request_handler_calls.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, EdgeError>("handler must not run")
                }
            })
            .middleware(CountingMiddleware(Arc::clone(&middleware_calls)))
            .build();
        (App::new(router), handler_call_count, middleware_calls)
    }

    fn fallback_body_app(
        max_body_bytes: usize,
        read_budget: Duration,
        grant_drop_count: &Arc<AtomicUsize>,
    ) -> (App, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
        let observed_grant_drops = Arc::clone(grant_drop_count);
        app.set_ingress_admission_policy(move |head| match head.route_resolution() {
            RouteResolution::Matched(_) => AdmissionDecision::Admit {
                completion: ResponseEgressCompletion::empty(),
                grant: IngressGrant::empty(),
                read_deadline: head.read_deadline_after(read_budget),
            },
            RouteResolution::MethodNotAllowed { .. } | RouteResolution::NotFound | _ => {
                AdmissionDecision::ReadBodyBeforeFallback {
                    completion: ResponseEgressCompletion::empty(),
                    grant: IngressGrant::new(DropSignal(Arc::clone(&observed_grant_drops))),
                    max_body_bytes,
                    read_deadline: head.read_deadline_after(read_budget),
                    on_exceeded: buffered_terminal_response(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "exceeded",
                        b"configured overflow\0response",
                    ),
                    on_timeout: buffered_terminal_response(
                        StatusCode::GATEWAY_TIMEOUT,
                        "timeout",
                        b"configured timeout\0response",
                    ),
                }
            }
        });
        (app, handler_calls, middleware_calls)
    }

    fn buffered_terminal_response(
        status: StatusCode,
        marker: &'static str,
        body: &'static [u8],
    ) -> BufferedIngressResponse {
        BufferedIngressResponse::new(
            status,
            terminal_response_headers(marker),
            Bytes::from_static(body),
        )
    }

    fn terminal_response_headers(marker: &'static str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-fallback-terminal", HeaderValue::from_static(marker));
        headers
    }

    fn tracked_lengthless_request(
        path: &str,
        body_chunks: Vec<Bytes>,
        grant_drops: &Arc<AtomicUsize>,
        source_drops: &Arc<AtomicUsize>,
        body_polls: &Arc<AtomicUsize>,
    ) -> Request<AxumBody> {
        let observed_grant_drops = Arc::clone(grant_drops);
        let source_drop = DropSignal(Arc::clone(source_drops));
        let observed_body_polls = Arc::clone(body_polls);
        let mut pending_chunks = body_chunks.into_iter();
        let stream = poll_fn(move |_cx| {
            let _keep_source_alive = &source_drop;
            observed_body_polls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(observed_grant_drops.load(Ordering::SeqCst), 0);
            Poll::Ready(pending_chunks.next().map(Ok::<Bytes, io::Error>))
        });
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .body(AxumBody::from_stream(stream))
            .expect("request");
        assert!(request.headers().get("content-length").is_none());
        request
    }

    fn assert_no_fallback_dispatch(handler_calls: &AtomicUsize, middleware_calls: &AtomicUsize) {
        assert_eq!(handler_calls.load(Ordering::SeqCst), 0);
        assert_eq!(middleware_calls.load(Ordering::SeqCst), 0);
    }

    async fn assert_terminal_response(
        response: Response<AxumEgressBody>,
        status: StatusCode,
        marker: &'static str,
        body: &[u8],
    ) {
        assert_eq!(response.status(), status);
        let mut expected_headers = terminal_response_headers(marker);
        expected_headers.insert(
            "content-length",
            body.len().to_string().parse().expect("body length"),
        );
        assert_eq!(response.headers(), &expected_headers);
        assert_eq!(
            to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("response body"),
            body
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bounded_fallback_preserves_404_and_405_at_exact_cap() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        for (path, expected) in [
            ("/missing", StatusCode::NOT_FOUND),
            ("/known", StatusCode::METHOD_NOT_ALLOWED),
        ] {
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let source_drops = Arc::new(AtomicUsize::new(0));
            let body_polls = Arc::new(AtomicUsize::new(0));
            let (app, handler_calls, middleware_calls) =
                fallback_body_app(4, Duration::from_secs(1), &grant_drops);
            let request = tracked_lengthless_request(
                path,
                vec![Bytes::from_static(b"ab"), Bytes::from_static(b"cd")],
                &grant_drops,
                &source_drops,
                &body_polls,
            );
            let response = AxumServiceState::from_app(app, executor_handle.clone())
                .ready()
                .await
                .expect("ready")
                .call(request)
                .await
                .expect("response");
            assert_eq!(response.status(), expected);
            if expected == StatusCode::METHOD_NOT_ALLOWED {
                assert_eq!(
                    response.headers().get("allow").expect("Allow header"),
                    "GET"
                );
            }
            assert_eq!(body_polls.load(Ordering::SeqCst), 3);
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_eq!(source_drops.load(Ordering::SeqCst), 1);
            assert_no_fallback_dispatch(&handler_calls, &middleware_calls);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bounded_fallback_overflow_precedes_404_and_405() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        for path in ["/missing", "/known"] {
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let source_drops = Arc::new(AtomicUsize::new(0));
            let body_polls = Arc::new(AtomicUsize::new(0));
            let (app, handler_calls, middleware_calls) =
                fallback_body_app(4, Duration::from_secs(1), &grant_drops);
            let request = tracked_lengthless_request(
                path,
                vec![Bytes::from_static(b"abcd"), Bytes::from_static(b"e")],
                &grant_drops,
                &source_drops,
                &body_polls,
            );
            let response = AxumServiceState::from_app(app, executor_handle.clone())
                .ready()
                .await
                .expect("ready")
                .call(request)
                .await
                .expect("response");
            assert_terminal_response(
                response,
                StatusCode::PAYLOAD_TOO_LARGE,
                "exceeded",
                b"configured overflow\0response",
            )
            .await;
            assert_eq!(body_polls.load(Ordering::SeqCst), 2);
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_eq!(source_drops.load(Ordering::SeqCst), 1);
            assert_no_fallback_dispatch(&handler_calls, &middleware_calls);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bounded_fallback_deadline_interrupts_pending_native_body() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let body_polls = Arc::new(AtomicUsize::new(0));
        let observed_polls = Arc::clone(&body_polls);
        let grant_drops = Arc::new(AtomicUsize::new(0));
        let observed_grant_drops = Arc::clone(&grant_drops);
        let source_drops = Arc::new(AtomicUsize::new(0));
        let source_drop = DropSignal(Arc::clone(&source_drops));
        let native_body = AxumBody::from_stream(poll_fn(move |_cx| {
            let _keep_source_alive = &source_drop;
            assert_eq!(observed_grant_drops.load(Ordering::SeqCst), 0);
            observed_polls.fetch_add(1, Ordering::SeqCst);
            Poll::<Option<Result<Bytes, io::Error>>>::Pending
        }));
        let (app, handler_calls, middleware_calls) =
            fallback_body_app(4_096, Duration::from_millis(500), &grant_drops);
        let mut service = AxumServiceState::from_app(app, executor_handle.clone());
        let request = Request::builder()
            .method("POST")
            .uri("/missing")
            .body(native_body)
            .expect("request");

        service.ready().await.expect("ready");
        let response = timeout(Duration::from_secs(5), service.call(request))
            .await
            .expect("fallback deadline must preempt the pending native body")
            .expect("response");

        assert_terminal_response(
            response,
            StatusCode::GATEWAY_TIMEOUT,
            "timeout",
            b"configured timeout\0response",
        )
        .await;
        assert!(body_polls.load(Ordering::SeqCst) > 0);
        assert_eq!(source_drops.load(Ordering::SeqCst), 1);
        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        assert_no_fallback_dispatch(&handler_calls, &middleware_calls);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[expect(
        clippy::integer_division_remainder_used,
        reason = "tokio::select! expands to internal randomized branch selection arithmetic"
    )]
    async fn cancelled_service_releases_pending_fallback_drain_and_grant() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let body_polls = Arc::new(AtomicUsize::new(0));
        let observed_polls = Arc::clone(&body_polls);
        let grant_drops = Arc::new(AtomicUsize::new(0));
        let observed_grant_drops = Arc::clone(&grant_drops);
        let source_drops = Arc::new(AtomicUsize::new(0));
        let source_drop = DropSignal(Arc::clone(&source_drops));
        let native_body = AxumBody::from_stream(poll_fn(move |_context| {
            let _keep_source_alive = &source_drop;
            assert_eq!(observed_grant_drops.load(Ordering::SeqCst), 0);
            observed_polls.fetch_add(1, Ordering::SeqCst);
            Poll::<Option<Result<Bytes, io::Error>>>::Pending
        }));
        let (app, handler_calls, middleware_calls) =
            fallback_body_app(4_096, Duration::from_secs(5), &grant_drops);
        let mut service = AxumServiceState::from_app(app, executor_handle.clone());
        let request = Request::builder()
            .method("POST")
            .uri("/missing")
            .body(native_body)
            .expect("request");

        service.ready().await.expect("ready");
        let mut response = Box::pin(service.call(request));
        tokio::select! {
            _result = &mut response => panic!("pending drain completed unexpectedly"),
            () = sleep(Duration::from_millis(25)) => {}
        }
        assert!(body_polls.load(Ordering::SeqCst) > 0);
        assert_eq!(grant_drops.load(Ordering::SeqCst), 0);
        assert_eq!(source_drops.load(Ordering::SeqCst), 0);
        drop(response);
        assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
        assert_eq!(source_drops.load(Ordering::SeqCst), 1);
        assert_no_fallback_dispatch(&handler_calls, &middleware_calls);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fallback_refusal_returns_503_without_polling_native_body() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        for path in ["/missing", "/known"] {
            let body_polls = Arc::new(AtomicUsize::new(0));
            let observed_polls = Arc::clone(&body_polls);
            let source_drops = Arc::new(AtomicUsize::new(0));
            let source_drop = DropSignal(Arc::clone(&source_drops));
            let native_body = AxumBody::from_stream(poll_fn(move |_cx| {
                let _keep_source_alive = &source_drop;
                observed_polls.fetch_add(1, Ordering::SeqCst);
                Poll::<Option<Result<Bytes, io::Error>>>::Pending
            }));
            let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
            app.set_ingress_admission_policy(|head| {
                assert!(matches!(
                    head.route_resolution(),
                    RouteResolution::MethodNotAllowed { .. } | RouteResolution::NotFound
                ));
                AdmissionDecision::Refuse {
                    completion: ResponseEgressCompletion::empty(),
                    response: response_builder()
                        .status(StatusCode::SERVICE_UNAVAILABLE)
                        .body(Body::from("fallback unavailable\n"))
                        .expect("refusal response"),
                }
            });
            let request = Request::builder()
                .method("POST")
                .uri(path)
                .body(native_body)
                .expect("request");

            let response = AxumServiceState::from_app(app, executor_handle.clone())
                .ready()
                .await
                .expect("ready")
                .call(request)
                .await
                .expect("response");

            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                to_bytes(response.into_body(), usize::MAX)
                    .await
                    .expect("response body"),
                b"fallback unavailable\n".as_slice()
            );
            assert_eq!(body_polls.load(Ordering::SeqCst), 0);
            assert_eq!(source_drops.load(Ordering::SeqCst), 1);
            assert_no_fallback_dispatch(&handler_calls, &middleware_calls);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn consumed_response_reports_one_host_handoff_with_accepted_bytes() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let router = RouterService::builder()
            .get("/observed", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("ok")
            })
            .build();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let mut app = App::new(router);
        app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
        let mut service = AxumServiceState::from_app(app, executor_handle.clone());
        let request = Request::builder()
            .method("GET")
            .uri("/observed")
            .body(AxumBody::empty())
            .expect("request");

        let response = service.ready().await.unwrap().call(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(response.into_body(), usize::MAX).await.unwrap(),
            b"ok".as_slice()
        );

        let observed = reports.lock().expect("reports lock");
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].outcome, ResponseEgressOutcome::HostHandoff);
        assert_eq!(observed[0].bytes_written, 2);
        assert_eq!(
            observed[0].route.as_ref().map(RouteMetadata::pattern),
            Some("/observed")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn injected_clock_controls_response_write_deadline() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let router = RouterService::builder()
            .get("/deadline", |_ctx: RequestContext| async move {
                Ok::<_, EdgeError>("too late")
            })
            .build();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let start = MonotonicInstant::now();
        let observed_now = Arc::new(Mutex::new(start));
        let clock_now = Arc::clone(&observed_now);
        let policy_now = Arc::clone(&observed_now);
        let mut app = App::new(router);
        app.set_monotonic_clock(MonotonicClock::new(move || {
            *clock_now.lock().expect("clock lock")
        }));
        app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
        app.set_response_egress_policy(move |_head, started_at| {
            let deadline = started_at
                .checked_add(Duration::from_secs(1))
                .expect("write deadline");
            *policy_now.lock().expect("clock lock") = deadline;
            ResponseEgressPolicy {
                write_deadline: Deadline::at_instant(deadline),
            }
        });
        let request = Request::builder()
            .method("GET")
            .uri("/deadline")
            .body(AxumBody::empty())
            .expect("request");

        let response = AxumServiceState::from_app(app, executor_handle.clone())
            .ready()
            .await
            .expect("ready")
            .call(request)
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("fallback body");
        assert_eq!(body, b"response write deadline exceeded".as_slice());
        let observed = reports.lock().expect("reports lock");
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].outcome, ResponseEgressOutcome::DeadlineExceeded);
        assert_eq!(observed[0].elapsed, Duration::from_secs(1));
        assert_eq!(
            observed[0].fallback_disposition,
            Some(ResponseEgressFallbackDisposition::Completed)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn admitted_deadline_reaches_body_cell_as_request_timeout() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let router = RouterService::builder()
            .post("/upload", |ctx: RequestContext| async move {
                let _bytes = ctx.body_bytes(1024).await?;
                Ok::<_, EdgeError>("unexpected success")
            })
            .build();
        let mut app = App::new(router);
        let request_start = MonotonicInstant::now();
        app.set_monotonic_clock(MonotonicClock::new(move || request_start));
        app.set_ingress_admission_policy(move |head| {
            assert_eq!(head.request_start(), request_start);
            AdmissionDecision::Admit {
                completion: ResponseEgressCompletion::empty(),
                grant: IngressGrant::empty(),
                read_deadline: Deadline::at_instant(head.request_start()),
            }
        });
        let mut service = AxumServiceState::from_app(app, executor_handle.clone());
        let request = Request::builder()
            .method("POST")
            .uri("/upload")
            .body(AxumBody::from("data"))
            .expect("request");

        let response = service.ready().await.unwrap().call(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
    }

    #[tokio::test]
    async fn known_empty_first_body_read_retains_sticky_admission_timeout() {
        use edgezero_core::context::BodyKind;

        #[edgezero_core::action]
        async fn read_empty(ctx: RequestContext) -> Result<&'static str, EdgeError> {
            assert_eq!(ctx.body_kind(), BodyKind::Initial);
            let error = ctx
                .body_bytes(0)
                .await
                .expect_err("initial deadline still applies");
            assert_eq!(error.status(), StatusCode::REQUEST_TIMEOUT);
            assert_eq!(ctx.body_kind(), BodyKind::Poisoned);
            assert_eq!(
                ctx.take_body().expect_err("sticky timeout").status(),
                error.status()
            );
            Err(error)
        }

        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let mut app = App::new(RouterService::builder().get("/", read_empty).build());
        app.set_ingress_admission_policy(|head| AdmissionDecision::Admit {
            completion: ResponseEgressCompletion::empty(),
            grant: IngressGrant::empty(),
            read_deadline: Deadline::at_instant(head.request_start()),
        });
        let mut service = AxumServiceState::from_app(app, executor_handle.clone());
        let response = service
            .ready()
            .await
            .expect("service ready")
            .call(Request::new(AxumBody::empty()))
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_config_store_handle_injects_into_request() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        // Hard-cutoff: legacy `ctx.config_handle()` is
        // gone. The service synthesises a one-id `ConfigRegistry`
        // from the wired handle at the dispatch boundary, so
        // `ctx.config_store_default()` resolves the same store.
        let handle = ConfigStoreHandle::new(Arc::new(FixedConfigStore("injected".to_owned())));

        let router = RouterService::builder()
            .get("/check", |ctx: RequestContext| async move {
                let store = ctx
                    .config_store_default()
                    .expect("config store should be present");
                let val = store
                    .get("any_key")
                    .await
                    .expect("config lookup should succeed")
                    .unwrap_or_default();
                let response = response_builder()
                    .status(StatusCode::OK)
                    .body(Body::from(val.as_str()))
                    .expect("response");
                Ok::<_, EdgeError>(response)
            })
            .build();
        let mut service =
            AxumServiceState::new(router, executor_handle.clone()).with_config_store_handle(handle);

        let request = Request::builder()
            .uri("/check")
            .body(AxumBody::empty())
            .unwrap();
        let response = service.ready().await.unwrap().call(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&*body, b"injected");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_kv_handle_injects_into_request() {
        use crate::key_value_store::PersistentKvStore;
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();

        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("test.redb");
        let store: Arc<dyn KvStore> = Arc::new(PersistentKvStore::new(db_path).unwrap());
        let handle = KvHandle::new(Arc::clone(&store));
        handle.put("test_key", &"injected").await.unwrap();

        let router = RouterService::builder()
            .get("/check", |ctx: RequestContext| async move {
                // Hard-cutoff: see
                // `with_config_store_handle_injects_into_request`.
                let kv = ctx.kv_store_default().expect("kv handle should be present");
                let val: String = kv.get_or("test_key", String::new()).await.unwrap();
                let response = response_builder()
                    .status(StatusCode::OK)
                    .body(Body::from(val))
                    .expect("response");
                Ok::<_, EdgeError>(response)
            })
            .build();
        let mut service =
            AxumServiceState::new(router, executor_handle.clone()).with_kv_handle(handle);

        let request = Request::builder()
            .uri("/check")
            .body(AxumBody::empty())
            .unwrap();
        let response = service.ready().await.unwrap().call(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&*body, b"injected");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn kv_registry_wins_over_bare_handle_when_both_wired() {
        // Documents the precedence rule baked into the dispatcher:
        // `self.kv_registry.clone().or_else(|| self.kv_handle.map(...single_id))`.
        // If a caller wires BOTH `.with_kv_registry(...)` and
        // `.with_kv_handle(...)`, the registry wins outright -- the
        // bare handle is NOT used as a fallback for ids the registry
        // doesn't define, and is NOT synthesised into a "default"
        // entry alongside the registry's ids.
        use crate::key_value_store::PersistentKvStore;
        use edgezero_core::store_registry::{KvRegistry, StoreRegistry};
        use std::collections::BTreeMap;

        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let temp_dir = tempfile::tempdir().unwrap();
        let registry_store: Arc<dyn KvStore> =
            Arc::new(PersistentKvStore::new(temp_dir.path().join("registry.redb")).unwrap());
        let registry_handle = KvHandle::new(Arc::clone(&registry_store));
        registry_handle
            .put("marker", &"from_registry")
            .await
            .unwrap();

        let handle_store: Arc<dyn KvStore> =
            Arc::new(PersistentKvStore::new(temp_dir.path().join("handle.redb")).unwrap());
        let bare_handle = KvHandle::new(Arc::clone(&handle_store));
        bare_handle.put("marker", &"from_bare").await.unwrap();

        // Registry binds only `sessions` (NOT `default`). If the
        // dispatcher merged in the bare handle, `default` would
        // resolve to the bare-handle store; the test asserts it does
        // NOT.
        let by_id: BTreeMap<String, KvHandle> = [("sessions".to_owned(), registry_handle)]
            .into_iter()
            .collect();
        let registry: KvRegistry = StoreRegistry::new(by_id, "sessions".to_owned());

        let router = RouterService::builder()
            .get("/probe", |ctx: RequestContext| async move {
                // Registry's id resolves to the registry's store.
                let named = ctx.kv_store("sessions").expect("registry binding");
                let from_named: String = named.get_or("marker", String::new()).await.unwrap();
                // Default ALSO resolves to the registry (registry's
                // own declared default), NOT the bare handle.
                let default = ctx.kv_store_default().expect("registry default");
                let from_default: String = default.get_or("marker", String::new()).await.unwrap();
                // The bare handle's synthesised `default` id is NOT
                // exposed -- registry wins outright.
                let bare_default_visible = ctx.kv_store("default").is_some();
                let response = response_builder()
                    .status(StatusCode::OK)
                    .body(Body::from(format!(
                        "named={from_named} default={from_default} bare_default={bare_default_visible}"
                    )))
                    .expect("response");
                Ok::<_, EdgeError>(response)
            })
            .build();
        // Wire BOTH: registry first, then a bare handle. The bare
        // handle would synthesise a "default" id under the legacy
        // path; the dispatcher's `or_else` precedence must skip it.
        let mut service = AxumServiceState::new(router, executor_handle.clone())
            .with_kv_registry(registry)
            .with_kv_handle(bare_handle);

        let request = Request::builder()
            .uri("/probe")
            .body(AxumBody::empty())
            .unwrap();
        let response = service.ready().await.unwrap().call(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            &*body, b"named=from_registry default=from_registry bare_default=false",
            "registry must win: bare handle is neither merged in nor a fallback"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_kv_handle_synthesises_one_id_registry_under_default() {
        // Verifies the one-id-registry contract for the setup API:
        // `with_kv_handle(h)` wraps `h` in a `KvRegistry` with the
        // logical id `"default"`. So in a handler:
        //   - `ctx.kv_store_default()` must resolve.
        //   - `ctx.kv_store("default")` must resolve to the same handle.
        //   - `ctx.kv_store("any-other-id")` must return None (the
        //     registry has only one id; named lookups for anything
        //     else are misses, not silent fallbacks).
        // This is the precedence guarantee that lets handlers use
        // the named-lookup path uniformly across adapters with one
        // or many declared stores.
        use crate::key_value_store::PersistentKvStore;

        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();

        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("test.redb");
        let store: Arc<dyn KvStore> = Arc::new(PersistentKvStore::new(db_path).unwrap());
        let handle = KvHandle::new(Arc::clone(&store));
        handle.put("k", &"v").await.unwrap();

        let router = RouterService::builder()
            .get("/probe", |ctx: RequestContext| async move {
                let by_default = ctx.kv_store_default().is_some();
                let by_default_name = ctx.kv_store("default").is_some();
                let unknown = ctx.kv_store("custom-id").is_none();
                let response = response_builder()
                    .status(StatusCode::OK)
                    .body(Body::from(format!(
                        "default={by_default} named_default={by_default_name} unknown_is_none={unknown}"
                    )))
                    .expect("response");
                Ok::<_, EdgeError>(response)
            })
            .build();
        let mut service =
            AxumServiceState::new(router, executor_handle.clone()).with_kv_handle(handle);

        let request = Request::builder()
            .uri("/probe")
            .body(AxumBody::empty())
            .unwrap();
        let response = service.ready().await.unwrap().call(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            &*body, b"default=true named_default=true unknown_is_none=true",
            "synthesised one-id registry: default + named-`default` resolve; unknown id misses"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn service_without_config_store_handle_still_works() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let router = RouterService::builder()
            .get("/no-config", |ctx: RequestContext| async move {
                // Hard-cutoff: with no handle and no
                // registry wired, the registry-aware accessor
                // returns None — same observable result as the
                // legacy `config_handle().is_some()` check.
                let has_config = ctx.config_store_default().is_some();
                let response = response_builder()
                    .status(StatusCode::OK)
                    .body(Body::from(format!("has_config={has_config}")))
                    .expect("response");
                Ok::<_, EdgeError>(response)
            })
            .build();
        let mut service = AxumServiceState::new(router, executor_handle.clone());

        let request = Request::builder()
            .uri("/no-config")
            .body(AxumBody::empty())
            .unwrap();
        let response = service.ready().await.unwrap().call(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&*body, b"has_config=false");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_secret_handle_injects_into_request() {
        use bytes::Bytes;
        use edgezero_core::secret_store::{InMemorySecretStore, SecretHandle};
        use std::sync::Arc;
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();

        // Hard-cutoff: the service synthesises a one-id
        // `SecretRegistry` from `with_secret_handle`, binding the
        // handle under the platform store name `"default"`. The
        // fixture keys mirror that bound name (`"default/<key>"`)
        // so the registry-aware lookup resolves.
        let handle = SecretHandle::new(Arc::new(InMemorySecretStore::new([(
            "default/__EDGEZERO_SERVICE_TEST_SECRET__",
            Bytes::from("injected_value"),
        )])));
        let router = RouterService::builder()
            .get("/check", |ctx: RequestContext| async move {
                // `BoundSecretStore::get_bytes(key)` is single-arg —
                // the platform store name is bound by the
                // dispatcher's synthesis.
                let secrets = ctx
                    .secret_store_default()
                    .expect("secret store should be present");
                let val = secrets
                    .get_bytes("__EDGEZERO_SERVICE_TEST_SECRET__")
                    .await
                    .unwrap()
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .unwrap_or_default();
                let response = response_builder()
                    .status(StatusCode::OK)
                    .body(Body::from(val))
                    .expect("response");
                Ok::<_, EdgeError>(response)
            })
            .build();
        let mut service =
            AxumServiceState::new(router, executor_handle.clone()).with_secret_handle(handle);

        let request = Request::builder()
            .uri("/check")
            .body(AxumBody::empty())
            .unwrap();
        let response = service.ready().await.unwrap().call(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&*body, b"injected_value");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn service_without_kv_handle_still_works() {
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();
        let router = RouterService::builder()
            .get("/no-kv", |ctx: RequestContext| async move {
                // Hard-cutoff: see
                // `service_without_config_store_handle_still_works`.
                let has_kv = ctx.kv_store_default().is_some();
                let response = response_builder()
                    .status(StatusCode::OK)
                    .body(Body::from(format!("has_kv={has_kv}")))
                    .expect("response");
                Ok::<_, EdgeError>(response)
            })
            .build();
        let mut service = AxumServiceState::new(router, executor_handle.clone());

        let request = Request::builder()
            .uri("/no-kv")
            .body(AxumBody::empty())
            .unwrap();
        let response = service.ready().await.unwrap().call(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&*body, b"has_kv=false");
    }

    /// Two-id KV registry: `ctx.kv_store("sessions")` and
    /// `ctx.kv_store("cache")` must each resolve to their own backing store.
    /// `ctx.kv_store_default()` must resolve to the registered default id.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_kv_registry_resolves_named_and_default() {
        use crate::key_value_store::PersistentKvStore;
        use edgezero_core::store_registry::{KvRegistry, StoreRegistry};
        use std::collections::BTreeMap;
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();

        let temp_dir = tempfile::tempdir().unwrap();

        let sessions_store: Arc<dyn KvStore> =
            Arc::new(PersistentKvStore::new(temp_dir.path().join("sessions.redb")).unwrap());
        let sessions_handle = KvHandle::new(Arc::clone(&sessions_store));
        sessions_handle
            .put("greeting", &"hello-from-sessions")
            .await
            .unwrap();

        let cache_store: Arc<dyn KvStore> =
            Arc::new(PersistentKvStore::new(temp_dir.path().join("cache.redb")).unwrap());
        let cache_handle = KvHandle::new(Arc::clone(&cache_store));
        cache_handle
            .put("greeting", &"hello-from-cache")
            .await
            .unwrap();

        let by_id: BTreeMap<String, KvHandle> = [
            ("sessions".to_owned(), sessions_handle),
            ("cache".to_owned(), cache_handle),
        ]
        .into_iter()
        .collect();
        let registry: KvRegistry = StoreRegistry::new(by_id, "sessions".to_owned());

        let router = RouterService::builder()
            .get("/named/{id}", |ctx: RequestContext| async move {
                let id = ctx
                    .path_params()
                    .get("id")
                    .map(ToOwned::to_owned)
                    .unwrap_or_default();
                let store = ctx
                    .kv_store(&id)
                    .ok_or_else(|| EdgeError::not_found(format!("kv id `{id}` not registered")))?;
                let value: String = store.get_or("greeting", String::new()).await.unwrap();
                let response = response_builder()
                    .status(StatusCode::OK)
                    .body(Body::from(value))
                    .expect("response");
                Ok::<_, EdgeError>(response)
            })
            .get("/default", |ctx: RequestContext| async move {
                let store = ctx
                    .kv_store_default()
                    .expect("default kv store is registered");
                let value: String = store.get_or("greeting", String::new()).await.unwrap();
                let response = response_builder()
                    .status(StatusCode::OK)
                    .body(Body::from(value))
                    .expect("response");
                Ok::<_, EdgeError>(response)
            })
            .build();
        let service =
            AxumServiceState::new(router, executor_handle.clone()).with_kv_registry(registry);

        assert_eq!(
            body_at(&service, "/named/sessions").await,
            "hello-from-sessions"
        );
        assert_eq!(body_at(&service, "/named/cache").await, "hello-from-cache");
        assert_eq!(body_at(&service, "/default").await, "hello-from-sessions");
    }

    /// Unknown ids on a wired registry yield `None` — strict lookup, no
    /// fallback to the default. The handler returns 404 in that case.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn kv_registry_lookup_is_strict_for_unknown_ids() {
        use crate::key_value_store::PersistentKvStore;
        use edgezero_core::store_registry::{KvRegistry, StoreRegistry};
        use std::collections::BTreeMap;
        let executor_owner = AxumOutboundExecutor::new();
        let executor_handle = executor_owner.handle();

        let temp_dir = tempfile::tempdir().unwrap();
        let only_store: Arc<dyn KvStore> =
            Arc::new(PersistentKvStore::new(temp_dir.path().join("only.redb")).unwrap());
        let only_handle = KvHandle::new(Arc::clone(&only_store));

        let by_id: BTreeMap<String, KvHandle> =
            [("only".to_owned(), only_handle)].into_iter().collect();
        let registry: KvRegistry = StoreRegistry::new(by_id, "only".to_owned());

        let router = RouterService::builder()
            .get("/lookup/{id}", |ctx: RequestContext| async move {
                let id = ctx
                    .path_params()
                    .get("id")
                    .map(ToOwned::to_owned)
                    .unwrap_or_default();
                let present = ctx.kv_store(&id).is_some();
                let response = response_builder()
                    .status(StatusCode::OK)
                    .body(Body::from(format!("present={present}")))
                    .expect("response");
                Ok::<_, EdgeError>(response)
            })
            .build();
        let service =
            AxumServiceState::new(router, executor_handle.clone()).with_kv_registry(registry);

        assert_eq!(body_at(&service, "/lookup/only").await, "present=true");
        assert_eq!(body_at(&service, "/lookup/missing").await, "present=false");
    }

    /// Send a GET request through `service` and return the response body as a UTF-8 string.
    /// Lifted out of the registry-aware tests so each can stay flat (clippy
    /// `items_after_statements` rejects nested `async fn` definitions).
    async fn body_at(service: &AxumServiceState, path: &str) -> String {
        let request = Request::builder()
            .uri(path)
            .body(AxumBody::empty())
            .unwrap();
        let mut svc = service.clone();
        let response = svc.ready().await.unwrap().call(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    }
}
