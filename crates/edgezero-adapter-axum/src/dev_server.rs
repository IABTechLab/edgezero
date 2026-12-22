#![expect(
    clippy::pub_use,
    reason = "validated options retain the existing dev_server API location"
)]

use std::any::Any;
use std::collections::BTreeMap;
use std::env::vars_os;
use std::ffi::OsString;
use std::fs;
use std::future::{self, Future};
use std::io::{self, ErrorKind};
#[cfg(test)]
use std::iter;
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process;
use std::sync::Arc;
use std::time::Duration;

use crate::after_response::AfterResponseTracker;
use crate::diagnostics::{NativeDiagnosticsHandle, NativeSession};
use crate::outbound_executor::{AxumOutboundExecutor, AxumOutboundExecutorHandle};
pub use crate::run_options::AxumRunOptions;
use crate::run_options::{
    JsonBodyLimit, config_path, failure, geo_setting, native_limit_setting, native_request_setting,
    native_settings,
};
use crate::trusted_proxy::TrustedProxyPolicy;
use anyhow::Context as _;
use edgezero_core::probe::LifecyclePhase;
use futures_util::FutureExt as _;
use futures_util::StreamExt as _;
use futures_util::future::{Either, select};
use futures_util::stream::FuturesUnordered;
use tokio::net::TcpListener as TokioTcpListener;
use tokio::runtime::Builder as RuntimeBuilder;
use tokio::signal;
use tokio::sync::oneshot::{Receiver as ShutdownReceiver, Sender as ShutdownSender, channel};
use tokio::sync::watch;
use tokio::task::spawn_blocking;
use tokio::time::sleep;

use edgezero_core::addr;
use edgezero_core::app::{App, Hooks, StoreMetadata, StoresMetadata};
use edgezero_core::config_store::{ConfigStoreError, ConfigStoreHandle, ConfigStoreOpenFailure};
use edgezero_core::env_config::EnvConfig;
use edgezero_core::key_value_store::{KvError, KvHandle};
use edgezero_core::logging::{BOOT_LOG_LEVEL, BOOT_LOG_TARGET, resolve_logging_level};
use edgezero_core::manifest::BakedManifest;
#[cfg(test)]
use edgezero_core::router::RouterService;
use edgezero_core::secret_store::SecretHandle;
use edgezero_core::store_registry::{
    BoundSecretStore, ConfigRegistry, ConfigStoreBinding, KvRegistry, SecretRegistry, StoreRegistry,
};
use edgezero_core::{RecordLayout, RecordStoreRequirements};
use log::{Level, LevelFilter};
use simple_logger::SimpleLogger;
use tokio::task::yield_now;
use tokio::time::{Instant as NativeInstant, sleep_until};

use crate::config_store::AxumConfigStore;
use crate::config_store_limits::ConfigStoreLimits;
use crate::connection::{ConnectionExit, serve_http1_with_shutdown};
use crate::geo::{self, NativeGeo};
use crate::ingress_config::AxumIngressConfig;
use crate::ja4::{Ja4Selection, TrustedJa4Header};
use crate::key_value_store::{KvOpenFailure, PersistentKvStore, RecordsUpgradeRequired};
use crate::native_stores::{self, NativeSourcePlan, NativeStoreOverrides, NativeStoreSource};
use crate::outbound::AxumOutboundClient;
use crate::response::EgressConnection;
use crate::secret_store::EnvSecretStore;
use crate::service::AxumServiceState;

/// Local application-owned startup work, borrowing the unshared App and prepared stores.
pub type LocalStartupFuture<'startup> =
    Pin<Box<dyn Future<Output = Result<(), edgezero_core::EdgeError>> + 'startup>>;

/// The exact registries prepared for requests. Handles may be cloned by the application;
/// retained KV clones must be released by their owners before reopening or backing up.
#[derive(Default)]
pub struct PreparedStores {
    config: Option<ConfigRegistry>,
    kv: Option<KvRegistry>,
    secrets: Option<SecretRegistry>,
}

impl PreparedStores {
    #[must_use]
    #[inline]
    pub fn config(&self) -> Option<&ConfigRegistry> {
        self.config.as_ref()
    }

    #[must_use]
    #[inline]
    pub fn kv(&self) -> Option<&KvRegistry> {
        self.kv.as_ref()
    }

    #[must_use]
    #[inline]
    pub fn secrets(&self) -> Option<&SecretRegistry> {
        self.secrets.as_ref()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum KvInitRequirement {
    Optional,
    Required,
}

/// Configuration used when running the dev server embedding `EdgeZero` into Axum.
#[derive(Clone)]
pub struct AxumDevServerConfig {
    pub addr: SocketAddr,
    /// Handle SIGINT by cancelling owned connections. Does not register SIGTERM.
    pub enable_ctrl_c: bool,
    /// Validated listener, parser and idle-plus-header limits.
    pub ingress: AxumIngressConfig,
}

impl Default for AxumDevServerConfig {
    #[inline]
    fn default() -> Self {
        Self {
            addr: SocketAddr::from((addr::DEFAULT_HOST, addr::DEFAULT_PORT)),
            enable_ctrl_c: true,
            ingress: AxumIngressConfig::default(),
        }
    }
}

/// Optional store handles attached to every request processed by the dev server.
///
/// A bare handle becomes the `default` binding unless its registry is supplied.
#[derive(Default)]
struct Stores {
    config_registry: Option<ConfigRegistry>,
    config_store: Option<ConfigStoreHandle>,
    kv: Option<KvHandle>,
    kv_registry: Option<KvRegistry>,
    secret_registry: Option<SecretRegistry>,
    secrets: Option<SecretHandle>,
}

/// Blocking dev server runner used by the `EdgeZero` CLI.
pub struct AxumDevServer {
    app: App,
    config: AxumDevServerConfig,
    json_body_limit: JsonBodyLimit,
    native: NativeHosting,
    stores: Stores,
}

impl AxumDevServer {
    #[cfg(any(test, feature = "test-utils"))]
    pub(crate) async fn bind_listener(&self) -> anyhow::Result<TokioTcpListener> {
        TokioTcpListener::bind(self.config.addr)
            .await
            .with_context(|| format!("failed to bind dev server to {}", self.config.addr))
    }

    #[must_use]
    #[inline]
    pub fn new(app: App) -> Self {
        Self {
            app,
            config: AxumDevServerConfig::default(),
            json_body_limit: JsonBodyLimit::DEFAULT,
            native: NativeHosting::default(),
            stores: Stores::default(),
        }
    }

    /// # Errors
    /// Returns an error if the dev server fails to bind, the Tokio runtime fails to start, or the underlying request loop returns an error.
    #[inline]
    pub fn run(self) -> anyhow::Result<()> {
        let Self {
            app,
            config,
            stores,
            json_body_limit,
            native,
        } = self;
        run_local(
            ListenerSource::Bind(config.addr),
            RunMode::Development {
                ctrl_c: config.enable_ctrl_c,
            },
            config.ingress,
            future::pending::<()>(),
            async move { prepare_transport(app, stores.into(), json_body_limit, native) },
        )
    }

    /// Serves this assembled application through the bounded HTTP/1 listener and local executor.
    ///
    /// The supplied listener's address wins over `config.addr`. Resolving `shutdown` cancels
    /// active connections instead of draining their responses, then waits for worker cleanup.
    /// Dropping this future also signals cancellation but cannot await its completion.
    /// Platform metadata and policies are retained; foreign provider request contexts are absent.
    ///
    /// # Errors
    /// Returns listener adoption, runtime, worker or serving failures.
    #[inline]
    pub async fn serve<Shutdown>(
        self,
        listener: TokioTcpListener,
        shutdown: Shutdown,
    ) -> anyhow::Result<()>
    where
        Shutdown: future::Future<Output = ()>,
    {
        let AxumDevServer {
            app,
            config,
            stores,
            json_body_limit,
            native,
        } = self;
        serve_with_stores(
            app,
            listener,
            config.enable_ctrl_c,
            config.ingress,
            stores,
            json_body_limit,
            native,
            shutdown,
        )
        .await
    }

    #[must_use]
    #[inline]
    pub fn with_config(app: App, config: AxumDevServerConfig) -> Self {
        Self {
            app,
            config,
            json_body_limit: JsonBodyLimit::DEFAULT,
            native: NativeHosting::default(),
            stores: Stores::default(),
        }
    }

    #[must_use]
    #[inline]
    pub fn with_config_registry(mut self, registry: ConfigRegistry) -> Self {
        self.stores.config_registry = Some(registry);
        self
    }

    #[must_use]
    #[inline]
    pub fn with_config_store(mut self, handle: ConfigStoreHandle) -> Self {
        self.stores.config_store = Some(handle);
        self
    }

    /// Shares managed counters and the optional native observer with the runner.
    #[must_use]
    #[inline]
    pub fn with_diagnostics(mut self, diagnostics: NativeDiagnosticsHandle) -> Self {
        self.native.diagnostics = diagnostics;
        self
    }

    /// Selects the ceiling for framework-managed JSON buffering, in bytes.
    ///
    /// # Errors
    /// Rejects zero and values above the collector's representable capacity.
    #[inline]
    pub fn with_json_body_limit_bytes(mut self, limit: usize) -> anyhow::Result<Self> {
        self.json_body_limit = JsonBodyLimit::new(limit)?;
        Ok(self)
    }

    /// Attach a KV store to the dev server.
    ///
    /// The handle is shared across all requests, making the `Kv` extractor
    /// available in handlers.
    #[must_use]
    #[inline]
    pub fn with_kv_handle(mut self, handle: KvHandle) -> Self {
        self.stores.kv = Some(handle);
        self
    }

    /// Attach an id-keyed KV registry to the dev server.
    #[must_use]
    #[inline]
    pub fn with_kv_registry(mut self, registry: KvRegistry) -> Self {
        self.stores.kv_registry = Some(registry);
        self
    }

    /// Controls only default request records, not observers or counters.
    #[must_use]
    #[inline]
    pub fn with_request_records(mut self, enabled: bool) -> Self {
        self.native.request_records = enabled;
        self
    }

    /// Attach a secret store to the dev server.
    ///
    /// The handle is shared across all requests, making the `Secrets` extractor
    /// available in handlers.
    #[must_use]
    #[inline]
    pub fn with_secret_handle(mut self, handle: SecretHandle) -> Self {
        self.stores.secrets = Some(handle);
        self
    }

    /// Attach an id-keyed secret registry to the dev server.
    #[must_use]
    #[inline]
    pub fn with_secret_registry(mut self, registry: SecretRegistry) -> Self {
        self.stores.secret_registry = Some(registry);
        self
    }

    /// Reads the client's JA4 from a trusted TLS-terminating proxy's header.
    ///
    /// [`Self::run`] and [`Self::serve`] fail before listening when the header is `Forwarded`
    /// or an `X-Forwarded-*` name, because the listener strips those before it reads JA4.
    #[must_use]
    #[inline]
    pub fn with_trusted_ja4_header(mut self, config: TrustedJa4Header) -> Self {
        self.native.ja4 = Some(Ja4Selection::Generic(config));
        self
    }

    /// Uses an explicit incoming-proxy policy, ignoring ambient proxy settings.
    #[must_use]
    #[inline]
    pub fn with_trusted_proxy_policy(mut self, policy: TrustedProxyPolicy) -> Self {
        self.native.policy = policy;
        self
    }
}

impl From<Stores> for PreparedStores {
    #[inline]
    fn from(stores: Stores) -> Self {
        Self {
            config: stores.config_registry.or_else(|| {
                stores.config_store.map(|handle| {
                    ConfigRegistry::single_id(
                        "default".to_owned(),
                        ConfigStoreBinding {
                            handle,
                            default_key: "default".to_owned(),
                        },
                    )
                })
            }),
            kv: stores.kv_registry.or_else(|| {
                stores
                    .kv
                    .map(|handle| KvRegistry::single_id("default".to_owned(), handle))
            }),
            secrets: stores.secret_registry.or_else(|| {
                stores.secrets.map(|handle| {
                    SecretRegistry::single_id(
                        "default".to_owned(),
                        BoundSecretStore::new(handle, "default".to_owned()),
                    )
                })
            }),
        }
    }
}

#[derive(Clone)]
struct NativeHosting {
    diagnostics: NativeDiagnosticsHandle,
    geo: NativeGeo,
    ja4: Option<Ja4Selection>,
    policy: TrustedProxyPolicy,
    request_records: bool,
}

impl Default for NativeHosting {
    fn default() -> Self {
        Self {
            diagnostics: NativeDiagnosticsHandle::new(),
            geo: NativeGeo::default(),
            ja4: None,
            policy: TrustedProxyPolicy::no_trust(),
            request_records: true,
        }
    }
}

type PreparedApp = (
    App,
    PreparedStores,
    Arc<reqwest::Client>,
    JsonBodyLimit,
    NativeHosting,
);
type ConnectionResult = Result<Result<ConnectionExit, hyper::Error>, Box<dyn Any + Send>>;
type Connections = FuturesUnordered<Pin<Box<dyn Future<Output = ConnectionResult>>>>;

enum ListenerSource {
    Bind(SocketAddr),
    Prebound(StdTcpListener),
}

#[derive(Clone, Copy)]
enum RunMode {
    Development { ctrl_c: bool },
    ProductionEmbedded(Duration),
    ProductionStandalone(Duration),
}

impl RunMode {
    const fn grace(self) -> Duration {
        match self {
            Self::Development { .. } => Duration::ZERO,
            Self::ProductionEmbedded(grace) | Self::ProductionStandalone(grace) => grace,
        }
    }
}

struct Signals {
    #[cfg(unix)]
    interrupt: signal::unix::Signal,
    #[cfg(unix)]
    terminate: Option<signal::unix::Signal>,
}

#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "registration precedes observation in this lifecycle owner"
)]
impl Signals {
    fn register(mode: RunMode) -> anyhow::Result<Option<Self>> {
        if matches!(
            mode,
            RunMode::Development { ctrl_c: false } | RunMode::ProductionEmbedded(_)
        ) {
            return Ok(None);
        }
        #[cfg(unix)]
        {
            let interrupt = signal::unix::signal(signal::unix::SignalKind::interrupt())
                .map_err(|_error| signal_registration_failure(mode, "SIGINT"))?;
            let terminate = if matches!(mode, RunMode::ProductionStandalone(_)) {
                Some(
                    signal::unix::signal(signal::unix::SignalKind::terminate())
                        .map_err(|_error| signal_registration_failure(mode, "SIGTERM"))?,
                )
            } else {
                None
            };
            Ok(Some(Self {
                interrupt,
                terminate,
            }))
        }
        #[cfg(not(unix))]
        {
            Ok(Some(Self {}))
        }
    }

    async fn next(&mut self) -> anyhow::Result<()> {
        #[cfg(unix)]
        {
            let received = if let Some(terminate) = &mut self.terminate {
                tokio::select! {
                    received = self.interrupt.recv() => received,
                    received = terminate.recv() => received,
                }
            } else {
                self.interrupt.recv().await
            };
            received.ok_or_else(|| failure("signals", "termination", "observation closed"))
        }
        #[cfg(not(unix))]
        {
            signal::ctrl_c()
                .await
                .map_err(|_error| failure("signals", "SIGINT", "registration failed"))
        }
    }
}

fn kv_init_requirement(stores: StoresMetadata) -> KvInitRequirement {
    if stores.kv.is_some() {
        KvInitRequirement::Required
    } else {
        KvInitRequirement::Optional
    }
}

fn kv_store_file_name(store_name: &str) -> String {
    format!(
        "kv-{}-{:016x}.redb",
        store_name_slug(store_name),
        stable_store_name_hash(store_name)
    )
}

fn kv_store_path(store_name: &str) -> PathBuf {
    PathBuf::from(".edgezero").join(kv_store_file_name(store_name))
}

fn store_name_slug(store_name: &str) -> String {
    const MAX_SLUG_LEN: usize = 24;

    let mut slug = String::with_capacity(MAX_SLUG_LEN);
    let mut last_was_separator = false;
    for ch in store_name.chars() {
        let mapped = ch.is_ascii_alphanumeric().then(|| ch.to_ascii_lowercase());

        match mapped {
            Some(lower_ch) => {
                if slug.len() == MAX_SLUG_LEN {
                    break;
                }
                slug.push(lower_ch);
                last_was_separator = false;
            }
            None if !slug.is_empty() && !last_was_separator => {
                if slug.len() == MAX_SLUG_LEN {
                    break;
                }
                slug.push('-');
                last_was_separator = true;
            }
            None => {}
        }
    }

    while slug.ends_with('-') {
        slug.pop();
    }

    if slug.is_empty() {
        "store".to_owned()
    } else {
        slug
    }
}

fn stable_store_name_hash(store_name: &str) -> u64 {
    // Deterministic FNV-1a keeps local KV file names stable across processes.
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in store_name.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0001_0000_01b3);
    }
    hash
}

/// Anchor a `.edgezero`-relative store path at the project root (the
/// ancestor holding `edgezero.toml`), the SAME directory `config push` /
/// provision write `.edgezero` into, so the runtime and the CLI agree
/// regardless of launch cwd -- a registry `serve` launches this binary with
/// cwd = the adapter crate, NOT the project root, so a bare relative
/// `.edgezero` would land KV state in the crate dir. Falls back to the
/// cwd-relative path in a deployed binary with no `edgezero.toml` alongside,
/// matching [`AxumConfigStore::local_path`].
fn anchor_at_project_root(relative: PathBuf) -> PathBuf {
    use crate::config_store::find_project_root_dir;
    match find_project_root_dir() {
        Some(root) => root.join(relative),
        None => relative,
    }
}

#[cfg(test)]
fn kv_handle_from_path(kv_path: &Path) -> Result<KvHandle, KvOpenFailure> {
    kv_handle_from_path_with_records(kv_path, None)
}

fn kv_handle_from_path_with_records(
    kv_path: &Path,
    layout: Option<&RecordLayout>,
) -> Result<KvHandle, KvOpenFailure> {
    if let Some(parent) = kv_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| KvOpenFailure::create_directory(error.kind()))?;
    }
    let store = match layout {
        Some(declared_layout) => PersistentKvStore::new_records(kv_path, declared_layout.clone())
            .map_err(record_open_failure)?,
        None => PersistentKvStore::open(kv_path)?,
    };
    let kv_store = Arc::new(store);
    log::info!("KV store: {}", kv_path.display());
    Ok(KvHandle::new(kv_store))
}

/// Keeps a record-bound open's unavailable storage and pre-redb-5 tables distinct from its
/// format checks.
fn record_open_failure(error: KvError) -> KvOpenFailure {
    if matches!(error, KvError::Unavailable) {
        KvOpenFailure::Unavailable
    } else if matches!(&error, KvError::Internal(source) if source.is::<RecordsUpgradeRequired>()) {
        KvOpenFailure::UpgradeRequired
    } else {
        KvOpenFailure::Initialize(error)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "embedding transfers its exact app, stores, validated native policies and stop owner"
)]
async fn serve_with_stores(
    app: App,
    listener: TokioTcpListener,
    enable_ctrl_c: bool,
    ingress: AxumIngressConfig,
    stores: Stores,
    json_body_limit: JsonBodyLimit,
    native: NativeHosting,
    shutdown: impl future::Future<Output = ()>,
) -> anyhow::Result<()> {
    struct ShutdownOnDrop(Option<ShutdownSender<()>>);

    impl Drop for ShutdownOnDrop {
        fn drop(&mut self) {
            if let Some(sender) = self.0.take() {
                let _sent = sender.send(());
            }
        }
    }

    let native_listener = listener
        .into_std()
        .context("failed to release tokio listener")?;
    let (shutdown_sender, shutdown_receiver) = channel();
    let shutdown_guard = ShutdownOnDrop(Some(shutdown_sender));
    let worker = spawn_blocking(move || {
        serve_local(
            app,
            native_listener,
            enable_ctrl_c,
            ingress,
            stores,
            json_body_limit,
            native,
            shutdown_receiver,
        )
    });
    let result = match select(worker, Box::pin(shutdown)).await {
        Either::Left((result, _shutdown)) => result,
        Either::Right(((), pending_worker)) => {
            drop(shutdown_guard);
            return pending_worker.await.context("axum server thread failed")?;
        }
    };
    drop(shutdown_guard);
    result.context("axum server thread failed")?
}

#[expect(
    clippy::too_many_arguments,
    reason = "the blocking bridge owns the same app, listener, stores, policies and stop source"
)]
fn serve_local(
    app: App,
    std_listener: StdTcpListener,
    enable_ctrl_c: bool,
    ingress: AxumIngressConfig,
    stores: Stores,
    json_body_limit: JsonBodyLimit,
    native: NativeHosting,
    shutdown_receiver: ShutdownReceiver<()>,
) -> anyhow::Result<()> {
    run_local(
        ListenerSource::Prebound(std_listener),
        RunMode::Development {
            ctrl_c: enable_ctrl_c,
        },
        ingress,
        async move {
            let _closed = shutdown_receiver.await;
        },
        async move { prepare_transport(app, stores.into(), json_body_limit, native) },
    )
}

fn adopt_listener(source: ListenerSource) -> anyhow::Result<TokioTcpListener> {
    let listener = match source {
        ListenerSource::Bind(addr) => StdTcpListener::bind(addr).map_err(|error| {
            let kind = error.kind();
            let category = if kind == ErrorKind::AddrInUse {
                "address in use"
            } else if kind == ErrorKind::AddrNotAvailable {
                "address not available"
            } else if kind == ErrorKind::PermissionDenied {
                "permission denied"
            } else {
                "bind failed"
            };
            failure("bind", "listener", category)
        })?,
        ListenerSource::Prebound(listener) => listener,
    };
    listener
        .set_nonblocking(true)
        .map_err(|_error| failure("bind", "listener", "nonblocking setup failed"))?;
    TokioTcpListener::from_std(listener)
        .map_err(|_error| failure("bind", "listener", "runtime adoption failed"))
}

fn prepare_transport(
    app: App,
    stores: PreparedStores,
    json_body_limit: JsonBodyLimit,
    native: NativeHosting,
) -> anyhow::Result<PreparedApp> {
    let transport = AxumOutboundClient::try_transport()
        .map_err(|_error| failure("transport", "HTTP client", "initialization failed"))?;
    Ok((app, stores, transport, json_body_limit, native))
}

#[cfg(unix)]
fn signal_registration_failure(mode: RunMode, subject: &'static str) -> anyhow::Error {
    log_native_lifecycle(
        LifecyclePhase::Starting,
        "signal_registration_failed",
        mode.grace(),
        true,
    );
    failure("signals", subject, "registration failed")
}

async fn next_signal(signals: &mut Option<Signals>) -> anyhow::Result<()> {
    match signals {
        Some(source) => source.next().await,
        None => future::pending().await,
    }
}

fn run_local<Prepare, Stop>(
    listener: ListenerSource,
    mode: RunMode,
    ingress: AxumIngressConfig,
    stop: Stop,
    prepare: Prepare,
) -> anyhow::Result<()>
where
    Prepare: Future<Output = anyhow::Result<PreparedApp>>,
    Stop: Future<Output = ()>,
{
    let grace = mode.grace();
    let runtime = RuntimeBuilder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_error| {
            log_native_lifecycle(
                LifecyclePhase::Starting,
                "runtime_creation_failed",
                grace,
                true,
            );
            failure("runtime", "local runner", "creation failed")
        })?;
    let mut executor = AxumOutboundExecutor::new();
    let executor_handle = executor.handle();
    runtime.block_on(executor.run_until(async move {
        let mut signals = match mode {
            RunMode::Development { .. } | RunMode::ProductionEmbedded(_) => None,
            RunMode::ProductionStandalone(_) => Signals::register(mode)?,
        };
        let (phase, reader) = watch::channel(LifecyclePhase::Starting);
        log_native_lifecycle(LifecyclePhase::Starting, "starting", grace, false);
        let result = run_owned(
            listener,
            mode,
            ingress,
            stop,
            prepare,
            &mut signals,
            &phase,
            reader,
            executor_handle,
        )
        .await;
        phase.send_replace(LifecyclePhase::Stopped);
        log_native_lifecycle(
            LifecyclePhase::Stopped,
            if result.is_ok() {
                "stopped"
            } else {
                "runner_failed"
            },
            grace,
            result.is_err(),
        );
        result
    }))
}

#[expect(
    clippy::too_many_arguments,
    reason = "one lifecycle owner carries the validated ingress policy and stop sources"
)]
#[expect(
    clippy::too_many_lines,
    reason = "one lifecycle owner keeps startup, admission, bounded accepts and draining in order"
)]
async fn run_owned<Prepare, Stop>(
    listener_source: ListenerSource,
    mode: RunMode,
    ingress: AxumIngressConfig,
    stop: Stop,
    prepare: Prepare,
    signals: &mut Option<Signals>,
    phase: &watch::Sender<LifecyclePhase>,
    reader: watch::Receiver<LifecyclePhase>,
    executor: AxumOutboundExecutorHandle,
) -> anyhow::Result<()>
where
    Prepare: Future<Output = anyhow::Result<PreparedApp>>,
    Stop: Future<Output = ()>,
{
    let grace = mode.grace();
    let report_url = matches!(mode, RunMode::Development { .. })
        && matches!(listener_source, ListenerSource::Bind(_));
    tokio::pin!(stop);
    tokio::pin!(prepare);
    let prepared = tokio::select! {
        biased;
        signal = next_signal(signals) => {
            signal?;
            phase.send_replace(LifecyclePhase::Draining);
            log_native_lifecycle(LifecyclePhase::Draining, "signal_stop", grace, false);
            return Ok(());
        }
        () = &mut stop => {
            phase.send_replace(LifecyclePhase::Draining);
            log_native_lifecycle(LifecyclePhase::Draining, "stop_requested", grace, false);
            return Ok(());
        }
        prepared = &mut prepare => prepared.inspect_err(|_error| log_native_lifecycle(LifecyclePhase::Starting, "startup_failed", grace, true))?,
    };
    let after_response = AfterResponseTracker::default();
    let service = prepare_service(prepared, ingress, reader.clone(), executor)
        .inspect_err(|_error| {
            log_native_lifecycle(LifecyclePhase::Starting, "startup_failed", grace, true);
        })?
        .with_after_response_tracker(after_response.clone());
    // Give stop observation another poll before bind/adoption and readiness.
    let listener = tokio::select! {
        biased;
        signal = next_signal(signals) => { signal?; phase.send_replace(LifecyclePhase::Draining); log_native_lifecycle(LifecyclePhase::Draining, "signal_stop", grace, false); return Ok(()); }
        () = &mut stop => { phase.send_replace(LifecyclePhase::Draining); log_native_lifecycle(LifecyclePhase::Draining, "stop_requested", grace, false); return Ok(()); }
        result = async { yield_now().await; adopt_listener(listener_source) } => result?,
    };
    if matches!(mode, RunMode::Development { .. }) {
        *signals = Signals::register(mode)?;
    }
    announce_ready(&listener, phase, report_url, grace)?;
    let mut tasks = Connections::new();
    let mut outcome = Ok(());
    {
        let accept_next = || listener.accept();
        let accepted = accept_with_retry(accept_next);
        tokio::pin!(accepted);
        loop {
            tokio::select! {
                biased;
                signal = next_signal(signals) => { outcome = signal; break; }
                () = &mut stop => break,
                Some(result) = tasks.next(), if !tasks.is_empty() => {
                    report_connection_exit(&result);
                }
                result = &mut accepted => {
                    accepted.set(accept_with_retry(accept_next));
                    match result {
                        Ok((stream, remote_addr)) => {
                            if tasks.len() >= ingress.max_connections() {
                                drop(stream);
                                continue;
                            }
                            let responses = EgressConnection::default();
                            let (activity, connection_guard) = service.connection_activity();
                            let connection_service = service.for_connection(remote_addr, responses.clone()).with_activity(activity);
                            let connection = serve_http1_with_shutdown(stream, connection_service, responses, Some(reader.clone()), ingress);
                            tasks.push(Box::pin(async move {
                                let _guard = connection_guard;
                                AssertUnwindSafe(connection).catch_unwind().await
                            }));
                        }
                        Err(_error) => {
                            outcome = Err(failure("runner", "listener", "accept failed"));
                            break;
                        }
                    }
                }
            }
        }
    }
    phase.send_replace(LifecyclePhase::Draining);
    log_native_lifecycle(
        LifecyclePhase::Draining,
        if outcome.is_ok() {
            "drain_requested"
        } else {
            "runner_failed"
        },
        grace,
        outcome.is_err(),
    );
    drop(listener);
    let result = match mode {
        RunMode::Development { .. } => {
            tasks.clear();
            outcome
        }
        RunMode::ProductionEmbedded(_) | RunMode::ProductionStandalone(_) => {
            drain_tasks(&mut tasks, &after_response, grace, signals, outcome).await
        }
    };
    // Pending tasks are cancelled when the executor drops, whichever way shutdown ended.
    after_response.warn_abandoned();
    // Service/registry clones are dropped only after every owned connection settles.
    drop(service);
    result
}

fn prepare_service(
    (app, stores, transport, json_body_limit, native): PreparedApp,
    ingress: AxumIngressConfig,
    reader: watch::Receiver<LifecyclePhase>,
    executor: AxumOutboundExecutorHandle,
) -> anyhow::Result<AxumServiceState> {
    if app.ingress_head_limits().max_request_target_bytes()
        > u64::try_from(ingress.max_raw_head_bytes()).unwrap_or(u64::MAX)
        || app.ingress_head_limits().max_request_header_bytes()
            > u64::try_from(ingress.max_raw_head_bytes()).unwrap_or(u64::MAX)
        || app.ingress_head_limits().max_request_header_count()
            > u64::try_from(ingress.max_header_count()).unwrap_or(u64::MAX)
    {
        log::warn!(target: BOOT_LOG_TARGET, "application head limits exceed Axum raw ingress limits; the parser rejects first");
    }
    let session = NativeSession::new(native.diagnostics, native.request_records)?;
    let mut service = AxumServiceState::with_native_transport(
        app,
        transport,
        executor,
        json_body_limit,
        session,
        native.policy,
        native.geo,
    )
    .with_phase(reader);
    if let Some(selection) = native.ja4 {
        selection.check_managed()?;
        service = service.with_ja4_selection(selection);
    }
    if let Some(registry) = stores.config {
        service = service.with_config_registry(registry);
    }
    if let Some(registry) = stores.kv {
        service = service.with_kv_registry(registry);
    }
    if let Some(registry) = stores.secrets {
        service = service.with_secret_registry(registry);
    }
    Ok(service)
}

fn announce_ready(
    listener: &TokioTcpListener,
    phase: &watch::Sender<LifecyclePhase>,
    report_url: bool,
    grace: Duration,
) -> anyhow::Result<()> {
    let address = report_url
        .then(|| listener.local_addr())
        .transpose()
        .map_err(|_error| failure("bind", "listener", "local address unavailable"))?;
    phase.send_replace(LifecyclePhase::Ready);
    log_native_lifecycle(LifecyclePhase::Ready, "ready", grace, false);
    let _logged = catch_unwind(|| {
        if let Some(bound) = address {
            log::info!("[edgezero] native server ready on http://{bound}");
        } else {
            log::info!("[edgezero] native server ready");
        }
    });
    Ok(())
}

async fn drain_tasks(
    tasks: &mut Connections,
    after_response: &AfterResponseTracker,
    grace: Duration,
    signals: &mut Option<Signals>,
    mut outcome: anyhow::Result<()>,
) -> anyhow::Result<()> {
    let Some(deadline) = NativeInstant::now().checked_add(grace) else {
        log_native_lifecycle(
            LifecyclePhase::Draining,
            "unusable_grace_deadline",
            grace,
            true,
        );
        tasks.clear();
        return Err(failure("shutdown", "budget", "unusable deadline"));
    };
    while !tasks.is_empty() {
        tokio::select! {
            biased;
            signal = next_signal(signals) => {
                log_native_lifecycle(LifecyclePhase::Draining, "forced_stop", grace, true);
                outcome = Err(signal.err().unwrap_or_else(|| failure("shutdown", "signal", "forced stop")));
                break;
            }
            () = sleep_until(deadline) => {
                log_native_lifecycle(LifecyclePhase::Draining, "grace_exhausted", grace, true);
                outcome = Err(failure("shutdown", "budget", "grace exhausted"));
                break;
            }
            Some(result) = tasks.next() => {
                report_connection_exit(&result);
            }
        }
    }
    tasks.clear();
    // Every connection has settled, so no handler can register more work. Tasks share the grace.
    // An idle tracker wins over a deadline that passed while the select was being set up.
    if outcome.is_ok() {
        tokio::select! {
            biased;
            signal = next_signal(signals) => {
                log_native_lifecycle(LifecyclePhase::Draining, "forced_stop", grace, true);
                outcome = Err(signal.err().unwrap_or_else(|| failure("shutdown", "signal", "forced stop")));
            }
            () = after_response.wait_idle() => {}
            () = sleep_until(deadline) => {
                log_native_lifecycle(LifecyclePhase::Draining, "grace_exhausted", grace, true);
                outcome = Err(failure("shutdown", "budget", "grace exhausted"));
            }
        }
    }
    outcome
}

async fn accept_with_retry<Accepted, AcceptFuture>(
    mut accept: impl FnMut() -> AcceptFuture,
) -> io::Result<Accepted>
where
    AcceptFuture: future::Future<Output = io::Result<Accepted>>,
{
    let mut backoff = Duration::from_millis(10);
    loop {
        match accept().await {
            Ok(accepted) => return Ok(accepted),
            Err(error) if is_retryable_accept_error(&error) => {
                sleep(backoff).await;
                backoff = backoff.saturating_mul(2).min(Duration::from_secs(1));
            }
            Err(error) => return Err(error),
        }
    }
}

fn is_retryable_accept_error(error: &io::Error) -> bool {
    if matches!(
        error.kind(),
        ErrorKind::Interrupted
            | ErrorKind::WouldBlock
            | ErrorKind::ConnectionAborted
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionRefused
            | ErrorKind::NetworkDown
            | ErrorKind::NetworkUnreachable
            | ErrorKind::HostUnreachable
            | ErrorKind::TimedOut
            | ErrorKind::OutOfMemory
    ) {
        return true;
    }
    #[cfg(unix)]
    if matches!(
        error.raw_os_error(),
        Some(libc::EMFILE | libc::ENFILE | libc::ENOBUFS | libc::ENOMEM)
    ) {
        return true;
    }
    #[cfg(target_os = "linux")]
    if matches!(
        error.raw_os_error(),
        Some(
            libc::ENETDOWN
                | libc::EPROTO
                | libc::ENOPROTOOPT
                | libc::EHOSTDOWN
                | libc::ENONET
                | libc::EHOSTUNREACH
                | libc::EOPNOTSUPP
                | libc::ENETUNREACH
        )
    ) {
        return true;
    }
    false
}

fn report_connection_exit(result: &ConnectionResult) {
    if !matches!(result, Ok(Ok(_))) {
        log::debug!("axum HTTP/1 connection rejected or disconnected");
    }
}

fn log_native_lifecycle(phase: LifecyclePhase, reason: &'static str, grace: Duration, fault: bool) {
    // Callers are private owner branches and pass fixed categories, never returned errors.
    let phase_name = match phase {
        LifecyclePhase::Starting => "starting",
        LifecyclePhase::Ready => "ready",
        LifecyclePhase::Draining => "draining",
        LifecyclePhase::Stopped => "stopped",
    };
    let level = if fault { Level::Error } else { Level::Info };
    let _logged = catch_unwind(
        || log::log!(target: "edgezero::native", level, "event=lifecycle phase={phase_name} reason={reason} grace_ms={}", grace.as_millis()),
    );
}

/// Entry point for an Axum dev-server application.
///
/// Portable store config is baked into `A` by the `app!` macro; adapter-specific
/// values (platform store names, bind host/port, logging level) are read at
/// runtime from `EDGEZERO__*` environment variables. No `edgezero.toml` is
/// required.
///
/// # Errors
/// Returns an error if the dev server fails to bind or any required store handle cannot be initialised.
fn build_app_for_dispatch<A>() -> anyhow::Result<App>
where
    A: Hooks,
{
    App::build::<A>(crate::AXUM_PLATFORM)
        .inspect_err(|error| {
            log::error!(target: BOOT_LOG_TARGET, "application assembly failed: {error:?}");
        })
        .context("application configuration failed")
}

fn app_logger(env: &EnvConfig) -> SimpleLogger {
    managed_logger(resolve_logging_level(env))
}

fn managed_logger(level: LevelFilter) -> SimpleLogger {
    // AWS SDK DEBUG/TRACE records can include request and response bodies, such as
    // `DynamoDB` keys and values, so AWS targets never log below INFO.
    [
        "aws_config",
        "aws_runtime",
        "aws_sdk",
        "aws_sigv4",
        "aws_smithy",
    ]
    .into_iter()
    .fold(
        SimpleLogger::new()
            .with_level(level)
            .with_module_level(BOOT_LOG_TARGET, BOOT_LOG_LEVEL),
        |logger, target| logger.with_module_level(target, level.min(LevelFilter::Info)),
    )
}

/// Generated application entrypoint: retain the development runner unless an
/// explicit native bindings file is selected. A selected file always enters
/// strict production startup, where a provider compiled out of the binary fails
/// closed instead of falling back to local stores.
///
/// # Errors
/// Returns startup or listener errors from the selected runner.
#[inline]
pub fn run_generated_app<A>() -> anyhow::Result<()>
where
    A: Hooks,
{
    let bindings_selected =
        vars_os().any(|(key, _value)| key.to_str().is_some_and(is_store_bindings_locator_key));
    if bindings_selected {
        // `run_production_app` captures all bootstrap settings and the selected
        // bindings document once, then rejects unavailable compiled providers.
        run_production_app::<A>()
    } else {
        // Preserve existing generated local-development behavior exactly when
        // no native bindings locator was selected.
        run_app::<A>()
    }
}

fn is_store_bindings_locator_key(key: &str) -> bool {
    config_path(key, cfg!(windows)).is_some_and(|path| path == ["store_bindings_file"])
}

/// Runs an application with the Axum development server. Use [`run_generated_app`]
/// or [`run_production_app`] for an environment-selected native bindings file.
///
/// # Errors
/// Returns an error if logger setup, application configuration, runtime setup, store initialization, listener
/// binding, or connection serving fails.
#[inline]
pub fn run_app<A>() -> anyhow::Result<()>
where
    A: Hooks,
{
    run_app_with_preflight::<A, _>(|| Ok(()))
}

/// Runs a startup check after logging and policy validation, before app configuration.
///
/// # Errors
/// Returns an error for logging, preflight, configuration, stores, or serving failure.
#[inline]
pub fn run_app_with_preflight<A, F>(preflight: F) -> anyhow::Result<()>
where
    A: Hooks,
    F: FnOnce() -> anyhow::Result<()>,
{
    /// Startup error context and warning when this runner skips a baked geo table.
    const IGNORED_MANIFEST_GEO: &str = "the development runner (run_app, and run_generated_app \
        without EDGEZERO__STORE_BINDINGS_FILE) ignores [adapters.axum.geo]; only \
        EDGEZERO__ADAPTER__GEO__* settings select geo here, and run_production_app applies \
        the table";
    let (env, json_body_limit, mut native) = capture_dev_environment(vars_os())?;
    // The dev server ignores the manifest table: its deployment-only values are
    // usually absent locally. Settings alone opt a dev run into geo.
    let ignores_manifest_geo = geo::has_manifest_geo(&A::manifest());
    let resolved = geo::resolve(None, &env, &BakedManifest::Absent, &native.policy);
    let geo = if ignores_manifest_geo {
        resolved.context(IGNORED_MANIFEST_GEO)?
    } else {
        resolved?
    };
    if !A::owns_logging() {
        app_logger(&env)
            .init()
            .context("failed to initialize application logger")?;
    }
    if ignores_manifest_geo {
        log::warn!(target: BOOT_LOG_TARGET, "{IGNORED_MANIFEST_GEO}");
    }
    let ingress = AxumIngressConfig::from_env(&env)?;
    let config_limits = ConfigStoreLimits::from_env(&env)?;
    log::info!("[edgezero] axum HTTP/1 ingress limits: {ingress:?}");
    log::info!("[edgezero] axum config snapshot limits: {config_limits:?}");
    preflight()?;
    let resolution = resolve_addr(&env);
    run_local(
        ListenerSource::Bind(resolution.addr),
        RunMode::Development { ctrl_c: true },
        ingress,
        future::pending::<()>(),
        async move {
            let app = build_app_for_dispatch::<A>()?;
            let metadata = A::stores();
            for warning in &resolution.warnings {
                log::warn!(target: BOOT_LOG_TARGET, "{warning}");
            }
            let stores = PreparedStores {
                kv: build_kv_registry(
                    metadata.kv,
                    &env,
                    kv_init_requirement(metadata),
                    app.record_store_requirements(),
                )?,
                config: build_config_registry(metadata.config, &env, config_limits)?,
                secrets: build_secret_registry(metadata.secrets, &env),
            };
            let max_object_bytes = geo.max_object_bytes(None)?;
            native.geo = geo.prepare(stores.kv(), max_object_bytes).await?;
            prepare_transport(app, stores, json_body_limit, native)
        },
    )
}

fn capture_dev_environment<I>(vars: I) -> anyhow::Result<(EnvConfig, JsonBodyLimit, NativeHosting)>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    let mut pairs = Vec::new();
    for (os_key, os_value) in vars {
        let Some(key) = os_key.to_str() else {
            continue;
        };
        if is_store_bindings_locator_key(key) {
            return Err(failure(
                "settings",
                "STORE_BINDINGS_FILE",
                "not supported by the development runner; use run_generated_app or run_production_app",
            ));
        }
        let setting = config_path(key, cfg!(windows)).and_then(|path| {
            native_limit_setting(&path)
                .or_else(|| native_request_setting(&path))
                .or_else(|| geo_setting(&path))
        });
        match (os_value.to_str(), setting) {
            (Some(value), _) => pairs.push((key.to_owned(), value.to_owned())),
            (None, Some(category)) => {
                return Err(failure("settings", category, "non-Unicode value"));
            }
            (None, None) => {}
        }
    }
    let env = EnvConfig::from_vars(pairs);
    let limit = JsonBodyLimit::from_config(&env)?;
    let (policy, request_records) = native_settings(&env)?;
    let ja4 = TrustedJa4Header::from_env(&env)?.map(Ja4Selection::Generic);
    if let Some(selection) = &ja4 {
        selection.check_managed()?;
    }
    Ok((
        env,
        limit,
        NativeHosting {
            policy,
            request_records,
            diagnostics: NativeDiagnosticsHandle::new(),
            geo: NativeGeo::default(),
            ja4,
        },
    ))
}

fn init_logging<A>(level: LevelFilter, grace: Duration) -> anyhow::Result<()>
where
    A: Hooks,
{
    if !A::owns_logging() {
        managed_logger(level)
            .init()
            .map_err(|_error| failure("logging", "application", "initialization failed"))?;
        // The runtime's first Starting record ran before this logger was installed.
        log_native_lifecycle(LifecyclePhase::Starting, "starting", grace, false);
    }
    Ok(())
}

fn no_initialize<'startup>(
    _app: &'startup mut App,
    _stores: &'startup PreparedStores,
) -> LocalStartupFuture<'startup> {
    Box::pin(future::ready(Ok(())))
}

/// Runs strict framework startup with SIGINT and Unix SIGTERM. No callback is
/// required. Ready does not claim application-specific schema/bootstrap checks.
///
/// # Errors
/// Returns classified startup/runner errors or non-success for forced shutdown.
#[inline]
pub fn run_production_app<A>() -> anyhow::Result<()>
where
    A: Hooks,
{
    run_production_app_with_initializer::<A, _>(no_initialize)
}

/// Runs strict startup plus exactly one application-owned local initializer.
/// Pass an inline `|app, stores| Box::pin(async move { ... })` or a boxed function
/// so Rust can infer the higher-ranked borrow lifetime. Futures need not be Send.
///
/// # Errors
/// Returns safe classified errors; callback/provider source chains are discarded.
#[inline]
pub fn run_production_app_with_initializer<A, Initialize>(
    initialize: Initialize,
) -> anyhow::Result<()>
where
    A: Hooks,
    Initialize: for<'startup> FnOnce(
        &'startup mut App,
        &'startup PreparedStores,
    ) -> LocalStartupFuture<'startup>,
{
    let options = AxumRunOptions::from_env()?;
    let mode = RunMode::ProductionStandalone(options.shutdown_grace());
    run_production_selected::<A, _, _>(
        options,
        NativeStoreOverrides::default(),
        mode,
        future::pending::<()>(),
        initialize,
    )
}

/// Runs strict startup with explicit options and an application-owned local initializer.
/// Installs SIGINT and Unix SIGTERM without merging ambient hosting/store settings.
///
/// # Errors
/// Returns classified startup/runner errors or non-success for forced shutdown.
#[inline]
pub fn run_production_app_with_options_and_initializer<A, Initialize>(
    options: AxumRunOptions,
    initialize: Initialize,
) -> anyhow::Result<()>
where
    A: Hooks,
    Initialize: for<'startup> FnOnce(
        &'startup mut App,
        &'startup PreparedStores,
    ) -> LocalStartupFuture<'startup>,
{
    let mode = RunMode::ProductionStandalone(options.shutdown_grace());
    run_production_selected::<A, _, _>(
        options,
        NativeStoreOverrides::default(),
        mode,
        future::pending::<()>(),
        initialize,
    )
}

/// Runs production with explicit options and caller-owned stop. The host owns
/// the process logger and signal handlers; no ambient hosting/store settings are merged.
///
/// # Errors
/// Returns classified startup/runner errors or grace exhaustion.
#[inline]
pub fn run_app_with_options<A, Stop>(options: AxumRunOptions, stop: Stop) -> anyhow::Result<()>
where
    A: Hooks,
    Stop: Future<Output = ()>,
{
    run_app_with_options_and_initializer::<A, _, _>(options, stop, no_initialize)
}

/// Runs production embedding with app-selected startup checks before acceptance.
/// The host owns the process logger and signal handlers. Retained cloned KV handles
/// remain the caller's responsibility after return.
///
/// # Errors
/// Returns classified startup/runner errors or grace exhaustion.
#[inline]
pub fn run_app_with_options_and_initializer<A, Initialize, Stop>(
    options: AxumRunOptions,
    stop: Stop,
    initialize: Initialize,
) -> anyhow::Result<()>
where
    A: Hooks,
    Stop: Future<Output = ()>,
    Initialize: for<'startup> FnOnce(
        &'startup mut App,
        &'startup PreparedStores,
    ) -> LocalStartupFuture<'startup>,
{
    run_app_with_native_stores::<A, _, _>(
        options,
        NativeStoreOverrides::default(),
        stop,
        initialize,
    )
}

/// Runs explicit native bindings and app-owned checks before accepting requests.
/// Setup futures are polled sequentially on the existing current-thread runtime.
///
/// # Errors
/// Rejects invalid sources before opening local providers or polling deferred setup.
/// Preparation failures discard all staged handles and skip initializer/readiness.
#[inline]
pub fn run_app_with_native_stores<A, Initialize, Stop>(
    options: AxumRunOptions,
    overrides: NativeStoreOverrides,
    stop: Stop,
    initialize: Initialize,
) -> anyhow::Result<()>
where
    A: Hooks,
    Stop: Future<Output = ()>,
    Initialize: for<'startup> FnOnce(
        &'startup mut App,
        &'startup PreparedStores,
    ) -> LocalStartupFuture<'startup>,
{
    let mode = RunMode::ProductionEmbedded(options.shutdown_grace());
    run_production_selected::<A, _, _>(options, overrides, mode, stop, initialize)
}

fn run_production_selected<A, Initialize, Stop>(
    options: AxumRunOptions,
    overrides: NativeStoreOverrides,
    mode: RunMode,
    stop: Stop,
    initialize: Initialize,
) -> anyhow::Result<()>
where
    A: Hooks,
    Stop: Future<Output = ()>,
    Initialize: for<'startup> FnOnce(
        &'startup mut App,
        &'startup PreparedStores,
    ) -> LocalStartupFuture<'startup>,
{
    let geo = options.native_geo(&A::manifest())?;
    let mut native = NativeHosting {
        diagnostics: options.diagnostics(),
        policy: options.trusted_proxy_policy(),
        request_records: options.request_records(),
        geo: NativeGeo::default(),
        ja4: Ja4Selection::resolve(
            &A::manifest(),
            geo.protected_path(),
            TrustedJa4Header::from_env(options.env_config())?,
        )?,
    };
    let ingress = AxumIngressConfig::from_env(options.env_config())?;
    run_local(
        ListenerSource::Bind(options.addr()),
        mode,
        ingress,
        stop,
        async move {
            let metadata = A::stores();
            let sources = NativeSourcePlan::validate(metadata, &options, overrides)?;
            let max_object_bytes = geo.max_object_bytes(Some(&sources))?;
            if let RunMode::ProductionStandalone(grace) = mode {
                init_logging::<A>(options.logging_level(), grace)?;
            }
            let mut app = App::build::<A>(crate::AXUM_PLATFORM)
                .map_err(|_error| failure("configure", "application", "assembly failed"))?;
            let stores = build_production_stores_with_records(
                metadata,
                &options,
                sources,
                app.record_store_requirements(),
            )
            .await?;
            native.geo = geo.prepare(stores.kv(), max_object_bytes).await?;
            let transport = AxumOutboundClient::try_transport()
                .map_err(|_error| failure("transport", "HTTP client", "initialization failed"))?;
            initialize(&mut app, &stores).await.map_err(|error| {
                let category = error.store_extraction_reason().map_or_else(
                    || "application checks failed".to_owned(),
                    |reason| format!("{reason:?}"),
                );
                failure("initializer", "application", &category)
            })?;
            Ok((app, stores, transport, options.json_body_limit(), native))
        },
    )
}

fn check_data_write_access(root: &Path) -> anyhow::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _attempt in 0..8_u8 {
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!(
            ".edgezero-write-check-{}-{sequence}",
            process::id()
        ));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => {
                drop(file);
                fs::remove_file(path).map_err(|_error| {
                    failure("stores", "DATA_DIR", "write-probe cleanup failed")
                })?;
                return Ok(());
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_error) => return Err(failure("stores", "DATA_DIR", "directory is not writable")),
        }
    }
    Err(failure("stores", "DATA_DIR", "write-probe unavailable"))
}

#[cfg(test)]
async fn build_production_stores(
    metadata: StoresMetadata,
    options: &AxumRunOptions,
    sources: NativeSourcePlan,
) -> anyhow::Result<PreparedStores> {
    build_production_stores_with_records(
        metadata,
        options,
        sources,
        &RecordStoreRequirements::new(),
    )
    .await
}

#[expect(
    clippy::too_many_lines,
    reason = "keep all sequential staging in one ownership scope before atomic publication"
)]
async fn build_production_stores_with_records(
    metadata: StoresMetadata,
    options: &AxumRunOptions,
    sources: NativeSourcePlan,
    requirements: &RecordStoreRequirements,
) -> anyhow::Result<PreparedStores> {
    sources.validate_record_requirements(requirements, options)?;
    let mut config = BTreeMap::new();
    let mut kv = BTreeMap::new();
    let mut secrets = BTreeMap::new();
    let mut resident = 0_usize;
    let mut sessions = sources.sessions()?;
    for (id, source) in sources.config {
        let binding = match source {
            NativeStoreSource::BuiltIn(builtin) => sessions.prepare_config(builtin, id).await?,
            local @ (NativeStoreSource::Local
            | NativeStoreSource::Ready(_)
            | NativeStoreSource::Prepare(_)) => {
                native_stores::prepare(local, "config", id, || {
                    let root = options
                        .config_dir()
                        .ok_or_else(|| failure("settings", "CONFIG_DIR", "required"))?;
                    let store = AxumConfigStore::load_required_at_startup(
                        &root.join(format!("local-config-{id}.json")),
                        sources.config_limits,
                        resident,
                    )
                    .map_err(|error| failure("config", id, error.category()))?;
                    resident = resident
                        .checked_add(store.resident_allocation_bytes())
                        .ok_or_else(|| failure("config", id, "snapshot allocation limit"))?;
                    Ok(ConfigStoreBinding {
                        handle: ConfigStoreHandle::new(Arc::new(store)),
                        default_key: options.env_config().store_key("config", id),
                    })
                })
                .await?
            }
        };
        config.insert(id.to_owned(), binding);
    }
    let mut handles: BTreeMap<String, KvHandle> = BTreeMap::new();
    if sources
        .kv
        .values()
        .any(|source| matches!(source, NativeStoreSource::Local))
    {
        check_data_write_access(
            options
                .data_dir()
                .ok_or_else(|| failure("settings", "DATA_DIR", "required"))?,
        )?;
    }
    for (id, source) in sources.kv {
        let handle = match source {
            NativeStoreSource::BuiltIn(builtin) => {
                sessions
                    .prepare_kv(builtin, id, requirements.get(id))
                    .await?
            }
            local @ (NativeStoreSource::Local
            | NativeStoreSource::Ready(_)
            | NativeStoreSource::Prepare(_)) => {
                native_stores::prepare(local, "kv", id, || {
                    let root = options
                        .data_dir()
                        .ok_or_else(|| failure("settings", "DATA_DIR", "required"))?;
                    let name = options.env_config().store_name("kv", id);
                    if let Some(handle) = handles.get(&name) {
                        return Ok(handle.clone());
                    }
                    let path = root.join(kv_store_file_name(&name));
                    let store = match requirements.get(id) {
                        Some(layout) => PersistentKvStore::new_records(path, layout.clone())
                            .map_err(record_open_failure),
                        None => PersistentKvStore::open(&path),
                    }
                    .map_err(|error| failure("KV", id, error.category()))?;
                    let handle = KvHandle::new(Arc::new(store));
                    handles.insert(name, handle.clone());
                    Ok(handle)
                })
                .await?
            }
        };
        kv.insert(id.to_owned(), handle);
    }
    validate_prepared_record_bindings(&kv, requirements)?;
    let environment_secrets = SecretHandle::new(Arc::new(EnvSecretStore::new()));
    for (id, source) in sources.secrets {
        let binding = match source {
            NativeStoreSource::BuiltIn(builtin) => sessions.prepare_secrets(builtin, id).await?,
            local @ (NativeStoreSource::Local
            | NativeStoreSource::Ready(_)
            | NativeStoreSource::Prepare(_)) => {
                native_stores::prepare(local, "secrets", id, || {
                    Ok(BoundSecretStore::new(
                        environment_secrets.clone(),
                        options.env_config().store_name("secrets", id),
                    ))
                })
                .await?
            }
        };
        secrets.insert(id.to_owned(), binding);
    }
    Ok(PreparedStores {
        config: finish_registry(metadata.config, config, "config")?,
        kv: finish_registry(metadata.kv, kv, "kv")?,
        secrets: finish_registry(metadata.secrets, secrets, "secrets")?,
    })
}

fn validate_prepared_record_bindings(
    handles: &BTreeMap<String, KvHandle>,
    requirements: &RecordStoreRequirements,
) -> anyhow::Result<()> {
    for (id, layout) in requirements {
        let records = handles
            .get(id)
            .ok_or_else(|| failure("kv", id, "required record binding missing"))?
            .require_records()
            .map_err(|error| failure("kv", id, native_stores::record_capability_failure(&error)))?;
        if records.binding().layout != *layout {
            return Err(failure("kv", id, "supplied record layout mismatch"));
        }
    }
    let mut scopes = BTreeMap::new();
    for (id, handle) in handles {
        if let Ok(records) = handle.require_records() {
            let binding = records.binding();
            let scope = (binding.scope.clone(), binding.format.clone());
            if scopes
                .insert(scope, binding.layout.clone())
                .is_some_and(|previous| previous != binding.layout)
            {
                return Err(failure(
                    "kv",
                    id,
                    "shared backing store has conflicting record layouts",
                ));
            }
        }
    }
    Ok(())
}

fn finish_registry<H>(
    metadata: Option<StoreMetadata>,
    handles: BTreeMap<String, H>,
    kind: &str,
) -> anyhow::Result<Option<StoreRegistry<H>>>
where
    H: Clone,
{
    metadata
        .map(|meta| {
            StoreRegistry::from_parts(handles, meta.default.to_owned())
                .ok_or_else(|| failure(kind, meta.default, "invalid declared default binding"))
        })
        .transpose()
}

/// Build the per-request KV registry from baked store metadata.
///
/// Each declared id resolves to a [`PersistentKvStore`] at
/// `.edgezero/kv-<slug>-<hash>.redb`, where the file name is derived from the
/// platform store name (`EDGEZERO__STORES__KV__<ID>__NAME` or the id default).
fn build_kv_registry(
    kv_meta: Option<StoreMetadata>,
    env: &EnvConfig,
    init: KvInitRequirement,
    requirements: &RecordStoreRequirements,
) -> anyhow::Result<Option<KvRegistry>> {
    validate_local_record_declarations(kv_meta, env, requirements)?;
    let Some(meta) = kv_meta else {
        return Ok(None);
    };

    let mut by_id: BTreeMap<String, KvHandle> = BTreeMap::new();
    let mut handles: BTreeMap<String, KvHandle> = BTreeMap::new();
    for id in meta.ids {
        let store_name = env.store_name("kv", id);
        if let Some(handle) = handles.get(&store_name) {
            by_id.insert((*id).to_owned(), handle.clone());
            continue;
        }
        let kv_path = anchor_at_project_root(kv_store_path(&store_name));
        let layout = requirements.get(*id);
        let handle = match kv_handle_from_path_with_records(&kv_path, layout) {
            Ok(handle) => handle,
            Err(error) => match init {
                KvInitRequirement::Optional if layout.is_none() => {
                    log::warn!(target: BOOT_LOG_TARGET, "KV store id `{id}`: {}; omitting optional binding", error.category());
                    continue;
                }
                KvInitRequirement::Required | KvInitRequirement::Optional => {
                    return Err(failure("KV", id, error.category()));
                }
            },
        };
        handles.insert(store_name, handle.clone());
        by_id.insert((*id).to_owned(), handle);
    }

    let default_id = meta.default.to_owned();
    if !by_id.contains_key(&default_id) {
        log::warn!(
            target: BOOT_LOG_TARGET,
            "KV registry default id `{default_id}` failed to initialize; dropping the KV registry — \
             handlers will see no KV store"
        );
    }
    Ok(StoreRegistry::from_parts(by_id, default_id))
}

fn validate_local_record_declarations(
    metadata: Option<StoreMetadata>,
    env: &EnvConfig,
    requirements: &RecordStoreRequirements,
) -> anyhow::Result<()> {
    for id in requirements.keys() {
        if !metadata.is_some_and(|meta| meta.ids.contains(&id.as_str())) {
            return Err(failure(
                "kv",
                id,
                "record declaration uses an undeclared ID",
            ));
        }
    }
    // None requests the ordinary table, not an inherited record format. Mixing
    // it with a declared layout would silently redirect one alias's value rows.
    let mut layouts = BTreeMap::new();
    if let Some(meta) = metadata {
        for id in meta.ids {
            let layout = requirements.get(*id);
            if layouts
                .insert(env.store_name("kv", id), layout)
                .is_some_and(|previous| previous != layout)
            {
                return Err(failure(
                    "kv",
                    id,
                    "shared backing store has conflicting record layouts",
                ));
            }
        }
    }
    Ok(())
}

/// Build the per-request config registry from the per-id local-file stores.
///
/// Each declared id reads `.edgezero/local-config-<id>.json`. A missing
/// file yields an empty store for that id — the dev server stays usable
/// before any `config push` has populated the file. A malformed file logs a
/// warning and preserves a typed failing binding. Allocation violations fail
/// startup before any listener is bound. Snapshots load sequentially.
fn build_config_registry(
    config_meta: Option<StoreMetadata>,
    env: &EnvConfig,
    limits: ConfigStoreLimits,
) -> Result<Option<ConfigRegistry>, ConfigStoreError> {
    build_config_registry_at(config_meta, env, limits, AxumConfigStore::local_path)
}

fn build_config_registry_at(
    config_meta: Option<StoreMetadata>,
    env: &EnvConfig,
    limits: ConfigStoreLimits,
    path_for: impl Fn(&str) -> PathBuf,
) -> Result<Option<ConfigRegistry>, ConfigStoreError> {
    let Some(meta) = config_meta else {
        return Ok(None);
    };
    if meta.ids.is_empty()
        || !meta.ids.contains(&meta.default)
        || meta.ids.iter().enumerate().any(|(index, id)| {
            id.is_empty()
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                || meta.ids.iter().take(index).any(|previous| previous == id)
        })
    {
        return Err(ConfigStoreError::internal(anyhow::anyhow!(
            "invalid declared config-store metadata"
        )));
    }
    let mut by_id: BTreeMap<String, ConfigStoreBinding> = BTreeMap::new();
    let mut resident = 0_usize;
    for id in meta.ids {
        let path = path_for(id);
        let handle = match AxumConfigStore::load_at_startup(&path, limits, resident) {
            Ok(store) => {
                resident = resident
                    .checked_add(store.resident_allocation_bytes())
                    .ok_or(ConfigStoreError::ValueTooLarge)?;
                ConfigStoreHandle::new(Arc::new(store))
            }
            Err(ConfigStoreError::ValueTooLarge) => {
                log::error!(
                    target: BOOT_LOG_TARGET,
                    "config snapshot for `{id}` at {} exceeds an EDGEZERO__ADAPTER__CONFIG_STORE__* limit",
                    path.display()
                );
                return Err(ConfigStoreError::ValueTooLarge);
            }
            Err(error) => {
                log::warn!(
                    target: BOOT_LOG_TARGET,
                    "config snapshot for `{id}` at {} unavailable ({error}); retaining a failed declared binding",
                    path.display()
                );
                ConfigStoreHandle::failed_open(ConfigStoreOpenFailure::Unavailable)
            }
        };
        by_id.insert(
            (*id).to_owned(),
            ConfigStoreBinding {
                handle,
                default_key: env.store_key("config", id),
            },
        );
    }
    let default_id = meta.default.to_owned();
    log::info!("[edgezero] axum config snapshot resident charge: {resident} bytes");
    Ok(StoreRegistry::from_parts(by_id, default_id))
}

/// Build the per-request local secret registry. Every declared ID maps to the
/// shared env-backed [`EnvSecretStore`], without limiting the number of IDs. Each binding
/// captures the platform store name resolved from
/// `EDGEZERO__STORES__SECRETS__<ID>__NAME` (defaulting to the logical id);
/// the axum env-secret backend ignores the name on lookup, so the binding
/// is observable only via [`BoundSecretStore::store_name`].
fn build_secret_registry(
    secret_meta: Option<StoreMetadata>,
    env: &EnvConfig,
) -> Option<SecretRegistry> {
    let meta = secret_meta?;
    log::info!("Secret store: reading from environment variables");
    let handle = SecretHandle::new(Arc::new(EnvSecretStore::new()));
    let mut by_id: BTreeMap<String, BoundSecretStore> = BTreeMap::new();
    for id in meta.ids {
        let store_name = env.store_name("secrets", id);
        by_id.insert(
            (*id).to_owned(),
            BoundSecretStore::new(handle.clone(), store_name),
        );
    }
    // Secret backends are infallible here, so the default id is always
    // present in `by_id`; `from_parts` keeps the API symmetric with the
    // KV / config builders without changing observable behaviour.
    StoreRegistry::from_parts(by_id, meta.default.to_owned())
}

/// Resolve the bind address from `EDGEZERO__ADAPTER__*` environment config.
///
/// Precedence (highest wins):
/// 1. `EDGEZERO__ADAPTER__HOST` / `EDGEZERO__ADAPTER__PORT`
/// 2. Default: `127.0.0.1:8787`
pub(crate) fn resolve_addr(env: &EnvConfig) -> addr::BindAddrResolution {
    addr::resolve_bind_addr(env.adapter_host(), env.adapter_port(), None, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use edgezero_core::error::EdgeError;
    use futures::executor::block_on;
    use log::LevelFilter;
    use std::cell::Cell;
    use std::env;
    use std::net::{IpAddr, Ipv4Addr};
    use std::process::Command;
    use std::task::Poll;
    use tokio::time::advance;

    struct FailingConfiguration;

    struct LoggingConfiguration;

    struct OwnedLoggingConfiguration;

    struct PlatformAwareConfiguration;

    #[expect(
        clippy::missing_trait_methods,
        reason = "test hook exercises only adapter startup failure"
    )]
    impl Hooks for FailingConfiguration {
        fn configure(_app: &mut App) -> Result<(), EdgeError> {
            Err(EdgeError::service_unavailable("configuration unavailable"))
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "test hook probes startup logging"
    )]
    impl Hooks for LoggingConfiguration {
        fn configure(_app: &mut App) -> Result<(), EdgeError> {
            log::warn!(target: edgezero_core::BOOT_LOG_TARGET, "boot-warning-probe");
            log::info!(target: edgezero_core::BOOT_LOG_TARGET, "boot-info-probe");
            log::warn!("runtime-warning-probe");
            log::debug!("runtime-debug-probe");
            aws_sdk_log_probes();
            Err(EdgeError::service_unavailable("stop before listening"))
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "test hook probes application logger ownership"
    )]
    impl Hooks for OwnedLoggingConfiguration {
        fn configure(app: &mut App) -> Result<(), EdgeError> {
            LoggingConfiguration::configure(app)
        }

        fn owns_logging() -> bool {
            true
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[expect(
        clippy::missing_trait_methods,
        reason = "test hook exercises only target metadata propagation"
    )]
    impl Hooks for PlatformAwareConfiguration {
        fn configure(app: &mut App) -> Result<(), EdgeError> {
            if app.platform() == crate::AXUM_PLATFORM {
                Ok(())
            } else {
                Err(EdgeError::service_unavailable("wrong application platform"))
            }
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[test]
    fn generated_entry_selects_native_mode_only_for_bindings_locator() {
        assert!(is_store_bindings_locator_key(
            "EDGEZERO__STORE_BINDINGS_FILE"
        ));
        assert!(is_store_bindings_locator_key(
            "EDGEZERO__store_bindings_file"
        ));
        assert!(!is_store_bindings_locator_key(
            "EDGEZERO__ADAPTER__DATA_DIR"
        ));
        assert!(!is_store_bindings_locator_key(
            "EDGEZERO_STORE_BINDINGS_FILE"
        ));
        for key in [
            "edgezero__store_bindings_file",
            "EdGeZeRo__STORE_BINDINGS_FILE",
        ] {
            assert_eq!(is_store_bindings_locator_key(key), cfg!(windows));
        }
    }

    #[test]
    fn development_capture_refuses_binding_locator_without_consulting_its_value() {
        let Err(error) = capture_dev_environment([(
            "EDGEZERO__STORE_BINDINGS_FILE".into(),
            "BINDINGS_PATH_SENTINEL".into(),
        )]) else {
            panic!("a development runner must not ignore an explicit store selection");
        };
        assert_eq!(error.chain().count(), 1);
        assert!(error.to_string().contains("use run_generated_app"));
        assert!(!format!("{error:?}").contains("BINDINGS_PATH_SENTINEL"));
        capture_dev_environment([]).expect("local development still works without a locator");
    }

    #[test]
    fn generated_bindings_locator_child() {
        let Ok(expected) = env::var("EDGEZERO_TEST_BINDINGS_ERROR") else {
            return;
        };
        // This hook fails construction even if dispatch incorrectly selects local defaults.
        let error = run_generated_app::<FailingConfiguration>().expect_err("startup failure");
        assert_eq!(error.to_string(), expected);
        // Strict native capture is category-only; the unchanged dev entry retains its source.
        assert_eq!(
            error.chain().count(),
            if expected.starts_with("startup ") {
                1
            } else {
                2
            }
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn generated_locator_casing_and_non_unicode_fail_closed() {
        use std::ffi::OsString;
        #[cfg(unix)]
        use std::os::unix::ffi::OsStringExt as _;
        #[cfg(windows)]
        use std::os::windows::ffi::OsStringExt as _;

        let root = tempfile::tempdir().expect("root");
        let missing = root.path().join("missing.toml");
        #[cfg(unix)]
        let non_unicode = OsString::from_vec(vec![0xff]);
        #[cfg(windows)]
        let non_unicode = OsString::from_wide(&[0xd800]);
        for prefix in ["EDGEZERO__", "edgezero__", "EdGeZeRo__"] {
            for (value, selected_error) in [
                (
                    missing.clone().into_os_string(),
                    "startup settings: bindings: native bindings file unavailable",
                ),
                (
                    non_unicode.clone(),
                    "startup settings: STORE_BINDINGS_FILE: non-Unicode value",
                ),
            ] {
                let recognized = prefix == "EDGEZERO__" || cfg!(windows);
                // Non-Unicode rejection belongs to selected strict startup; do not exercise
                // the unchanged development runner's Unicode-only environment collection.
                if !recognized && value.to_str().is_none() {
                    continue;
                }
                let expected = if recognized {
                    selected_error
                } else {
                    "application configuration failed"
                };
                let output = Command::new(env::current_exe().expect("test executable"))
                    .args([
                        "--exact",
                        "dev_server::tests::generated_bindings_locator_child",
                    ])
                    .env_clear()
                    .env("EDGEZERO_TEST_BINDINGS_ERROR", expected)
                    .env(format!("{prefix}store_bindings_file"), value)
                    .output()
                    .expect("isolated generated entrypoint");
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert!(output.status.success(), "{stdout}\n{stderr}");
                assert!(
                    stdout.contains("1 passed"),
                    "child test must execute: {stdout}"
                );
            }
        }
    }

    #[test]
    fn transient_accept_errors_are_retryable() {
        use std::io::{Error, ErrorKind};

        for kind in [
            ErrorKind::Interrupted,
            ErrorKind::WouldBlock,
            ErrorKind::ConnectionAborted,
            ErrorKind::ConnectionReset,
            ErrorKind::ConnectionRefused,
            ErrorKind::TimedOut,
            ErrorKind::OutOfMemory,
        ] {
            assert!(
                super::is_retryable_accept_error(&Error::from(kind)),
                "transient accept error: {kind:?}"
            );
        }
        #[cfg(unix)]
        for code in [libc::EMFILE, libc::ENFILE, libc::ENOBUFS, libc::ENOMEM] {
            assert!(
                super::is_retryable_accept_error(&Error::from_raw_os_error(code)),
                "temporary accept resource exhaustion: {code}"
            );
        }
    }

    #[test]
    fn network_accept_errors_are_retryable() {
        for kind in [
            ErrorKind::NetworkDown,
            ErrorKind::NetworkUnreachable,
            ErrorKind::HostUnreachable,
        ] {
            assert!(
                super::is_retryable_accept_error(&io::Error::from(kind)),
                "transient accept network error: {kind:?}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_pending_network_accept_errors_are_retryable() {
        for code in [
            libc::ENETDOWN,
            libc::EPROTO,
            libc::ENOPROTOOPT,
            libc::EHOSTDOWN,
            libc::ENONET,
            libc::EHOSTUNREACH,
            libc::EOPNOTSUPP,
            libc::ENETUNREACH,
        ] {
            assert!(
                super::is_retryable_accept_error(&io::Error::from_raw_os_error(code)),
                "pending TCP/IP accept error: {code}"
            );
        }
    }

    #[test]
    fn invalid_listener_accept_errors_are_fatal() {
        use std::io::{Error, ErrorKind};

        for kind in [
            ErrorKind::InvalidInput,
            ErrorKind::NotConnected,
            ErrorKind::PermissionDenied,
            ErrorKind::Unsupported,
        ] {
            assert!(
                !super::is_retryable_accept_error(&Error::from(kind)),
                "invalid listener must not retry: {kind:?}"
            );
        }
        #[cfg(unix)]
        for code in [libc::EBADF, libc::ENOTSOCK, libc::EINVAL] {
            assert!(
                !super::is_retryable_accept_error(&Error::from_raw_os_error(code)),
                "invalid listener descriptor must not retry: {code}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn accept_retry_backoff_is_bounded_and_yields() {
        let attempts = Cell::new(0_usize);
        let accepted = super::accept_with_retry(|| {
            let attempt = attempts.get();
            attempts.set(attempt + 1);
            future::ready(if attempt < 9 {
                Err(io::Error::from(ErrorKind::ConnectionAborted))
            } else {
                Ok(())
            })
        });
        tokio::pin!(accepted);

        for (index, milliseconds) in [10, 20, 40, 80, 160, 320, 640, 1000, 1000]
            .into_iter()
            .enumerate()
        {
            assert!(futures_util::poll!(&mut accepted).is_pending());
            assert_eq!(attempts.get(), index + 1);
            advance(Duration::from_millis(milliseconds - 1)).await;
            assert!(futures_util::poll!(&mut accepted).is_pending());
            assert_eq!(attempts.get(), index + 1);
            advance(Duration::from_millis(1)).await;
        }
        assert!(matches!(
            futures_util::poll!(&mut accepted),
            Poll::Ready(Ok(()))
        ));
        assert_eq!(attempts.get(), 10);
    }

    #[test]
    fn accept_retry_propagates_fatal_error_without_waiting() {
        let attempts = Cell::new(0_usize);
        let error = block_on(super::accept_with_retry(|| {
            attempts.set(attempts.get() + 1);
            future::ready(Err::<(), _>(io::Error::from(ErrorKind::InvalidInput)))
        }))
        .expect_err("fatal listener error");
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert_eq!(attempts.get(), 1);
    }

    fn logging_probe(scenario: &str, level: &str) -> String {
        logging_probe_with(scenario, level, &[])
    }

    fn logging_probe_with(scenario: &str, level: &str, vars: &[(&str, &str)]) -> String {
        let output = Command::new(env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "dev_server::tests::startup_logging_child",
                "--nocapture",
            ])
            .env("EDGEZERO_TEST_LOGGING_SCENARIO", scenario)
            .env("EDGEZERO__LOGGING__LEVEL", level)
            .env_remove("EDGEZERO__ADAPTER__INGRESS__MAX_CONNECTIONS")
            .env_remove("EDGEZERO__ADAPTER__INGRESS__MAX_RAW_HEAD_BYTES")
            .env_remove("EDGEZERO__ADAPTER__INGRESS__MAX_HEADER_COUNT")
            .env_remove("EDGEZERO__ADAPTER__INGRESS__HEAD_READ_TIMEOUT_MS")
            .envs(
                (scenario == "invalid-ingress")
                    .then_some(("EDGEZERO__ADAPTER__INGRESS__MAX_CONNECTIONS", "0")),
            )
            .envs(vars.iter().copied())
            .output()
            .expect("isolated logging probe");
        let stdout = String::from_utf8(output.stdout).expect("probe stdout");
        let stderr = String::from_utf8(output.stderr).expect("probe stderr");
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert!(
            stdout.contains("1 passed"),
            "child probe must execute: {stdout}"
        );
        format!("{stdout}\n{stderr}")
    }

    fn strict_logging_options() -> AxumRunOptions {
        AxumRunOptions::from_vars([(
            "EDGEZERO__LOGGING__LEVEL",
            env::var("EDGEZERO__LOGGING__LEVEL").expect("probe logging level"),
        )])
        .expect("strict probe options")
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one isolated child entry point dispatches every startup logging scenario by name"
    )]
    fn startup_logging_child() {
        let Ok(scenario) = env::var("EDGEZERO_TEST_LOGGING_SCENARIO") else {
            return;
        };
        let result = match scenario.as_str() {
            "strict-managed" => run_production_app_with_options_and_initializer::<
                LoggingConfiguration,
                _,
            >(strict_logging_options(), no_initialize),
            "strict-invalid-sources" => {
                SimpleLogger::new().init().expect("existing logger");
                let mut overrides = NativeStoreOverrides::default();
                overrides
                    .prepare_config("undeclared", async { panic!("setup must not be polled") })
                    .expect("deferred source");
                let result = run_app_with_native_stores::<LoggingConfiguration, _, _>(
                    strict_logging_options(),
                    overrides,
                    future::pending::<()>(),
                    no_initialize,
                );
                assert!(
                    result
                        .expect_err("source error must precede logger conflict")
                        .to_string()
                        .contains("undeclared binding"),
                );
                return;
            }
            "invalid-ingress" => {
                let result = run_app_with_preflight::<LoggingConfiguration, _>(|| {
                    panic!(
                        "invalid ingress must fail before preflight or application configuration"
                    )
                });
                assert_eq!(
                    result
                        .expect_err("invalid ingress must stop startup")
                        .to_string(),
                    "invalid Axum ingress setting `max_connections`"
                );
                return;
            }
            "installed" | "strict-installed" => {
                SimpleLogger::new()
                    .with_level(LevelFilter::Trace)
                    .init()
                    .expect("existing logger");
                let strict = scenario == "strict-installed";
                let result = if strict {
                    run_production_app_with_options_and_initializer::<LoggingConfiguration, _>(
                        strict_logging_options(),
                        no_initialize,
                    )
                } else {
                    run_app_with_preflight::<LoggingConfiguration, _>(|| {
                        log::warn!(target: BOOT_LOG_TARGET, "unexpected-preflight-probe");
                        Ok(())
                    })
                };
                let expected = if strict {
                    "startup logging: application: initialization failed"
                } else {
                    "failed to initialize application logger"
                };
                assert_eq!(
                    result
                        .expect_err("logger conflict must stop startup")
                        .to_string(),
                    expected
                );
                return;
            }
            "owned" | "strict-owned" => {
                SimpleLogger::new()
                    .with_level(LevelFilter::Trace)
                    .init()
                    .expect("owned logger");
                log::set_max_level(LevelFilter::Debug);
                let result = if scenario == "strict-owned" {
                    run_production_app_with_options_and_initializer::<OwnedLoggingConfiguration, _>(
                        strict_logging_options(),
                        no_initialize,
                    )
                } else {
                    run_app::<OwnedLoggingConfiguration>()
                };
                assert_eq!(log::max_level(), LevelFilter::Debug);
                result
            }
            "occupied-listener" => {
                let error = run_app::<FailingConfiguration>()
                    .expect_err("configuration must fail before the occupied listener is bound");
                assert_eq!(error.to_string(), "application configuration failed");
                return;
            }
            "config-diagnostics" => {
                SimpleLogger::new()
                    .with_level(LevelFilter::Warn)
                    .init()
                    .expect("diagnostics logger");
                let directory = tempfile::tempdir().expect("directory");
                let malformed = directory.path().join("flags.json");
                fs::write(&malformed, "credential=private invalid JSON").expect("fixture");
                build_config_registry_at(
                    Some(StoreMetadata {
                        default: "flags",
                        ids: &["flags"],
                    }),
                    &EnvConfig::default(),
                    ConfigStoreLimits::default(),
                    |_id| malformed.clone(),
                )
                .expect("malformed snapshot keeps a failed binding");
                let oversized = directory.path().join("routing.json");
                fs::write(
                    &oversized,
                    serde_json::json!({"k": "credential=private"}).to_string(),
                )
                .expect("fixture");
                assert!(matches!(
                    build_config_registry_at(
                        Some(StoreMetadata {
                            default: "routing",
                            ids: &["routing"],
                        }),
                        &EnvConfig::default(),
                        ConfigStoreLimits::new(128, 1, 1, 1, 4096, 8192).expect("limits"),
                        |_id| oversized.clone(),
                    ),
                    Err(ConfigStoreError::ValueTooLarge)
                ));
                return;
            }
            "preflight" => run_app_with_preflight::<LoggingConfiguration, _>(|| {
                log::warn!(target: edgezero_core::BOOT_LOG_TARGET, "preflight-warning-probe");
                anyhow::bail!("preflight stopped startup");
            }),
            _ => run_app::<LoggingConfiguration>(),
        };
        assert!(result.is_err(), "probe must stop before listener setup");
    }

    #[test]
    fn config_snapshot_startup_diagnostics_name_the_store_file_and_limit_family() {
        let output = logging_probe("config-diagnostics", "off");
        for fragment in [
            "`flags` at ",
            "flags.json unavailable (",
            "`routing` at ",
            "routing.json exceeds an EDGEZERO__ADAPTER__CONFIG_STORE__* limit",
        ] {
            assert!(output.contains(fragment), "{fragment}: {output}");
        }
        assert!(!output.contains("credential=private"), "{output}");
    }

    #[test]
    fn invalid_ingress_stops_before_preflight_configuration_and_binding() {
        let output = logging_probe("invalid-ingress", "info");
        assert!(!output.contains("boot-warning-probe"), "{output}");
    }

    #[test]
    fn logging_is_ready_before_configure_with_separate_boot_filter() {
        for level in ["off", "error", "trace"] {
            let output = logging_probe("managed", level);
            assert_eq!(
                output.matches("application assembly failed:").count(),
                1,
                "{output}"
            );
            assert!(output.contains("stop before listening"), "{output}");
            assert!(output.contains("boot-warning-probe"), "{output}");
            assert!(!output.contains("boot-info-probe"), "{output}");
            assert_eq!(
                output.contains("runtime-warning-probe"),
                level == "trace",
                "{output}"
            );
            assert_eq!(
                output.contains("runtime-debug-probe"),
                level == "trace",
                "{output}"
            );
            assert_aws_targets_capped_at_info(&output, level);
        }
    }

    #[test]
    fn strict_logging_is_ready_before_configure_with_separate_boot_filter() {
        for level in ["off", "error", "trace"] {
            let output = logging_probe("strict-managed", level);
            assert!(output.contains("boot-warning-probe"), "{output}");
            assert!(!output.contains("boot-info-probe"), "{output}");
            assert_eq!(
                output.contains("runtime-warning-probe"),
                level == "trace",
                "{output}"
            );
            assert_eq!(
                output.contains("runtime-debug-probe"),
                level == "trace",
                "{output}"
            );
            assert_aws_targets_capped_at_info(&output, level);
        }
    }

    /// SDK `tracing` events reach the `log` facade with their crate targets.
    fn aws_sdk_log_probes() {
        tracing::info!(target: "aws_config::probe", "aws-sdk-info-probe");
        tracing::debug!(target: "aws_sdk_dynamodb::probe", "aws-sdk-debug-probe");
        tracing::trace!(
            target: "aws_smithy_runtime::client::orchestrator",
            "aws-sdk-trace-probe"
        );
    }

    /// SDK DEBUG/TRACE records can carry request and response bodies, so the managed
    /// logger keeps AWS targets at INFO even when the application runs at TRACE.
    fn assert_aws_targets_capped_at_info(output: &str, level: &str) {
        assert_eq!(
            output.contains("aws-sdk-info-probe"),
            level == "trace",
            "{output}"
        );
        assert!(!output.contains("aws-sdk-debug-probe"), "{output}");
        assert!(!output.contains("aws-sdk-trace-probe"), "{output}");
    }

    #[test]
    fn strict_logger_conflict_prevents_configuration() {
        let output = logging_probe("strict-installed", "trace");
        assert!(!output.contains("boot-warning-probe"), "{output}");
    }

    #[test]
    fn strict_owned_logging_preserves_backend_and_facade_filter() {
        let output = logging_probe("strict-owned", "off");
        assert!(output.contains("runtime-debug-probe"), "{output}");
        assert!(output.contains("aws-sdk-debug-probe"), "{output}");
        assert!(output.contains("boot-info-probe"), "{output}");
    }

    #[test]
    fn strict_source_validation_precedes_logging_and_configuration() {
        let output = logging_probe("strict-invalid-sources", "trace");
        assert!(!output.contains("boot-warning-probe"), "{output}");
    }

    #[test]
    fn owned_logging_preserves_backend_and_facade_filter() {
        let output = logging_probe("owned", "off");
        assert!(output.contains("runtime-debug-probe"), "{output}");
        assert!(output.contains("aws-sdk-debug-probe"), "{output}");
        assert!(
            output.contains("boot-info-probe"),
            "application owns boot filtering: {output}"
        );
    }

    #[test]
    fn preflight_runs_after_logger_and_before_configuration() {
        let output = logging_probe("preflight", "off");
        assert!(output.contains("preflight-warning-probe"), "{output}");
        assert!(!output.contains("boot-warning-probe"), "{output}");
    }

    #[test]
    fn logger_conflict_prevents_preflight_and_configuration() {
        let output = logging_probe("installed", "trace");
        assert!(!output.contains("unexpected-preflight-probe"), "{output}");
        assert!(!output.contains("boot-warning-probe"), "{output}");
    }

    #[test]
    fn failing_configuration_prevents_listener_boundary() {
        let occupied = StdTcpListener::bind("127.0.0.1:0").expect("occupy a port");
        let port = occupied
            .local_addr()
            .expect("occupied address")
            .port()
            .to_string();
        logging_probe_with(
            "occupied-listener",
            "off",
            &[
                ("EDGEZERO__ADAPTER__HOST", "127.0.0.1"),
                ("EDGEZERO__ADAPTER__PORT", &port),
            ],
        );
        drop(occupied);
    }

    #[test]
    fn failing_routes_prevent_configuration_and_listener_boundary() {
        struct FailingRoutes;
        #[expect(
            clippy::missing_trait_methods,
            reason = "tests route failure at adapter assembly boundary"
        )]
        impl Hooks for FailingRoutes {
            fn configure(_app: &mut App) -> Result<(), EdgeError> {
                Err(EdgeError::bad_request("configure must not run"))
            }
            fn routes() -> Result<RouterService, EdgeError> {
                Err(EdgeError::service_unavailable("route state unavailable"))
            }
        }
        let error = build_app_for_dispatch::<FailingRoutes>()
            .map(drop)
            .expect_err("route failure must precede the listener boundary");
        assert_eq!(
            error.downcast_ref::<EdgeError>().unwrap().status().as_u16(),
            503
        );
    }

    #[test]
    fn application_configuration_receives_axum_platform_metadata() {
        let app = build_app_for_dispatch::<PlatformAwareConfiguration>().expect("configured app");

        assert_eq!(app.platform(), crate::AXUM_PLATFORM);
    }

    #[test]
    fn initializer_borrows_inputs_across_await_and_captures_rc() {
        use futures::executor::block_on;
        use std::cell::Cell;
        use std::rc::Rc;

        async fn initialize<Initialize>(
            app: &mut App,
            stores: &PreparedStores,
            callback: Initialize,
        ) -> Result<(), EdgeError>
        where
            Initialize: for<'startup> FnOnce(
                &'startup mut App,
                &'startup PreparedStores,
            ) -> LocalStartupFuture<'startup>,
        {
            callback(app, stores).await
        }
        let calls = Rc::new(Cell::new(0_u32));
        let recorded = Rc::clone(&calls);
        let mut owned_app = App::new(RouterService::builder().build());
        block_on(initialize(
            &mut owned_app,
            &PreparedStores::default(),
            move |app, stores| {
                Box::pin(async move {
                    future::ready(()).await;
                    assert!(stores.config().is_none());
                    app.insert_state(Arc::<str>::from("initialized"));
                    recorded.set(recorded.get() + 1);
                    Ok(())
                })
            },
        ))
        .expect("initialize");
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn default_config_uses_expected_address() {
        let config = AxumDevServerConfig::default();
        assert_eq!(config.addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(config.addr.port(), 8787);
    }

    #[test]
    fn default_config_enables_ctrl_c() {
        let config = AxumDevServerConfig::default();
        assert!(config.enable_ctrl_c);
    }

    #[test]
    fn config_can_be_cloned() {
        let config = AxumDevServerConfig::default();
        let cloned = config.clone();
        assert_eq!(cloned.addr, config.addr);
        assert_eq!(cloned.enable_ctrl_c, config.enable_ctrl_c);
    }

    #[test]
    fn config_with_custom_address() {
        let addr = SocketAddr::from(([0, 0, 0, 0], 3000));
        let config = AxumDevServerConfig {
            addr,
            enable_ctrl_c: false,
            ingress: AxumIngressConfig::default(),
        };
        assert_eq!(config.addr.ip(), IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        assert_eq!(config.addr.port(), 3000);
        assert!(!config.enable_ctrl_c);
    }

    #[test]
    fn json_limit_development_capture_and_explicit_router_builder() {
        let (env, selected, _native) = capture_dev_environment([
            (
                OsString::from("EDGEZERO__ADAPTER__HOST"),
                OsString::from("invalid-host"),
            ),
            (
                OsString::from("EDGEZERO__ADAPTER__JSON_BODY_LIMIT_BYTES"),
                OsString::from("64"),
            ),
        ])
        .expect("permissive bind and strict JSON option");
        assert_eq!(selected.get().get(), 64);
        assert_eq!(resolve_addr(&env).addr.ip(), addr::DEFAULT_HOST);
        let router = RouterService::builder().build();
        let default = AxumDevServer::new(App::new(router.clone()));
        assert_eq!(default.json_body_limit.get().get(), 2 * 1024 * 1024);
        let explicit = AxumDevServer::with_config(App::new(router), AxumDevServerConfig::default())
            .with_json_body_limit_bytes(64)
            .expect("builder");
        let prepared = prepare_transport(
            explicit.app,
            explicit.stores.into(),
            explicit.json_body_limit,
            explicit.native,
        )
        .expect("prepared transport");
        assert_eq!(prepared.3.get().get(), 64);
        assert!(
            AxumDevServer::new(App::new(RouterService::builder().build()))
                .with_json_body_limit_bytes(0)
                .is_err()
        );
    }

    #[test]
    fn development_capture_reads_ja4_trusted_proxy_env() {
        let header = (
            OsString::from("EDGEZERO__ADAPTER__JA4_HEADER"),
            OsString::from("x-ja4"),
        );
        let proxies = (
            OsString::from("EDGEZERO__ADAPTER__JA4_TRUSTED_PROXY_CIDRS"),
            OsString::from("127.0.0.0/8"),
        );
        let (_env, _limit, native) =
            capture_dev_environment([header.clone(), proxies.clone()]).expect("both JA4 variables");
        assert!(native.ja4.is_some(), "run_app must pick up the JA4 config");
        let (_, _, unconfigured) =
            capture_dev_environment(Vec::<(OsString, OsString)>::new()).expect("no JA4 config");
        assert!(unconfigured.ja4.is_none());
        for partial in [header, proxies.clone()] {
            assert!(
                capture_dev_environment([partial]).is_err(),
                "a partial JA4 config must fail startup"
            );
        }
        for name in ["x-forwarded-ja4", "Forwarded"] {
            let forwarding = (
                OsString::from("EDGEZERO__ADAPTER__JA4_HEADER"),
                OsString::from(name),
            );
            assert!(
                capture_dev_environment([forwarding, proxies.clone()]).is_err(),
                "{name} is stripped before JA4 is read, so startup must fail"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn development_capture_rejects_only_owned_binary_settings() {
        use std::os::unix::ffi::OsStringExt as _;
        let binary = OsString::from_vec(vec![0xff]);
        let (env, selected, _native) = capture_dev_environment([
            (binary.clone(), OsString::from("ignored")),
            (OsString::from("UNRELATED"), binary.clone()),
            (OsString::from("EDGEZERO__ADAPTER__HOST"), binary.clone()),
            (
                OsString::from("EDGEZERO__ADAPTER__SHUTDOWN_GRACE_SECONDS"),
                binary.clone(),
            ),
            (
                OsString::from("EDGEZERO__STORES__KV__DEFAULT__NAME"),
                binary,
            ),
        ])
        .expect("unrelated omissions");
        assert_eq!(selected.get().get(), 2 * 1024 * 1024);
        assert!(env.adapter_host().is_none());
        assert_eq!(env.store_name("kv", "default"), "default");
        for (path, category) in [
            ("ADAPTER__INGRESS__MAX_CONNECTIONS", "INGRESS"),
            ("ADAPTER__CONFIG_STORE__MAX_FILE_BYTES", "CONFIG_STORE"),
            ("ADAPTER__JSON_BODY_LIMIT_BYTES", "JSON_BODY_LIMIT_BYTES"),
            ("ADAPTER__TRUSTED_PROXY_CIDRS", "TRUSTED_PROXY_CIDRS"),
            (
                "ADAPTER__FORWARDING_HEADER_FAMILY",
                "FORWARDING_HEADER_FAMILY",
            ),
            ("LOGGING__REQUEST_RECORDS", "LOGGING__REQUEST_RECORDS"),
        ] {
            let owned_error = capture_dev_environment([(
                OsString::from(format!("EDGEZERO__{path}")),
                OsString::from_vec(b"PRIVATE_SENTINEL\xff".to_vec()),
            )])
            .err()
            .expect("owned binary setting must fail");
            assert!(owned_error.to_string().contains(category));
            assert!(!format!("{owned_error:?}").contains("PRIVATE_SENTINEL"));
            assert_eq!(owned_error.chain().count(), 1);
        }
    }

    #[test]
    fn dev_server_new_uses_default_config() {
        use edgezero_core::router::RouterService;

        let router = RouterService::builder().build();
        let server = AxumDevServer::new(App::new(router));
        assert_eq!(server.config.addr.port(), 8787);
        assert!(server.config.enable_ctrl_c);
    }

    async fn router_json_upload(addr: SocketAddr, body: String, status: u16) -> String {
        use std::io::ErrorKind;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::TcpStream;
        use tokio::time::timeout;

        let socket = TcpStream::connect(addr).await.expect("upload connection");
        let (mut reader, mut writer) = socket.into_split();
        let request_head = format!(
            "POST /json HTTP/1.1\r\nHost: fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut bytes = Vec::new();
        // Keep reading an early 413 even if the peer stops accepting the upload.
        let (sent, reading) = timeout(Duration::from_secs(5), async {
            tokio::join!(
                async {
                    writer.write_all(request_head.as_bytes()).await?;
                    writer.write_all(body.as_bytes()).await
                },
                reader.read_to_end(&mut bytes)
            )
        })
        .await
        .expect("bounded upload and response");
        let response = String::from_utf8(bytes).expect("UTF-8 response");
        let (head, payload) = response
            .split_once("\r\n\r\n")
            .expect("usable response head");
        assert!(
            head.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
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
                status == 413 && error.kind() == ErrorKind::ConnectionReset,
                "response read: {error}"
            );
        }
        if let Err(error) = sent {
            assert_eq!(status, 413, "upload failure without 413: {error}");
        }
        payload.to_owned()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn router_only_json_boundaries_for_both_constructors() {
        use edgezero_core::action;
        use edgezero_core::extractor::Json;
        use edgezero_core::http::StatusCode;
        #[action]
        async fn count_json(Json(value): Json<String>) -> String {
            value.len().to_string()
        }
        for (with_config, configured_limit) in [
            (false, None),
            (true, None),
            (false, Some(64)),
            (true, Some(64)),
        ] {
            let listener = TokioTcpListener::bind("127.0.0.1:0")
                .await
                .expect("listener");
            let addr = listener.local_addr().expect("address");
            let router = RouterService::builder().post("/json", count_json).build();
            let server = if with_config {
                AxumDevServer::with_config(
                    App::new(router),
                    AxumDevServerConfig {
                        addr,
                        enable_ctrl_c: false,
                        ..AxumDevServerConfig::default()
                    },
                )
            } else {
                AxumDevServer::new(App::new(router))
            };
            let configured_server = if let Some(limit) = configured_limit {
                server.with_json_body_limit_bytes(limit).expect("JSON cap")
            } else {
                server
            };
            let serving =
                tokio::spawn(
                    async move { configured_server.serve(listener, future::pending()).await },
                );
            let limit = configured_limit.unwrap_or(2 * 1024 * 1024);
            for (bytes, status) in [
                (limit, StatusCode::OK),
                (limit.saturating_add(1), StatusCode::PAYLOAD_TOO_LARGE),
            ] {
                let body = format!(
                    "\"{}\"",
                    "x".repeat(bytes.checked_sub(2).expect("delimiters"))
                );
                let text = router_json_upload(addr, body, status.as_u16()).await;
                if status == StatusCode::OK {
                    assert_eq!(text, limit.checked_sub(2).expect("length").to_string());
                } else {
                    assert!(text.contains("payload_too_large"));
                }
            }
            serving.abort();
            assert!(serving.await.expect_err("cancel server").is_cancelled());
        }
    }

    #[test]
    fn dev_server_with_config_uses_custom_config() {
        use edgezero_core::router::RouterService;

        let router = RouterService::builder().build();
        let config = AxumDevServerConfig {
            addr: SocketAddr::from(([127, 0, 0, 1], 9000)),
            enable_ctrl_c: false,
            ingress: AxumIngressConfig::default(),
        };
        let server = AxumDevServer::with_config(App::new(router), config);
        assert_eq!(server.config.addr.port(), 9000);
        assert!(!server.config.enable_ctrl_c);
    }

    #[test]
    fn prepared_stores_preserve_legacy_defaults_and_explicit_registry_precedence() {
        let temp = tempfile::tempdir().expect("database directory");
        let config = ConfigStoreHandle::new(Arc::new(
            AxumConfigStore::from_map([], ConfigStoreLimits::default()).expect("config store"),
        ));
        let kv = KvHandle::new(Arc::new(
            PersistentKvStore::new(temp.path().join("registry.redb")).expect("KV store"),
        ));
        let secrets = SecretHandle::new(Arc::new(EnvSecretStore::new()));
        let with_handles = |server: AxumDevServer| {
            server
                .with_config_store(config.clone())
                .with_kv_handle(kv.clone())
                .with_secret_handle(secrets.clone())
        };
        let legacy: PreparedStores = with_handles(AxumDevServer::new(App::new(
            RouterService::builder().build(),
        )))
        .stores
        .into();
        let legacy_config = legacy.config().expect("config registry");
        let legacy_kv = legacy.kv().expect("KV registry");
        let legacy_secrets = legacy.secrets().expect("secret registry");
        assert_eq!(legacy_config.ids().collect::<Vec<_>>(), ["default"]);
        assert_eq!(legacy_config.default_id(), "default");
        assert_eq!(
            legacy_config.default_ref().expect("binding").default_key,
            "default"
        );
        assert_eq!(legacy_kv.ids().collect::<Vec<_>>(), ["default"]);
        assert_eq!(legacy_kv.default_id(), "default");
        assert_eq!(legacy_secrets.ids().collect::<Vec<_>>(), ["default"]);
        assert_eq!(legacy_secrets.default_id(), "default");
        assert_eq!(
            legacy_secrets.default_ref().expect("binding").store_name(),
            "default"
        );

        let with_registries = |server: AxumDevServer| {
            server
                .with_config_registry(ConfigRegistry::single_id(
                    "application".to_owned(),
                    ConfigStoreBinding {
                        handle: config.clone(),
                        default_key: "settings".to_owned(),
                    },
                ))
                .with_kv_registry(KvRegistry::single_id("sessions".to_owned(), kv.clone()))
                .with_secret_registry(SecretRegistry::single_id(
                    "runtime".to_owned(),
                    BoundSecretStore::new(secrets.clone(), "vault".to_owned()),
                ))
        };
        for registry_first in [true, false] {
            let unwired = AxumDevServer::new(App::new(RouterService::builder().build()));
            let server = if registry_first {
                with_handles(with_registries(unwired))
            } else {
                with_registries(with_handles(unwired))
            };
            let prepared: PreparedStores = server.stores.into();
            let config_registry = prepared.config().expect("config registry");
            let kv_registry = prepared.kv().expect("KV registry");
            let secret_registry = prepared.secrets().expect("secret registry");
            assert_eq!(config_registry.default_id(), "application");
            assert_eq!(
                config_registry.default_ref().expect("binding").default_key,
                "settings"
            );
            assert_eq!(kv_registry.default_id(), "sessions");
            assert_eq!(secret_registry.default_id(), "runtime");
            assert_eq!(
                secret_registry.default_ref().expect("binding").store_name(),
                "vault"
            );
            assert!(config_registry.named("default").is_none());
            assert!(kv_registry.named("default").is_none());
            assert!(secret_registry.named("default").is_none());
        }
    }

    #[test]
    fn bare_kv_handle_normalizes_to_default_unless_a_registry_is_supplied() {
        let dir = tempfile::tempdir().expect("KV directory");
        let handle = KvHandle::new(Arc::new(
            PersistentKvStore::new(dir.path().join("store.redb")).expect("KV"),
        ));
        let bare = PreparedStores::from(Stores {
            kv: Some(handle.clone()),
            ..Stores::default()
        });
        let bare_registry = bare.kv().expect("bare handle is normalized");
        assert_eq!(bare_registry.default_id(), "default");
        assert!(bare_registry.named("default").is_some());
        assert!(bare_registry.named("sessions").is_none());

        let configured = PreparedStores::from(Stores {
            kv_registry: Some(KvRegistry::single_id("sessions".to_owned(), handle.clone())),
            kv: Some(handle),
            ..Stores::default()
        });
        let explicit_registry = configured.kv().expect("explicit registry");
        assert_eq!(explicit_registry.default_id(), "sessions");
        assert!(explicit_registry.named("sessions").is_some());
        assert!(
            explicit_registry.named("default").is_none(),
            "the bare handle is not a fallback"
        );
    }

    #[test]
    fn every_store_name_gets_a_slug_based_path() {
        // The pre-rewrite shortcut hard-coded `.edgezero/kv.redb`
        // when the store name equalled the legacy `EDGEZERO_KV`
        // constant. Hard cutoff: now every name -- including any
        // historical value an operator might still set -- flows
        // through the slug+hash encoder, so no name gets a
        // special shortcut path.
        let legacy = kv_store_path("EDGEZERO_KV");
        assert_ne!(
            legacy,
            PathBuf::from(".edgezero/kv.redb"),
            "post-cutoff: the legacy default name no longer gets the bare `kv.redb` shortcut: {legacy:?}"
        );
        assert!(
            legacy.to_string_lossy().starts_with(".edgezero/kv-"),
            "legacy name still gets a slug-based path: {legacy:?}"
        );
        let custom = kv_store_path("sessions");
        assert!(
            custom.to_string_lossy().contains("sessions"),
            "regular name gets a slug-based filename: {custom:?}"
        );
        assert_ne!(legacy, custom);
    }

    #[test]
    fn implicit_default_kv_is_optional() {
        assert_eq!(
            kv_init_requirement(StoresMetadata::default()),
            KvInitRequirement::Optional
        );
    }

    #[test]
    fn explicit_kv_config_is_required() {
        use edgezero_core::app::StoreMetadata;

        let stores = StoresMetadata {
            kv: Some(StoreMetadata {
                default: "edgezero_kv",
                ids: &["edgezero_kv"],
            }),
            ..StoresMetadata::default()
        };
        assert_eq!(kv_init_requirement(stores), KvInitRequirement::Required);
    }

    #[test]
    fn custom_store_name_uses_stable_bounded_path() {
        let path = kv_store_path("../Prod KV");
        let expected = format!(
            "kv-prod-kv-{:016x}.redb",
            stable_store_name_hash("../Prod KV")
        );
        assert_eq!(path.parent(), Some(Path::new(".edgezero")));
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some(expected.as_str())
        );
    }

    #[test]
    fn custom_store_names_remain_distinct_across_case() {
        assert_ne!(kv_store_path("Store"), kv_store_path("store"));
    }

    #[test]
    fn custom_store_path_length_is_bounded() {
        let path = kv_store_path(&"a".repeat(4_096));
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("file name");
        assert!(
            file_name.len() <= 64,
            "unexpected file name length: {file_name}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn kv_handle_opens_a_symlinked_persistent_volume() {
        use std::os::unix::fs::symlink;
        use tempfile::tempdir;
        // Direct runtime storage supports a symlinked persistent volume;
        // CLI provisioning enforces its own project containment checks.
        let temp = tempdir().expect("tempdir");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&outside).expect("mkdir outside");
        let dot = temp.path().join(".edgezero");
        symlink(&outside, &dot).expect("symlink .edgezero");
        let kv_path = dot.join("kv-sessions-0000000000000000.redb");
        let _handle =
            kv_handle_from_path(&kv_path).expect("runtime may use a symlinked persistent volume");
        assert!(
            outside.join("kv-sessions-0000000000000000.redb").is_file(),
            "the database must be created on the persistent volume"
        );
    }

    #[test]
    fn resolve_addr_defaults_without_env_config() {
        let empty: [(&str, &str); 0] = [];
        let resolution = resolve_addr(&EnvConfig::from_vars(empty));
        assert_eq!(resolution.addr, SocketAddr::from(([127, 0, 0, 1], 8787)));
        assert!(resolution.warnings.is_empty(), "{:?}", resolution.warnings);
    }

    #[test]
    fn resolve_addr_reads_env_host_and_port() {
        let env = EnvConfig::from_vars([
            ("EDGEZERO__ADAPTER__HOST", "0.0.0.0"),
            ("EDGEZERO__ADAPTER__PORT", "3000"),
        ]);
        let resolution = resolve_addr(&env);
        assert_eq!(resolution.addr, SocketAddr::from(([0, 0, 0, 0], 3000)));
        assert!(resolution.warnings.is_empty(), "{:?}", resolution.warnings);
    }

    #[test]
    fn resolve_addr_partial_env_override() {
        let env = EnvConfig::from_vars([("EDGEZERO__ADAPTER__HOST", "0.0.0.0")]);
        let resolution = resolve_addr(&env);
        assert_eq!(resolution.addr, SocketAddr::from(([0, 0, 0, 0], 8787)));
        assert!(resolution.warnings.is_empty(), "{:?}", resolution.warnings);
    }

    #[test]
    fn resolve_addr_invalid_env_falls_back_to_default() {
        let env = EnvConfig::from_vars([
            ("EDGEZERO__ADAPTER__HOST", "not-an-ip"),
            ("EDGEZERO__ADAPTER__PORT", "abc"),
        ]);
        let resolution = resolve_addr(&env);
        assert_eq!(resolution.addr, SocketAddr::from(([127, 0, 0, 1], 8787)));
        assert_eq!(resolution.warnings.len(), 2);
    }

    /// `build_config_registry` must pack `default_key` from
    /// `EDGEZERO__STORES__CONFIG__<ID>__KEY` (12.7).
    /// A missing local-config file yields an empty store, so the
    /// binding is still created — this test exercises the key-override
    /// path without requiring the file to exist.
    #[test]
    fn build_config_registry_packs_resolved_default_key_from_env() {
        use edgezero_core::app::StoreMetadata;
        let env = EnvConfig::from_vars([(
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY",
            "app_config_staging",
        )]);
        let meta = StoreMetadata {
            default: "app_config",
            ids: &["app_config"],
        };
        let registry = build_config_registry(Some(meta), &env, ConfigStoreLimits::default())
            .expect("load")
            .expect("registry built");
        let binding = registry.named("app_config").expect("binding registered");
        assert_eq!(binding.default_key, "app_config_staging");
    }

    #[test]
    fn build_config_registry_falls_back_to_id_when_env_key_unset() {
        use edgezero_core::app::StoreMetadata;
        let env = EnvConfig::from_vars(iter::empty::<(&str, &str)>());
        let meta = StoreMetadata {
            default: "app_config",
            ids: &["app_config"],
        };
        let registry = build_config_registry(Some(meta), &env, ConfigStoreLimits::default())
            .expect("load")
            .expect("registry built");
        let binding = registry.named("app_config").expect("binding registered");
        assert_eq!(binding.default_key, "app_config");
    }

    #[test]
    fn malformed_declared_snapshot_is_not_an_absent_binding() {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("config.json");
        fs::write(&path, "credential=private invalid JSON").expect("fixture");
        let meta = StoreMetadata {
            default: "config",
            ids: &["config"],
        };
        let registry = build_config_registry_at(
            Some(meta),
            &EnvConfig::default(),
            ConfigStoreLimits::default(),
            |_id| path.clone(),
        )
        .expect("failed binding")
        .expect("registry");
        let binding = registry.named("config").expect("declared binding survives");
        let error = block_on(binding.handle.get("key")).expect_err("unavailable, not absent");
        assert!(matches!(error, ConfigStoreError::Unavailable { .. }));
        assert!(!error.to_string().contains("credential=private"));
    }

    #[test]
    fn aggregate_snapshot_overflow_fails_startup_and_retry_recovers() {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("config.json");
        fs::write(&path, serde_json::json!({"k": "v"}).to_string()).expect("fixture");
        let limits = ConfigStoreLimits::new(128, 1, 1, 1, 4096, 8192).expect("limits");
        let charge = AxumConfigStore::from_path(&path, limits)
            .expect("snapshot")
            .resident_allocation_bytes();
        let capped = ConfigStoreLimits::new(
            128,
            1,
            1,
            1,
            charge.saturating_mul(2).saturating_sub(1),
            8192,
        )
        .expect("limits");
        let meta = StoreMetadata {
            default: "first",
            ids: &["first", "second"],
        };
        assert!(matches!(
            build_config_registry_at(Some(meta), &EnvConfig::default(), capped, |_id| path
                .clone()),
            Err(ConfigStoreError::ValueTooLarge)
        ));
        let registry = build_config_registry_at(Some(meta), &EnvConfig::default(), limits, |_id| {
            path.clone()
        })
        .expect("retry")
        .expect("registry");
        assert!(registry.named("first").is_some());
        assert!(registry.named("second").is_some());
    }

    #[test]
    fn invalid_config_registry_metadata_fails_without_opening_stores() {
        for meta in [
            StoreMetadata {
                default: "first",
                ids: &[],
            },
            StoreMetadata {
                default: "absent",
                ids: &["first"],
            },
            StoreMetadata {
                default: "first",
                ids: &["first", "first"],
            },
            StoreMetadata {
                default: "bad/id",
                ids: &["bad/id"],
            },
        ] {
            let error = build_config_registry_at(
                Some(meta),
                &EnvConfig::default(),
                ConfigStoreLimits::default(),
                |_id| panic!("must not open invalid metadata"),
            )
            .expect_err("invalid metadata");
            assert!(matches!(error, ConfigStoreError::Internal { .. }));
        }
    }
}

#[cfg(test)]
mod bounded_ingress_tests {
    use std::future::pending;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use bytes::Bytes;
    use edgezero_core::app::App;
    use edgezero_core::body::Body;
    use edgezero_core::error::EdgeError;
    use edgezero_core::http::{HeaderValue, Response, response_builder};
    use edgezero_core::ingress::{AdmissionDecision, IngressGrant};
    use edgezero_core::response_egress::{ResponseEgressCompletion, ResponseEgressOutcome};
    use edgezero_core::router::{PreDispatchHook, RouterService};
    use edgezero_core::{
        Deadline, MonotonicClock, MonotonicInstant, PreDispatchRequest, ResponseEgressPolicy,
    };
    use futures_util::stream::poll_fn;
    use std::task::Poll;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::{JoinHandle, yield_now};
    use tokio::time::{Instant, sleep, timeout};

    use super::{AxumDevServer, AxumDevServerConfig};
    use crate::diagnostics::NativeDiagnosticsHandle;
    use crate::ingress_config::AxumIngressConfig;

    struct Server {
        address: SocketAddr,
        calls: Arc<AtomicUsize>,
        panics: Arc<AtomicUsize>,
        task: JoinHandle<anyhow::Result<()>>,
    }

    struct DropProbe(Arc<AtomicUsize>);

    struct HookBodyReader(Arc<AtomicUsize>);

    #[derive(Clone, Default)]
    struct EgressProbes {
        completions: Arc<Mutex<Vec<ResponseEgressOutcome>>>,
        hook_reads: Arc<AtomicUsize>,
        polls: Arc<AtomicUsize>,
        resources: Arc<AtomicUsize>,
        sources: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait(?Send)]
    impl PreDispatchHook for HookBodyReader {
        async fn handle(
            &self,
            request: &mut PreDispatchRequest,
        ) -> Result<Option<Response>, EdgeError> {
            let clear = match request.parts().uri.path() {
                "/hook-body" => false,
                "/hook-body-cleared" => true,
                _ => return Ok(None),
            };
            if clear {
                let parts = request.parts_mut();
                parts
                    .headers
                    .insert("content-length", HeaderValue::from_static("0"));
                parts.extensions.clear();
            }
            self.0.fetch_add(1, Ordering::SeqCst);
            request.body_bytes(1).await?;
            Ok(None)
        }
    }

    impl Drop for DropProbe {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn closed(stream: &mut TcpStream) {
        let mut byte = [0];
        let read = timeout(Duration::from_secs(2), stream.read(&mut byte))
            .await
            .expect("connection must close");
        assert!(
            matches!(read, Ok(0) | Err(_)),
            "refusal must not send a response"
        );
    }

    async fn healthy(stream: &mut TcpStream) {
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let read = async {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
                assert!(head.len() < 4096);
            }
            assert!(head.starts_with(b"HTTP/1.1 200"));
            let mut body = [0; 2];
            stream.read_exact(&mut body).await.unwrap();
            assert_eq!(&body, b"ok");
        };
        timeout(Duration::from_secs(2), read).await.unwrap();
    }

    // `run_owned` admits by `tasks.len()`, not by this counter. They agree because the connection
    // guard drops inside the same `FuturesUnordered::poll_next` that has already unlinked the
    // finished task, so a zero count means the next accept sees the freed slot.
    async fn wait_for_connection_release(diagnostics: &NativeDiagnosticsHandle) {
        timeout(Duration::from_secs(2), async {
            while diagnostics.snapshot().active_connections != 0 {
                yield_now().await;
            }
        })
        .await
        .expect("server must release the connection slot");
    }

    fn stalled_egress_app(
        ready: bool,
        empty: bool,
        expected: ResponseEgressOutcome,
        probes: &EgressProbes,
    ) -> App {
        let sources = Arc::clone(&probes.sources);
        let polls = Arc::clone(&probes.polls);
        let chunk = Bytes::from(vec![b'a'; 0x0004_0000]);
        let router = RouterService::builder()
            .pre_dispatch_hook_arc(Arc::new(HookBodyReader(Arc::clone(&probes.hook_reads))))
            .get("/", |_| async { Ok::<_, EdgeError>("ok") })
            .get("/slow", move |_| {
                let source = DropProbe(Arc::clone(&sources));
                let observed_polls = Arc::clone(&polls);
                let payload = chunk.clone();
                async move {
                    let body = poll_fn(move |_cx| {
                        let _keep_alive = &source;
                        let polled = observed_polls.fetch_add(1, Ordering::SeqCst);
                        if empty {
                            if polled < 32 {
                                Poll::Ready(Some(Ok(Bytes::new())))
                            } else {
                                Poll::Pending
                            }
                        } else if ready || polled == 0 {
                            Poll::Ready(Some(Ok(payload.clone())))
                        } else {
                            Poll::Pending
                        }
                    });
                    Ok::<_, EdgeError>(
                        response_builder()
                            .body(Body::from_stream(body))
                            .expect("response"),
                    )
                }
            })
            .build();
        let mut app = App::new(router);
        let frozen = MonotonicInstant::now();
        app.set_monotonic_clock(MonotonicClock::new(move || frozen));
        let budget = if expected == ResponseEgressOutcome::TransportError {
            Duration::from_secs(1)
        } else {
            Duration::from_millis(100)
        };
        app.set_response_egress_policy(move |_, started| ResponseEgressPolicy {
            write_deadline: Deadline::at_instant(started.checked_add(budget).expect("deadline")),
        });
        let completions = Arc::clone(&probes.completions);
        let resources = Arc::clone(&probes.resources);
        app.set_ingress_admission_policy(move |head| {
            let completion = if head.target().path() == "/slow" {
                ResponseEgressCompletion::new({
                    let callback = Arc::clone(&completions);
                    let resource = DropProbe(Arc::clone(&resources));
                    move |report| {
                        drop(resource);
                        callback
                            .lock()
                            .expect("completion reports")
                            .push(report.outcome);
                    }
                })
            } else {
                ResponseEgressCompletion::empty()
            };
            AdmissionDecision::Admit {
                completion,
                grant: IngressGrant::empty(),
                read_deadline: head.read_deadline_after(Duration::from_secs(1)),
            }
        });
        app
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one TCP fixture covers hook input expiry, egress termination and capacity recovery"
    )]
    #[tokio::test]
    async fn stalled_egress_termination_releases_capacity_and_recovers() {
        for (ready, empty, disconnect) in [
            (false, false, true),
            (false, false, false),
            (true, false, false),
            (true, true, false),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
            let address = listener.local_addr().expect("address");
            let probes = EgressProbes::default();
            let expected = if disconnect {
                ResponseEgressOutcome::TransportError
            } else {
                ResponseEgressOutcome::DeadlineExceeded
            };
            let app = stalled_egress_app(ready, empty, expected, &probes);
            let native = super::NativeHosting::default();
            let diagnostics = native.diagnostics.clone();
            let task = tokio::spawn(super::serve_with_stores(
                app,
                listener,
                false,
                AxumIngressConfig::new(
                    if empty { 2 } else { 1 },
                    8192,
                    100,
                    Duration::from_secs(5),
                )
                .expect("ingress"),
                super::Stores::default(),
                super::JsonBodyLimit::DEFAULT,
                native,
                pending(),
            ));
            if disconnect {
                for (index, request) in [
                    &b"POST /hook-body HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1\r\nConnection: close\r\n\r\n"[..],
                    &b"POST /hook-body-cleared HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1\r\nConnection: close\r\n\r\n"[..],
                ]
                .into_iter()
                .enumerate()
                {
                    let mut pending_body = TcpStream::connect(address).await.expect("hook client");
                    pending_body.write_all(request).await.expect("request head");
                    let mut wire = Vec::new();
                    timeout(Duration::from_secs(2), pending_body.read_to_end(&mut wire))
                        .await
                        .expect("original input deadline must wake the pending hook")
                        .expect("timeout response");
                    assert!(
                        wire.starts_with(b"HTTP/1.1 408"),
                        "hook response: {:?}",
                        String::from_utf8_lossy(&wire)
                    );
                    assert_eq!(probes.hook_reads.load(Ordering::SeqCst), index + 1);
                    drop(pending_body);
                    // Reading the response to EOF or dropping a keep-alive client does not
                    // prove that the server has released the only connection slot.
                    wait_for_connection_release(&diagnostics).await;
                    let mut recovered = TcpStream::connect(address)
                        .await
                        .expect("capacity after hook timeout");
                    healthy(&mut recovered).await;
                    drop(recovered);
                    wait_for_connection_release(&diagnostics).await;
                }
            }
            let mut client = TcpStream::connect(address).await.expect("client");
            client
                .write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .await
                .expect("request");
            timeout(Duration::from_secs(2), async {
                while probes.polls.load(Ordering::SeqCst) < 2 {
                    yield_now().await;
                }
            })
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "producer is live: {error:?}; ready={ready} empty={empty} disconnect={disconnect}, polls={}, active_connections={}, completions={:?}",
                    probes.polls.load(Ordering::SeqCst),
                    diagnostics.snapshot().active_connections,
                    *probes.completions.lock().expect("completion reports")
                )
            });
            if empty {
                let mut concurrent = TcpStream::connect(address)
                    .await
                    .expect("healthy concurrent connection");
                healthy(&mut concurrent).await;
            }
            if disconnect {
                drop(client);
            }
            timeout(Duration::from_secs(2), async {
                while probes
                    .completions
                    .lock()
                    .expect("completion reports")
                    .is_empty()
                {
                    yield_now().await;
                }
            })
            .await
            .expect("terminal callback");
            assert_eq!(
                *probes.completions.lock().expect("completion reports"),
                [expected]
            );
            assert_eq!(probes.resources.load(Ordering::SeqCst), 1);
            assert_eq!(probes.sources.load(Ordering::SeqCst), 1);
            let stopped = probes.polls.load(Ordering::SeqCst);
            wait_for_connection_release(&diagnostics).await;
            let mut recovered = TcpStream::connect(address)
                .await
                .expect("capacity recovery");
            healthy(&mut recovered).await;
            drop(recovered);
            wait_for_connection_release(&diagnostics).await;
            assert_eq!(
                probes.polls.load(Ordering::SeqCst),
                stopped,
                "terminated sources must stop"
            );
            assert_eq!(
                *probes.completions.lock().expect("completion reports"),
                [expected]
            );
            task.abort();
            let _shutdown = task.await;
        }
    }

    async fn start(connections: usize, milliseconds: u64, count: usize) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&calls);
        let panics = Arc::new(AtomicUsize::new(0));
        let observed_panics = Arc::clone(&panics);
        let router = RouterService::builder()
            .get("/panic", move |_| {
                let counted = Arc::clone(&observed_panics);
                async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                    panic!("isolated connection failure");
                    #[expect(
                        unreachable_code,
                        reason = "sets the handler response type after the intentional panic"
                    )]
                    Ok::<_, EdgeError>("unreachable")
                }
            })
            .get("/", move |_| {
                let counted = Arc::clone(&observed);
                async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, EdgeError>("ok")
                }
            })
            .build();
        let server = AxumDevServer::with_config(
            App::new(router),
            AxumDevServerConfig {
                addr: address,
                enable_ctrl_c: false,
                ingress: AxumIngressConfig::new(
                    connections,
                    8192,
                    count,
                    Duration::from_millis(milliseconds),
                )
                .unwrap(),
            },
        );
        let task = tokio::spawn(server.serve(listener, pending()));
        Server {
            address,
            calls,
            panics,
            task,
        }
    }

    #[tokio::test]
    async fn parser_and_unwinding_failures_release_capacity_and_leave_server_healthy() {
        let server = start(1, 10_000, 100).await;
        for request in [
            &b"invalid\r\n\r\n"[..],
            &b"GET /panic HTTP/1.1\r\nHost: localhost\r\n\r\n"[..],
        ] {
            let mut failed = TcpStream::connect(server.address).await.unwrap();
            failed.write_all(request).await.unwrap();
            let mut response = Vec::new();
            let _read = timeout(Duration::from_secs(2), failed.read_to_end(&mut response))
                .await
                .unwrap();
            assert!(!response.starts_with(b"HTTP/1.1 200"));
            let mut recovered = TcpStream::connect(server.address).await.unwrap();
            healthy(&mut recovered).await;
            drop(recovered);
        }
        assert_eq!(server.calls.load(Ordering::SeqCst), 2);
        assert_eq!(server.panics.load(Ordering::SeqCst), 1);
        assert!(!server.task.is_finished());
    }

    #[tokio::test]
    #[expect(
        clippy::too_many_lines,
        reason = "one fixture proves pending handler, body and completion cleanup together"
    )]
    async fn shutdown_releases_pending_handler_stream_and_completion_resources() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let started = Arc::new(AtomicUsize::new(0));
        let released = Arc::new(AtomicUsize::new(0));
        let resources = Arc::new(AtomicUsize::new(0));
        let terminals = Arc::new(AtomicUsize::new(0));
        let handler_started = Arc::clone(&started);
        let handler_released = Arc::clone(&released);
        let stream_started = Arc::clone(&started);
        let stream_released = Arc::clone(&released);
        let router = RouterService::builder()
            .get("/handler", move |_| {
                let entered = Arc::clone(&handler_started);
                let guard = DropProbe(Arc::clone(&handler_released));
                async move {
                    entered.fetch_add(1, Ordering::SeqCst);
                    pending::<()>().await;
                    drop(guard);
                    Ok::<_, EdgeError>("unreachable")
                }
            })
            .get("/stream", move |_| {
                let entered = Arc::clone(&stream_started);
                let guard = DropProbe(Arc::clone(&stream_released));
                async move {
                    let body = poll_fn(move |_cx| {
                        let _keep_alive = &guard;
                        entered.store(2, Ordering::SeqCst);
                        Poll::<Option<Result<Bytes, EdgeError>>>::Pending
                    });
                    Ok::<_, EdgeError>(response_builder().body(Body::from_stream(body)).unwrap())
                }
            })
            .build();
        let mut app = App::new(router);
        let completion_resources = Arc::clone(&resources);
        let completion_terminals = Arc::clone(&terminals);
        app.set_ingress_admission_policy(move |head| AdmissionDecision::Admit {
            completion: ResponseEgressCompletion::new({
                let resource = DropProbe(Arc::clone(&completion_resources));
                let observed = Arc::clone(&completion_terminals);
                move |report| {
                    assert_eq!(report.outcome, ResponseEgressOutcome::TransportError);
                    observed.fetch_add(1, Ordering::SeqCst);
                    drop(resource);
                }
            }),
            grant: IngressGrant::empty(),
            read_deadline: head.read_deadline_after(Duration::from_secs(10)),
        });
        let task = tokio::spawn(super::serve_with_stores(
            app,
            listener,
            false,
            AxumIngressConfig::new(2, 8192, 100, Duration::from_secs(10)).unwrap(),
            super::Stores::default(),
            super::JsonBodyLimit::DEFAULT,
            super::NativeHosting::default(),
            pending(),
        ));
        let mut handler = TcpStream::connect(address).await.unwrap();
        handler
            .write_all(b"GET /handler HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        timeout(Duration::from_secs(2), async {
            while started.load(Ordering::SeqCst) != 1 {
                yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET /stream HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut head = Vec::new();
        timeout(Duration::from_secs(2), async {
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
                assert!(head.len() < 4096);
            }
        })
        .await
        .unwrap();
        assert!(head.starts_with(b"HTTP/1.1 200"));
        assert_eq!(started.load(Ordering::SeqCst), 2);
        assert_eq!(released.load(Ordering::SeqCst), 0);
        assert_eq!(resources.load(Ordering::SeqCst), 0);
        task.abort();
        closed(&mut handler).await;
        closed(&mut stream).await;
        timeout(Duration::from_secs(2), async {
            while released.load(Ordering::SeqCst) != 2 || resources.load(Ordering::SeqCst) != 2 {
                yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(terminals.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn saturation_refuses_without_queueing_and_disconnect_recovers() {
        let server = start(2, 10_000, 100).await;
        let mut first = TcpStream::connect(server.address).await.unwrap();
        healthy(&mut first).await;
        let mut second = TcpStream::connect(server.address).await.unwrap();
        healthy(&mut second).await;
        for _ in 0_usize..64 {
            let mut refused = TcpStream::connect(server.address).await.unwrap();
            closed(&mut refused).await;
        }
        assert_eq!(server.calls.load(Ordering::SeqCst), 2);
        drop(first);
        // Wait for disconnect processing without depending on an arbitrary sleep.
        let recover = async {
            loop {
                let mut stream = TcpStream::connect(server.address).await.unwrap();
                let written = stream
                    .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                    .await;
                let mut response = Vec::new();
                let read = stream.read_to_end(&mut response).await;
                if written.is_ok() && read.is_ok() && response.starts_with(b"HTTP/1.1 200") {
                    break;
                }
                yield_now().await;
            }
        };
        timeout(Duration::from_secs(2), recover).await.unwrap();
        healthy(&mut second).await;
        assert_eq!(server.calls.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn silence_and_trickling_initial_and_keepalive_heads_expire() {
        let server = start(1, 150, 100).await;
        let mut silent = TcpStream::connect(server.address).await.unwrap();
        closed(&mut silent).await;
        for keepalive in [false, true] {
            let mut stream = TcpStream::connect(server.address).await.unwrap();
            if keepalive {
                healthy(&mut stream).await;
            }
            stream
                .write_all(b"GET / HTTP/1.1\r\nX-Trickle: ")
                .await
                .unwrap();
            let started = Instant::now();
            let trickle = async {
                loop {
                    sleep(Duration::from_millis(10)).await;
                    if stream.write_all(b"a").await.is_err() {
                        break;
                    }
                    let mut byte = [0];
                    if let Ok(read) =
                        timeout(Duration::from_millis(1), stream.peek(&mut byte)).await
                        && !matches!(read, Ok(1..))
                    {
                        break;
                    }
                }
            };
            timeout(Duration::from_secs(2), trickle)
                .await
                .expect("trickle must not extend deadline");
            assert!(started.elapsed() < Duration::from_secs(2));
            closed(&mut stream).await;
        }
        let mut recovered = TcpStream::connect(server.address).await.unwrap();
        healthy(&mut recovered).await;
        assert_eq!(server.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn idle_keepalive_timeout_releases_capacity() {
        let server = start(1, 100, 100).await;
        let mut idle = TcpStream::connect(server.address).await.unwrap();
        healthy(&mut idle).await;
        closed(&mut idle).await;
        let mut recovered = TcpStream::connect(server.address).await.unwrap();
        healthy(&mut recovered).await;
    }

    #[tokio::test]
    async fn raw_count_duplicates_and_byte_boundaries_precede_dispatch() {
        let server = start(1, 10_000, 4).await;
        let prefix = b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nX-Pad: ";
        let mut exact = prefix.to_vec();
        exact.extend(vec![b'a'; 8192 - prefix.len() - 4]);
        exact.extend_from_slice(b"\r\n\r\n");
        let mut over = exact.clone();
        over.insert(prefix.len(), b'a');
        let count_exact = b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nX-Dup: a\r\nX-Dup: b\r\n\r\n".to_vec();
        let count_over = b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nX-Dup: a\r\nX-Dup: b\r\nX-Dup: c\r\n\r\n".to_vec();
        let mut long_line = b"GET /".to_vec();
        long_line.extend(vec![b'a'; 8192]);
        long_line.extend_from_slice(b" HTTP/1.1\r\nHost: localhost\r\n\r\n");
        for (request, expected) in [
            (exact, b"HTTP/1.1 200"),
            (over, b"HTTP/1.1 431"),
            (count_exact, b"HTTP/1.1 200"),
            (count_over, b"HTTP/1.1 431"),
            (long_line, b"HTTP/1.1 431"),
        ] {
            let mut stream = TcpStream::connect(server.address).await.unwrap();
            stream.write_all(&request).await.unwrap();
            let mut response = Vec::new();
            let _read = timeout(Duration::from_secs(2), stream.read_to_end(&mut response))
                .await
                .unwrap();
            assert!(response.starts_with(expected), "unexpected response status");
        }
        assert_eq!(server.calls.load(Ordering::SeqCst), 2);
        let mut recovered = TcpStream::connect(server.address).await.unwrap();
        healthy(&mut recovered).await;
    }

    #[tokio::test]
    async fn cancellation_closes_idle_and_partial_connections() {
        let server = start(2, 10_000, 100).await;
        let mut idle = TcpStream::connect(server.address).await.unwrap();
        healthy(&mut idle).await;
        let mut partial = TcpStream::connect(server.address).await.unwrap();
        healthy(&mut partial).await;
        partial
            .write_all(b"GET / HTTP/1.1\r\nX-Pending:")
            .await
            .unwrap();
        server.task.abort();
        closed(&mut idle).await;
        closed(&mut partial).await;
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use edgezero_core::context::RequestContext;
    use edgezero_core::error::EdgeError;
    use edgezero_core::extractor::Secrets;
    use edgezero_core::router::RouterService;
    use edgezero_core::secret_store::SecretHandle as CoreSecretHandle;
    use edgezero_core::{PreDispatchRequest, action};
    use reqwest::header::ALLOW;
    use std::time::{Duration, Instant};
    use tokio::task::{JoinHandle, spawn_blocking};
    use tokio::time::sleep;

    use async_trait::async_trait;
    use edgezero_core::body::Body;
    use edgezero_core::http::{HeaderValue, Response, response_builder};
    use edgezero_core::ingress::{CapturedTarget, Preservation, RequestIngress};
    use edgezero_core::middleware::{Middleware, Next};
    use edgezero_core::router::PreDispatchHook;
    use std::io::{Read as _, Write as _};
    use std::net::TcpStream;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct IngressHook {
        calls: Arc<AtomicUsize>,
    }
    struct IngressMiddleware {
        calls: Arc<AtomicUsize>,
    }

    struct TestServer {
        _temp_dir: tempfile::TempDir,
        base_url: String,
        handle: JoinHandle<()>,
    }

    struct TestServerWithStore {
        base_url: String,
        handle: JoinHandle<()>,
    }

    #[async_trait(?Send)]
    impl Middleware for IngressMiddleware {
        async fn handle(&self, ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            next.run(ctx).await
        }
    }

    #[async_trait(?Send)]
    impl PreDispatchHook for IngressHook {
        async fn handle(
            &self,
            request: &mut PreDispatchRequest,
        ) -> Result<Option<Response>, EdgeError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let parts = request.parts();
            let ingress = parts
                .extensions
                .get::<RequestIngress>()
                .expect("should carry adapter metadata");
            assert_eq!(
                ingress
                    .origin()
                    .expect("should expose HTTP binding")
                    .scheme(),
                "http"
            );
            let CapturedTarget::Complete(target) = ingress.target() else {
                panic!("should capture target")
            };
            assert_eq!(target.value(), parts.uri.to_string());
            match parts.headers["x-fixture"]
                .to_str()
                .expect("should read fixed fixture")
            {
                "repeat" => {
                    assert_eq!(parts.method.as_str(), "EXAMPLE-METHOD");
                    assert_eq!(parts.headers.get_all("origin").iter().count(), 2);
                    assert_eq!(parts.headers.get_all("x-control").iter().count(), 2);
                    let cookies: Vec<_> = parts
                        .headers
                        .get_all("cookie")
                        .iter()
                        .map(HeaderValue::as_bytes)
                        .collect();
                    assert_eq!(cookies, [b"a=\xff".as_slice(), b"b=2".as_slice()]);
                }
                "length" => {
                    assert_eq!(parts.headers.get_all("content-length").iter().count(), 1);
                    assert_eq!(
                        ingress
                            .header_fidelity(&"content-length".parse().expect("should parse name"))
                            .field_multiplicity(),
                        Preservation::Unknown
                    );
                }
                "te-cl" => assert!(!parts.headers.contains_key("content-length")),
                "continue" => {
                    return Ok(None);
                }
                "error" => return Err(EdgeError::bad_request("fixture rejection")),
                "dot" => assert_eq!(parts.uri.path(), "/reserved/%2e/../%2F//"),
                _ => panic!("should use fixed fixture"),
            }
            Ok(Some(
                response_builder()
                    .status(204)
                    .header("x-hook", "yes")
                    .body(Body::empty())
                    .map_err(EdgeError::internal)?,
            ))
        }
    }

    #[action]
    async fn ingress_ordinary() -> &'static str {
        "continued"
    }

    fn raw_ingress_response(addr: SocketAddr, fixture: &[u8]) -> Vec<u8> {
        let mut connection = TcpStream::connect(addr).expect("should connect listener");
        connection
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("should set timeout");
        connection
            .write_all(fixture)
            .expect("should send exact request");
        let mut response = Vec::new();
        connection
            .read_to_end(&mut response)
            .expect("should read response");
        response
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ingress_raw_tcp_distinguishes_parser_and_hook_behaviour() {
        let hook_calls = Arc::new(AtomicUsize::new(0));
        let middleware_calls = Arc::new(AtomicUsize::new(0));
        let router = RouterService::builder()
            .middleware(IngressMiddleware {
                calls: Arc::clone(&middleware_calls),
            })
            .pre_dispatch_hook_arc(Arc::new(IngressHook {
                calls: Arc::clone(&hook_calls),
            }))
            .get("/ordinary", ingress_ordinary)
            .build();
        let server = start_test_server(router).await;
        let addr: SocketAddr = server
            .base_url
            .strip_prefix("http://")
            .expect("should have HTTP binding")
            .parse()
            .expect("should parse listener address");
        let cases: [(&[u8], &[u8], usize); 7] = [
            (b"EXAMPLE-METHOD /missing HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\nX-Fixture: repeat\r\nCookie: a=\xff\r\nOrigin: https://example.com\r\nX-Control: first\r\nCOOKIE: b=2\r\nOrigin: https://other.example.com\r\nX-Control: second\r\n\r\n", b"HTTP/1.1 204", 1),
            (b"POST /missing HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\nX-Fixture: length\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n", b"HTTP/1.1 204", 1),
            (b"POST /missing HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\nX-Fixture: length\r\nContent-Length: 0\r\nContent-Length: 1\r\n\r\n", b"HTTP/1.1 400", 0),
            (b"GET /reserved/%2e/../%2F// HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\nX-Fixture: dot\r\n\r\n", b"HTTP/1.1 204", 1),
            (b"GET /ordinary HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\nX-Fixture: continue\r\n\r\n", b"HTTP/1.1 200", 1),
            (b"GET /missing HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\nX-Fixture: error\r\n\r\n", b"HTTP/1.1 400", 1),
            (b"POST /missing HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\nX-Fixture: te-cl\r\nTransfer-Encoding: chunked\r\nContent-Length: 0\r\n\r\n0\r\n\r\n", b"HTTP/1.1 204", 1),
        ];
        for (fixture, status, calls) in cases {
            let before = hook_calls.load(Ordering::SeqCst);
            let response = spawn_blocking(move || raw_ingress_response(addr, fixture))
                .await
                .expect("should join socket probe");
            assert!(
                response.starts_with(status),
                "should return expected fixed fixture status"
            );
            assert_eq!(hook_calls.load(Ordering::SeqCst) - before, calls);
        }
        assert_eq!(middleware_calls.load(Ordering::SeqCst), 1);
        server.handle.abort();
    }

    async fn start_test_server(router: RouterService) -> TestServer {
        let listener = TokioTcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test server");
        let addr = listener.local_addr().expect("local addr");
        let config = AxumDevServerConfig {
            addr,
            enable_ctrl_c: false,
            ingress: AxumIngressConfig::default(),
        };
        // Use a unique temp directory for each test server
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let kv_path = temp_dir.path().join("kv.redb");
        let kv_handle = kv_handle_from_path(&kv_path).expect("create kv store");
        let server = AxumDevServer::with_config(App::new(router), config).with_kv_handle(kv_handle);

        let handle = tokio::spawn(async move {
            let _result = server.serve(listener, future::pending()).await;
        });

        TestServer {
            base_url: format!("http://{addr}"),
            handle,
            _temp_dir: temp_dir,
        }
    }

    async fn send_with_retry<F>(client: &reqwest::Client, mut make_request: F) -> reqwest::Response
    where
        F: FnMut(&reqwest::Client) -> reqwest::RequestBuilder,
    {
        let start = Instant::now();
        let timeout = Duration::from_secs(2);

        loop {
            match make_request(client).send().await {
                Ok(response) => return response,
                Err(err) => {
                    assert!(
                        start.elapsed() < timeout,
                        "server did not respond before timeout: {err}"
                    );
                }
            }

            sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn server_responds_to_requests() {
        async fn handler(_ctx: RequestContext) -> Result<&'static str, EdgeError> {
            Ok("hello from dev server")
        }

        let router = RouterService::builder().get("/test", handler).build();
        let server = start_test_server(router).await;

        let client = reqwest::Client::new();
        let url = format!("{}/test", server.base_url);
        let response = send_with_retry(&client, |http_client| http_client.get(url.as_str())).await;

        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.text().await.unwrap(), "hello from dev server");

        server.handle.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn server_reads_ja4_only_from_trusted_proxy_peers() {
        use edgezero_core::ja4::{CapturedJa4, Ja4Source, Ja4Unavailable};

        async fn ja4_state(ctx: RequestContext) -> Result<&'static str, EdgeError> {
            Ok(match ctx.ja4() {
                Some(CapturedJa4::Captured {
                    fingerprint,
                    source: Ja4Source::TrustedProxyHeader,
                }) if fingerprint.as_str() == "t13d1516h2_8daaf6152771_e5627efa2ab1" => "captured",
                Some(CapturedJa4::Unavailable(Ja4Unavailable::NotExposed)) => "not_exposed",
                _ => "unexpected",
            })
        }

        // The test client connects from loopback, so only the first policy trusts it.
        for (trusted_proxies, expected) in
            [("127.0.0.0/8", "captured"), ("192.0.2.0/24", "not_exposed")]
        {
            let listener = TokioTcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind test server");
            let addr = listener.local_addr().expect("local addr");
            let config = AxumDevServerConfig {
                addr,
                enable_ctrl_c: false,
                ingress: AxumIngressConfig::default(),
            };
            let trusted = TrustedJa4Header::parse("x-ja4", trusted_proxies)
                .expect("should parse trusted proxy config");
            let server = AxumDevServer::with_config(
                App::new(RouterService::builder().get("/ja4", ja4_state).build()),
                config,
            )
            .with_trusted_ja4_header(trusted);
            let handle = tokio::spawn(async move {
                let _result = server.serve(listener, future::pending()).await;
            });

            let client = reqwest::Client::new();
            let url = format!("http://{addr}/ja4");
            let response = send_with_retry(&client, |http_client| {
                http_client
                    .get(url.as_str())
                    .header("x-ja4", "t13d1516h2_8daaf6152771_e5627efa2ab1")
            })
            .await;
            assert_eq!(response.text().await.expect("body"), expected);
            handle.abort();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn server_rejects_a_forwarding_ja4_header_before_serving() {
        use tokio::time::timeout;
        let listener = TokioTcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test server");
        let config = AxumDevServerConfig {
            addr: listener.local_addr().expect("local addr"),
            enable_ctrl_c: false,
            ingress: AxumIngressConfig::default(),
        };
        let trusted = TrustedJa4Header::parse("x-forwarded-ja4", "127.0.0.0/8")
            .expect("should parse trusted proxy config");
        let server = AxumDevServer::with_config(App::new(RouterService::builder().build()), config)
            .with_trusted_ja4_header(trusted);
        let result = timeout(
            Duration::from_secs(10),
            server.serve(listener, future::pending()),
        )
        .await
        .expect("startup must fail instead of serving");
        let _error = result.expect_err("forwarding headers are stripped before JA4 is read");
    }

    // Test-only label: the snapshot's `Debug` deliberately hides addresses.
    async fn client_info_state(ctx: RequestContext) -> Result<String, EdgeError> {
        use edgezero_core::client_info::{Capture, PeerAddress, UnavailableReason};
        let info = ctx.client_info().expect("managed listener snapshot");
        let source = match info.effective_client() {
            Capture::Captured(address) => format!("{:?}", address.source()),
            Capture::Unavailable(reason) => format!("{reason:?}"),
            _ => "unexpected".to_owned(),
        };
        let ip = info
            .effective_client_ip()
            .map_or_else(|| "none".to_owned(), |ip| ip.to_string());
        let peer = info.direct_peer().captured().map_or_else(
            || "none".to_owned(),
            |peer| PeerAddress::ip(peer).to_string(),
        );
        assert_eq!(
            info.tls_version().unavailable_reason(),
            Some(UnavailableReason::NotExposed)
        );
        Ok(format!("{source}|{ip}|{peer}"))
    }

    async fn client_info_over_tcp(
        bind: &str,
        policy: TrustedProxyPolicy,
        headers: &[(&str, &str)],
    ) -> String {
        let listener = TokioTcpListener::bind(bind)
            .await
            .expect("bind test server");
        let addr = listener.local_addr().expect("local addr");
        let config = AxumDevServerConfig {
            addr,
            enable_ctrl_c: false,
            ingress: AxumIngressConfig::default(),
        };
        let server = AxumDevServer::with_config(
            App::new(
                RouterService::builder()
                    .get("/client", client_info_state)
                    .build(),
            ),
            config,
        )
        .with_trusted_proxy_policy(policy);
        let handle = tokio::spawn(async move {
            let _result = server.serve(listener, future::pending()).await;
        });
        let client = reqwest::Client::new();
        let url = format!("http://{addr}/client");
        let response = send_with_retry(&client, |http_client| {
            let mut request = http_client.get(url.as_str());
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
            request
        })
        .await;
        let body = response.text().await.expect("body");
        handle.abort();
        body
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn server_projects_checked_ingress_into_client_info() {
        use crate::trusted_proxy::ForwardingHeaderFamily;
        use edgezero_core::client_info::{ClientIpSource, UnavailableReason};
        type Case<'case> = (
            &'case str,
            TrustedProxyPolicy,
            &'case [(&'case str, &'case str)],
            String,
        );

        let xff = |cidr: &str| {
            TrustedProxyPolicy::new(ForwardingHeaderFamily::XForwarded, [cidr]).expect("policy")
        };
        let direct = format!("{:?}|127.0.0.1|127.0.0.1", ClientIpSource::DirectPeer);
        let missing = format!(
            "{:?}|none|127.0.0.1",
            ClientIpSource::PeerFallback(UnavailableReason::Missing)
        );
        let spoofed = [
            ("x-forwarded-for", "198.51.100.7"),
            ("forwarded", "for=198.51.100.8"),
        ];
        let cases: [Case<'_>; 7] = [
            (
                "127.0.0.1:0",
                TrustedProxyPolicy::no_trust(),
                &spoofed,
                direct.clone(),
            ),
            ("127.0.0.1:0", xff("192.0.2.0/24"), &spoofed[..1], direct),
            (
                "127.0.0.1:0",
                xff("127.0.0.0/8"),
                &spoofed[..1],
                format!(
                    "{:?}|198.51.100.7|127.0.0.1",
                    ClientIpSource::TrustedXForwardedFor
                ),
            ),
            ("127.0.0.1:0", xff("127.0.0.0/8"), &[], missing.clone()),
            (
                "127.0.0.1:0",
                xff("127.0.0.0/8"),
                &[
                    ("x-forwarded-host", "public.example"),
                    ("x-forwarded-proto", "https"),
                ],
                missing,
            ),
            (
                "127.0.0.1:0",
                xff("127.0.0.0/8"),
                &[("x-forwarded-for", "not-an-ip")],
                format!(
                    "{:?}|none|127.0.0.1",
                    ClientIpSource::PeerFallback(UnavailableReason::Rejected)
                ),
            ),
            (
                "[::1]:0",
                xff("::1/128"),
                &[("x-forwarded-for", "2001:db8::7")],
                format!("{:?}|2001:db8::7|::1", ClientIpSource::TrustedXForwardedFor),
            ),
        ];
        for (bind, policy, headers, expected) in cases {
            assert_eq!(
                client_info_over_tcp(bind, policy, headers).await,
                expected,
                "{headers:?}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn server_returns_404_for_unknown_routes() {
        let router = RouterService::builder().build();
        let server = start_test_server(router).await;

        let client = reqwest::Client::new();
        let url = format!("{}/nonexistent", server.base_url);
        let response = send_with_retry(&client, |http_client| http_client.get(url.as_str())).await;

        assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);

        server.handle.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn server_returns_method_not_allowed() {
        async fn handler(_ctx: RequestContext) -> Result<&'static str, EdgeError> {
            Ok("ok")
        }

        let router = RouterService::builder().post("/submit", handler).build();
        let server = start_test_server(router).await;

        let client = reqwest::Client::new();
        let url = format!("{}/submit", server.base_url);
        let response = send_with_retry(&client, |http_client| http_client.get(url.as_str())).await;

        assert_eq!(response.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(response.headers().get(ALLOW).expect("Allow header"), "POST");

        server.handle.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn server_answers_head_on_get_route_without_body() {
        async fn handler(ctx: RequestContext) -> Result<Response, EdgeError> {
            Ok(response_builder()
                .header("x-request-method", ctx.method().as_str())
                .body(Body::from("get body"))
                .expect("response"))
        }

        let router = RouterService::builder().get("/page", handler).build();
        let server = start_test_server(router).await;

        let client = reqwest::Client::new();
        let url = format!("{}/page", server.base_url);
        let response = send_with_retry(&client, |http_client| http_client.head(url.as_str())).await;

        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.headers()["x-request-method"], "HEAD");
        assert_eq!(response.bytes().await.expect("body"), "");

        server.handle.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn server_forwards_headers() {
        async fn handler(ctx: RequestContext) -> Result<String, EdgeError> {
            let value = ctx
                .headers()
                .get("x-custom")
                .and_then(|val| val.to_str().ok())
                .unwrap_or("missing");
            Ok(value.to_owned())
        }

        let router = RouterService::builder().get("/headers", handler).build();
        let server = start_test_server(router).await;

        let client = reqwest::Client::new();
        let url = format!("{}/headers", server.base_url);
        let response = send_with_retry(&client, |http_client| {
            http_client.get(url.as_str()).header("x-custom", "my-value")
        })
        .await;

        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.text().await.unwrap(), "my-value");

        server.handle.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn server_fails_to_bind_to_used_port() {
        // First bind to a port
        let listener = StdTcpListener::bind("127.0.0.1:0").expect("bind first");
        let addr = listener.local_addr().expect("listener addr");

        // Try to start server on same port
        let router = RouterService::builder().build();
        let config = AxumDevServerConfig {
            addr,
            enable_ctrl_c: false,
            ingress: AxumIngressConfig::default(),
        };
        let server = AxumDevServer::with_config(App::new(router), config);

        // Run in blocking mode to capture the error
        let result = spawn_blocking(move || server.run()).await;

        match result {
            Ok(Err(err)) => {
                let err_str = err.to_string();
                assert!(
                    err_str.contains("bind") || err_str.contains("address"),
                    "expected bind error, got: {err_str}"
                );
            }
            _ => panic!("expected bind error"),
        }

        drop(listener);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn kv_store_persists_across_requests() {
        async fn write_handler(ctx: RequestContext) -> Result<&'static str, EdgeError> {
            let store = ctx.kv_store_default().expect("kv configured");
            store.put("counter", &42_i32).await?;
            Ok("written")
        }

        async fn read_handler(ctx: RequestContext) -> Result<String, EdgeError> {
            let store = ctx.kv_store_default().expect("kv configured");
            let val: i32 = store.get_or("counter", 0_i32).await?;
            Ok(val.to_string())
        }

        let router = RouterService::builder()
            .post("/write", write_handler)
            .get("/read", read_handler)
            .build();
        let server = start_test_server(router).await;

        let client = reqwest::Client::new();

        // Write a value
        let write_url = format!("{}/write", server.base_url);
        let write_response =
            send_with_retry(&client, |http_client| http_client.post(write_url.as_str())).await;
        assert_eq!(write_response.status(), reqwest::StatusCode::OK);
        assert_eq!(write_response.text().await.unwrap(), "written");

        // Read it back — proves shared state across requests
        let read_url = format!("{}/read", server.base_url);
        let read_response =
            send_with_retry(&client, |http_client| http_client.get(read_url.as_str())).await;
        assert_eq!(read_response.status(), reqwest::StatusCode::OK);
        assert_eq!(read_response.text().await.unwrap(), "42");

        server.handle.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn kv_store_delete_across_requests() {
        async fn write_handler(ctx: RequestContext) -> Result<&'static str, EdgeError> {
            let kv = ctx.kv_store_default().expect("kv configured");
            kv.put("temp", &"to_delete").await?;
            Ok("written")
        }

        async fn delete_handler(ctx: RequestContext) -> Result<&'static str, EdgeError> {
            let kv = ctx.kv_store_default().expect("kv configured");
            kv.delete("temp").await?;
            Ok("deleted")
        }

        async fn check_handler(ctx: RequestContext) -> Result<String, EdgeError> {
            let kv = ctx.kv_store_default().expect("kv configured");
            let exists = kv.exists("temp").await?;
            Ok(format!("exists={exists}"))
        }

        let router = RouterService::builder()
            .post("/write", write_handler)
            .post("/delete", delete_handler)
            .get("/check", check_handler)
            .build();
        let server = start_test_server(router).await;
        let client = reqwest::Client::new();

        // Write
        let write_url = format!("{}/write", server.base_url);
        send_with_retry(&client, |http_client| http_client.post(write_url.as_str())).await;

        // Verify exists
        let check_url = format!("{}/check", server.base_url);
        let exists_before =
            send_with_retry(&client, |http_client| http_client.get(check_url.as_str())).await;
        assert_eq!(exists_before.text().await.unwrap(), "exists=true");

        // Delete
        let delete_url = format!("{}/delete", server.base_url);
        send_with_retry(&client, |http_client| http_client.post(delete_url.as_str())).await;

        // Verify gone
        let exists_after =
            send_with_retry(&client, |http_client| http_client.get(check_url.as_str())).await;
        assert_eq!(exists_after.text().await.unwrap(), "exists=false");

        server.handle.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn kv_store_update_across_requests() {
        async fn increment_handler(ctx: RequestContext) -> Result<String, EdgeError> {
            let kv = ctx.kv_store_default().expect("kv configured");
            let val = kv
                .read_modify_write("counter", 0_i32, |n| n + 1_i32)
                .await?;
            Ok(val.to_string())
        }

        let router = RouterService::builder()
            .post("/inc", increment_handler)
            .build();
        let server = start_test_server(router).await;
        let client = reqwest::Client::new();
        let url = format!("{}/inc", server.base_url);

        // Increment 5 times, each should return incremented value
        for expected in 1_i32..=5_i32 {
            let resp = send_with_retry(&client, |http_client| http_client.post(url.as_str())).await;
            assert_eq!(
                resp.text().await.unwrap(),
                expected.to_string(),
                "increment #{expected}"
            );
        }

        server.handle.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn kv_store_returns_not_found_gracefully() {
        async fn read_handler(ctx: RequestContext) -> Result<String, EdgeError> {
            let kv = ctx.kv_store_default().expect("kv configured");
            let val: i32 = kv.get_or("nonexistent", -1_i32).await?;
            Ok(val.to_string())
        }

        let router = RouterService::builder().get("/read", read_handler).build();
        let server = start_test_server(router).await;
        let client = reqwest::Client::new();

        let url = format!("{}/read", server.base_url);
        let resp = send_with_retry(&client, |http_client| http_client.get(url.as_str())).await;
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert_eq!(resp.text().await.unwrap(), "-1");

        server.handle.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn kv_store_handles_typed_data() {
        use serde::{Deserialize, Serialize};

        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct UserProfile {
            active: bool,
            age: u32,
            name: String,
        }

        async fn write_handler(ctx: RequestContext) -> Result<&'static str, EdgeError> {
            let kv = ctx.kv_store_default().expect("kv configured");
            let profile = UserProfile {
                name: "Alice".to_owned(),
                age: 30,
                active: true,
            };
            kv.put("user:alice", &profile).await?;
            Ok("saved")
        }

        async fn read_handler(ctx: RequestContext) -> Result<String, EdgeError> {
            let kv = ctx.kv_store_default().expect("kv configured");
            let profile: Option<UserProfile> = kv.get("user:alice").await?;
            match profile {
                Some(found) => Ok(format!("{}:{}", found.name, found.age)),
                None => Ok("not found".to_owned()),
            }
        }

        let router = RouterService::builder()
            .post("/save", write_handler)
            .get("/load", read_handler)
            .build();
        let server = start_test_server(router).await;
        let client = reqwest::Client::new();

        // Save profile
        let save_url = format!("{}/save", server.base_url);
        let save_resp =
            send_with_retry(&client, |http_client| http_client.post(save_url.as_str())).await;
        assert_eq!(save_resp.text().await.unwrap(), "saved");

        // Load profile
        let load_url = format!("{}/load", server.base_url);
        let load_resp =
            send_with_retry(&client, |http_client| http_client.get(load_url.as_str())).await;
        assert_eq!(load_resp.text().await.unwrap(), "Alice:30");

        server.handle.abort();
    }

    // -----------------------------------------------------------------------
    // Secret store helpers
    // -----------------------------------------------------------------------

    async fn start_test_server_with_store_handle(
        router: RouterService,
        secret_handle: Option<CoreSecretHandle>,
    ) -> TestServerWithStore {
        let listener = TokioTcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind secrets test server");
        let addr = listener.local_addr().expect("local addr");
        let config = super::AxumDevServerConfig {
            addr,
            enable_ctrl_c: false,
            ingress: AxumIngressConfig::default(),
        };
        let mut server = super::AxumDevServer::with_config(App::new(router), config);
        if let Some(handle) = secret_handle {
            server = server.with_secret_handle(handle);
        }
        let handle = tokio::spawn(async move {
            let _result = server.serve(listener, future::pending()).await;
        });
        TestServerWithStore {
            base_url: format!("http://{addr}"),
            handle,
        }
    }

    #[action]
    async fn secret_value_handler(secrets: Secrets) -> Result<String, EdgeError> {
        let store = secrets
            .default()
            .ok_or_else(|| EdgeError::service_unavailable("no default secret store registered"))?;
        store.require_str("API_KEY").await.map_err(EdgeError::from)
    }

    // -----------------------------------------------------------------------
    // Secret store integration tests
    // -----------------------------------------------------------------------

    #[tokio::test(flavor = "multi_thread")]
    async fn secret_present_returns_value() {
        use edgezero_core::secret_store::{InMemorySecretStore, SecretHandle};
        use std::sync::Arc;

        let router = RouterService::builder()
            .get("/secret", secret_value_handler)
            .build();
        // The legacy single-handle wiring binds under `"default"` (see
        // `Secrets::from_request` fallback), so the in-memory store is
        // keyed under that prefix.
        let store = InMemorySecretStore::new([("default/API_KEY", bytes::Bytes::from("s3cr3t"))]);
        let handle = SecretHandle::new(Arc::new(store));
        let server = start_test_server_with_store_handle(router, Some(handle)).await;

        let client = reqwest::Client::new();
        let url = format!("{}/secret", server.base_url);
        let response = send_with_retry(&client, |http_client| http_client.get(url.as_str())).await;

        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.text().await.unwrap(), "s3cr3t");

        server.handle.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn secret_missing_returns_500() {
        use edgezero_core::secret_store::{InMemorySecretStore, SecretHandle};
        use std::sync::Arc;

        let router = RouterService::builder()
            .get("/secret", secret_value_handler)
            .build();
        let store = InMemorySecretStore::new(iter::empty::<(&str, bytes::Bytes)>());
        let handle = SecretHandle::new(Arc::new(store));
        let server = start_test_server_with_store_handle(router, Some(handle)).await;

        let client = reqwest::Client::new();
        let url = format!("{}/secret", server.base_url);
        let response = send_with_retry(&client, |http_client| http_client.get(url.as_str())).await;

        assert_eq!(
            response.status(),
            reqwest::StatusCode::INTERNAL_SERVER_ERROR
        );
        let body = response.text().await.unwrap();
        assert!(!body.contains("API_KEY"));
        assert!(body.contains("internal server error"));
        assert!(!body.contains("required secret is not configured"));

        server.handle.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_secret_store_configured_returns_500() {
        let router = RouterService::builder()
            .get("/secret", secret_value_handler)
            .build();
        let server = start_test_server_with_store_handle(router, None).await;

        let client = reqwest::Client::new();
        let url = format!("{}/secret", server.base_url);
        let response = send_with_retry(&client, |http_client| http_client.get(url.as_str())).await;

        assert_eq!(
            response.status(),
            reqwest::StatusCode::INTERNAL_SERVER_ERROR
        );
        let body = response.text().await.unwrap();
        assert!(body.contains("internal server error"));
        assert!(!body.contains(
            "no secret store configured -- check [stores.secrets] in edgezero.toml and platform bindings"
        ));

        server.handle.abort();
    }
}

#[cfg(test)]
mod record_preparation_tests {
    use std::cell::Cell;
    use std::fs;
    use std::rc::Rc;
    use std::sync::Arc;

    use edgezero_core::RecordKeyLayout;
    use edgezero_core::key_value_store::{KvError, NoopKvStore};
    use edgezero_core::record_store::contract::assert_record_contract;
    use edgezero_store_aws::settings::DynamoDbKvSettings;
    use futures::executor::block_on;

    use super::*;
    use crate::native_stores::{NativeKvSource, NativeStoreOverrides};

    struct Groups(u32);

    impl RecordKeyLayout for Groups {
        fn id(&self) -> &'static str {
            "native.record-groups"
        }

        fn partition_prefix<'key>(&self, key: &'key str) -> Result<&'key str, KvError> {
            key.split_once('/')
                .and_then(|(_, suffix)| key.strip_suffix(suffix))
                .ok_or_else(|| KvError::Validation("unknown group".to_owned()))
        }

        fn validate(&self) -> Result<(), KvError> {
            Ok(())
        }

        fn validate_partition(&self, prefix: &str) -> Result<(), KvError> {
            if prefix.ends_with('/') && prefix.matches('/').count() == 1 {
                Ok(())
            } else {
                Err(KvError::Validation("incomplete group".to_owned()))
            }
        }

        fn version(&self) -> u32 {
            self.0
        }
    }

    fn metadata() -> StoresMetadata {
        StoresMetadata {
            kv: Some(StoreMetadata {
                ids: &["first", "second"],
                default: "first",
            }),
            ..StoresMetadata::default()
        }
    }

    fn requirements() -> RecordStoreRequirements {
        RecordStoreRequirements::from([("first".to_owned(), RecordLayout::new(Groups(1)).unwrap())])
    }

    fn options() -> AxumRunOptions {
        AxumRunOptions::new("127.0.0.1:19001".parse().unwrap()).unwrap()
    }

    #[test]
    fn local_record_preparation_publishes_the_declared_layout() {
        let root = tempfile::tempdir().unwrap();
        let options = options().with_data_dir(root.path()).unwrap();
        let plan =
            NativeSourcePlan::validate(metadata(), &options, NativeStoreOverrides::default())
                .unwrap();
        let stores = block_on(build_production_stores_with_records(
            metadata(),
            &options,
            plan,
            &requirements(),
        ))
        .unwrap();
        let records = stores.kv().unwrap().named("first").unwrap();
        assert_eq!(
            records
                .require_records()
                .unwrap()
                .binding()
                .layout
                .version(),
            1
        );
        stores
            .kv()
            .unwrap()
            .named("second")
            .unwrap()
            .require_records()
            .unwrap_err();
        block_on(assert_record_contract(&records, "group/"));
    }

    #[test]
    fn records_written_before_redb_5_report_an_upgrade_and_keep_the_file() {
        type LegacyRow<'row> = (
            &'row [u8],
            Option<redb::Legacy<&'row str>>,
            u64,
            Option<u128>,
        );
        const LEGACY_ROWS: redb::TableDefinition<&str, LegacyRow<'static>> =
            redb::TableDefinition::new("edgezero-records-v1");
        const STATE: redb::TableDefinition<&str, (u64, &str, u32)> =
            redb::TableDefinition::new("edgezero-records-state-v1");
        let root = tempfile::tempdir().unwrap();
        let options = options().with_data_dir(root.path()).unwrap();
        let path = root.path().join(kv_store_file_name(
            &options.env_config().store_name("kv", "first"),
        ));
        let legacy = redb::Database::create(&path).unwrap();
        let write = legacy.begin_write().unwrap();
        write
            .open_table(LEGACY_ROWS)
            .unwrap()
            .insert("group/key", (b"value".as_slice(), Some("etag"), 1, None))
            .unwrap();
        write
            .open_table(STATE)
            .unwrap()
            .insert("state", (1, "groups", 1))
            .unwrap();
        write.commit().unwrap();
        drop(legacy);
        let plan =
            NativeSourcePlan::validate(metadata(), &options, NativeStoreOverrides::default())
                .unwrap();
        let Err(error) = block_on(build_production_stores_with_records(
            metadata(),
            &options,
            plan,
            &requirements(),
        )) else {
            panic!("a records file from before redb 5 must not open");
        };
        assert_eq!(
            error.to_string(),
            "startup KV: first: file format upgrade required"
        );
        let reopened = redb::Database::create(&path).unwrap();
        let read = redb::ReadableDatabase::begin_read(&reopened).unwrap();
        let rows = read.open_table(LEGACY_ROWS).unwrap();
        assert_eq!(
            redb::ReadableTable::get(&rows, "group/key")
                .unwrap()
                .unwrap()
                .value(),
            (b"value".as_slice(), Some("etag"), 1, None),
            "a failed open must not reset existing records"
        );
    }

    #[test]
    fn records_tables_of_another_type_are_unavailable_not_an_upgrade() {
        type CurrentRow<'row> = (&'row [u8], Option<&'row str>, u64, Option<u128>);
        const CURRENT_ROWS: redb::TableDefinition<&str, CurrentRow<'static>> =
            redb::TableDefinition::new("edgezero-records-v1");
        const OTHER_ROWS: redb::TableDefinition<&str, u64> =
            redb::TableDefinition::new("edgezero-records-v1");
        const STATE: redb::TableDefinition<&str, (u64, &str, u32)> =
            redb::TableDefinition::new("edgezero-records-state-v1");
        const OTHER_STATE: redb::TableDefinition<&str, u64> =
            redb::TableDefinition::new("edgezero-records-state-v1");
        for mismatched in ["rows", "state"] {
            let root = tempfile::tempdir().unwrap();
            let options = options().with_data_dir(root.path()).unwrap();
            let path = root.path().join(kv_store_file_name(
                &options.env_config().store_name("kv", "first"),
            ));
            let db = redb::Database::create(&path).unwrap();
            let write = db.begin_write().unwrap();
            if mismatched == "rows" {
                write
                    .open_table(OTHER_ROWS)
                    .unwrap()
                    .insert("group/key", 1)
                    .unwrap();
                write
                    .open_table(STATE)
                    .unwrap()
                    .insert("state", (1, "groups", 1))
                    .unwrap();
            } else {
                write
                    .open_table(CURRENT_ROWS)
                    .unwrap()
                    .insert("group/key", (b"value".as_slice(), Some("etag"), 1, None))
                    .unwrap();
                write
                    .open_table(OTHER_STATE)
                    .unwrap()
                    .insert("state", 1)
                    .unwrap();
            }
            write.commit().unwrap();
            drop(db);
            let plan =
                NativeSourcePlan::validate(metadata(), &options, NativeStoreOverrides::default())
                    .unwrap();
            let Err(error) = block_on(build_production_stores_with_records(
                metadata(),
                &options,
                plan,
                &requirements(),
            )) else {
                panic!("a {mismatched} table of another type must not open");
            };
            assert_eq!(
                error.to_string(),
                "startup KV: first: database unavailable",
                "a {mismatched} table of another type is not a redb upgrade"
            );
        }
    }

    #[test]
    fn unknown_record_id_fails_before_opening_local_files() {
        let root = tempfile::tempdir().unwrap();
        let options = options().with_data_dir(root.path()).unwrap();
        let plan =
            NativeSourcePlan::validate(metadata(), &options, NativeStoreOverrides::default())
                .unwrap();
        let unknown = RecordStoreRequirements::from([(
            "unknown".to_owned(),
            RecordLayout::new(Groups(1)).unwrap(),
        )]);
        assert!(
            block_on(build_production_stores_with_records(
                metadata(),
                &options,
                plan,
                &unknown
            ))
            .is_err()
        );
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn shared_local_backing_names_cannot_mix_layouts_or_formats() {
        let root = tempfile::tempdir().unwrap();
        let options = AxumRunOptions::from_vars([
            ("EDGEZERO__STORES__KV__FIRST__NAME", "shared"),
            ("EDGEZERO__STORES__KV__SECOND__NAME", "shared"),
        ])
        .unwrap()
        .with_data_dir(root.path())
        .unwrap();
        let mut required = requirements();
        for second in [None, Some(RecordLayout::new(Groups(2)).unwrap())] {
            if let Some(layout) = second {
                required.insert("second".to_owned(), layout);
            }
            let plan =
                NativeSourcePlan::validate(metadata(), &options, NativeStoreOverrides::default())
                    .unwrap();
            assert!(
                block_on(build_production_stores_with_records(
                    metadata(),
                    &options,
                    plan,
                    &required
                ))
                .is_err()
            );
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
        }
        required.insert("second".to_owned(), RecordLayout::new(Groups(1)).unwrap());
        let plan =
            NativeSourcePlan::validate(metadata(), &options, NativeStoreOverrides::default())
                .unwrap();
        let stores = block_on(build_production_stores_with_records(
            metadata(),
            &options,
            plan,
            &required,
        ))
        .unwrap();
        stores
            .kv()
            .unwrap()
            .named("second")
            .unwrap()
            .require_records()
            .unwrap();
    }

    #[test]
    fn ready_mismatch_is_rejected_before_deferred_work_is_polled() {
        let polled = Rc::new(Cell::new(false));
        let observed = Rc::clone(&polled);
        let mut overrides = NativeStoreOverrides::default();
        overrides
            .insert_kv("first", KvHandle::new(Arc::new(NoopKvStore)))
            .unwrap();
        overrides
            .prepare_kv("second", async move {
                observed.set(true);
                Ok(KvHandle::new(Arc::new(NoopKvStore)))
            })
            .unwrap();
        let options = options();
        let plan = NativeSourcePlan::validate(metadata(), &options, overrides).unwrap();
        assert!(
            block_on(build_production_stores_with_records(
                metadata(),
                &options,
                plan,
                &requirements()
            ))
            .is_err()
        );
        assert!(!polled.get());
    }

    #[test]
    fn deferred_handles_must_already_be_record_capable_before_publication() {
        let mut overrides = NativeStoreOverrides::default();
        overrides
            .prepare_kv("first", async { Ok(KvHandle::new(Arc::new(NoopKvStore))) })
            .unwrap();
        overrides
            .insert_kv("second", KvHandle::new(Arc::new(NoopKvStore)))
            .unwrap();
        let options = options();
        let plan = NativeSourcePlan::validate(metadata(), &options, overrides).unwrap();
        assert!(
            block_on(build_production_stores_with_records(
                metadata(),
                &options,
                plan,
                &requirements()
            ))
            .is_err()
        );
    }

    #[test]
    fn raw_builtin_is_not_implicitly_upgraded_and_record_mode_requires_layout() {
        let root = tempfile::tempdir().unwrap();
        let options = options().with_data_dir(root.path()).unwrap();
        let settings: DynamoDbKvSettings = toml::from_str(
            "region='us-east-1'\ntable='record-fixture'\nnamespace='record-fixture'",
        )
        .unwrap();
        let mut raw_plan =
            NativeSourcePlan::validate(metadata(), &options, NativeStoreOverrides::default())
                .unwrap();
        raw_plan.kv.insert(
            "first",
            NativeStoreSource::BuiltIn(NativeKvSource::DynamoDb(settings.clone())),
        );
        assert!(
            block_on(build_production_stores_with_records(
                metadata(),
                &options,
                raw_plan,
                &requirements()
            ))
            .is_err()
        );
        let mut record_plan =
            NativeSourcePlan::validate(metadata(), &options, NativeStoreOverrides::default())
                .unwrap();
        record_plan.kv.insert(
            "first",
            NativeStoreSource::BuiltIn(NativeKvSource::DynamoDbRecords(settings)),
        );
        assert!(
            block_on(build_production_stores_with_records(
                metadata(),
                &options,
                record_plan,
                &RecordStoreRequirements::new()
            ))
            .is_err()
        );
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
}

#[cfg(test)]
#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "native store fixtures stay next to the scenarios that use them"
)]
mod native_store_tests {
    use super::*;
    use crate::native_stores::NativeStorePreparationError;
    use bytes::Bytes;
    use edgezero_core::config_store::{ConfigStore, finish_bounded_config_read};
    use edgezero_core::context::RequestContext;
    use edgezero_core::extractor::State;
    use edgezero_core::key_value_store::NoopKvStore;
    use edgezero_core::secret_store::InMemorySecretStore;
    use edgezero_core::{ConfigValue, EdgeError, action};
    use futures::executor::block_on;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpStream;
    use tokio::time::timeout;

    struct ProbeConfig {
        drops: Arc<AtomicUsize>,
        reads: Arc<AtomicUsize>,
    }

    impl Drop for ProbeConfig {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[async_trait::async_trait(?Send)]
    impl ConfigStore for ProbeConfig {
        async fn get(&self, key: &str) -> Result<Option<ConfigValue>, ConfigStoreError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok((key == "owned_key").then(|| ConfigValue::from("snapshot")))
        }

        async fn get_bounded(
            &self,
            key: &str,
            clock: &edgezero_core::MonotonicClock,
            deadline: edgezero_core::Deadline,
            max_backend_bytes: u64,
            max_value_bytes: u64,
        ) -> Result<edgezero_core::BoundedStoreRead<ConfigValue>, ConfigStoreError> {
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

    fn binding(drops: &Arc<AtomicUsize>, reads: &Arc<AtomicUsize>) -> ConfigStoreBinding {
        ConfigStoreBinding {
            default_key: "owned_key".to_owned(),
            handle: ConfigStoreHandle::new(Arc::new(ProbeConfig {
                drops: Arc::clone(drops),
                reads: Arc::clone(reads),
            })),
        }
    }

    fn options() -> AxumRunOptions {
        reserved_options().0
    }

    fn reserved_options() -> (AxumRunOptions, StdTcpListener) {
        let listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let options = AxumRunOptions::new(listener.local_addr().unwrap()).unwrap();
        (options, listener)
    }

    fn metadata() -> StoresMetadata {
        StoresMetadata {
            config: Some(StoreMetadata {
                ids: &["first", "second"],
                default: "first",
            }),
            ..StoresMetadata::default()
        }
    }

    struct CustomApp;

    #[expect(
        clippy::missing_trait_methods,
        reason = "fixture overrides only routes, store declarations and logging ownership"
    )]
    impl Hooks for CustomApp {
        fn owns_logging() -> bool {
            true
        }
        fn stores() -> StoresMetadata {
            metadata()
        }
        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().get("/", read_snapshot).build())
        }
    }

    #[action]
    async fn read_snapshot(
        ctx: RequestContext,
        State(state): State<Arc<str>>,
    ) -> Result<String, EdgeError> {
        let selected = ctx
            .config_store_default_binding()
            .ok_or_else(|| EdgeError::internal(anyhow::anyhow!("missing fixture binding")))?;
        let value = selected
            .handle
            .get(&selected.default_key)
            .await?
            .unwrap_or_default();
        Ok(format!("{}:{state}", value.as_str()))
    }

    #[cfg(not(feature = "geo-cloudfront"))]
    #[tokio::test(flavor = "current_thread")]
    async fn geo_unavailable_selection_fails_before_runner_resources() {
        use crate::geo::{NativeGeoSelection, ProtectedCloudFrontAlb};
        let root = tempfile::tempdir().unwrap();
        let options = options()
            .with_config_dir(root.path())
            .unwrap()
            .with_data_dir(root.path())
            .unwrap()
            .with_geo(NativeGeoSelection::CloudFront {
                policy: ProtectedCloudFrontAlb::new(["127.0.0.1/32"], "x-origin-verify-fixture")
                    .unwrap(),
            });
        let address = options.addr();
        let prepared = Rc::new(Cell::new(false));
        let initialized = Rc::new(Cell::new(false));
        let prepare_observed = Rc::clone(&prepared);
        let initialize_observed = Rc::clone(&initialized);
        let mut overrides = NativeStoreOverrides::default();
        overrides
            .prepare_config("first", async move {
                prepare_observed.set(true);
                Err(NativeStorePreparationError::Unavailable)
            })
            .unwrap();
        // Existing Tokio runtime would reject nested runner construction if validation were late.
        let error = run_app_with_native_stores::<CustomApp, _, _>(
            options,
            overrides,
            future::pending::<()>(),
            move |_app, _stores| {
                Box::pin(async move {
                    initialize_observed.set(true);
                    Ok(())
                })
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("unavailable"));
        assert!(!prepared.get());
        assert!(!initialized.get());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
        let listener = StdTcpListener::bind(address).expect("runner never bound listener");
        drop(listener);
    }

    #[test]
    fn ready_and_rc_deferred_inputs_share_completed_registries_with_requests() {
        let options = options();
        let address = options.addr();
        let drops = Arc::new(AtomicUsize::new(0));
        let reads = Arc::new(AtomicUsize::new(0));
        let initialized = Rc::new(Cell::new(false));
        let polls = Rc::new(Cell::new(0_usize));
        let mut overrides = NativeStoreOverrides::default();
        let deferred = binding(&drops, &reads);
        let counted = Rc::clone(&polls);
        overrides
            .prepare_config("first", async move {
                counted.set(counted.get() + 1);
                yield_now().await;
                Ok(deferred)
            })
            .unwrap();
        overrides
            .insert_config("second", binding(&drops, &Arc::new(AtomicUsize::new(0))))
            .unwrap();
        let completed = Rc::clone(&initialized);
        run_app_with_native_stores::<CustomApp, _, _>(
            options,
            overrides,
            async {
                timeout(Duration::from_secs(5), async {
                    while !initialized.get() {
                        yield_now().await;
                    }
                    let mut socket = loop {
                        if let Ok(socket) = TcpStream::connect(address).await {
                            break socket;
                        }
                        yield_now().await;
                    };
                    socket
                        .write_all(
                            b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
                        )
                        .await
                        .unwrap();
                    let mut response = Vec::new();
                    socket.read_to_end(&mut response).await.unwrap();
                    assert!(response.ends_with(b"snapshot:initialized"));
                })
                .await
                .unwrap();
            },
            move |app, stores| {
                Box::pin(async move {
                    let registry = stores.config().unwrap();
                    assert_eq!(registry.default_id(), "first");
                    let selected = registry.default_ref().unwrap();
                    assert_eq!(selected.default_key, "owned_key");
                    assert_eq!(
                        selected
                            .handle
                            .get(&selected.default_key)
                            .await
                            .unwrap()
                            .unwrap()
                            .as_str(),
                        "snapshot"
                    );
                    assert!(registry.named("second").is_some());
                    app.insert_state(Arc::<str>::from("initialized"));
                    completed.set(true);
                    Ok(())
                })
            },
        )
        .unwrap();
        assert_eq!(polls.get(), 1);
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert_eq!(drops.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn ready_and_deferred_kv_need_no_local_data_root() {
        let opened = Rc::new(Cell::new(0_usize));
        let tracked = Rc::clone(&opened);
        let mut overrides = NativeStoreOverrides::default();
        overrides
            .insert_kv("first", KvHandle::new(Arc::new(NoopKvStore)))
            .unwrap();
        overrides
            .prepare_kv("second", async move {
                tracked.set(tracked.get() + 1);
                Ok(KvHandle::new(Arc::new(NoopKvStore)))
            })
            .unwrap();
        let metadata = StoresMetadata {
            kv: Some(StoreMetadata {
                ids: &["first", "second"],
                default: "second",
            }),
            ..StoresMetadata::default()
        };
        let options = options();
        let plan = NativeSourcePlan::validate(metadata, &options, overrides).unwrap();
        let stores = block_on(build_production_stores(metadata, &options, plan)).unwrap();
        assert_eq!(opened.get(), 1);
        assert_eq!(stores.kv().unwrap().default_id(), "second");
        assert!(stores.kv().unwrap().named("first").is_some());
    }

    #[test]
    fn malformed_metadata_is_rejected_before_any_deferred_poll() {
        for declaration in [
            StoreMetadata {
                default: "missing",
                ids: &["first"],
            },
            StoreMetadata {
                default: "first",
                ids: &["first", "first"],
            },
            StoreMetadata {
                default: "bad/id",
                ids: &["bad/id"],
            },
            StoreMetadata {
                default: "first",
                ids: &[],
            },
        ] {
            let polled = Rc::new(Cell::new(false));
            let observed = Rc::clone(&polled);
            let mut overrides = NativeStoreOverrides::default();
            overrides
                .prepare_kv("first", async move {
                    observed.set(true);
                    Ok(KvHandle::new(Arc::new(NoopKvStore)))
                })
                .unwrap();
            let metadata = StoresMetadata {
                kv: Some(declaration),
                ..StoresMetadata::default()
            };
            assert!(NativeSourcePlan::validate(metadata, &options(), overrides).is_err());
            assert!(!polled.get());
        }
    }

    #[test]
    fn duplicate_inputs_never_replace_an_existing_source_and_debug_is_redacted() {
        let mut overrides = NativeStoreOverrides::default();
        overrides
            .insert_kv("SENTINEL", KvHandle::new(Arc::new(NoopKvStore)))
            .unwrap();
        assert_eq!(
            overrides.prepare_kv("SENTINEL", async { panic!("must not poll") }),
            Err(NativeStorePreparationError::DuplicateBinding)
        );
        let drops = Arc::new(AtomicUsize::new(0));
        overrides
            .insert_config("SENTINEL", binding(&drops, &drops))
            .unwrap();
        assert_eq!(
            overrides.insert_config("SENTINEL", binding(&drops, &drops)),
            Err(NativeStorePreparationError::DuplicateBinding)
        );
        let secret = BoundSecretStore::new(
            SecretHandle::new(Arc::new(InMemorySecretStore::new([("right/key", "value")]))),
            "right".to_owned(),
        );
        overrides
            .insert_secrets("SENTINEL", secret.clone())
            .unwrap();
        assert_eq!(
            overrides.prepare_secrets("SENTINEL", async move { Ok(secret) }),
            Err(NativeStorePreparationError::DuplicateBinding)
        );
        assert!(!format!("{overrides:?}").contains("SENTINEL"));
    }

    #[test]
    fn file_and_inline_source_errors_precede_deferred_polls_and_local_opens() {
        use crate::native_bindings::{NativeBindingsLimits, NativeStoreBindings};

        for file_input in [false, true] {
            for invalid in ["duplicate", "undeclared", "overlay", "disabled"] {
                if invalid == "disabled" && cfg!(feature = "aws-appconfig-agent") {
                    continue;
                }
                let data = tempfile::tempdir().unwrap();
                let bootstrap = tempfile::tempdir().unwrap();
                let mut selected = options().with_data_dir(data.path()).unwrap();
                if invalid == "overlay" {
                    selected = AxumRunOptions::from_vars([(
                        "EDGEZERO__STORES__CONFIG__FIRST__KEY",
                        "OVERLAY_SENTINEL",
                    )])
                    .unwrap()
                    .with_data_dir(data.path())
                    .unwrap();
                }
                let input = "version = 1\n[config.first]\nprovider = 'aws-appconfig-agent'\ndefault_key = 'settings'\nendpoint = 'http://127.0.0.1:2772'\n[config.first.documents.settings]\napplication = 'example'\nenvironment = 'production'\nprofile = 'PROFILE_SENTINEL'\n";
                let document = if invalid == "undeclared" {
                    input.replace("config.first", "config.UNKNOWN_SENTINEL")
                } else {
                    input.to_owned()
                };
                if file_input {
                    let path = bootstrap.path().join("bindings.toml");
                    fs::write(&path, document).unwrap();
                    selected = selected.with_store_bindings_file(&path).unwrap();
                    fs::remove_file(path).unwrap();
                } else {
                    selected = selected
                        .with_store_bindings(
                            NativeStoreBindings::parse(&document, NativeBindingsLimits::default())
                                .unwrap(),
                        )
                        .unwrap();
                }
                let polls = Rc::new(Cell::new(0_usize));
                let tracked = Rc::clone(&polls);
                let drops = Arc::new(AtomicUsize::new(0));
                let handle = binding(&drops, &drops);
                let mut overrides = NativeStoreOverrides::default();
                let id = if invalid == "duplicate" {
                    "first"
                } else {
                    "second"
                };
                overrides
                    .prepare_config(id, async move {
                        tracked.set(tracked.get() + 1);
                        Ok(handle)
                    })
                    .unwrap();
                let initialized = Rc::new(Cell::new(false));
                let called = Rc::clone(&initialized);
                let error = run_app_with_native_stores::<WithLocalKv, _, _>(
                    selected,
                    overrides,
                    future::pending(),
                    move |_, _| {
                        called.set(true);
                        Box::pin(future::ready(Ok(())))
                    },
                )
                .unwrap_err();
                assert_eq!(polls.get(), 0);
                assert!(!initialized.get());
                assert_eq!(fs::read_dir(data.path()).unwrap().count(), 0);
                assert_eq!(drops.load(Ordering::SeqCst), 1);
                assert!(!format!("{error:?}").contains("SENTINEL"));
                let expected = match invalid {
                    "duplicate" => "duplicate",
                    "undeclared" => "undeclared",
                    "overlay" => "NAME/KEY",
                    _ => "not compiled",
                };
                assert!(error.to_string().contains(expected), "{error}");
            }
        }
    }

    #[test]
    fn source_errors_do_not_poll_futures_open_databases_or_run_initializer() {
        for invalid in ["undeclared", "name", "key", "config_root", "data_root"] {
            let root = tempfile::tempdir().unwrap();
            let mut options = options().with_data_dir(root.path()).unwrap();
            if matches!(invalid, "name" | "key") {
                options = AxumRunOptions::from_vars([(
                    format!(
                        "EDGEZERO__STORES__CONFIG__FIRST__{}",
                        invalid.to_uppercase()
                    ),
                    "OVERLAY_SENTINEL".to_owned(),
                )])
                .unwrap()
                .with_data_dir(root.path())
                .unwrap();
            }
            if invalid == "data_root" {
                options = AxumRunOptions::new(options.addr()).unwrap();
            }
            let polled = Rc::new(Cell::new(0_usize));
            let tracked = Rc::clone(&polled);
            let drops = Arc::new(AtomicUsize::new(0));
            let supplied = binding(&drops, &Arc::new(AtomicUsize::new(0)));
            let mut overrides = NativeStoreOverrides::default();
            overrides
                .prepare_config("first", async move {
                    tracked.set(tracked.get() + 1);
                    Ok(supplied)
                })
                .unwrap();
            if invalid != "config_root" {
                overrides
                    .insert_config("second", binding(&drops, &Arc::new(AtomicUsize::new(0))))
                    .unwrap();
            }
            if invalid == "undeclared" {
                overrides
                    .insert_kv("OTHER_SENTINEL", KvHandle::new(Arc::new(NoopKvStore)))
                    .unwrap();
            }
            let calls = Rc::new(Cell::new(0_usize));
            let called = Rc::clone(&calls);
            let result = run_app_with_native_stores::<WithLocalKv, _, _>(
                options,
                overrides,
                future::pending(),
                move |_, _| {
                    called.set(called.get() + 1);
                    Box::pin(future::ready(Ok(())))
                },
            );
            let error = result.unwrap_err();
            assert_eq!(polled.get(), 0, "{invalid}");
            assert_eq!(calls.get(), 0);
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
            assert!(!format!("{error:?}").contains("SENTINEL"));
        }
    }

    struct WithLocalKv;

    #[expect(
        clippy::missing_trait_methods,
        reason = "fixture overrides only routes, store declarations and logging ownership"
    )]
    impl Hooks for WithLocalKv {
        fn owns_logging() -> bool {
            true
        }
        fn stores() -> StoresMetadata {
            StoresMetadata {
                kv: Some(StoreMetadata {
                    ids: &["state"],
                    default: "state",
                }),
                ..metadata()
            }
        }
        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[test]
    fn local_roots_are_required_only_for_remaining_local_ids() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("local-config-second.json"),
            r#"{"second":"local"}"#,
        )
        .unwrap();
        let drops = Arc::new(AtomicUsize::new(0));
        let config = binding(&drops, &Arc::new(AtomicUsize::new(0)));
        let mut overrides = NativeStoreOverrides::default();
        overrides.insert_config("first", config).unwrap();
        overrides
            .insert_kv("state", KvHandle::new(Arc::new(NoopKvStore)))
            .unwrap();
        let metadata = WithLocalKv::stores();
        let options = options().with_config_dir(root.path()).unwrap();
        let plan = NativeSourcePlan::validate(metadata, &options, overrides).unwrap();
        let stores = block_on(build_production_stores(metadata, &options, plan)).unwrap();
        let registry = stores.config().unwrap();
        assert_eq!(
            registry.named_ref("first").unwrap().default_key,
            "owned_key"
        );
        let local = registry.named_ref("second").unwrap();
        assert_eq!(local.default_key, "second");
        assert_eq!(
            block_on(local.handle.get("second"))
                .unwrap()
                .unwrap()
                .as_str(),
            "local"
        );
        assert!(stores.kv().unwrap().named("state").is_some());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn supplied_secret_namespace_is_preserved_and_wrong_namespaces_miss() {
        let handle =
            SecretHandle::new(Arc::new(InMemorySecretStore::new([("right/key", "value")])));
        let mut overrides = NativeStoreOverrides::default();
        overrides
            .insert_secrets(
                "first",
                BoundSecretStore::new(handle.clone(), "right".to_owned()),
            )
            .unwrap();
        overrides
            .prepare_secrets("second", async move {
                Ok(BoundSecretStore::new(handle, "wrong".to_owned()))
            })
            .unwrap();
        let metadata = StoresMetadata {
            secrets: Some(StoreMetadata {
                ids: &["first", "second"],
                default: "second",
            }),
            ..StoresMetadata::default()
        };
        let options = options();
        let plan = NativeSourcePlan::validate(metadata, &options, overrides).unwrap();
        let stores = block_on(build_production_stores(metadata, &options, plan)).unwrap();
        let registry = stores.secrets().unwrap();
        assert_eq!(registry.default_id(), "second");
        assert_eq!(
            block_on(registry.named("first").unwrap().get_bytes("key")).unwrap(),
            Some(Bytes::from("value"))
        );
        assert_eq!(
            block_on(registry.default().unwrap().get_bytes("key")).unwrap(),
            None
        );
    }

    #[test]
    fn later_failure_drops_staged_handles_and_unpolled_futures_without_readiness() {
        let (options, _reservation) = reserved_options();
        let drops = Arc::new(AtomicUsize::new(0));
        let order = Rc::new(Cell::new(0_usize));
        let first = binding(&drops, &Arc::new(AtomicUsize::new(0)));
        let recorded = Rc::clone(&order);
        let mut overrides = NativeStoreOverrides::default();
        overrides
            .prepare_config("first", async move {
                assert_eq!(recorded.get(), 0);
                recorded.set(1);
                Ok(first)
            })
            .unwrap();
        let failing_order = Rc::clone(&order);
        overrides
            .prepare_config("second", async move {
                assert_eq!(failing_order.get(), 1);
                failing_order.set(2);
                Err(NativeStorePreparationError::Unavailable)
            })
            .unwrap();
        let unused = binding(&drops, &Arc::new(AtomicUsize::new(0)));
        overrides
            .prepare_secrets("third", async move {
                let _retained = unused;
                panic!("later future must not poll after preparation failure")
            })
            .unwrap();
        let result = run_app_with_native_stores::<WithSecrets, _, _>(
            options,
            overrides,
            future::pending(),
            |_, _| panic!("initializer must not run after failed preparation"),
        );
        let error = result.expect_err("staged provider failure must win over a listener bind");
        assert_eq!(
            error.to_string(),
            "startup config: second: provider unavailable"
        );
        assert_eq!(order.get(), 2);
        assert_eq!(drops.load(Ordering::SeqCst), 2);
    }

    struct WithSecrets;

    #[expect(
        clippy::missing_trait_methods,
        reason = "fixture overrides only routes, store declarations and logging ownership"
    )]
    impl Hooks for WithSecrets {
        fn owns_logging() -> bool {
            true
        }
        fn stores() -> StoresMetadata {
            StoresMetadata {
                secrets: Some(StoreMetadata {
                    ids: &["third"],
                    default: "third",
                }),
                ..metadata()
            }
        }
        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[test]
    fn stop_during_pending_preparation_drops_staged_state_without_binding() {
        let (options, _reservation) = reserved_options();
        let drops = Arc::new(AtomicUsize::new(0));
        let mut overrides = NativeStoreOverrides::default();
        overrides
            .insert_config("first", binding(&drops, &Arc::new(AtomicUsize::new(0))))
            .unwrap();
        let entered = Rc::new(Cell::new(false));
        let observed = Rc::clone(&entered);
        overrides
            .prepare_config("second", async move {
                observed.set(true);
                future::pending().await
            })
            .unwrap();
        run_app_with_native_stores::<CustomApp, _, _>(
            options,
            overrides,
            async {
                while !entered.get() {
                    yield_now().await;
                }
            },
            |_, _| panic!("initializer must not run after startup stop"),
        )
        .unwrap();
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
}
