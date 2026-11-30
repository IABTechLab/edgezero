//! Test-only executable for real startup, signal, drain and storage acceptance.
#![expect(clippy::print_stdout, reason = "bounded subprocess IPC markers")]

#[path = "../../../edgezero-core/tests/fixtures/production_handlers.rs"]
mod fixture;

use std::cell::Cell;
use std::env;
use std::future;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use edgezero_adapter_axum::dev_server::{
    AxumDevServer, AxumDevServerConfig, AxumRunOptions, run_app,
    run_app_with_options_and_initializer, run_production_app, run_production_app_with_initializer,
};
use edgezero_core::app::{App, Hooks, StoreMetadata, StoresMetadata};
use edgezero_core::context::RequestContext;
use edgezero_core::extractor::{AppConfig, Json, State};
use edgezero_core::key_value_store::KvHandle;
use edgezero_core::params::PathParams;
use edgezero_core::probe::{self, LifecyclePhase, LifecycleReader};
use edgezero_core::router::RouterService;
use edgezero_core::{Body, EdgeError, MonotonicClock, MonotonicInstant, action};
use futures::stream;
use log::LevelFilter;
use simple_logger::SimpleLogger;
use tokio::net::TcpListener;
use tokio::runtime::Builder as RuntimeBuilder;
use tokio::sync::oneshot;
use tokio::time::sleep;

struct FixtureApp;

#[expect(
    clippy::missing_trait_methods,
    reason = "fixture retains unused Hooks defaults"
)]
impl Hooks for FixtureApp {
    fn configure(app: &mut App) -> Result<(), EdgeError> {
        println!("HOOK_ENTERED");
        log::info!("fixture configured");
        if mode() == "hook-error" {
            return Err(EdgeError::internal(anyhow::anyhow!("HOOK_SENTINEL")));
        }
        if env::var_os("FIXTURE_FREEZE_CLOCK").is_some() {
            let frozen = MonotonicInstant::now();
            app.set_monotonic_clock(MonotonicClock::new(move || frozen));
        }
        Ok(())
    }

    fn owns_logging() -> bool {
        !matches!(
            mode().as_str(),
            "bare-dev" | "managed-logging" | "embedding-logging"
        )
    }

    fn routes() -> Result<RouterService, EdgeError> {
        Ok(RouterService::builder()
            .post("/json", buffered_json)
            .post("/json-explicit", explicit_json)
            .post("/json-small", small_json)
            .post("/generic", generic_body)
            .post("/taken", taken_body)
            .get("/ready", probe::readiness)
            .get("/live", probe::liveness)
            .get("/fixture-ready", |ctx: RequestContext| async move {
                // Readiness plus the launching test's per-spawn token, so the test can tell
                // its own host from another listener that took the host's released port.
                let mut response = probe::readiness(ctx).await?;
                if let Ok(token) = env::var("FIXTURE_SPAWN_TOKEN") {
                    let value = token.parse().map_err(|_invalid| {
                        EdgeError::internal(anyhow::anyhow!("invalid spawn token"))
                    })?;
                    response.headers_mut().insert("x-fixture-spawn", value);
                }
                Ok::<_, EdgeError>(response)
            })
            .get("/state", fixture::state)
            .get("/typed", fixture::typed)
            .get("/finite", finite)
            .get("/pending", pending)
            .get("/stream", endless_stream)
            .get("/flood", flood)
            .get("/after", after)
            .get("/write", write)
            .get("/read", read)
            .get("/alias", alias)
            .get("/distinct", distinct)
            .get("/snapshot", snapshot)
            .get("/stop", stop)
            .build())
    }

    fn stores() -> StoresMetadata {
        if matches!(
            mode().as_str(),
            "bare"
                | "bare-dev"
                | "dev-server"
                | "dev-serve"
                | "managed-logging"
                | "embedding-logging"
                | "hook-error"
                | "initializer-error"
                | "starting"
                | "embedding-bare"
        ) {
            return StoresMetadata::default();
        }
        StoresMetadata {
            config: Some(StoreMetadata {
                ids: &["settings"],
                default: "settings",
            }),
            kv: Some(StoreMetadata {
                ids: &["first", "second", "third"],
                default: "first",
            }),
            secrets: Some(StoreMetadata {
                ids: &["vault"],
                default: "vault",
            }),
        }
    }
}

#[action]
async fn buffered_json(Json(value): Json<String>) -> Result<String, EdgeError> {
    println!("JSON_HANDLER_ENTERED");
    Ok(value.len().to_string())
}

#[action]
async fn explicit_json(ctx: RequestContext) -> Result<String, EdgeError> {
    let value: String = ctx.json_within(16 * 1024 * 1024).await?;
    Ok(value.len().to_string())
}

#[action]
async fn small_json(ctx: RequestContext) -> Result<String, EdgeError> {
    let value: String = ctx.json_within(32).await?;
    Ok(value.len().to_string())
}

#[action]
async fn generic_body(mut ctx: RequestContext) -> Result<String, EdgeError> {
    ctx.headers_mut().clear();
    ctx.extensions_mut().clear();
    let request = ctx.into_request()?;
    let reconstructed = RequestContext::new(request, PathParams::default());
    Ok(reconstructed
        .body_bytes(16 * 1024 * 1024)
        .await?
        .len()
        .to_string())
}

#[action]
async fn taken_body(ctx: RequestContext) -> Result<String, EdgeError> {
    use futures::StreamExt as _;
    let mut source = ctx
        .take_body()?
        .into_stream()
        .map_err(|_body| EdgeError::bad_request("expected stream"))?;
    let mut bytes = 0_usize;
    while let Some(chunk) = source.next().await {
        bytes = bytes
            .checked_add(chunk?.len())
            .ok_or_else(|| EdgeError::bad_request("fixture accounting overflow"))?;
    }
    Ok(bytes.to_string())
}

struct WorkGuard(&'static str);

#[expect(
    clippy::missing_trait_methods,
    reason = "`Drop::pin_drop` is unstable (`pin_ergonomics`) and conflicts with `drop`"
)]
impl Drop for WorkGuard {
    fn drop(&mut self) {
        println!("{}", self.0);
    }
}

struct StopState(Mutex<Option<oneshot::Sender<()>>>);

fn mode() -> String {
    env::var("FIXTURE_MODE").unwrap_or_else(|_| "initialized".to_owned())
}

fn reader(ctx: &RequestContext) -> Result<LifecycleReader, EdgeError> {
    ctx.extensions()
        .get::<LifecycleReader>()
        .cloned()
        .ok_or_else(|| EdgeError::service_unavailable("fixture reader missing"))
}

#[action]
async fn after() -> Result<&'static str, EdgeError> {
    println!("FORBIDDEN_DISPATCH");
    Ok("forbidden dispatch")
}

#[action]
async fn finite(ctx: RequestContext) -> Result<&'static str, EdgeError> {
    let observed = reader(&ctx)?;
    let _guard = WorkGuard("FINITE_DROPPED");
    println!("DISPATCH");
    while observed.phase() == Some(LifecyclePhase::Ready) {
        sleep(Duration::from_millis(5)).await;
    }
    println!("DRAINING");
    sleep(Duration::from_millis(80)).await;
    Ok("finite-complete")
}

#[action]
async fn pending(ctx: RequestContext) -> Result<&'static str, EdgeError> {
    let observed = reader(&ctx)?;
    let _guard = WorkGuard("WORK_DROPPED");
    println!("DISPATCH");
    let mut reported = false;
    #[expect(
        clippy::infinite_loop,
        reason = "fixture proves process shutdown cancels a never-ending handler"
    )]
    loop {
        if !reported && observed.phase() == Some(LifecyclePhase::Draining) {
            println!("DRAINING");
            reported = true;
        }
        sleep(Duration::from_millis(5)).await;
    }
}

#[action]
async fn endless_stream(ctx: RequestContext) -> Result<Body, EdgeError> {
    let observed = reader(&ctx)?;
    let guard = Rc::new(WorkGuard("STREAM_DROPPED"));
    println!("STREAM_READY");
    Ok(Body::from_stream(async_stream::stream! {
        let _retained = guard;
        yield Ok(Bytes::from_static(b"stream-prefix"));
        let mut reported = false;
        loop {
            if !reported && observed.phase() == Some(LifecyclePhase::Draining) {
                println!("DRAINING");
                reported = true;
            }
            sleep(Duration::from_millis(5)).await;
        }
    }))
}

#[action]
async fn flood() -> Result<Body, EdgeError> {
    static BLOCK: [u8; 0x0001_0000] = [b'x'; 0x0001_0000];
    let guard = Rc::new(WorkGuard("STREAM_DROPPED"));
    println!("STREAM_READY");
    Ok(Body::from_stream(stream::repeat_with(move || {
        let _retained = &guard;
        Ok(Bytes::from_static(&BLOCK))
    })))
}

fn kv(ctx: &RequestContext, id: &str) -> Result<KvHandle, EdgeError> {
    ctx.kv_store(id)
        .ok_or_else(|| EdgeError::service_unavailable("fixture KV missing"))
}

#[action]
async fn write(ctx: RequestContext) -> Result<&'static str, EdgeError> {
    kv(&ctx, "first")?
        .put("persisted", &"durable-value")
        .await?;
    Ok("written")
}

#[action]
async fn read(ctx: RequestContext) -> Result<String, EdgeError> {
    Ok(kv(&ctx, "first")?
        .get::<String>("persisted")
        .await?
        .unwrap_or_default())
}

#[action]
async fn alias(ctx: RequestContext) -> Result<String, EdgeError> {
    Ok(kv(&ctx, "second")?
        .get::<String>("persisted")
        .await?
        .unwrap_or_default())
}

#[action]
async fn distinct(ctx: RequestContext) -> Result<String, EdgeError> {
    Ok(kv(&ctx, "third")?
        .get::<String>("persisted")
        .await?
        .unwrap_or_default())
}

#[action]
async fn snapshot(ctx: RequestContext) -> Result<String, EdgeError> {
    let binding = ctx
        .config_store_default_binding()
        .ok_or_else(|| EdgeError::service_unavailable("fixture config missing"))?;
    Ok(binding
        .handle
        .get(&binding.default_key)
        .await?
        .unwrap_or_default()
        .as_str()
        .to_owned())
}

#[action]
async fn stop(State(state): State<Arc<StopState>>) -> Result<&'static str, EdgeError> {
    if let Some(sender) = state
        .0
        .lock()
        .map_err(|_error| EdgeError::internal(anyhow::anyhow!("fixture stop lock poisoned")))?
        .take()
    {
        let _sent = sender.send(());
    }
    Ok("stopping")
}

fn legacy_server(mode: &str, addr: SocketAddr) -> anyhow::Result<()> {
    let config = AxumDevServerConfig {
        addr,
        ..AxumDevServerConfig::default()
    };
    let server = AxumDevServer::with_config(
        App::build::<FixtureApp>(edgezero_adapter_axum::AXUM_PLATFORM)?,
        config,
    );
    if mode == "dev-server" {
        return server.run();
    }
    RuntimeBuilder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async move {
            let listener = TcpListener::bind(addr).await.map_err(|error| {
                if error.kind() == ErrorKind::AddrInUse {
                    anyhow::anyhow!("startup bind: listener: address in use")
                } else {
                    error.into()
                }
            })?;
            server.serve(listener, future::pending()).await
        })
}

fn repeated_embedding_logging(addr: SocketAddr) -> anyhow::Result<()> {
    SimpleLogger::new().with_level(LevelFilter::Warn).init()?;
    for _ in 0..2_u8 {
        let (stop, stopped) = oneshot::channel();
        let options = AxumRunOptions::new(addr)?.with_logging_level(LevelFilter::Trace);
        run_app_with_options_and_initializer::<FixtureApp, _, _>(
            options,
            async move {
                let _closed = stopped.await;
            },
            |_app, _stores| {
                Box::pin(async move {
                    if log::max_level() != LevelFilter::Warn {
                        return Err(EdgeError::internal(anyhow::anyhow!(
                            "embedding changed the log filter"
                        )));
                    }
                    stop.send(()).map_err(|()| {
                        EdgeError::internal(anyhow::anyhow!("stop receiver closed"))
                    })?;
                    println!("INITIALIZED");
                    Ok(())
                })
            },
        )?;
        anyhow::ensure!(
            log::max_level() == LevelFilter::Warn,
            "embedded run changed the host log filter"
        );
    }
    Ok(())
}

#[expect(
    clippy::panic_in_result_fn,
    reason = "fixture asserts its initializer ran once before the caller stop"
)]
fn embedded_server(selected: &str) -> anyhow::Result<()> {
    let address: SocketAddr = env::var("FIXTURE_BIND")?.parse()?;
    let mut options = AxumRunOptions::new(address)?;
    if let Ok(raw) = env::var("FIXTURE_JSON_LIMIT") {
        options = options.with_json_body_limit_bytes(raw.parse()?)?;
    }
    if selected == "embedding" {
        options = options
            .with_config_dir(env::var("FIXTURE_CONFIG_ROOT")?)?
            .with_data_dir(env::var("FIXTURE_DATA_ROOT")?)?;
    }
    let (sender, receiver) = oneshot::channel();
    let initialized = Rc::new(Cell::new(0_u32));
    let stop_capture = Rc::clone(&initialized);
    run_app_with_options_and_initializer::<FixtureApp, _, _>(
        options,
        async move {
            let _closed = receiver.await;
            assert_eq!(
                stop_capture.get(),
                1,
                "initializer ran once before caller stop"
            );
        },
        move |app, stores| {
            Box::pin(async move {
                if let Some(binding) = stores.config().and_then(|registry| registry.default_ref()) {
                    let config = AppConfig::<fixture::FixtureConfig>::from_binding(
                        binding,
                        None,
                        stores.secrets(),
                        app.config_extraction_limits(),
                        app.monotonic_clock(),
                    )
                    .await?;
                    app.insert_state(Arc::new(fixture::HostState {
                        greeting: config.greeting,
                    }));
                }
                app.insert_state(Arc::new(StopState(Mutex::new(Some(sender)))));
                initialized.set(initialized.get().saturating_add(1));
                println!("INITIALIZED");
                Ok(())
            })
        },
    )
}

#[expect(
    clippy::panic_in_result_fn,
    reason = "test-only executable asserts initializer ownership and call counts"
)]
fn main() -> anyhow::Result<()> {
    let selected = mode();
    if FixtureApp::owns_logging() && env::var_os("FIXTURE_LOG_STARTUP").is_some() {
        SimpleLogger::new().with_level(LevelFilter::Info).init()?;
    }
    if matches!(selected.as_str(), "development" | "bare-dev") {
        return run_app::<FixtureApp>();
    }
    if matches!(selected.as_str(), "dev-server" | "dev-serve") {
        return legacy_server(&selected, env::var("FIXTURE_BIND")?.parse()?);
    }
    if selected == "embedding-logging" {
        return repeated_embedding_logging(env::var("FIXTURE_BIND")?.parse()?);
    }
    if matches!(
        selected.as_str(),
        "framework" | "bare" | "hook-error" | "managed-logging"
    ) {
        return run_production_app::<FixtureApp>();
    }
    if selected == "starting" {
        return run_production_app_with_initializer::<FixtureApp, _>(|_app, _stores| {
            Box::pin(async {
                let _guard = WorkGuard("STARTUP_DROPPED");
                println!("INITIALIZING");
                future::pending::<Result<(), EdgeError>>().await
            })
        });
    }
    if selected == "initializer-error" {
        return run_production_app_with_initializer::<FixtureApp, _>(|_app, _stores| {
            Box::pin(async { Err(EdgeError::internal(anyhow::anyhow!("CALLBACK_SENTINEL"))) })
        });
    }
    if selected.starts_with("embedding") {
        return embedded_server(&selected);
    }
    let initialized = Rc::new(Cell::new(0_u32));
    run_production_app_with_initializer::<FixtureApp, _>(move |app, stores| {
        Box::pin(async move {
            let binding = stores
                .config()
                .and_then(|registry| registry.default_ref())
                .ok_or_else(|| {
                    EdgeError::service_unavailable("required fixture binding missing")
                })?;
            let config = AppConfig::<fixture::FixtureConfig>::from_binding(
                binding,
                None,
                stores.secrets(),
                app.config_extraction_limits(),
                app.monotonic_clock(),
            )
            .await?;
            app.insert_state(Arc::new(fixture::HostState {
                greeting: config.greeting,
            }));
            initialized.set(initialized.get().saturating_add(1));
            assert_eq!(initialized.get(), 1, "initializer runs exactly once");
            println!("INITIALIZED");
            Ok(())
        })
    })
}
