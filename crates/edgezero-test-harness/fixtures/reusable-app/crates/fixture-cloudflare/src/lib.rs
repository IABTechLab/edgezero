#![cfg(target_arch = "wasm32")]

mod managed_logging;
#[cfg(feature = "progress")]
mod progress;
#[cfg(feature = "records")]
mod records;

use edgezero_core::MonotonicClock;
use edgezero_core::app::{App, Hooks};
#[cfg(not(feature = "qualification"))]
use fixture_core::DeclaredKvApp as FixtureApp;
use fixture_core::assembly::{ConfigurationFailureApp, InternalFailureApp, RetryApp};
#[cfg(feature = "qualification")]
use fixture_core::qualification::QualificationApp as FixtureApp;
use fixture_core::{OtherApp, retained_app};
use std::sync::OnceLock;
use worker::{Context, Env, Request, Response, event};
static APP: OnceLock<App> = OnceLock::new();
static OTHER_APP: OnceLock<App> = OnceLock::new();
static ASSEMBLY_APP: OnceLock<App> = OnceLock::new();

fn telemetry(line: &str) {
    worker::console_log!("{line}");
}

async fn dispatch_selected<A: Hooks>(
    req: Request,
    env: Env,
    ctx: Context,
    retained: bool,
    cell: &OnceLock<App>,
) -> worker::Result<Response> {
    if !retained {
        return edgezero_adapter_cloudflare::run_app::<A>(req, env, ctx).await;
    }
    // `dispatch_app` leaves logging to the caller; mirror `run_app`'s managed install.
    if !A::owns_logging() {
        let level = env
            .var("EDGEZERO__LOGGING__LEVEL")
            .ok()
            .map(|value| value.to_string());
        let config = edgezero_core::env_config::EnvConfig::from_vars(
            level
                .as_deref()
                .map(|value| ("EDGEZERO__LOGGING__LEVEL", value)),
        );
        edgezero_adapter_cloudflare::init_logger(edgezero_core::resolve_logging_level(&config))
            .map_err(|_error| {
                worker::Error::RustError("managed logger initialization failed".to_owned())
            })?;
    }
    let clock = MonotonicClock::default();
    let start = clock.now();
    match retained_app::<A>(cell, edgezero_adapter_cloudflare::CLOUDFLARE_PLATFORM) {
        Ok(app) => edgezero_adapter_cloudflare::dispatch_app::<A>(app, req, env, ctx).await,
        Err(error) => {
            drop(env);
            edgezero_adapter_cloudflare::request::send_assembly_error(req, error, ctx, start, clock)
        }
    }
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, ctx: Context) -> worker::Result<Response> {
    let mode = env
        .var("FIXTURE_MODE")
        .map(|value| value.to_string())
        .unwrap_or_else(|_| "per-request".to_owned());
    fixture_core::launch::initialize(
        env.var(fixture_core::launch::NONCE)
            .ok()
            .map(|value| value.to_string()),
        &format!("fixture-cloudflare-{mode}"),
    );
    let mut response = fetch_inner(req, env, ctx).await?;
    if let Some(identity) = fixture_core::launch::value() {
        response
            .headers_mut()
            .set(fixture_core::launch::HEADER, identity)?;
    }
    Ok(response)
}

async fn fetch_inner(req: Request, env: Env, ctx: Context) -> worker::Result<Response> {
    #[cfg(feature = "records")]
    if req.path().starts_with("/records/") {
        return records::dispatch(req, env, ctx).await;
    }
    if req.path().starts_with("/managed-logging") {
        return managed_logging::dispatch(req, env, ctx).await;
    }
    #[cfg(feature = "progress")]
    if req.path().starts_with("/progress/") {
        return progress::dispatch(req, env, ctx).await;
    }
    if FixtureApp::owns_logging() {
        fixture_core::init_fixture_logging(telemetry)
            .map_err(|_error| worker::Error::RustError("fixture logging failed".to_owned()))?;
    }
    let retained = env
        .var("FIXTURE_MODE")
        .map(|v| v.to_string() == "retained")
        .unwrap_or(false);
    match req.path().as_str() {
        "/assembly/configuration" => {
            return edgezero_adapter_cloudflare::run_app::<ConfigurationFailureApp>(req, env, ctx)
                .await;
        }
        "/assembly/internal" => {
            return edgezero_adapter_cloudflare::run_app::<InternalFailureApp>(req, env, ctx).await;
        }
        "/assembly/retry" | "/assembly/retry/missing" => {
            return dispatch_selected::<RetryApp<false>>(req, env, ctx, retained, &ASSEMBLY_APP)
                .await;
        }
        _ => {}
    }
    if retained && req.path() == "/binding-failure" {
        let clock = MonotonicClock::default();
        let start = clock.now();
        let app = match retained_app::<FixtureApp>(
            &APP,
            edgezero_adapter_cloudflare::CLOUDFLARE_PLATFORM,
        ) {
            Ok(app) => app,
            Err(error) => {
                return edgezero_adapter_cloudflare::request::send_assembly_error(
                    req, error, ctx, start, clock,
                );
            }
        };
        let result = edgezero_adapter_cloudflare::request::CloudflareService::new(app)
            .with_kv("missing_fixture_kv")
            .require_kv()
            .dispatch(req, env, ctx)
            .await;
        return match result {
            Err(error) => Response::from_json(&serde_json::json!({"instance":fixture_core::instance_id(),"source":"injected_required_binding","error":error.to_string()})).map(|r|r.with_status(503)),
            Ok(response) => Ok(response),
        };
    }
    if req.path() == "/other" {
        return dispatch_selected::<OtherApp>(req, env, ctx, retained, &OTHER_APP).await;
    }
    // Application IDs share one namespace. Simulate a missing deployment only
    // for failure probes without mutating the Worker's retained environment.
    let env =
        if req.path() == "/declared-kv/free" || req.path().starts_with("/declared-kv/missing/") {
            use worker::js_sys::{Object, Reflect};
            use worker::wasm_bindgen::{JsCast as _, JsValue};
            let copy = Object::assign(&Object::new(), env.unchecked_ref());
            Reflect::delete_property(&copy, &JsValue::from_str("EDGEZERO_RECORD_SHARDS"))?;
            copy.unchecked_into()
        } else {
            env
        };
    dispatch_selected::<FixtureApp>(req, env, ctx, retained, &APP).await
}
