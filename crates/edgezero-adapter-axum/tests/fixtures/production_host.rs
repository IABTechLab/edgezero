//! Test-only executable for real startup, signal, drain and storage acceptance.
#![expect(clippy::print_stdout, reason = "bounded subprocess IPC markers")]

#[path = "../../../edgezero-core/tests/fixtures/production_handlers.rs"]
mod fixture;
#[cfg(feature = "geo-kv")]
mod geo_artifact;

use std::cell::Cell;
use std::env;
use std::future;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::panic::set_hook;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use edgezero_adapter_axum::AXUM_PLATFORM;
use edgezero_adapter_axum::context::AxumRequestContext;
use edgezero_adapter_axum::dev_server::{
    AxumDevServer, AxumDevServerConfig, AxumRunOptions, run_app,
    run_app_with_options_and_initializer, run_production_app, run_production_app_with_initializer,
    run_production_app_with_options_and_initializer,
};
use edgezero_adapter_axum::diagnostics::{
    IngressDisposition, NativeDiagnosticsHandle, NativeDiagnosticsSnapshot, NativeIngressMetadata,
    NativeRequestFailure, NativeRequestObserver, NativeRequestOutcome, NativeRequestRecord,
};
use edgezero_adapter_axum::geo::{NativeGeoCapability, NativeGeoSelection, ProtectedCloudFrontAlb};
use edgezero_adapter_axum::trusted_proxy::{
    ForwardingHeaderFamily, ProxyTrustConfigError, TrustedProxyPolicy,
};
use edgezero_core::app::{App, Hooks, StoreMetadata, StoresMetadata};
use edgezero_core::context::RequestContext;
use edgezero_core::extractor::{AppConfig, ForwardedHost, FromRequest as _, Json, State};
use edgezero_core::geo::{
    CountryCode, GeoError, GeoInput, GeoLocation, GeoOutcome, GeoProvider, GeoProviderId,
    GeoResolution, GeoStatus, GeoUnavailableReason, SubdivisionCode,
};
use edgezero_core::http::{HeaderMap, HeaderValue, Response, StatusCode, Uri};
use edgezero_core::ingress::{
    AdmissionDecision, CheckedEffectiveHost, CheckedHostSource, IngressGrant,
};
use edgezero_core::key_value_store::KvHandle;
use edgezero_core::manifest::{BakedManifest, Manifest};
use edgezero_core::middleware::{Middleware, Next};
use edgezero_core::outbound::{ClientIdentityName, ClientIdentityPolicy, OutboundRequest};
use edgezero_core::params::PathParams;
use edgezero_core::probe::{self, LifecyclePhase, LifecycleReader};
use edgezero_core::response::response_with_body;
use edgezero_core::response_egress::{
    ResponseEgressBodyKind, ResponseEgressCompletion, ResponseEgressDeadline,
    ResponseEgressFallbackDisposition, ResponseEgressObserver, ResponseEgressOutcome,
    ResponseEgressReport,
};
use edgezero_core::router::RouterService;
use edgezero_core::{BadGatewayReason, Body, EdgeError, MonotonicClock, MonotonicInstant, action};
use futures::stream;
use log::{LevelFilter, Log, Metadata, Record};
use serde_json::{Value, json};
use simple_logger::SimpleLogger;
use tokio::net::TcpListener;
use tokio::runtime::Builder as RuntimeBuilder;
use tokio::signal;
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal as unix_signal};
use tokio::sync::oneshot;
use tokio::time::sleep;

static ADMISSION_FACTS: Mutex<Option<Value>> = Mutex::new(None);
static GEO_RESOLUTIONS: AtomicUsize = AtomicUsize::new(0);
static MIDDLEWARE_FACTS: Mutex<Option<Value>> = Mutex::new(None);
static PANIC_COMPLETION: AtomicBool = AtomicBool::new(false);
static LOGGER_FAULT_REPORTED: AtomicBool = AtomicBool::new(false);
static NATIVE_LOGGER: NativeFixtureLogger = NativeFixtureLogger;

#[derive(Clone, Default)]
struct NativeFailureInputs {
    configuration: String,
    secret: String,
}

struct NativeFixtureLogger;

impl Log for NativeFixtureLogger {
    #[inline]
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.target().starts_with("edgezero")
    }

    #[inline]
    fn flush(&self) {}

    #[inline]
    #[expect(
        clippy::panic,
        reason = "regression intentionally panics during the core completion-fault log attempt to prove the joined native completion and app observer still run"
    )]
    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = record.args().to_string();
        println!(
            "FRAMEWORK_LOG {}",
            json!({"level": record.level().as_str(), "target": record.target(), "message": message})
        );
        if PANIC_COMPLETION.load(Ordering::Relaxed)
            && message == "response-egress completion panicked after terminal transition"
            && !LOGGER_FAULT_REPORTED.swap(true, Ordering::Relaxed)
        {
            println!("LOGGER_FAULT");
            panic!("fixture completion logger fault");
        }
    }
}

struct NativeFixtureObserver(NativeDiagnosticsHandle);

impl NativeRequestObserver for NativeFixtureObserver {
    #[inline]
    fn observe(&self, record: &NativeRequestRecord) {
        println!(
            "NATIVE_OBSERVATION {}",
            json!({
                "id": record.request_id.to_string(),
                "event": record.event,
                "method": record.method,
                "route": record.route,
                "status": record.status.map(|status| status.as_u16()),
                "duration_us": record.duration.map(|duration| duration.as_micros()),
                "outcome": native_outcome(record.outcome),
                "failure": native_failure(record.failure),
                "source_failure": record.source_failure,
                "forwarding_result": record.forwarding_result.as_str(),
                "bytes_written": record.bytes_written,
                "body_kind": record.body_kind.map(|kind| match kind {
                    ResponseEgressBodyKind::Application => "application",
                    ResponseEgressBodyKind::Fallback => "fallback",
                    _ => "unknown",
                }),
                "fallback": record.fallback_disposition.map(|disposition| match disposition {
                    ResponseEgressFallbackDisposition::Aborted => "aborted",
                    ResponseEgressFallbackDisposition::Completed => "completed",
                    _ => "unknown",
                }),
                "level": record.level().as_str(),
                "counts": snapshot_json(self.0.snapshot()),
            })
        );
    }
}

struct FixtureEgressObserver;

impl ResponseEgressObserver for FixtureEgressObserver {
    #[inline]
    fn complete(&self, report: &ResponseEgressReport) {
        println!("APP_OBSERVER {}", egress_outcome(report.outcome));
    }
}

struct NativeFactsMiddleware;

#[async_trait(?Send)]
impl Middleware for NativeFactsMiddleware {
    #[inline]
    async fn handle(&self, ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError> {
        if ctx.uri().path() == "/native-metadata" {
            let metadata = ingress_metadata(&ctx)?;
            *MIDDLEWARE_FACTS
                .lock()
                .unwrap_or_else(PoisonError::into_inner) =
                Some(metadata_facts(metadata, ctx.headers(), ctx.uri()));
        }
        next.run(ctx).await
    }
}

struct FixtureApp;

#[derive(Clone)]
struct GeoObserved {
    effective_client: Option<IpAddr>,
    outcome: GeoOutcome,
    received_assertions: bool,
}

struct GeoMutationMiddleware(bool);

struct FixtureGeoProvider(bool);

#[async_trait(?Send)]
#[expect(
    clippy::expect_used,
    reason = "fixture assertions require the first middleware observation and known-valid provider ID"
)]
impl Middleware for GeoMutationMiddleware {
    async fn handle(&self, mut ctx: RequestContext, next: Next<'_>) -> Result<Response, EdgeError> {
        if ctx.uri().path() != "/geo" {
            return next.run(ctx).await;
        }
        assert!(
            !ctx.headers().contains_key("x-origin-verify-fixture"),
            "origin credential must be absent before middleware"
        );
        let original = if self.0 {
            ctx.extensions()
                .get::<GeoObserved>()
                .expect("first Geo middleware")
                .clone()
        } else {
            GeoObserved {
                effective_client: ctx
                    .extensions()
                    .get::<NativeIngressMetadata>()
                    .and_then(NativeIngressMetadata::effective_client),
                outcome: ctx.geo().clone(),
                received_assertions: [
                    "cloudfront-viewer-country",
                    "cloudfront-viewer-country-region",
                ]
                .iter()
                .any(|name| ctx.headers().contains_key(*name)),
            }
        };
        assert_eq!(
            ctx.geo(),
            &original.outcome,
            "middleware must share the owned outcome"
        );
        if self.0 {
            ctx.extensions_mut().clear();
        } else {
            ctx.parts_mut()
                .headers
                .insert("cloudfront-viewer-country", HeaderValue::from_static("GB"));
            ctx.parts_mut().headers.insert(
                "cloudfront-viewer-country-region",
                HeaderValue::from_static("LND"),
            );
        }
        ctx.extensions_mut().insert(GeoOutcome::Selected {
            provider: GeoProviderId::new("forged-extension").expect("fixture provider ID"),
            status: GeoStatus::Error(GeoError::ProviderFailure),
        });
        ctx.extensions_mut().insert(original.clone());
        assert_eq!(
            ctx.geo(),
            &original.outcome,
            "public mutation cannot replace Geo"
        );
        next.run(ctx).await
    }
}

#[expect(
    clippy::expect_used,
    reason = "supplied fixture provider returns fixed validated country and subdivision values"
)]
impl GeoProvider for FixtureGeoProvider {
    fn resolve(&self, _input: &GeoInput) -> GeoResolution {
        GEO_RESOLUTIONS.fetch_add(1, Ordering::SeqCst);
        if self.0 {
            GeoResolution::Error(GeoError::ProviderFailure)
        } else {
            GeoResolution::Located(GeoLocation::new(
                CountryCode::new("US").expect("fixture country"),
                Some(SubdivisionCode::new("CA").expect("fixture subdivision")),
            ))
        }
    }
}

struct WorkGuard(&'static str);

impl Drop for WorkGuard {
    fn drop(&mut self) {
        println!("{}", self.0);
    }
}

struct StopState(Mutex<Option<oneshot::Sender<()>>>);

#[expect(
    clippy::missing_trait_methods,
    reason = "fixture retains unused Hooks defaults"
)]
impl Hooks for FixtureApp {
    #[expect(
        clippy::panic_in_result_fn,
        reason = "fixture assertion proves credential removal before application admission callbacks"
    )]
    fn configure(app: &mut App) -> Result<(), EdgeError> {
        println!("HOOK_ENTERED");
        log::info!("fixture configured");
        if mode().starts_with("geo-") {
            app.set_ingress_admission_policy(|head| {
                if head.target().path() == "/geo-abort" {
                    return AdmissionDecision::Abort;
                }
                assert!(
                    !head.headers().contains_key("x-origin-verify-fixture"),
                    "origin credential removed before admission"
                );
                AdmissionDecision::Admit {
                    completion: ResponseEgressCompletion::empty(),
                    grant: IngressGrant::empty(),
                    read_deadline: head.read_deadline_after(Duration::from_secs(30)),
                }
            });
        }
        if mode() == "hook-error" {
            return Err(EdgeError::internal(anyhow::anyhow!("HOOK_SENTINEL")));
        }
        let selected = mode();
        if selected.starts_with("diagnostics") {
            configure_native_fixture(app, &selected);
        }
        if env::var_os("FIXTURE_FREEZE_CLOCK").is_some() {
            let frozen = MonotonicInstant::now();
            app.set_monotonic_clock(MonotonicClock::new(move || frozen));
        }
        Ok(())
    }

    /// `geo-manifest` bakes `CloudFront` geo with the credential header; the ALB
    /// networks come from `EDGEZERO__ADAPTER__GEO__ALB_PEER_CIDRS`.
    fn manifest() -> BakedManifest {
        if mode().starts_with("geo-manifest") {
            return Manifest::from_baked_json(
                r#"{"adapters":{"axum":{"geo":{"provider":"cloudfront","origin_credential_header_name":"x-origin-verify-fixture"}}}}"#,
            );
        }
        BakedManifest::Absent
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
            .get("/client-identity", client_identity)
            .get("/typed", fixture::typed)
            .get("/finite", finite)
            .get("/pending", pending)
            .get("/stream", endless_stream)
            .get("/flood", flood)
            .get("/after", after)
            .get("/after-task", after_task)
            .get("/draining-write", draining_write)
            .get("/write", write)
            .get("/read", read)
            .get("/alias", alias)
            .get("/distinct", distinct)
            .get("/snapshot", snapshot)
            .get("/stop", stop)
            .get("/geo", geo_observation)
            .get("/native-metadata", native_metadata)
            .get("/native-error", native_error)
            .get("/native-upstream", native_upstream)
            .get("/native-status503", native_status503)
            .get("/native-handler404", native_handler404)
            .get("/native-mutated", native_mutated)
            .get("/native-source", native_source)
            .get("/native-deadline", native_deadline)
            .get("/native-expired", native_expired)
            .get("/native-conversion", native_conversion)
            .post("/native-json-number", native_json_number)
            .get("/native-counts", native_counts)
            .get("/native-refuse", native_status503)
            .get("/native-abort", native_status503)
            .middleware(NativeFactsMiddleware)
            .middleware(GeoMutationMiddleware(false))
            .middleware(GeoMutationMiddleware(true))
            .build())
    }

    fn stores() -> StoresMetadata {
        let selected = mode();
        if selected == "geo-kv" {
            return StoresMetadata {
                kv: Some(StoreMetadata {
                    ids: &["fixture_geo"],
                    default: "fixture_geo",
                }),
                ..StoresMetadata::default()
            };
        }
        if selected.starts_with("geo-") {
            return StoresMetadata::default();
        }
        if selected.starts_with("diagnostics")
            || matches!(
                selected.as_str(),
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
            )
        {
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

fn configure_native_fixture(app: &mut App, selected: &str) {
    let panic_completion = selected == "diagnostics-panic";
    app.set_response_egress_observer(FixtureEgressObserver);
    app.set_ingress_admission_policy(move |head| {
        let metadata = head.extension::<NativeIngressMetadata>();
        if head.target().path() == "/native-metadata"
            && let Some(checked) = metadata
        {
            *ADMISSION_FACTS
                .lock()
                .unwrap_or_else(PoisonError::into_inner) =
                Some(metadata_facts(checked, head.headers(), head.target()));
        }
        if head.target().path() == "/native-abort" {
            return AdmissionDecision::Abort;
        }
        let id = metadata.map_or_else(
            || "unavailable".to_owned(),
            |checked| checked.request_id().to_string(),
        );
        let completion = ResponseEgressCompletion::new(move |_report| {
            println!("APP_COMPLETION {id}");
            assert!(!panic_completion, "fixture application completion fault");
        });
        if head.target().path() == "/native-refuse" {
            let mut response = Response::new(Body::text("fixture admission refused"));
            *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
            return AdmissionDecision::Refuse {
                completion,
                response,
            };
        }
        AdmissionDecision::Admit {
            completion,
            grant: IngressGrant::empty(),
            read_deadline: head.read_deadline_after(Duration::from_secs(30)),
        }
    });
    if selected == "diagnostics-custom" {
        app.set_error_response_renderer(|error| {
            let mut response = Response::new(Body::text(error.message()));
            *response.status_mut() = error.status();
            response
        });
    }
}

fn metadata_facts(metadata: &NativeIngressMetadata, headers: &HeaderMap, uri: &Uri) -> Value {
    json!({
        "request_id": metadata.request_id().to_string(),
        "peer": metadata.direct_peer().map(|peer| peer.to_string()),
        "client": metadata.effective_client().map(|client| client.to_string()),
        "host": metadata.effective_host().authority(),
        "scheme": metadata.effective_scheme().as_str(),
        "client_source": host_source(metadata.client_source()),
        "host_source": host_source(metadata.host_source()),
        "scheme_source": host_source(metadata.scheme_source()),
        "forwarding_result": metadata.forwarding_result().as_str(),
        "host_header": headers.get("host").and_then(|value| value.to_str().ok()),
        "uri": uri.to_string(),
        "raw_forwarding_absent": !headers.keys().any(|name| name.as_str() == "forwarded" || name.as_str().starts_with("x-forwarded-")),
    })
}

fn ingress_metadata(ctx: &RequestContext) -> Result<&NativeIngressMetadata, EdgeError> {
    ctx.extensions()
        .get::<NativeIngressMetadata>()
        .ok_or_else(|| EdgeError::internal(anyhow::anyhow!("fixture ingress metadata missing")))
}

fn host_source(source: CheckedHostSource) -> &'static str {
    match source {
        CheckedHostSource::Direct => "direct",
        CheckedHostSource::TrustedForwarded => "trusted_forwarded",
        CheckedHostSource::TrustedXForwarded => "trusted_x_forwarded",
        CheckedHostSource::Unavailable => "unavailable",
        _ => "unknown",
    }
}

fn egress_outcome(outcome: ResponseEgressOutcome) -> &'static str {
    match outcome {
        ResponseEgressOutcome::ClientDisconnected => "client_disconnected",
        ResponseEgressOutcome::Completed => "completed",
        ResponseEgressOutcome::ConversionError => "conversion_error",
        ResponseEgressOutcome::DeadlineExceeded => "deadline_exceeded",
        ResponseEgressOutcome::HostHandoff => "host_handoff",
        ResponseEgressOutcome::RequestCancelled => "request_cancelled",
        ResponseEgressOutcome::SourceError => "source_error",
        ResponseEgressOutcome::TransportError => "transport_error",
        ResponseEgressOutcome::Unspecified => "unspecified",
        _ => "unknown",
    }
}

fn native_outcome(outcome: NativeRequestOutcome) -> &'static str {
    match outcome {
        NativeRequestOutcome::Egress(egress) => egress_outcome(egress),
        NativeRequestOutcome::Ingress(disposition) => match disposition {
            IngressDisposition::Aborted => "aborted",
            IngressDisposition::Draining => "draining",
            IngressDisposition::Abandoned => "abandoned",
            _ => "unknown",
        },
        _ => "unknown",
    }
}

fn native_failure(failure: Option<NativeRequestFailure>) -> Option<&'static str> {
    failure.map(|category| match category {
        NativeRequestFailure::FrameworkRouting { kind }
        | NativeRequestFailure::PropagatedError { kind } => kind,
        NativeRequestFailure::FallbackBodyExceeded => "fallback_body_exceeded",
        NativeRequestFailure::FallbackReadTimedOut => "fallback_read_timed_out",
        NativeRequestFailure::AdmissionRefused => "admission_refused",
        _ => "unknown",
    })
}

fn json_response(value: &Value) -> Result<Response, EdgeError> {
    let mut response = response_with_body(
        StatusCode::OK,
        Body::json(value).map_err(EdgeError::internal)?,
    )?;
    response
        .headers_mut()
        .insert("content-type", HeaderValue::from_static("application/json"));
    Ok(response)
}

fn snapshot_json(snapshot: NativeDiagnosticsSnapshot) -> Value {
    json!({
        "active_requests": snapshot.active_requests,
        "active_connections": snapshot.active_connections,
        "idle_connections": snapshot.idle_connections,
    })
}

#[expect(
    clippy::expect_used,
    reason = "fixture-owned SIGTERM registration is fatal setup: without that owner this child cannot exercise graceful stop"
)]
async fn native_stop() {
    #[cfg(unix)]
    {
        let mut terminate = unix_signal(SignalKind::terminate()).expect("fixture SIGTERM owner");
        tokio::select! {
            _interrupted = signal::ctrl_c() => {},
            _terminated = terminate.recv() => {},
        }
    }
    #[cfg(not(unix))]
    {
        let _interrupted = signal::ctrl_c().await;
    }
}

fn run_native_fixture(selected: &str) -> anyhow::Result<()> {
    PANIC_COMPLETION.store(selected == "diagnostics-panic", Ordering::Relaxed);
    set_hook(Box::new(|_info| println!("FIXTURE_PANIC")));
    log::set_logger(&NATIVE_LOGGER)?;
    log::set_max_level(LevelFilter::Trace);
    println!("APP_LOGGER_INSTALLED");
    let base = NativeDiagnosticsHandle::new();
    // Capture a counter-only clone, not the observer-bearing handle, to avoid a cycle.
    let observed = base
        .clone()
        .with_request_observer(NativeFixtureObserver(base));
    let result = if selected == "diagnostics-explicit-server" {
        run_explicit_native_server(&observed)
    } else {
        run_native_options(selected, &observed)
    };
    println!("FINAL_SNAPSHOT {}", snapshot_json(observed.snapshot()));
    result
}

fn explicit_proxy_policy() -> Result<TrustedProxyPolicy, ProxyTrustConfigError> {
    TrustedProxyPolicy::new(ForwardingHeaderFamily::Forwarded, ["127.0.0.1/32"])
}

fn run_explicit_native_server(observed: &NativeDiagnosticsHandle) -> anyhow::Result<()> {
    let addr = env::var("FIXTURE_BIND")?.parse()?;
    let config = AxumDevServerConfig {
        addr,
        ..AxumDevServerConfig::default()
    };
    let app = App::build::<FixtureApp>(AXUM_PLATFORM)?;
    AxumDevServer::with_config(app, config)
        .with_trusted_proxy_policy(explicit_proxy_policy()?)
        .with_request_records(false)
        .with_diagnostics(observed.clone())
        .run()
}

fn run_native_options(selected: &str, observed: &NativeDiagnosticsHandle) -> anyhow::Result<()> {
    let options = if selected == "diagnostics-explicit-options" {
        let addr = env::var("FIXTURE_BIND")?.parse()?;
        AxumRunOptions::new(addr)?
            .with_trusted_proxy_policy(explicit_proxy_policy()?)
            .with_request_records(false)
    } else {
        AxumRunOptions::from_env()?
    };
    let state = observed.clone();
    let private_inputs = NativeFailureInputs {
        configuration: env::var("PRIVATE_CONFIG_SENTINEL").unwrap_or_default(),
        secret: env::var("fixture_token").unwrap_or_default(),
    };
    run_app_with_options_and_initializer::<FixtureApp, _, _>(
        options.with_diagnostics(observed.clone()),
        native_stop(),
        move |app, _stores| {
            Box::pin(async move {
                app.insert_state(state);
                app.insert_state(private_inputs);
                println!("INITIALIZED");
                Ok(())
            })
        },
    )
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

#[action]
async fn native_metadata(
    ctx: RequestContext,
    ForwardedHost(forwarded_host): ForwardedHost,
) -> Result<Response, EdgeError> {
    let metadata = ingress_metadata(&ctx)?;
    let summary = metadata.received_normalized_head();
    let admission = ADMISSION_FACTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .ok_or_else(|| EdgeError::internal(anyhow::anyhow!("fixture admission facts missing")))?;
    let middleware = MIDDLEWARE_FACTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .ok_or_else(|| EdgeError::internal(anyhow::anyhow!("fixture middleware facts missing")))?;
    json_response(&json!({
        "admission": admission,
        "middleware": middleware,
        "handler": metadata_facts(metadata, ctx.headers(), ctx.uri()),
        "forwarded_host": forwarded_host,
        "direct_context_peer": ctx.extensions().get::<AxumRequestContext>().and_then(|context| context.remote_addr).map(|peer| peer.to_string()),
        "normalized": {
            "target_bytes": summary.target_bytes(),
            "header_bytes": summary.header_bytes(),
            "header_count": summary.header_count(),
        },
    }))
}

#[action]
async fn native_error(
    State(inputs): State<NativeFailureInputs>,
) -> Result<&'static str, EdgeError> {
    println!("PRIVATE_INPUTS_USED");
    Err(EdgeError::internal(anyhow::anyhow!(
        "PRIVATE_ERROR_SENTINEL {} {}",
        inputs.configuration,
        inputs.secret,
    )))
}

#[action]
async fn native_upstream(
    State(inputs): State<NativeFailureInputs>,
) -> Result<&'static str, EdgeError> {
    println!("PRIVATE_INPUTS_USED");
    Err(EdgeError::bad_gateway_with_reason(
        format!(
            "PRIVATE_ORIGIN_SENTINEL {} {}",
            inputs.configuration, inputs.secret
        ),
        BadGatewayReason::Transport,
    ))
}

/// Reports why the runner's own client cannot present an identity.
#[action]
async fn client_identity(ctx: RequestContext) -> Result<String, EdgeError> {
    let policy = ClientIdentityPolicy::from_baked(Manifest::from_baked_json(
        r#"{"capabilities":{"outbound":{"client-identities":{"one":{}}}}}"#,
    ));
    let client = ctx
        .http_client()
        .ok_or_else(|| EdgeError::internal(anyhow::anyhow!("missing outbound client")))?
        .with_client_identity_policy(Arc::new(policy));
    let request = OutboundRequest::get("https://127.0.0.1:9/")?
        .client_identity(ClientIdentityName::new("one")?);
    let outcome = client.send(request).await.map(drop);
    Ok(outcome.map_or_else(|error| error.to_string(), |()| "sent".to_owned()))
}

#[action]
async fn native_status503() -> Result<Response, EdgeError> {
    response_with_body(
        StatusCode::SERVICE_UNAVAILABLE,
        Body::text("application-selected 503"),
    )
}

#[action]
async fn native_handler404() -> Result<&'static str, EdgeError> {
    Err(EdgeError::not_found("HANDLER_404_SENTINEL"))
}

#[action]
async fn native_mutated(mut ctx: RequestContext) -> Result<Response, EdgeError> {
    let removed = ctx
        .extensions_mut()
        .remove::<NativeIngressMetadata>()
        .ok_or_else(|| EdgeError::internal(anyhow::anyhow!("fixture ingress metadata missing")))?;
    let removed_id = removed.request_id().to_string();
    ctx.extensions_mut()
        .insert(CheckedEffectiveHost::from_ingress(
            Some("replacement.example".parse().map_err(EdgeError::internal)?),
            CheckedHostSource::Direct,
        ));
    let ForwardedHost(after_host) = ForwardedHost::from_request(&ctx).await?;
    json_response(&json!({
        "removed_id": removed_id,
        "metadata_absent": ctx.extensions().get::<NativeIngressMetadata>().is_none(),
        "forwarded_host_after": after_host,
    }))
}

#[action]
async fn native_source() -> Result<Body, EdgeError> {
    let guard = Rc::new(WorkGuard("SOURCE_DROPPED"));
    Ok(Body::from_stream(async_stream::stream! {
        let _retained = guard;
        yield Ok(Bytes::from_static(b"source-prefix"));
        sleep(Duration::from_millis(100)).await;
        yield Err(EdgeError::internal(anyhow::anyhow!("SOURCE_SENTINEL")));
    }))
}

#[action]
async fn native_deadline() -> Result<Response, EdgeError> {
    let guard = Rc::new(WorkGuard("DEADLINE_DROPPED"));
    let body = Body::from_stream(async_stream::stream! {
        let _retained = guard;
        yield Ok(Bytes::from_static(b"deadline-prefix"));
        future::pending::<()>().await;
    });
    let mut response = Response::new(body);
    response
        .extensions_mut()
        .insert(ResponseEgressDeadline::after(Duration::from_millis(150)));
    Ok(response)
}

#[action]
async fn native_expired() -> Result<Response, EdgeError> {
    let mut response = Response::new(Body::text("expired-private-body"));
    response
        .extensions_mut()
        .insert(ResponseEgressDeadline::after(Duration::ZERO));
    Ok(response)
}

#[action]
async fn native_conversion() -> Result<Response, EdgeError> {
    let mut response = Response::new(Body::text("CONVERSION_PAYLOAD_SENTINEL"));
    response
        .headers_mut()
        .insert("content-length", HeaderValue::from_static("1"));
    Ok(response)
}

#[action]
async fn native_json_number(Json(value): Json<u64>) -> Result<String, EdgeError> {
    Ok(value.to_string())
}

#[action]
async fn native_counts(
    ctx: RequestContext,
    State(handle): State<NativeDiagnosticsHandle>,
) -> Result<Response, EdgeError> {
    let snapshot = handle.snapshot();
    let phase = match reader(&ctx)?.phase() {
        Some(LifecyclePhase::Starting) => "starting",
        Some(LifecyclePhase::Ready) => "ready",
        Some(LifecyclePhase::Draining) => "draining",
        Some(LifecyclePhase::Stopped) => "stopped",
        None => "unavailable",
    };
    json_response(&json!({
        "active_requests": snapshot.active_requests,
        "active_connections": snapshot.active_connections,
        "idle_connections": snapshot.idle_connections,
        "phase": phase,
    }))
}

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
async fn after_task(ctx: RequestContext) -> Result<&'static str, EdgeError> {
    let millis = env::var("FIXTURE_TASK_MILLIS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(500);
    ctx.after_response(Duration::from_secs(30), async move {
        let _guard = WorkGuard("AFTER_TASK_DROPPED");
        sleep(Duration::from_millis(millis)).await;
        println!("AFTER_TASK_DONE");
    })?;
    Ok("after-task-queued")
}

/// Registers a KV write after SIGTERM has started draining, while the request is in flight.
#[action]
async fn draining_write(ctx: RequestContext) -> Result<&'static str, EdgeError> {
    let observed = reader(&ctx)?;
    println!("DISPATCH");
    while observed.phase() == Some(LifecyclePhase::Ready) {
        sleep(Duration::from_millis(5)).await;
    }
    let store = kv(&ctx, "first")?;
    ctx.after_response(Duration::from_secs(30), async move {
        match store.put("persisted", &"after-response-value").await {
            Ok(()) => println!("AFTER_WRITE_DONE"),
            Err(error) => println!("AFTER_WRITE_FAILED {error}"),
        }
    })?;
    Ok("draining-write-queued")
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
    let millis = env::var("FIXTURE_FINITE_MILLIS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(80);
    sleep(Duration::from_millis(millis)).await;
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

fn geo_json(outcome: &GeoOutcome) -> Value {
    match outcome {
        GeoOutcome::NoSelection => json!({"status": "no_selection"}),
        GeoOutcome::Selected { provider, status } => match status {
            GeoStatus::Unavailable(reason) => {
                json!({"provider": provider.as_str(), "status": match reason {
                    GeoUnavailableReason::MissingMetadata => "missing_metadata",
                    GeoUnavailableReason::UntrustedIngress => "untrusted_ingress",
                    GeoUnavailableReason::MissingReaderIp => "missing_reader_ip",
                    GeoUnavailableReason::NoMatch => "no_match",
                    GeoUnavailableReason::UnsupportedGeography => "unsupported_geography",
                    _ => "unavailable",
                }})
            }
            GeoStatus::Error(error) => {
                json!({"provider": provider.as_str(), "status": match error {
                    GeoError::InvalidAssertion => "invalid_assertion",
                    GeoError::ProviderFailure => "provider_failure",
                }})
            }
            GeoStatus::Located {
                location,
                source,
                trust_basis,
            } => json!({
                "provider": provider.as_str(),
                "status": "located",
                "country": location.country().as_str(),
                "subdivision": location.subdivision().map(SubdivisionCode::as_str),
                "source": format!("{source:?}"),
                "trust_basis": format!("{trust_basis:?}"),
            }),
        },
    }
}

#[action]
async fn geo_observation(mut ctx: RequestContext) -> Result<Response, EdgeError> {
    let original = ctx
        .extensions()
        .get::<GeoObserved>()
        .ok_or_else(|| {
            EdgeError::internal(anyhow::anyhow!(
                "fixture Geo middleware observation missing"
            ))
        })?
        .clone();
    assert_eq!(
        ctx.geo(),
        &original.outcome,
        "handler must share middleware outcome"
    );
    ctx.extensions_mut().remove::<GeoOutcome>();
    assert_eq!(
        ctx.geo(),
        &original.outcome,
        "removing public outcome cannot affect Geo"
    );
    let credential_absent = !ctx.headers().contains_key("x-origin-verify-fixture");
    let mutated_country = ctx
        .headers()
        .get("cloudfront-viewer-country")
        .and_then(|value| value.to_str().ok());
    #[cfg(feature = "geo-kv")]
    let kv_reads = geo_artifact::READS.load(Ordering::Relaxed);
    #[cfg(not(feature = "geo-kv"))]
    let kv_reads = 0_usize;
    json_response(&json!({
        "geo": geo_json(ctx.geo()),
        "kv_reads": kv_reads,
        "credential_absent": credential_absent,
        "effective_client": original.effective_client,
        "immutable": ctx.geo() == &original.outcome,
        "received_assertions": original.received_assertions,
        "mutated_country": mutated_country,
        "resolutions": GEO_RESOLUTIONS.load(Ordering::SeqCst),
    }))
}

#[expect(
    clippy::panic_in_result_fn,
    clippy::expect_used,
    reason = "test-only initializer asserts root-free startup, capability capture and known-valid forged state"
)]
fn run_geo_fixture(selected: &str) -> anyhow::Result<()> {
    if selected == "geo-manifest-dev" {
        // The dev runner ignores the manifest table; only settings select geo.
        return run_app::<FixtureApp>();
    }
    let address: SocketAddr = env::var("FIXTURE_BIND")?.parse()?;
    let peer_network = if selected.ends_with("untrusted") {
        "192.0.2.1/32"
    } else {
        "127.0.0.1/32"
    };
    let policy = ProtectedCloudFrontAlb::new([peer_network], "x-origin-verify-fixture")?;
    let selection = if selected == "geo-off" {
        NativeGeoSelection::Off
    } else if selected.starts_with("geo-supplied") || selected == "geo-provider-failure" {
        let id = if selected == "geo-supplied-reserved-identity" {
            GeoProviderId::cloudfront()
        } else {
            GeoProviderId::new("fixture-local")?
        };
        NativeGeoSelection::Supplied {
            policy,
            id,
            provider: Arc::new(FixtureGeoProvider(selected == "geo-provider-failure")),
        }
    } else {
        NativeGeoSelection::CloudFront { policy }
    };
    let (options, capability) = if selected == "geo-manifest" {
        // No `with_geo`: the baked manifest and EDGEZERO__ settings select geo.
        let options = AxumRunOptions::from_env()?;
        let capability = options.geo_capability_for::<FixtureApp>();
        (options, capability)
    } else {
        let mut options = AxumRunOptions::new(address)?.with_geo(selection);
        if selected == "geo-supplied-untrusted" {
            options = options.with_trusted_proxy_policy(TrustedProxyPolicy::new(
                ForwardingHeaderFamily::XForwarded,
                ["127.0.0.1/32"],
            )?);
        }
        // Capture from the same finalized options, without bypassing the runner's validation.
        let capability = options.geo_capability();
        (options, capability)
    };
    let is_off = selected == "geo-off";
    let (sender, receiver) = oneshot::channel();
    run_app_with_options_and_initializer::<FixtureApp, _, _>(
        options,
        async move {
            let _closed = receiver.await;
        },
        move |app, stores| {
            Box::pin(async move {
                assert!(
                    stores.config().is_none(),
                    "Geo fixture declares no config stores"
                );
                assert!(stores.kv().is_none(), "Geo fixture declares no KV stores");
                assert!(
                    stores.secrets().is_none(),
                    "Geo fixture declares no secret stores"
                );
                let captured_capability = capability.map_err(EdgeError::internal)?;
                assert_eq!(
                    matches!(captured_capability, NativeGeoCapability::Off),
                    is_off,
                    "initializer sees the finalized selection capability"
                );
                app.insert_state(GeoOutcome::Selected {
                    provider: GeoProviderId::new("forged-app-state").expect("fixture provider ID"),
                    status: GeoStatus::Error(GeoError::ProviderFailure),
                });
                app.insert_state(Arc::new(StopState(Mutex::new(Some(sender)))));
                println!("INITIALIZED");
                Ok(())
            })
        },
    )
}

#[cfg(feature = "geo-kv")]
fn run_kv_geo_fixture() -> anyhow::Result<()> {
    use edgezero_adapter_axum::dev_server::run_app_with_native_stores;
    use edgezero_adapter_axum::native_stores::NativeStoreOverrides;
    // The app owns logging in this mode; install one so operator events reach the output.
    SimpleLogger::new().with_level(LevelFilter::Info).init()?;
    let options = AxumRunOptions::from_env()?;
    let mut overrides = NativeStoreOverrides::default();
    if let Some(root) = env::var_os("FIXTURE_GEO_ARTIFACT") {
        overrides.insert_kv(
            "fixture_geo",
            KvHandle::new(Arc::new(geo_artifact::Artifact(root.into()))),
        )?;
    }
    let (sender, receiver) = oneshot::channel();
    run_app_with_native_stores::<FixtureApp, _, _>(
        options,
        overrides,
        async move {
            let _closed = receiver.await;
        },
        move |app, _stores| {
            Box::pin(async move {
                app.insert_state(Arc::new(StopState(Mutex::new(Some(sender)))));
                println!("INITIALIZED");
                Ok(())
            })
        },
    )
}

fn run_explicit_initializer_fixture() -> anyhow::Result<()> {
    let options = AxumRunOptions::new(env::var("FIXTURE_BIND")?.parse()?)?
        .with_config_dir(env::var("FIXTURE_CONFIG_ROOT")?)?
        .with_data_dir(env::var("FIXTURE_DATA_ROOT")?)?;
    run_production_app_with_options_and_initializer::<FixtureApp, _>(options, |app, stores| {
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
            println!("INITIALIZED");
            Ok(())
        })
    })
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
    if selected.starts_with("diagnostics") {
        return run_native_fixture(&selected);
    }
    #[cfg(feature = "geo-kv")]
    if selected == "geo-kv" {
        return run_kv_geo_fixture();
    }
    if selected.starts_with("geo-") {
        return run_geo_fixture(&selected);
    }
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
    if selected == "explicit-initializer" {
        return run_explicit_initializer_fixture();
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
